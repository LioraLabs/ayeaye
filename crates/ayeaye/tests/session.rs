//! The session endpoint: what it owns, and that a TuiOS id on another machine
//! is never resolved here.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use ayeaye::session::Agents;
use ayeaye_core::peer::HostName;

fn host() -> HostName {
    HostName::new("desktop").expect("a host name")
}

/// A home of the suite's own.
struct Scene {
    home: PathBuf,
}

impl Scene {
    fn new(what: &str) -> Scene {
        let home = std::env::temp_dir().join(format!("ayeaye-45-{}-{what}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).expect("a temporary home");
        Scene { home }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

/// Settings pointed wherever the caller says.
///
/// Resolved and then adjusted rather than written out field by field, so a
/// field somebody adds to `Settings` next week does not land here.
fn settings(agents: Agents) -> ayeaye::config::Settings {
    let mut settings = ayeaye::config::Settings::resolve(
        &[],
        |_| None,
        "test-token-not-a-real-secret".to_string(),
        Some("desktop".to_string()),
        ayeaye::cliban::Cliban::new("/nonexistent/cliban".to_string()),
        std::sync::Arc::new(ayeaye::dictate::Voice::new(
            ayeaye_core::model::settings::ModelSettings::resolve(|_| None, "")
                .expect("the defaults resolve"),
            ayeaye_core::cleanup::Policy::default(),
            "ayeaye-45-no-such-converter".to_string(),
            ayeaye::swap::Swap::at("127.0.0.1:1").expect("an address nothing listens on"),
        )),
        ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
    )
    .expect("settings a test can drive");
    settings.tuios =
        ayeaye::tuios::Tuios::spelled(&["/nonexistent/tuios"], std::time::Duration::from_secs(1));
    settings.agents = agents;
    settings
}

// AYEAYE-45 — nothing else in `/api/` belongs to this module, and saying so is
// what keeps the server's 404 reachable for a path nobody has written yet.
#[tokio::test]
async fn the_module_owns_one_path_and_no_other() {
    // No home: this is a question about paths.
    let settings = settings(Agents::under("/nonexistent/home"));
    for path in ["/api/sessions", "/api/session/", "/api/panes", "/", ""] {
        assert!(
            ayeaye::session::answer(&settings, path, None)
                .await
                .is_none(),
            "{path} is not this module's"
        );
    }
}

/// A TuiOS window id on another machine is not a local agent: the host half
/// counts, so nothing is asked of this machine's tuios.
#[tokio::test]
async fn a_tuios_id_on_another_host_is_never_resolved_here() {
    use ayeaye_core::peer::{Peer, Registry, Transport};
    use std::os::unix::fs::PermissionsExt;
    let scene = Scene::new("tuios-remote");
    let log = scene.home.join("argv.log");
    let script = scene.home.join("tuios");
    fs::write(
        &script,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display()),
    )
    .expect("a fake tuios");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("executable");
    let mut settings = settings(Agents::under(&scene.home));
    settings.tuios =
        ayeaye::tuios::Tuios::spelled(&[script.to_str().expect("a path")], Duration::from_secs(5));
    settings.peers = Registry::new(vec![
        Peer::here(host()),
        Peer::over(
            HostName::new("laptop").expect("a host name"),
            Transport::Http("http://127.0.0.1:1/".to_string()),
        ),
    ])
    .expect("two peers");
    let id = "laptop/9cf206ec-841c-4920-a020-a4c7305d5bd0";
    assert!(ayeaye::session::resolve(&settings, id).await.is_none());
    assert!(!log.exists(), "this machine's tuios was asked");
}
