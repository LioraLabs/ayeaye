//! Upload a selected file to the household paste server without exposing its key,
//! and follow the ntfy topic drops are announced on.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use ayeaye_core::drop_feed::{self, Drop, Filter};

use crate::{command, config::Settings, health::SecretConfig};

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);

/// Where drops go: a rustypaste server and the ntfy topic its links are
/// announced on. An unset URL turns its half off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drops {
    /// `PASTE_URL`, always ending in `/`.
    pub paste: Option<String>,
    /// `PASTE_TOKEN_FILE`: the paste server's auth token.
    pub paste_token: Option<PathBuf>,
    /// `DROPS_TOPIC`: the ntfy topic URL, e.g. `https://ntfy.example.com/drops`.
    pub topic: Option<String>,
    /// `NTFY_TOKEN_FILE`: the bearer token for that topic.
    pub ntfy_token: Option<PathBuf>,
}

impl Drops {
    /// From bare names (the caller adds the `AYEAYE_` prefix and the settings file).
    pub fn resolve(env: impl Fn(&str) -> Option<String>) -> Drops {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let file = |name: &str, default: &str| {
            env(name)
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(default)))
        };
        Drops {
            paste: https(env("PASTE_URL")).map(|url| format!("{}/", url.trim_end_matches('/'))),
            paste_token: file("PASTE_TOKEN_FILE", ".cache/homelab/rustypaste-token"),
            topic: https(env("DROPS_TOPIC")).map(|url| url.trim_end_matches('/').to_string()),
            ntfy_token: file("NTFY_TOKEN_FILE", ".cache/homelab/ntfy-token"),
        }
    }
}

/// Only an `https://` URL with a host and no query, fragment or userinfo:
/// tokens go to it, and a link is trusted by its prefix. Anything else is unset.
fn https(url: Option<String>) -> Option<String> {
    let url = url?.trim().to_string();
    if url.is_empty() {
        return None;
    }
    let ok = drop_feed::plain_https(&url);
    if !ok {
        eprintln!("ayeaye: ignoring {url:?}: drops URLs must be plain https://host/path");
    }
    ok.then_some(url)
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

/// A link straight to a file on the paste server `paste` (a `PASTE_URL`).
pub(crate) fn valid_link(paste: &str, link: &str) -> bool {
    link.strip_prefix(paste).is_some_and(|path| {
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

pub async fn upload(drops: &Drops, name: &str, bytes: &[u8]) -> Result<String, &'static str> {
    upload_with("curl", drops, name, bytes).await
}

pub(crate) async fn upload_with(
    curl: &str,
    drops: &Drops,
    name: &str,
    bytes: &[u8],
) -> Result<String, &'static str> {
    let server = drops
        .paste
        .as_deref()
        .ok_or("The paste server is not configured (AYEAYE_PASTE_URL)")?;
    let token_file = drops.paste_token.as_deref();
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
        server,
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
    if !matches!(status, "200" | "201") || !valid_link(server, link) || link.contains(token) {
        return Err("Paste server returned an invalid link or redirect");
    }
    Ok(link.to_string())
}

const STORE: &str = "drops.jsonl";
const DEFAULT_LIMIT: usize = 100;

/// Append one drop to the store, once: a replayed id is skipped, and a store
/// over the cap is rewritten (temp file, then rename) to its newest lines.
pub(crate) fn store_drop(dir: &Path, drop: &Drop) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(STORE);
    let mut have = std::fs::read_to_string(&path).unwrap_or_default();
    if have
        .lines()
        .filter_map(drop_feed::from_record)
        .any(|seen| seen.id == drop.id)
    {
        return Ok(());
    }
    // A torn tail has no newline; end it so this drop is not joined onto it.
    let torn = !have.is_empty() && !have.ends_with('\n');
    let line = format!("{}{}\n", if torn { "\n" } else { "" }, drop.to_json());
    // One write call per drop; a torn tail is a line `from_record` skips.
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?
        .write_all(line.as_bytes())?;
    have.push_str(&line);
    if let Some(kept) = drop_feed::capped(&have) {
        let temp = dir.join(format!("{STORE}.tmp"));
        std::fs::write(&temp, kept)?;
        std::fs::rename(&temp, &path)?;
    }
    Ok(())
}

fn last_id(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(STORE))
        .ok()?
        .lines()
        .rev()
        .find_map(drop_feed::from_record)
        .map(|drop| drop.id)
}

/// The drops answer for a query string, from the store in `dir`.
pub(crate) fn feed(dir: Option<&Path>, query: Option<&str>) -> String {
    let mut filter = Filter::All;
    let mut limit = DEFAULT_LIMIT;
    for (key, value) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match (&*key, &*value) {
            ("agent", "none") => filter = Filter::NoAgent,
            ("agent", id) if !id.is_empty() => filter = Filter::Agent(id.to_string()),
            ("session", id) if !id.is_empty() => filter = Filter::Session(id.to_string()),
            ("limit", n) => limit = n.parse().unwrap_or(DEFAULT_LIMIT).min(drop_feed::CAP),
            _ => {}
        }
    }
    let lines = dir
        .and_then(|dir| std::fs::read_to_string(dir.join(STORE)).ok())
        .unwrap_or_default();
    drop_feed::newest_first(&lines, &filter, limit)
}

/// `GET /api/drops`, newest first, optionally `agent=<id>|none` and `limit=`,
/// with the paste server's URL so a page can tell a drop link from any other.
pub async fn answer(
    settings: &Settings,
    path: &str,
    query: Option<&str>,
) -> Option<(StatusCode, String)> {
    (path == "/api/drops").then_some(())?;
    let feed = feed(settings.drops_dir.as_deref(), query);
    let paste = settings
        .drops
        .paste
        .as_deref()
        .map_or("null".to_string(), ayeaye_core::json::string);
    // `feed` is always `{"drops":[...]}`: open it to put `paste` first.
    Some((
        StatusCode::OK,
        format!(r#"{{"paste":{paste},{}"#, &feed[1..]),
    ))
}

/// How many thumbnails are kept; the oldest go first.
const THUMBS_KEPT: usize = 300;
/// How many ffmpeg runs may make thumbnails at once, so a Drops page of a
/// hundred tiles does not start a hundred.
static THUMBING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// A small WebP of the image (or a clip's first frame) at a paste link, made
/// once with ffmpeg and kept in `<dir>/thumbs`. `None` for a link that is not
/// on the paste server, or that ffmpeg cannot read.
pub async fn thumb(dir: &Path, paste: Option<&str>, link: &str) -> Option<Vec<u8>> {
    let paste = paste?;
    if !valid_link(paste, link) {
        return None;
    }
    let thumbs = dir.join("thumbs");
    // `valid_link` allows only [A-Za-z0-9-_.~/] and no `.`/`..` parts: with `/` swapped, one safe name.
    let file = thumbs.join(format!("{}.webp", link[paste.len()..].replace('/', "_")));
    if let Ok(bytes) = tokio::fs::read(&file).await {
        return Some(bytes);
    }
    let _turn = THUMBING.acquire().await.ok()?;
    // Made while this one waited for its turn.
    if let Ok(bytes) = tokio::fs::read(&file).await {
        return Some(bytes);
    }
    tokio::fs::create_dir_all(&thumbs).await.ok()?;
    let temp = thumbs.join(format!(
        "{}-{}.tmp.webp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let ran = command::run(
        &[
            "ffmpeg",
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-protocol_whitelist",
            "https,tls,tcp",
            "-i",
            link,
            "-vf",
            "scale='min(360,iw)':-2",
            "-frames:v",
            "1",
            "-c:v",
            "libwebp",
            "-quality",
            "70",
            temp.to_str()?,
        ],
        Duration::from_secs(20),
    )
    .await;
    if !ran.is_ok_and(|ran| ran.ok) {
        let _ = tokio::fs::remove_file(&temp).await;
        return None;
    }
    tokio::fs::rename(&temp, &file).await.ok()?;
    prune(&thumbs);
    tokio::fs::read(&file).await.ok()
}

/// Keep the newest [`THUMBS_KEPT`] thumbnails.
fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut kept: Vec<_> = entries
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if kept.len() <= THUMBS_KEPT {
        return;
    }
    kept.sort();
    for (_, path) in &kept[..kept.len() - THUMBS_KEPT] {
        let _ = std::fs::remove_file(path);
    }
}

/// Read the ntfy token the way `announce` does: one line of plain token characters.
fn read_token(file: &Path) -> Option<String> {
    let token = std::fs::read_to_string(file).ok()?;
    let token = token.trim_end_matches(['\r', '\n']);
    (!token.is_empty()
        && token.len() <= 4096
        && token
            .bytes()
            .all(|c| (0x21..=0x7e).contains(&c) && c != b'"' && c != b'\\'))
    .then(|| token.to_string())
}

/// Follow the drops topic for as long as the process lives, filing each drop.
/// Reconnects with backoff; with no token file it says so once and keeps retrying.
/// No `DROPS_TOPIC`, no following.
pub fn follow(settings: std::sync::Arc<Settings>) {
    let Some(dir) = settings.drops_dir.clone() else {
        return;
    };
    let (Some(topic), Some(token_file)) = (
        settings.drops.topic.clone(),
        settings.drops.ntfy_token.clone(),
    ) else {
        return;
    };
    tokio::spawn(async move {
        let mut wait = 5;
        let mut said = false;
        loop {
            if let Some(token) = read_token(&token_file) {
                said = false;
                if stream_once(&settings, &topic, &dir, &token).await {
                    wait = 5;
                }
            } else if !std::mem::replace(&mut said, true) {
                eprintln!(
                    "ayeaye: no usable ntfy token at {}; retrying",
                    token_file.display()
                );
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            wait = (wait * 2).min(60);
        }
    });
}

/// One connection. True when it delivered at least one line.
async fn stream_once(settings: &Settings, topic: &str, dir: &Path, token: &str) -> bool {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let path = std::env::temp_dir().join(format!(
        "ayeaye-follow-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    // Removed when this returns, however it returns.
    let Ok(key) = SecretConfig::header_at(path, &format!("Authorization: Bearer {token}")) else {
        return false;
    };
    let url = format!(
        "{topic}/json?since={}",
        last_id(dir).unwrap_or_else(|| "12h".to_string())
    );
    let Ok(mut child) = tokio::process::Command::new("curl")
        // ntfy keepalives every ~45 s; two minutes of silence is a dead link.
        .args(["-q", "-sS", "-N", "--fail", "--proto", "=https"])
        .args(["--speed-limit", "1", "--speed-time", "120", "-K"])
        .arg(key.path())
        .args(["--", &url])
        .stdout(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return false;
    };
    let Some(out) = child.stdout.take() else {
        return false;
    };
    let mut lines = BufReader::new(out).lines();
    let mut any = false;
    while let Ok(Some(line)) = lines.next_line().await {
        any = true;
        if let Some(mut drop) = drop_feed::from_ntfy(&line) {
            matched(settings, &mut drop).await;
            if let Err(why) = store_drop(dir, &drop) {
                eprintln!("ayeaye: cannot store a drop: {why}");
            }
        }
    }
    any
}

/// A drop from this machine with a Claude session but no TuiOS window gets
/// the window whose agent runs that session, when this machine's TuiOS knows one.
async fn matched(settings: &Settings, drop: &mut Drop) {
    let Some(session) = drop.claude.clone().filter(|_| drop.tuios.is_none()) else {
        return;
    };
    // `drop` names its host by `uname -n`; another machine's windows are not ours to ask about.
    static HERE: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();
    let here = HERE
        .get_or_init(|| async {
            let ran = command::run(&["uname", "-n"], Duration::from_secs(5)).await;
            ran.ok()
                .filter(|ran| ran.ok)
                .map(|ran| ran.stdout.trim().to_string())
        })
        .await;
    if here.is_none() || *here != drop.host {
        return;
    }
    if let Ok(agents) = settings.tuios.agents().await {
        drop.tuios = drop_feed::window_among(&agents, &session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_appends_once_caps_and_answers() {
        let dir = std::env::temp_dir().join(format!("ayeaye-feed-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(feed(Some(&dir), None), r#"{"drops":[]}"#);
        let line = |id: &str, tags: &str| {
            drop_feed::from_ntfy(&format!(
                r#"{{"id":"{id}","time":1,"event":"message","message":"m","tags":[{tags}]}}"#
            ))
            .unwrap()
        };
        let mine = line("first", r#""host:h","tuios:w1","claude:s1""#);
        store_drop(&dir, &mine).unwrap();
        store_drop(&dir, &mine).unwrap();
        store_drop(&dir, &line("anon", "")).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(STORE))
                .unwrap()
                .lines()
                .count(),
            2
        );
        assert_eq!(last_id(&dir).as_deref(), Some("anon"));
        assert_eq!(
            feed(Some(&dir), Some("agent=none"))
                .matches(r#""id""#)
                .count(),
            1
        );
        for query in ["agent=h%2Fw1&limit=5", "session=s1"] {
            let one = feed(Some(&dir), Some(query));
            assert!(
                one.contains(r#""id":"first""#) && !one.contains("anon"),
                "{one}"
            );
        }
        for i in 0..drop_feed::CAP + 5 {
            store_drop(&dir, &line(&format!("n{i}"), "")).unwrap();
        }
        let stored = std::fs::read_to_string(dir.join(STORE)).unwrap();
        assert_eq!(stored.lines().count(), drop_feed::CAP);
        assert!(!dir.join(format!("{STORE}.tmp")).exists());
        assert_eq!(
            feed(Some(&dir), Some("limit=9999"))
                .matches(r#""id""#)
                .count(),
            drop_feed::CAP
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_torn_tail_does_not_swallow_the_next_drop() {
        let dir = std::env::temp_dir().join(format!("ayeaye-torn-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(STORE), r#"{"id":"torn","ti"#).unwrap();
        let next = drop_feed::from_ntfy(
            r#"{"id":"next","time":1,"event":"message","message":"m","tags":[]}"#,
        )
        .unwrap();
        store_drop(&dir, &next).unwrap();
        assert!(feed(Some(&dir), None).contains(r#""id":"next""#));
        std::fs::remove_dir_all(dir).unwrap();
    }

    const PASTE: &str = "https://paste.example.com/";

    #[test]
    fn drops_urls_are_settings_and_only_plain_https() {
        fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
            let pairs: Vec<(String, String)> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            move |name| {
                pairs
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone())
            }
        }
        let set = Drops::resolve(env(&[
            ("PASTE_URL", "https://paste.example.com"),
            ("DROPS_TOPIC", "https://ntfy.example.com/drops/"),
            ("NTFY_TOKEN_FILE", "/run/ntfy"),
        ]));
        assert_eq!(set.paste.as_deref(), Some(PASTE));
        assert_eq!(set.topic.as_deref(), Some("https://ntfy.example.com/drops"));
        assert_eq!(set.ntfy_token, Some(PathBuf::from("/run/ntfy")));
        assert_eq!(Drops::resolve(env(&[])).paste, None, "unset is off");
        for bad in [
            "http://paste.example.com",
            "https://",
            "https://u@paste.example.com",
            "https://paste.example.com/?x",
            "paste.example.com",
        ] {
            let got = Drops::resolve(env(&[("PASTE_URL", bad), ("DROPS_TOPIC", bad)]));
            assert_eq!((got.paste, got.topic), (None, None), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_thumbnail_is_only_for_the_paste_server_and_is_made_once() {
        let dir = std::env::temp_dir().join(format!("ayeaye-thumb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for link in [
            "https://elsewhere.test/a.png",
            "https://paste.example.com/../etc.png",
            "file:///etc/passwd",
            "",
        ] {
            assert_eq!(thumb(&dir, Some(PASTE), link).await, None, "{link}");
        }
        // Already made: served from the cache, with no ffmpeg run and no network.
        std::fs::create_dir_all(dir.join("thumbs")).unwrap();
        std::fs::write(dir.join("thumbs/abc.png.webp"), b"webp").unwrap();
        assert_eq!(
            thumb(&dir, Some(PASTE), "https://paste.example.com/abc.png")
                .await
                .as_deref(),
            Some(&b"webp"[..])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn upload_uses_stdin_private_config_and_validates_server_response() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ayeaye-drop-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let token = dir.join("token");
        std::fs::write(&token, "mock-paste-secret\n").unwrap();
        let drops = Drops {
            paste: Some(PASTE.into()),
            paste_token: Some(token.clone()),
            ..Drops::default()
        };
        let curl = dir.join("curl");
        std::fs::write(
            &curl,
            r#"#!/usr/bin/python3
import sys, os, stat
args=sys.argv[1:]
assert args[0]=='-q'
assert '-L' not in args and '--location' not in args
assert 'mock-paste-secret' not in ' '.join(args)
assert args[-1]=='https://paste.example.com/'
assert args[args.index('-F')+1]=='file=@-;filename=photo.png'
assert args[args.index('--max-filesize')+1]=='2048'
config=args[args.index('-K')+1]
assert stat.S_IMODE(os.stat(config).st_mode)==0o600
assert open(config).read()=='header = "Authorization: mock-paste-secret"\n'
assert sys.stdin.buffer.read()==b'photo\x00bytes'
open(os.path.join(os.path.dirname(__file__),'config-path'),'w').write(config)
print('https://paste.example.com/abc.png\n200')
"#,
        )
        .unwrap();
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            upload_with(curl.to_str().unwrap(), &drops, "photo.png", b"photo\0bytes")
                .await
                .unwrap(),
            "https://paste.example.com/abc.png"
        );
        let config = std::fs::read_to_string(dir.join("config-path")).unwrap();
        assert!(!Path::new(&config).exists(), "secret is cleaned up");
        for (reply, status) in [
            ("https://evil.example/photo.png", "200"),
            ("https://paste.example.com/mock-paste-secret", "200"),
            ("https://paste.example.com@evil/photo", "200"),
            ("https://paste.example.com/photo.png", "302"),
            (
                "https://paste.example.com/photo?token=mock-paste-secret",
                "200",
            ),
        ] {
            std::fs::write(
                &curl,
                format!("#!/bin/sh\ncat >/dev/null\nprintf '%s\\n%s' '{reply}' '{status}'\n"),
            )
            .unwrap();
            let error = upload_with(curl.to_str().unwrap(), &drops, "photo.png", b"image")
                .await
                .unwrap_err();
            assert!(!error.contains("mock-paste-secret"));
        }
        for value in ["bad\nheader", "bad\"quote", "bad\\escape", ""] {
            std::fs::write(&token, value).unwrap();
            assert!(
                upload_with(curl.to_str().unwrap(), &drops, "photo.png", b"image")
                    .await
                    .unwrap_err()
                    .contains("invalid token")
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
