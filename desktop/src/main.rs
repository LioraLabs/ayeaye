//! The ayeaye desktop shell: a window on a daemon's own `/desktop` page.
//!
//! The UI is the daemon's; this binary only remembers which daemon (URL in
//! `daemons.json`, token in the OS keychain), logs the window in through the
//! phone's `/login` path, and grants the remote page the `DAEMON_COMMANDS`
//! (disconnect, open a terminal on a pane), which answer only while that
//! daemon is the active one.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::http::HeaderMap;
use tauri::ipc::{CapabilityBuilder, CommandArg, CommandItem, InvokeError};
use tauri::{AppHandle, Manager, Runtime, Url, Webview};

mod editor;
mod notify;
mod terminal;

const SERVICE: &str = "ayeaye-desktop";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The setup page's own URL, captured before the window first leaves it.
struct SetupUrl(Mutex<Option<Url>>);

/// The daemon this window is connected to: set by each Connect, cleared by
/// `disconnect`. Kept in memory, because grants outlive a daemon switch.
struct Active(Mutex<Option<String>>);

/// The active daemon, when the page calling a native command is on it.
///
/// Commands reach it through `Caller`. Tauri cannot revoke a grant, so every
/// daemon connected since the app started still passes the ACL; this check
/// is what refuses them. It reads the window's top-level address and, when
/// present, the Origin header (browser-set on the fetch IPC path, so it also
/// catches a frame).
fn caller_daemon<R: Runtime>(webview: &Webview<R>, headers: &HeaderMap) -> Result<String, String> {
    let refused = || "Refused: this page is not on the connected daemon.".to_string();
    let active = webview
        .state::<Active>()
        .0
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(refused)?;
    let page = webview
        .url()
        .map_err(|why| format!("Cannot read the page address: {why}."))?;
    let origin_ok = match headers.get("Origin") {
        Some(origin) => origin.to_str().is_ok_and(|origin| origin == active),
        None => true,
    };
    match page.origin().ascii_serialization() == active && origin_ok {
        true => Ok(active),
        false => Err(refused()),
    }
}

/// The active daemon's URL, for a command called from that daemon's page.
///
/// How to add a native command the daemon page calls: list it in
/// `DAEMON_COMMANDS` and build.rs, and take `Caller` as its first argument,
/// so the call is refused before any other argument is read.
struct Caller(String);

impl<'de, R: Runtime> CommandArg<'de, R> for Caller {
    fn from_command(command: CommandItem<'de, R>) -> Result<Self, InvokeError> {
        let message = command.message;
        caller_daemon(&message.webview(), message.headers())
            .map(Caller)
            .map_err(InvokeError::from)
    }
}

/// What the main window does with a navigation it is about to make.
#[derive(Debug, PartialEq)]
enum Route {
    /// The active daemon's page or the setup page: the window goes there.
    Stay,
    /// Some other web page: the system browser opens it, the window stays.
    External,
    /// Any other scheme (javascript:, file:, data:, …): nothing happens.
    Refuse,
}

/// Scheme, host and port: `tauri://` origins are opaque, so `Url::origin` never matches them.
fn same_site(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Keeps the one window on the active daemon and the setup page, so no link
/// can strand it (or the daemon's granted commands) on another site.
fn route(url: &Url, active: Option<&str>, setup: &Url) -> Route {
    // http(s) only: a blob: URL carries its creator's origin but is not the daemon's page.
    let web = matches!(url.scheme(), "http" | "https");
    let on_daemon = web && active == Some(url.origin().ascii_serialization().as_str());
    match on_daemon || same_site(url, setup) || url.as_str() == "about:blank" {
        true => Route::Stay,
        false if web => Route::External,
        false => Route::Refuse,
    }
}

/// Hands `url` to the system browser without waiting on it; a launcher that
/// cannot start is logged, as the window has nowhere to show it.
fn open_externally(url: &Url) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let argv = [opener.to_string(), url.to_string()];
    if let Err(why) = terminal::outside_pane(&argv).spawn() {
        eprintln!("ayeaye-desktop: could not open {url} with {opener}: {why}");
    }
}

/// The navigation guard on the main window; see `route`.
fn guard<R: Runtime>(webview: &Webview<R>, url: &Url) -> bool {
    if webview.label() != "main" {
        return true;
    }
    let active = webview.state::<Active>().0.lock().unwrap().clone();
    // The first load can precede `setup` capturing the address: Tauri's own origin.
    let app_origin = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    let setup = webview
        .state::<SetupUrl>()
        .0
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| Url::parse(app_origin).expect("a valid URL"));
    match route(url, active.as_deref(), &setup) {
        Route::Stay => true,
        Route::External => {
            open_externally(url);
            false
        }
        Route::Refuse => {
            eprintln!("ayeaye-desktop: refused to open {url} in the window");
            false
        }
    }
}

/// Normalises a typed daemon address to `scheme://host[:port]`, or names
/// what is wrong with it.
fn daemon_url(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw.trim()).map_err(|why| format!("Not a URL: {why}."))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("Use http or https, not {}.", url.scheme()));
    }
    let Some(host) = url.host_str() else {
        return Err("The URL needs a host.".into());
    };
    if host.is_empty() {
        return Err("The URL needs a host.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the user name and password out of the URL.".into());
    }
    if url.query().is_some() {
        return Err("Leave the query (?…) out of the URL.".into());
    }
    if url.fragment().is_some() {
        return Err("Leave the fragment (#…) out of the URL.".into());
    }
    if url.path() != "/" {
        return Err(format!(
            "Give the daemon's address only, without the path {}.",
            url.path()
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// The phone's login path: the daemon checks the token and sets its cookie.
fn login_url(daemon: &str, token: &str) -> String {
    Url::parse_with_params(
        &format!("{daemon}/login"),
        &[("token", token), ("next", "/desktop")],
    )
    .expect("daemon_url output is a valid base")
    .to_string()
}

/// Asks the daemon for its overview with the token, mapping each failure to
/// the line the setup page shows.
fn probe(daemon: &str, token: &str) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new().timeout(PROBE_TIMEOUT).build();
    match agent
        .get(&format!("{daemon}/api/overview"))
        .set("X-Voice-Token", token)
        .call()
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(401, _)) => Err(format!("Wrong token for {daemon}.")),
        Err(ureq::Error::Status(code, _)) => Err(format!("{daemon} answered {code}.")),
        Err(ureq::Error::Transport(why)) => Err(format!("Could not reach {daemon}: {why}.")),
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Daemons {
    active: Option<String>,
    daemons: Vec<String>,
}

impl Daemons {
    fn activate(&mut self, url: &str) {
        if !self.daemons.iter().any(|known| known == url) {
            self.daemons.push(url.to_string());
        }
        self.active = Some(url.to_string());
    }
}

/// A missing file is the default; an unreadable one is an error, so a
/// later save never silently replaces what someone wrote.
fn load_json<T: Default + serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|why| {
            format!(
                "{} is not readable ({why}); fix or delete it.",
                path.display()
            )
        }),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(why) => Err(format!("Cannot read {}: {why}.", path.display())),
    }
}

/// Written beside and renamed over, so a crash leaves the old file or the
/// new one, never half of either.
fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let fail = |why: std::io::Error| format!("Cannot save {}: {why}.", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let partial = path.with_extension("json.partial");
    let json = serde_json::to_vec_pretty(value)
        .map_err(|why| format!("Cannot save {}: {why}.", path.display()))?;
    std::fs::write(&partial, json).map_err(fail)?;
    std::fs::rename(&partial, path).map_err(fail)
}

fn entry(daemon: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, daemon).map_err(|why| format!("Keychain: {why}."))
}

fn store_token(daemon: &str, token: &str) -> Result<(), String> {
    entry(daemon)?
        .set_password(token)
        .map_err(|why| format!("Could not save the token in the keychain: {why}."))
}

fn load_token(daemon: &str) -> Result<Option<String>, String> {
    match entry(daemon)?.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(why) => Err(format!("Could not read the keychain: {why}.")),
    }
}

fn forget_token(daemon: &str) -> Result<(), String> {
    match entry(daemon)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(why) => Err(format!("Could not clear the keychain: {why}.")),
    }
}

fn daemons_file<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|dir| dir.join("daemons.json"))
        .map_err(|why| format!("No config directory: {why}."))
}

/// Every native command, for main() and the tests alike, so none can be
/// registered in one and missing from the other.
macro_rules! handlers {
    () => {
        tauri::generate_handler![
            connect,
            daemons,
            disconnect,
            edit_draft,
            machine_session,
            machine_shell,
            open_terminal,
            terminal_lazygit
        ]
    };
}

/// Every native command the daemon page may call. Each takes `Caller` first.
const DAEMON_COMMANDS: &[&str] = &[
    "disconnect",
    "edit_draft",
    "machine_session",
    "machine_shell",
    "open_terminal",
    "terminal_lazygit",
];

/// Grants the remote page every `DAEMON_COMMANDS` entry on this daemon's
/// URLs, and listening for events. allow-listen has no scope by event name:
/// the page may listen to ANY event. The shell emits only `focus-agent` to
/// it, but any future `emit`/`emit_to` the main window reaches the remote
/// daemon's page, so nothing sensitive may be emitted. Grants are additive
/// for the life of the process (tauri has no revoke), so each granted
/// command takes `Caller` first.
fn grant<R: Runtime>(app: &AppHandle<R>, daemon: &str) -> Result<(), String> {
    let capability = DAEMON_COMMANDS.iter().fold(
        CapabilityBuilder::new(format!("daemon:{daemon}"))
            .remote(format!("{daemon}/*"))
            .local(false)
            .window("main")
            .permission("core:event:allow-listen")
            .permission("core:event:allow-unlisten"),
        |capability, cmd| capability.permission(format!("allow-{}", cmd.replace('_', "-"))),
    );
    app.add_capability(capability)
        .map_err(|why| format!("Could not grant the daemon page: {why}."))
}

fn navigate<R: Runtime>(app: &AppHandle<R>, to: &str) -> Result<(), String> {
    let window = app.get_webview_window("main").ok_or("No main window.")?;
    let url = Url::parse(to).map_err(|why| format!("Bad URL {to}: {why}."))?;
    window
        .navigate(url)
        .map_err(|why| format!("Could not open {to}: {why}."))
}

/// Sends the window back to the setup page showing `error`, or says why it
/// cannot, so a caller never believes the user was shown the line.
fn show_setup<R: Runtime>(app: &AppHandle<R>, error: &str) -> Result<(), String> {
    let mut url = app
        .state::<SetupUrl>()
        .0
        .lock()
        .unwrap()
        .clone()
        .ok_or("The setup page's address was never captured.")?;
    url.query_pairs_mut().clear().append_pair("error", error);
    let window = app.get_webview_window("main").ok_or("No main window.")?;
    window
        .navigate(url)
        .map_err(|why| format!("Could not open the setup page: {why}."))
}

/// One Connect click: probe, keychain, list, grant, navigate. Nothing is
/// stored until the daemon has accepted the token.
fn open<R: Runtime>(app: &AppHandle<R>, daemon: &str, token: &str) -> Result<(), String> {
    probe(daemon, token)?;
    let path = daemons_file(app)?;
    let mut daemons = load_json::<Daemons>(&path)?;
    store_token(daemon, token)?;
    daemons.activate(daemon);
    save_json(&path, &daemons)?;
    grant(app, daemon)?;
    *app.state::<Active>().0.lock().unwrap() = Some(daemon.to_string());
    navigate(app, &login_url(daemon, token))
}

#[tauri::command]
async fn connect<R: Runtime>(app: AppHandle<R>, url: String, token: String) -> Result<(), String> {
    let daemon = daemon_url(&url)?;
    let token = token.trim().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        // An empty token reconnects a saved daemon with its keychain token.
        let token = match token.is_empty() {
            false => token,
            true => load_token(&daemon)?.ok_or("Paste the daemon's token.")?,
        };
        open(&app, &daemon, &token)
    })
    .await
    .map_err(|why| why.to_string())?
}

#[tauri::command]
async fn daemons<R: Runtime>(app: AppHandle<R>) -> Result<Daemons, String> {
    load_json::<Daemons>(&daemons_file(&app)?)
}

/// Called by the daemon page on a 401: the stored token is wrong, so it is
/// forgotten and the setup page asks for a new one.
#[tauri::command]
async fn disconnect<R: Runtime>(
    Caller(daemon): Caller,
    webview: Webview<R>,
    reason: String,
) -> Result<(), String> {
    webview.state::<Active>().0.lock().unwrap().take();
    let app = webview.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let cleared = forget_token(&daemon);
        let line = match cleared {
            Ok(()) => reason,
            Err(why) => format!("{reason} {why}"),
        };
        show_setup(&app, &line).map_err(|why| {
            eprintln!("ayeaye-desktop: disconnect could not show setup ({line}): {why}");
            format!("{line} {why}")
        })
    })
    .await
    .map_err(|why| why.to_string())?
}

fn settings_file<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|dir| dir.join("settings.json"))
        .map_err(|why| format!("No config directory: {why}."))
}

async fn terminal_on<R: Runtime>(
    app: AppHandle<R>,
    pane: String,
    session: String,
    lazygit: bool,
) -> Result<(), String> {
    let file = settings_file(&app)?;
    tauri::async_runtime::spawn_blocking(move || terminal::open(&file, &pane, &session, lazygit))
        .await
        .map_err(|why| why.to_string())?
}

/// Opens Alex's terminal attached to `pane` (`<daemon host>/<window>`) in `session`.
#[tauri::command]
async fn open_terminal<R: Runtime>(
    _: Caller,
    app: AppHandle<R>,
    pane: String,
    session: String,
) -> Result<(), String> {
    terminal_on(app, pane, session, false).await
}

/// The same, with lazygit opened in a new window in that pane's directory.
#[tauri::command]
async fn terminal_lazygit<R: Runtime>(
    _: Caller,
    app: AppHandle<R>,
    pane: String,
    session: String,
) -> Result<(), String> {
    terminal_on(app, pane, session, true).await
}

/// Ctrl-I: the draft for `agent` goes through Alex's editor, caret at
/// `line`. The edited text, or None when the draft should stay as it is.
#[tauri::command]
async fn edit_draft<R: Runtime>(
    _: Caller,
    app: AppHandle<R>,
    agent: String,
    text: String,
    line: u32,
) -> Result<Option<String>, String> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|why| format!("No cache directory: {why}."))?;
    let file = settings_file(&app)?;
    tauri::async_runtime::spawn_blocking(move || editor::open(&dir, &file, &agent, &text, line))
        .await
        .map_err(|why| why.to_string())?
}

/// Opens Alex's terminal with a login shell on daemon host `host`.
#[tauri::command]
async fn machine_shell<R: Runtime>(
    _: Caller,
    app: AppHandle<R>,
    host: String,
) -> Result<(), String> {
    let file = settings_file(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        terminal::open_machine(&file, &host, terminal::Kind::Shell)
    })
    .await
    .map_err(|why| why.to_string())?
}

/// Opens Alex's terminal attached to tuios `session` on daemon host `host`,
/// creating it when `create` is set.
#[tauri::command]
async fn machine_session<R: Runtime>(
    _: Caller,
    app: AppHandle<R>,
    host: String,
    session: String,
    create: bool,
) -> Result<(), String> {
    let file = settings_file(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let kind = terminal::Kind::Session {
            session: &session,
            create,
        };
        terminal::open_machine(&file, &host, kind)
    })
    .await
    .map_err(|why| why.to_string())?
}

/// On start, the active daemon with a stored token connects without asking.
fn resume(app: &AppHandle) -> Result<(), String> {
    let daemons = load_json::<Daemons>(&daemons_file(app)?)?;
    let Some(daemon) = daemons.active else {
        return Ok(());
    };
    match load_token(&daemon)? {
        Some(token) => open(app, &daemon, &token),
        None => Ok(()),
    }
}

fn main() {
    // The terminal edit_draft opens runs this binary to record the editor's
    // exit. Checked before the single-instance plugin, which would otherwise
    // hand the run to the open window and return at once.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--edit-status") {
        std::process::exit(editor::trampoline(&args));
    }
    // A first launch takes the same arguments; `--toggle` then just starts.
    if let Err(why) = notify::second_launch(&args[1..]) {
        eprintln!("ayeaye-desktop: {why}");
        std::process::exit(2);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(notify::on_second_launch))
        .manage(SetupUrl(Mutex::new(None)))
        .manage(Active(Mutex::new(None)))
        .plugin(
            tauri::plugin::Builder::<_, ()>::new("navigation-guard")
                .on_navigation(guard)
                .build(),
        )
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            let handle = app.handle().clone();
            if let Some(window) = app.get_webview_window("main") {
                *handle.state::<SetupUrl>().0.lock().unwrap() = window.url().ok();
            }
            notify::start(&handle);
            std::thread::spawn(move || {
                if let Err(why) = resume(&handle)
                    && let Err(cannot) = show_setup(&handle, &why)
                {
                    eprintln!("ayeaye-desktop: {why} (and could not show setup: {cannot})");
                }
            });
            Ok(())
        })
        .on_window_event(notify::on_window_event)
        .invoke_handler(handlers!())
        .run(tauri::generate_context!())
        .expect("error while running the ayeaye desktop shell");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// The login cookie carries the raw token; only an ephemeral webview
    /// keeps it off disk, and the setup page gets a CSP.
    #[test]
    fn main_window_is_incognito_and_setup_has_a_csp() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let main = conf["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|window| window["label"] == "main")
            .unwrap();
        assert_eq!(main["incognito"], true, "{main}");
        // Tauri's own file-drop handling swallows HTML5 drops, so the work view's drop never fires.
        // It is also a leak: the listen grant has no event-name scope, so the remote page would
        // receive the absolute local paths `tauri://drag-*` events carry. Never flip it to fix drops.
        assert_eq!(main["dragDropEnabled"], false, "{main}");
        let csp = conf["app"]["security"]["csp"].as_str().unwrap_or_default();
        assert!(csp.contains("default-src 'self'"), "{csp}");
    }

    #[test]
    fn show_setup_says_why_it_cannot() {
        let app = tauri::test::mock_builder()
            .manage(SetupUrl(Mutex::new(None)))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let why = show_setup(app.handle(), "x").unwrap_err();
        assert!(why.contains("setup page"), "{why}");
        *app.state::<SetupUrl>().0.lock().unwrap() = Some(Url::parse("tauri://localhost").unwrap());
        let why = show_setup(app.handle(), "x").unwrap_err();
        assert!(why.contains("No main window"), "{why}");
    }

    #[test]
    fn the_window_stays_on_the_daemon_and_setup_and_sends_the_web_out() {
        let setup = Url::parse("tauri://localhost/index.html").unwrap();
        let daemon = Some("http://cachy:8765");
        let at = |raw: &str, active| route(&Url::parse(raw).unwrap(), active, &setup);
        for raw in [
            "http://cachy:8765/desktop",
            "http://cachy:8765/login?token=x&next=%2Fdesktop",
            "http://cachy:8765/board#AYEAYE-1",
            "tauri://localhost/",
            "tauri://localhost/index.html?error=wrong+token",
            "about:blank",
        ] {
            assert_eq!(at(raw, daemon), Route::Stay, "{raw}");
        }
        for raw in [
            "https://example.com/",
            "http://other:1234/",
            "https://cachy:8765/desktop", // another scheme is another origin
            "http://cachy:9999/",
            "https://git.gilbert.haus/lioralabs/ayeaye/pulls/12",
        ] {
            assert_eq!(at(raw, daemon), Route::External, "{raw}");
        }
        for raw in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "about:srcdoc",
            "blob:http://cachy:8765/uuid",
            "ftp://cachy/",
        ] {
            assert_eq!(at(raw, daemon), Route::Refuse, "{raw}");
        }
        // Disconnected: a daemon-looking page is just another site.
        assert_eq!(at("http://cachy:8765/desktop", None), Route::External);
        let windows = Url::parse("http://tauri.localhost/").unwrap();
        assert_eq!(
            route(
                &Url::parse("http://tauri.localhost/?error=x").unwrap(),
                None,
                &windows
            ),
            Route::Stay
        );
    }

    #[test]
    fn accepts_http_and_https_roots() {
        assert_eq!(
            daemon_url("http://cachy:8765").unwrap(),
            "http://cachy:8765"
        );
        assert_eq!(
            daemon_url("https://cachy.ts.net/").unwrap(),
            "https://cachy.ts.net"
        );
        assert_eq!(
            daemon_url("  http://10.0.0.2  ").unwrap(),
            "http://10.0.0.2"
        );
    }

    #[test]
    fn refuses_everything_else_naming_the_problem() {
        for (raw, says) in [
            ("ftp://cachy", "http or https"),
            ("http://", "Not a URL"),
            ("cachy:8765", "http or https"),
            ("http://alex:pw@cachy", "user name"),
            ("http://alex@cachy", "user name"),
            ("http://cachy/?token=x", "query"),
            ("http://cachy/#x", "fragment"),
            ("http://cachy/desktop", "/desktop"),
            ("not a url", "Not a URL"),
        ] {
            let why = daemon_url(raw).unwrap_err();
            assert!(why.contains(says), "{raw}: {why}");
        }
    }

    #[test]
    fn login_url_encodes_the_token_and_lands_on_desktop() {
        assert_eq!(
            login_url("http://cachy:8765", "a b&c=d/é"),
            "http://cachy:8765/login?token=a+b%26c%3Dd%2F%C3%A9&next=%2Fdesktop"
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ayeaye-desktop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("daemons.json")
    }

    #[test]
    fn daemons_round_trip_deduplicated() {
        let path = scratch("round");
        assert_eq!(load_json::<Daemons>(&path).unwrap(), Daemons::default());
        let mut daemons = Daemons::default();
        daemons.activate("http://a");
        daemons.activate("http://b");
        daemons.activate("http://a");
        save_json(&path, &daemons).unwrap();
        let back = load_json::<Daemons>(&path).unwrap();
        assert_eq!(back.active.as_deref(), Some("http://a"));
        assert_eq!(back.daemons, ["http://a", "http://b"]);
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("token"), "{on_disk}");
    }

    #[test]
    fn corrupt_daemons_file_is_an_error_not_an_empty_list() {
        let path = scratch("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{not json").unwrap();
        let why = load_json::<Daemons>(&path).unwrap_err();
        assert!(why.contains("fix or delete"), "{why}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
    }

    /// A keyring backend whose entries share one map, as a real keychain
    /// does; keyring's own mock keeps nothing between `Entry::new` calls.
    #[derive(Default)]
    struct SharedStore(std::sync::Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>);

    struct SharedEntry(
        std::sync::Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
        String,
    );

    impl keyring::credential::CredentialApi for SharedEntry {
        fn set_secret(&self, secret: &[u8]) -> keyring::Result<()> {
            self.0
                .lock()
                .unwrap()
                .insert(self.1.clone(), secret.to_vec());
            Ok(())
        }
        fn get_secret(&self) -> keyring::Result<Vec<u8>> {
            self.0
                .lock()
                .unwrap()
                .get(&self.1)
                .cloned()
                .ok_or(keyring::Error::NoEntry)
        }
        fn delete_credential(&self) -> keyring::Result<()> {
            self.0
                .lock()
                .unwrap()
                .remove(&self.1)
                .map(drop)
                .ok_or(keyring::Error::NoEntry)
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    impl keyring::credential::CredentialBuilderApi for SharedStore {
        fn build(
            &self,
            _target: Option<&str>,
            service: &str,
            user: &str,
        ) -> keyring::Result<Box<keyring::credential::Credential>> {
            Ok(Box::new(SharedEntry(
                self.0.clone(),
                format!("{service}|{user}"),
            )))
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[test]
    fn keychain_stores_loads_and_forgets() {
        keyring::set_default_credential_builder(Box::new(SharedStore::default()));
        assert_eq!(load_token("http://cachy").unwrap(), None);
        store_token("http://cachy", "secret").unwrap();
        store_token("http://mini", "other").unwrap();
        assert_eq!(
            load_token("http://cachy").unwrap().as_deref(),
            Some("secret")
        );
        forget_token("http://cachy").unwrap();
        assert_eq!(load_token("http://cachy").unwrap(), None);
        assert_eq!(load_token("http://mini").unwrap().as_deref(), Some("other"));
        forget_token("http://cachy").unwrap();
    }

    /// A shell that has granted daemons A and B, whose main window shows
    /// `page` while `active` is connected.
    fn shell_on(page: &str, active: &str) -> tauri::WebviewWindow<tauri::test::MockRuntime> {
        let app = tauri::test::mock_builder()
            .manage(SetupUrl(Mutex::new(None)))
            .manage(Active(Mutex::new(Some(active.to_string()))))
            .invoke_handler(handlers!())
            .build(tauri::generate_context!(test = true))
            .unwrap();
        grant(app.handle(), "http://a:8765").unwrap();
        grant(app.handle(), "http://b:8765").unwrap();
        let url = tauri::WebviewUrl::External(page.parse().unwrap());
        let window = tauri::WebviewWindowBuilder::new(&app, "main", url)
            .build()
            .unwrap();
        std::mem::forget(app); // the window needs its app alive for the test
        window
    }

    /// No arguments: `Caller` comes first, so a refusal must win before any
    /// missing argument is noticed.
    fn invoke(
        window: &tauri::WebviewWindow<tauri::test::MockRuntime>,
        cmd: &str,
        origin: Option<&str>,
    ) -> Result<tauri::ipc::InvokeResponseBody, serde_json::Value> {
        invoke_with(window, cmd, origin, serde_json::json!({}))
    }

    fn invoke_with(
        window: &tauri::WebviewWindow<tauri::test::MockRuntime>,
        cmd: &str,
        origin: Option<&str>,
        body: serde_json::Value,
    ) -> Result<tauri::ipc::InvokeResponseBody, serde_json::Value> {
        let mut headers = HeaderMap::new();
        if let Some(origin) = origin {
            headers.insert("Origin", origin.parse().unwrap());
        }
        tauri::test::get_ipc_response(
            window,
            tauri::webview::InvokeRequest {
                cmd: cmd.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: window.url().unwrap(),
                body: body.into(),
                headers,
                invoke_key: tauri::test::INVOKE_KEY.into(),
            },
        )
    }

    /// build.rs declares the setup page's commands and `DAEMON_COMMANDS`,
    /// nothing else, so a command dropped from the table fails here rather
    /// than silently losing its refusal check below.
    #[test]
    fn daemon_commands_are_build_rs_commands_minus_the_setup_pages() {
        let build = include_str!("../build.rs");
        let list = build.split(".commands(&[").nth(1).unwrap();
        let declared: Vec<&str> = list[..list.find(']').unwrap()]
            .split(',')
            .map(|item| item.trim().trim_matches('"'))
            .filter(|item| !item.is_empty())
            .collect();
        let setup: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let setup: Vec<String> = setup["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|permission| permission.as_str()?.strip_prefix("allow-"))
            .map(|cmd| cmd.replace('-', "_"))
            .collect();
        assert!(!setup.is_empty());
        let daemon: Vec<&str> = declared
            .into_iter()
            .filter(|cmd| !setup.iter().any(|known| known == cmd))
            .collect();
        assert_eq!(daemon, DAEMON_COMMANDS);
    }

    #[test]
    fn a_page_off_the_active_daemon_is_refused_every_daemon_command() {
        for cmd in DAEMON_COMMANDS {
            let window = shell_on("http://a:8765/desktop", "http://b:8765");
            let why = invoke(&window, cmd, Some("http://a:8765")).unwrap_err();
            assert!(
                why.to_string().contains("not on the connected daemon"),
                "{cmd}: {why}"
            );
            // The top-level page is the active daemon's, but a frame from A called.
            window
                .navigate("http://b:8765/desktop".parse().unwrap())
                .unwrap();
            let why = invoke(&window, cmd, Some("http://a:8765")).unwrap_err();
            assert!(
                why.to_string().contains("not on the connected daemon"),
                "{cmd}: {why}"
            );
            let active = window.state::<Active>().0.lock().unwrap().clone();
            assert_eq!(active.as_deref(), Some("http://b:8765"), "{cmd}");
        }
    }

    /// Caller lets the active daemon's page through to the command body,
    /// whose validation refuses the pane before any process runs.
    #[test]
    fn the_active_daemons_page_reaches_the_command() {
        let window = shell_on("http://b:8765/desktop", "http://b:8765");
        let why = invoke_with(
            &window,
            "open_terminal",
            Some("http://b:8765"),
            serde_json::json!({"pane": "b/nope", "session": "s"}),
        )
        .unwrap_err();
        assert!(why.to_string().contains("Not a pane id"), "{why}");
    }

    /// The same for edit_draft: a bad agent is refused before any editor runs.
    #[test]
    fn the_active_daemons_page_reaches_edit_drafts_checks() {
        let window = shell_on("http://b:8765/desktop", "http://b:8765");
        let why = invoke_with(
            &window,
            "edit_draft",
            Some("http://b:8765"),
            serde_json::json!({"agent": "/", "text": "hi", "line": 1}),
        )
        .unwrap_err();
        assert!(why.to_string().contains("Not an agent name"), "{why}");
    }

    /// The machines view's invoke arguments reach validation by these names.
    #[test]
    fn the_machine_commands_take_host_session_and_create() {
        let window = shell_on("http://b:8765/desktop", "http://b:8765");
        for (cmd, args, refusal) in [
            (
                "machine_shell",
                serde_json::json!({"host": "-x"}),
                "Not a host name",
            ),
            (
                "machine_session",
                serde_json::json!({"host": "b", "session": "a:b", "create": true}),
                "Not a session name",
            ),
        ] {
            let why = invoke_with(&window, cmd, Some("http://b:8765"), args).unwrap_err();
            assert!(why.to_string().contains(refusal), "{cmd}: {why}");
        }
    }

    #[test]
    fn the_active_daemons_page_passes_the_guard() {
        let window = shell_on("http://b:8765/desktop?x#y", "http://b:8765");
        let webview = window.as_ref().clone();
        let mut headers = HeaderMap::new();
        assert_eq!(caller_daemon(&webview, &headers).unwrap(), "http://b:8765");
        headers.insert("Origin", "http://b:8765".parse().unwrap());
        assert_eq!(caller_daemon(&webview, &headers).unwrap(), "http://b:8765");
        *window.state::<Active>().0.lock().unwrap() = None;
        assert!(caller_daemon(&webview, &headers).is_err());
    }

    /// The daemon page may listen for the shell's events (`focus-agent`);
    /// a page on a daemon never granted may not.
    #[test]
    fn the_daemon_page_may_listen_for_events() {
        let listen =
            serde_json::json!({"event": "focus-agent", "target": {"kind": "Any"}, "handler": 0});
        let window = shell_on("http://b:8765/desktop", "http://b:8765");
        invoke_with(
            &window,
            "plugin:event|listen",
            Some("http://b:8765"),
            listen.clone(),
        )
        .unwrap();
        let window = shell_on("http://c:8765/desktop", "http://b:8765");
        let why = invoke_with(
            &window,
            "plugin:event|listen",
            Some("http://c:8765"),
            listen,
        )
        .unwrap_err();
        assert!(why.to_string().contains("not allowed"), "{why}");
    }

    /// A one-shot HTTP server answering `status`, returning the request it saw.
    fn answer(status: &str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let status = status.to_string();
        let seen = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        (url, seen)
    }

    #[test]
    fn probe_maps_status_to_the_setup_line() {
        let (url, seen) = answer("200 OK");
        probe(&url, "tok").unwrap();
        let request = seen.join().unwrap().to_ascii_lowercase();
        assert!(request.starts_with("get /api/overview "), "{request}");
        assert!(request.contains("x-voice-token: tok"), "{request}");

        let (url, _) = answer("401 Unauthorized");
        assert_eq!(
            probe(&url, "bad").unwrap_err(),
            format!("Wrong token for {url}.")
        );

        let (url, _) = answer("500 Internal Server Error");
        assert!(probe(&url, "tok").unwrap_err().contains("answered 500"));

        let closed = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        assert!(
            probe(&closed, "tok")
                .unwrap_err()
                .starts_with("Could not reach")
        );
    }
}
