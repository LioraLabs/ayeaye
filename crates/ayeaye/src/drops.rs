//! Upload a selected file to the household paste server without exposing its key.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::{command, health::SecretConfig};

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
const SERVER: &str = "https://paste.gilbert.haus/";
static SERIAL: AtomicU64 = AtomicU64::new(0);

pub fn token_file(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("PASTE_TOKEN_FILE").map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".cache/homelab/rustypaste-token"))
    })
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_. ".contains(&c))
        && name.bytes().any(|c| c.is_ascii_alphanumeric())
}

pub(crate) fn valid_link(link: &str) -> bool {
    link.strip_prefix(SERVER).is_some_and(|path| {
        !path.is_empty()
            && path.len() <= 1024
            && path
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.~/".contains(&c))
            && !path
                .split('/')
                .any(|part| part == "." || part == ".." || part.is_empty())
    })
}

pub async fn upload(
    token_file: Option<&Path>,
    name: &str,
    bytes: &[u8],
) -> Result<String, &'static str> {
    upload_with("curl", token_file, name, bytes).await
}

pub(crate) async fn upload_with(
    curl: &str,
    token_file: Option<&Path>,
    name: &str,
    bytes: &[u8],
) -> Result<String, &'static str> {
    if !valid_name(name) {
        return Err("Use a filename with letters, numbers, spaces, dots, dashes or underscores");
    }
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err("Choose a nonempty file up to 10 MiB");
    }
    let mut token = String::new();
    std::fs::File::open(token_file.ok_or("Paste token file is not configured")?)
        .map_err(|_| "Paste token file is unavailable")?
        .take(4097)
        .read_to_string(&mut token)
        .map_err(|_| "Paste token file is unreadable")?;
    // A single trailing newline from a token file is fine; embedded control,
    // quotes and escapes cannot be allowed into curl's configuration grammar.
    if token.len() > 4096 {
        return Err("Paste token file contains an invalid token");
    }
    let token = token.trim_end_matches(['\r', '\n']);
    if token.is_empty()
        || token.len() > 4096
        || !token
            .bytes()
            .all(|c| (0x21..=0x7e).contains(&c) && c != b'"' && c != b'\\')
    {
        return Err("Paste token file contains an invalid token");
    }
    let path = std::env::temp_dir().join(format!(
        "ayeaye-drop-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let key = SecretConfig::header_at(path, &format!("Authorization: {token}"))
        .map_err(|_| "Could not prepare paste authentication")?;
    let args = [
        curl,
        "-q",
        "--silent",
        "--show-error",
        "--fail",
        "--max-time",
        "45",
        "--max-filesize",
        "2048",
        "--proto",
        "=https",
        "-K",
        key.path().to_str().ok_or("Invalid temporary path")?,
        "-F",
        &format!("file=@-;filename={name}"),
        "--write-out",
        "\n%{http_code}",
        "--",
        SERVER,
    ];
    let ran = command::run_with_input(&args, bytes, Duration::from_secs(50))
        .await
        .map_err(|_| "Paste upload could not complete; try again")?;
    // Never forward curl output on failure: a server can echo request secrets.
    if !ran.ok {
        return Err("Paste upload failed; check connectivity and the server token");
    }
    let (link, status) = ran
        .stdout
        .trim_end()
        .rsplit_once('\n')
        .ok_or("Paste server returned an invalid response")?;
    let link = link.trim();
    if !matches!(status, "200" | "201") || !valid_link(link) || link.contains(token) {
        return Err("Paste server returned an invalid link or redirect");
    }
    Ok(link.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn upload_uses_stdin_private_config_and_validates_server_response() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ayeaye-drop-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let token = dir.join("token");
        std::fs::write(&token, "mock-paste-secret\n").unwrap();
        let curl = dir.join("curl");
        std::fs::write(
            &curl,
            r#"#!/usr/bin/python3
import sys, os, stat
args=sys.argv[1:]
assert args[0]=='-q'
assert '-L' not in args and '--location' not in args
assert 'mock-paste-secret' not in ' '.join(args)
assert args[-1]=='https://paste.gilbert.haus/'
assert args[args.index('-F')+1]=='file=@-;filename=photo.png'
assert args[args.index('--max-filesize')+1]=='2048'
config=args[args.index('-K')+1]
assert stat.S_IMODE(os.stat(config).st_mode)==0o600
assert open(config).read()=='header = "Authorization: mock-paste-secret"\n'
assert sys.stdin.buffer.read()==b'photo\x00bytes'
open(os.path.join(os.path.dirname(__file__),'config-path'),'w').write(config)
print('https://paste.gilbert.haus/abc.png\n200')
"#,
        )
        .unwrap();
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            upload_with(
                curl.to_str().unwrap(),
                Some(&token),
                "photo.png",
                b"photo\0bytes"
            )
            .await
            .unwrap(),
            "https://paste.gilbert.haus/abc.png"
        );
        let config = std::fs::read_to_string(dir.join("config-path")).unwrap();
        assert!(!Path::new(&config).exists(), "secret is cleaned up");
        for (reply, status) in [
            ("https://evil.example/photo.png", "200"),
            ("https://paste.gilbert.haus/mock-paste-secret", "200"),
            ("https://paste.gilbert.haus@evil/photo", "200"),
            ("https://paste.gilbert.haus/photo.png", "302"),
            (
                "https://paste.gilbert.haus/photo?token=mock-paste-secret",
                "200",
            ),
        ] {
            std::fs::write(
                &curl,
                format!("#!/bin/sh\ncat >/dev/null\nprintf '%s\\n%s' '{reply}' '{status}'\n"),
            )
            .unwrap();
            let error = upload_with(curl.to_str().unwrap(), Some(&token), "photo.png", b"image")
                .await
                .unwrap_err();
            assert!(!error.contains("mock-paste-secret"));
        }
        for value in ["bad\nheader", "bad\"quote", "bad\\escape", ""] {
            std::fs::write(&token, value).unwrap();
            assert!(
                upload_with(curl.to_str().unwrap(), Some(&token), "photo.png", b"image")
                    .await
                    .unwrap_err()
                    .contains("invalid token")
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
