//! Inbox items Alex has settled, kept on the daemon so they survive an app
//! restart: the desktop's main window is incognito, so browser storage would not.
//! The same store keeps Alex's pinned panes, in a file of their own.
//! Pins share MAX_KEYS (1000, oldest evicted) with settled items.

use std::path::{Path, PathBuf};

pub const FILE: &str = "settled.json";
pub const PINS_FILE: &str = "pins.json";
pub const MAX_KEYS: usize = 1000;
pub const MAX_KEY_CHARS: usize = 256;

#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    keys: Vec<String>,
}

impl Store {
    /// A missing file is an empty store; an unreadable or corrupt one is too,
    /// with a warning, and the next write replaces it.
    pub fn load(state_dir: &Path, file: &str) -> Store {
        let path = state_dir.join(file);
        let keys = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|why| {
                eprintln!("ayeaye: {file}: starting empty, cannot parse {path:?}: {why}");
                Vec::new()
            }),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(why) => {
                eprintln!("ayeaye: {file}: starting empty, cannot read {path:?}: {why}");
                Vec::new()
            }
        };
        Store { path, keys }
    }

    /// Oldest first.
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    /// Settle or unsettle one key. The held list changes only once the file
    /// has, so a failed write leaves memory and disk agreeing.
    pub fn set(&mut self, key: &str, settled: bool) -> std::io::Result<()> {
        let mut keys = self.keys.clone();
        keys.retain(|held| held != key);
        if settled {
            keys.push(key.to_string());
            let excess = keys.len().saturating_sub(MAX_KEYS);
            keys.drain(..excess);
        }
        let bytes = serde_json::to_vec(&keys).map_err(std::io::Error::other)?;
        crate::config::write_atomically(&self.path, &bytes)?;
        self.keys = keys;
        Ok(())
    }
}

/// `{"key": "<k>", "<field>": true|false}`, or why it is not one.
pub fn parse(bytes: &[u8], field: &str) -> Result<(String, bool), String> {
    let body: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "bad json".to_string())?;
    let key = match body.get("key").and_then(serde_json::Value::as_str) {
        Some(key) if !key.is_empty() => key,
        _ => return Err("key must be a non-empty string".into()),
    };
    if key.chars().count() > MAX_KEY_CHARS {
        return Err(format!("key must be at most {MAX_KEY_CHARS} characters"));
    }
    let Some(on) = body.get(field).and_then(serde_json::Value::as_bool) else {
        return Err(format!("{field} must be true or false"));
    };
    Ok((key.to_string(), on))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ayeaye-settled-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn settled_keys_survive_a_reload_and_unsettle_removes_them() {
        let dir = fresh("reload");
        let mut store = Store::load(&dir, FILE);
        store.set("inbox:1:p1", true).unwrap();
        store.set("inbox:2:done", true).unwrap();
        store.set("inbox:1:p1", false).unwrap();
        assert_eq!(Store::load(&dir, FILE).keys(), ["inbox:2:done"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn settled_past_the_cap_drops_the_oldest() {
        let dir = fresh("cap");
        let mut store = Store::load(&dir, FILE);
        for n in 0..=MAX_KEYS {
            store.set(&format!("k{n}"), true).unwrap();
        }
        let reloaded = Store::load(&dir, FILE);
        assert_eq!(reloaded.keys().len(), MAX_KEYS);
        assert_eq!(reloaded.keys()[0], "k1");
        assert_eq!(reloaded.keys()[MAX_KEYS - 1], format!("k{MAX_KEYS}"));
    }

    #[test]
    fn settled_file_that_is_corrupt_loads_empty_and_is_overwritten() {
        let dir = fresh("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), b"{not json").unwrap();
        let mut store = Store::load(&dir, FILE);
        assert!(store.keys().is_empty());
        store.set("a", true).unwrap();
        assert_eq!(Store::load(&dir, FILE).keys(), ["a"]);
    }

    #[test]
    fn settled_bodies_are_refused_naming_the_problem() {
        assert_eq!(
            parse(br#"{"key":"a","settled":true}"#, "settled"),
            Ok(("a".into(), true))
        );
        assert_eq!(parse(b"nope", "settled"), Err("bad json".into()));
        assert_eq!(
            parse(br#"{"settled":true}"#, "settled"),
            Err("key must be a non-empty string".into())
        );
        assert_eq!(
            parse(br#"{"key":"","settled":true}"#, "settled"),
            Err("key must be a non-empty string".into())
        );
        assert_eq!(
            parse(br#"{"key":1,"settled":true}"#, "settled"),
            Err("key must be a non-empty string".into())
        );
        let long = format!(
            r#"{{"key":"{}","settled":true}}"#,
            "x".repeat(MAX_KEY_CHARS + 1)
        );
        assert_eq!(
            parse(long.as_bytes(), "settled"),
            Err("key must be at most 256 characters".into())
        );
        assert_eq!(
            parse(br#"{"key":"a","settled":"yes"}"#, "settled"),
            Err("settled must be true or false".into())
        );
        assert_eq!(
            parse(br#"{"key":"a"}"#, "settled"),
            Err("settled must be true or false".into())
        );
        assert_eq!(
            parse(br#"{"key":"a","settled":true}"#, "pinned"),
            Err("pinned must be true or false".into())
        );
    }
}
