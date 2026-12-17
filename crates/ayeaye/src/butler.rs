//! Butler's settings: where its router, phraser and homelab checkout live.

use std::path::{Path, PathBuf};

use ayeaye_core::model::settings::{DEFAULT_BACKEND, LLAMA_SWAP};

pub const DEFAULT_PHRASER: &str = "qwen3.6-35b-a3b-iq4xs";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub backend: String,
    /// The Kev router's base address; defaults to the Butler backend's `upstream/kev-4b`.
    pub router: String,
    /// When set, both stages use the phraser model on the Butler backend.
    pub shared_model: bool,
    /// The model that phrases a route-path answer.
    pub phraser: String,
    /// The cook-managed homelab checkout; empty means no homelab checkout.
    pub homelab: String,
    /// Where blog ideas are appended; `None` means they are not set up.
    pub ideas: Option<String>,
    /// The ntfy topic URL notifications are pushed to.
    pub ntfy: Option<String>,
    /// The file holding the paste service's token.
    pub paste_token: Option<PathBuf>,
}

impl Settings {
    /// Bare names, resolved by the caller's lookup: the environment first, then
    /// the settings file. `home` is separate because it is not an ayeaye
    /// setting and so carries no prefix.
    pub fn resolve(get: impl Fn(&str) -> Option<String>, home: &str) -> Settings {
        let value = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        let backend = value("BUTLER_BACKEND")
            .or_else(|| value(LLAMA_SWAP))
            .unwrap_or_else(|| DEFAULT_BACKEND.to_string());
        let model = value("BUTLER_MODEL");
        Settings {
            router: value("BUTLER_ROUTER")
                .unwrap_or_else(|| format!("{}/upstream/kev-4b", backend.trim_end_matches('/'))),
            backend,
            shared_model: model.is_some(),
            phraser: model
                .or_else(|| value("BUTLER_PHRASER"))
                .unwrap_or_else(|| DEFAULT_PHRASER.to_string()),
            homelab: value("BUTLER_HOMELAB")
                .or_else(|| (!home.is_empty()).then(|| format!("{home}/dev/nas-management")))
                .unwrap_or_default(),
            ideas: value("BUTLER_IDEAS"),
            ntfy: value("BUTLER_NTFY"),
            paste_token: crate::drops::token_file(value),
        }
    }

    /// The environment first, then the settings file.
    pub fn from_env() -> Settings {
        let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let config_home = env("XDG_CONFIG_HOME")
            .unwrap_or_else(|| format!("{}/.config", env("HOME").unwrap_or_default()));
        let config_file = Path::new(&config_home).join("ayeaye/env");
        let lookup = crate::config::env_then_file(&config_file);
        Settings::resolve(&lookup, &env("HOME").unwrap_or_default())
    }
}

/// The services cook manages in the homelab checkout at `root`, sorted; none
/// when it is absent.
pub fn services(root: &Path) -> Vec<String> {
    let mut services: Vec<String> = std::fs::read_dir(root.join("services"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("ctl.sh").is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    services.sort();
    services
}

#[cfg(test)]
mod tests {
    use super::Settings;
    use ayeaye_core::model::settings::DEFAULT_BACKEND;

    #[test]
    fn configuration_is_small_and_environment_driven() {
        let defaults = Settings::resolve(|_| None, "");
        assert_eq!(defaults.backend, DEFAULT_BACKEND);
        // The llama-swap entry the Butler group serves; renaming it there renames it here.
        assert_eq!(defaults.phraser, "qwen3.6-35b-a3b-iq4xs");
        assert_eq!(
            defaults.router,
            format!("{DEFAULT_BACKEND}/upstream/kev-4b")
        );
        assert_eq!(defaults.homelab, "");

        let configured = Settings::resolve(
            |name| match name {
                "BUTLER_BACKEND" => Some("https://llama.example".to_string()),
                "BUTLER_ROUTER" => Some("http://kev.example".to_string()),
                "BUTLER_HOMELAB" => Some("/srv/lab".to_string()),
                _ => None,
            },
            "/home/alex",
        );
        assert_eq!(configured.backend, "https://llama.example");
        assert_eq!(configured.router, "http://kev.example");
        assert_eq!(configured.homelab, "/srv/lab");

        let home_derived = Settings::resolve(|_| None, "/home/alex");
        assert_eq!(home_derived.homelab, "/home/alex/dev/nas-management");
    }

    // The regression: the butler dialled the 127.0.0.1:8080 default and
    // reported "Connection error" because it read only the process
    // environment, so an `AYEAYE_LLAMA_SWAP=` line in the settings file --
    // which every other path honours -- was invisible to it.
    #[test]
    fn the_settings_file_supplies_the_backend() {
        let file = "AYEAYE_LLAMA_SWAP=http://100.107.204.86:8913\n";
        let settings = Settings::resolve(
            |name| crate::config::layered(name, |_| None, file),
            "/home/alex",
        );
        assert_eq!(settings.backend, "http://100.107.204.86:8913");
    }
}
