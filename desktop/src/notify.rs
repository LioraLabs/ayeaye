//! What needs Alex, read from the active daemon by Rust rather than the page,
//! because the page's polling stops while the window is hidden.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime, Window, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::{Active, PROBE_TIMEOUT, load_json, load_token, settings_file};

const EVERY: Duration = Duration::from_secs(5);
const TRAY: &str = "main";

/// The phone's and the inbox view's session for Butler, whose waits are not Alex's.
const BUTLER_SESSION: &str = "ayeaye-butler";

/// One agent waiting on Alex, keyed as share/desktop/inbox.js keys its items.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: String,
    pub pane: String,
    pub title: String,
    pub body: String,
}

fn text<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field)?.as_str().filter(|s| !s.is_empty())
}

/// The overview's needs-me items: state waiting, done or blocked, outside
/// Butler's session. A pane without a string id cannot be keyed and is skipped.
pub fn needs_me(overview: &Value) -> Vec<Item> {
    let Some(panes) = overview.get("panes").and_then(Value::as_array) else {
        return Vec::new();
    };
    panes
        .iter()
        .filter_map(|pane| {
            let id = text(pane, "id")?;
            let state = text(pane, "state")?;
            if !matches!(state, "waiting" | "done" | "blocked")
                || pane.get("session").and_then(Value::as_str) == Some(BUTLER_SESSION)
            {
                return None;
            }
            let prompt = pane.get("prompt").filter(|p| p.is_object());
            // As JS's string concatenation renders it: a string as is, a number as digits.
            let mark = match prompt.and_then(|p| p.get("id")) {
                Some(Value::String(id)) => id.clone(),
                Some(id) if !id.is_null() => id.to_string(),
                _ => state.to_string(),
            };
            let title = ["name", "cmd"]
                .iter()
                .find_map(|field| text(pane, field))
                .unwrap_or(id);
            let body = prompt
                .and_then(|p| text(p, "command").or_else(|| text(p, "question")))
                .or_else(|| text(pane, "last"))
                .or_else(|| text(pane, "summary"))
                .unwrap_or(state);
            Some(Item {
                key: format!("inbox:{id}:{mark}"),
                pane: id.to_string(),
                title: title.to_string(),
                body: body.to_string(),
            })
        })
        .collect()
}

/// How many items Alex has not settled in the inbox: the tray's count.
pub fn unsettled(items: &[Item], settled: &[String]) -> usize {
    items.iter().filter(|i| !settled.contains(&i.key)).count()
}

/// Every pane id the overview lists, needing Alex or not.
pub fn pane_ids(overview: &Value) -> HashSet<String> {
    overview
        .get("panes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|pane| text(pane, "id").map(String::from))
        .collect()
}

/// Polls a key outlives its pane's absence (~1 h at 5 s), so the set stays bounded.
const KEEP_ABSENT: u32 = 720;

/// The needs-me keys already notified on one daemon: each key's pane, and how
/// many polls in a row that pane has been missing from the overview.
#[derive(Debug, PartialEq)]
pub struct Seen {
    daemon: String,
    keys: HashMap<String, (String, u32)>,
}

/// One poll's result: what to notify, what was seen, and the tray count. A
/// different daemon than last time seeds afresh, as a first poll does, so a
/// restart replays nothing. A key is forgotten only when its pane is listed
/// and no longer yields it (as inbox.js's unsettleResolved does): a pane
/// missing for a poll, as a satellite's are while its stream reconnects, keeps
/// its keys and does not notify again on its return.
pub fn step<'a>(
    seen: Option<&Seen>,
    daemon: &str,
    items: &'a [Item],
    panes: &HashSet<String>,
    settled: &[String],
) -> (Vec<&'a Item>, Seen, usize) {
    let last = seen.filter(|s| s.daemon == daemon);
    let new = match last {
        None => Vec::new(),
        Some(last) => items
            .iter()
            .filter(|i| !last.keys.contains_key(&i.key))
            .collect(),
    };
    let mut keys: HashMap<String, (String, u32)> = last
        .into_iter()
        .flat_map(|s| &s.keys)
        .filter(|(_, (pane, _))| !panes.contains(pane))
        .map(|(key, (pane, absent))| (key.clone(), (pane.clone(), absent + 1)))
        .filter(|(_, (_, absent))| *absent < KEEP_ABSENT)
        .collect();
    keys.extend(items.iter().map(|i| (i.key.clone(), (i.pane.clone(), 0))));
    let next = Seen {
        daemon: daemon.to_string(),
        keys,
    };
    (new, next, unsettled(items, settled))
}

/// Why a poll failed when the daemon refused the token.
fn wrong_token(daemon: &str) -> String {
    format!("Wrong token for {daemon}.")
}

/// A poll's needs-me items, settled keys and every listed pane id.
type Polled = (Vec<Item>, Vec<String>, HashSet<String>);

/// The active daemon's needs-me items, settled keys and listed pane ids, read
/// with its token.
pub fn poll(daemon: &str, token: &str) -> Result<Polled, String> {
    let agent = ureq::AgentBuilder::new().timeout(PROBE_TIMEOUT).build();
    let get = |path: &str| -> Result<Value, String> {
        let url = format!("{daemon}{path}");
        let body = match agent.get(&url).set("X-Voice-Token", token).call() {
            Ok(answer) => answer
                .into_string()
                .map_err(|why| format!("Could not read {url}: {why}."))?,
            Err(ureq::Error::Status(401, _)) => return Err(wrong_token(daemon)),
            Err(ureq::Error::Status(code, _)) => return Err(format!("{url} answered {code}.")),
            Err(ureq::Error::Transport(why)) => {
                return Err(format!("Could not reach {daemon}: {why}."));
            }
        };
        serde_json::from_str(&body).map_err(|why| format!("{url} is not JSON: {why}."))
    };
    let overview = get("/api/overview")?;
    if !overview.get("panes").is_some_and(Value::is_array) {
        return Err(format!("{daemon}/api/overview has no panes list."));
    }
    let settled = get("/api/settled")?;
    let settled = settled
        .get("settled")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{daemon}/api/settled has no settled list."))?
        .iter()
        // A non-string key could never equal an item's key, as in inbox.js's Set.
        .filter_map(|key| key.as_str().map(String::from))
        .collect();
    Ok((needs_me(&overview), settled, pane_ids(&overview)))
}

/// 3x5 glyphs, one row per byte, high bit of three on the left: 0-9, then +.
const GLYPHS: [[u8; 5]; 11] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
    [0b000, 0b010, 0b111, 0b010, 0b000],
];

/// The tray icon with `count` drawn on it: the base unchanged at 0, otherwise
/// a red disc in the bottom-right quadrant holding 1 to 9, or 9+ beyond. A
/// buffer that is not width x height RGBA comes back unchanged.
pub fn badge(rgba: &[u8], width: u32, height: u32, count: usize) -> Vec<u8> {
    let mut out = rgba.to_vec();
    let (w, h) = (width as usize, height as usize);
    if count == 0 || out.len() != w * h * 4 {
        return out;
    }
    let mut paint = |x: usize, y: usize, colour: [u8; 4]| {
        let at = (y * w + x) * 4;
        out[at..at + 4].copy_from_slice(&colour);
    };
    let (cx, cy, r) = (w * 3 / 4, h * 3 / 4, w.min(h) / 4);
    for y in h / 2..h {
        for x in w / 2..w {
            let (dx, dy) = (x.abs_diff(cx), y.abs_diff(cy));
            if dx * dx + dy * dy <= r * r {
                paint(x, y, [220, 38, 38, 255]);
            }
        }
    }
    let glyphs: &[usize] = if count > 9 { &[9, 10] } else { &[count] };
    // Each glyph 3 cells wide with a 1-cell gap; text spans at most 80% x 60% of the disc.
    let cells = glyphs.len() * 4 - 1;
    let scale = (2 * r * 4 / 5 / cells).min(2 * r * 3 / 5 / 5).max(1);
    let (left, top) = (
        cx.saturating_sub(cells * scale / 2),
        cy.saturating_sub(5 * scale / 2),
    );
    for (n, glyph) in glyphs.iter().enumerate() {
        for (row, bits) in GLYPHS[*glyph].iter().enumerate() {
            for col in 0..3 {
                if bits >> (2 - col) & 1 == 1 {
                    for py in 0..scale {
                        for px in 0..scale {
                            let x = left + (n * 4 + col) * scale + px;
                            let y = top + row * scale + py;
                            // Never outside the badge's quadrant, however small the icon.
                            if (w / 2..w).contains(&x) && (h / 2..h).contains(&y) {
                                paint(x, y, [255, 255, 255, 255]);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Shows, unminimises and focuses the main window.
pub fn show_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return eprintln!("ayeaye-desktop: no main window to show");
    };
    if let Err(why) = window
        .show()
        .and_then(|()| window.unminimize())
        .and_then(|()| window.set_focus())
    {
        eprintln!("ayeaye-desktop: could not show the window: {why}");
    }
}

/// A notification's click: the window comes forward on that agent. Linux
/// only: notify-rust gives macOS no click callback.
#[cfg(target_os = "linux")]
fn focus_agent<R: Runtime>(app: &AppHandle<R>, pane: &str) {
    use tauri::Emitter;
    show_window(app);
    if let Err(why) = app.emit_to("main", "focus-agent", pane) {
        eprintln!("ayeaye-desktop: could not focus {pane}: {why}");
    }
}

/// One native notification for `item`. On Linux its default action (a click)
/// focuses the agent; macOS has no per-notification action, so a click only
/// brings the app forward.
fn notify<R: Runtime>(app: &AppHandle<R>, item: &Item) {
    let mut note = notify_rust::Notification::new();
    note.appname("ayeaye").summary(&item.title).body(&item.body);
    #[cfg(target_os = "linux")]
    note.action("default", "Open");
    let shown = match note.show() {
        Ok(shown) => shown,
        Err(why) => return eprintln!("ayeaye-desktop: could not notify {}: {why}", item.key),
    };
    #[cfg(target_os = "linux")]
    {
        let (app, pane) = (app.clone(), item.pane.clone());
        // Until clicked or closed; the closure runs at most once.
        std::thread::spawn(move || {
            shown.wait_for_action(|action| {
                if action == "default" {
                    focus_agent(&app, &pane);
                }
            })
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (shown, app);
}

/// The tray icon: Show and Quit, a left click shows the window.
fn tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<TrayIcon<R>> {
    let show = MenuItem::with_id(app, "show", "Show", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let mut builder = TrayIconBuilder::with_id(TRAY)
        .menu(&Menu::with_items(app, &[&show, &quit])?)
        .show_menu_on_left_click(false)
        .tooltip("ayeaye")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_window(app),
            "quit" => app.exit(0),
            other => eprintln!("ayeaye-desktop: unknown tray menu item {other}"),
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)
}

/// Closing the main window hides it to the tray, when there is a tray to
/// bring it back from; otherwise it closes as usual.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = event
        && window.label() == "main"
        && window.app_handle().tray_by_id(TRAY).is_some()
    {
        api.prevent_close();
        if let Err(why) = window.hide() {
            eprintln!("ayeaye-desktop: could not hide the window: {why}");
        }
    }
}

/// Ctrl+Alt+A on Linux, Cmd+Option+A on macOS.
const HOTKEY: &str = "CommandOrControl+Alt+A";

/// settings.json's `hotkey`; the file's other keys belong to others.
#[derive(serde::Deserialize, Default)]
struct HotkeySetting {
    hotkey: Option<String>,
}

/// The global hotkey settings.json names, or the default when it names none.
/// A value that is not a shortcut is an error, never quietly the default.
pub fn hotkey(settings_file: &Path) -> Result<Shortcut, String> {
    let setting: HotkeySetting = load_json(settings_file)?;
    let value = setting.hotkey.as_deref().unwrap_or(HOTKEY);
    value.parse().map_err(|why| {
        format!(
            "hotkey {value:?} in {} is not a shortcut: {why}.",
            settings_file.display()
        )
    })
}

/// Whether the hotkey hides the window: only when Alex is looking at it.
/// Hidden, minimised or behind another window, it comes forward instead.
pub fn hides(visible: bool, focused: bool, minimized: bool) -> bool {
    visible && focused && !minimized
}

fn toggle<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return eprintln!("ayeaye-desktop: no main window to toggle");
    };
    let state = (
        window.is_visible(),
        window.is_focused(),
        window.is_minimized(),
    );
    match state {
        (Ok(visible), Ok(focused), Ok(minimized)) if hides(visible, focused, minimized) => {
            if let Err(why) = window.hide() {
                eprintln!("ayeaye-desktop: could not hide the window: {why}");
            }
        }
        // An unknown state shows: the safe way when Alex reached for the window.
        _ => show_window(app),
    }
}

/// What a launch while the app already runs asks of the running window.
#[derive(Debug, PartialEq)]
pub enum Launch {
    Toggle,
    Show,
}

/// Reads a launch's arguments (without argv[0]): none shows the window,
/// `--toggle` toggles it as the hotkey does (a Wayland compositor binds that),
/// anything else is refused by name.
pub fn second_launch(args: &[String]) -> Result<Launch, String> {
    match args {
        [] => Ok(Launch::Show),
        [only] if only == "--toggle" => Ok(Launch::Toggle),
        [first, rest @ ..] => {
            let unknown = if first == "--toggle" { &rest[0] } else { first };
            Err(format!(
                "unknown argument {unknown:?} (only --toggle is known)"
            ))
        }
    }
}

/// The running app's answer to a second launch: argv includes argv[0].
pub fn on_second_launch<R: Runtime>(app: &AppHandle<R>, argv: Vec<String>, _cwd: String) {
    match second_launch(argv.get(1..).unwrap_or_default()) {
        Ok(Launch::Toggle) => toggle(app),
        Ok(Launch::Show) => show_window(app),
        Err(why) => eprintln!("ayeaye-desktop: a second launch was refused: {why}"),
    }
}

/// Registers settings.json's hotkey, read once at start, to toggle the window
/// on each press (releases and held-key repeats are ignored).
fn register_hotkey<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let shortcut = hotkey(&settings_file(app)?)?;
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _, event| {
            if event.state == ShortcutState::Pressed {
                toggle(app);
            }
        })
        .map_err(|why| format!("could not register the hotkey {shortcut}: {why}"))
}

/// Builds the tray, registers the hotkey and starts polling the active
/// daemon every 5 s.
pub fn start<R: Runtime>(app: &AppHandle<R>) {
    if let Err(why) = register_hotkey(app) {
        eprintln!("ayeaye-desktop: no hotkey: {why}");
    }
    let tray = tray(app)
        .map_err(|why| eprintln!("ayeaye-desktop: no tray icon: {why}"))
        .ok();
    let app = app.clone();
    std::thread::spawn(move || run(&app, tray.as_ref()));
}

fn active<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    app.state::<Active>().0.lock().unwrap().clone()
}

fn run<R: Runtime>(app: &AppHandle<R>, tray: Option<&TrayIcon<R>>) {
    let base = app
        .default_window_icon()
        .map(|icon| (icon.rgba().to_vec(), icon.width(), icon.height()));
    let (mut seen, mut count, mut failed) = (None::<Seen>, None::<usize>, String::new());
    // (daemon, token): the keychain is read again only on a switch or a 401.
    let mut token = None::<(String, String)>;
    loop {
        let shown = match active(app) {
            // Disconnected: nothing to count, and the next connect seeds.
            None => {
                seen = None;
                token = None;
                Some(0)
            }
            Some(daemon) => match match &token {
                Some((on, known)) if *on == daemon => Ok(known.clone()),
                _ => load_token(&daemon)
                    .and_then(|t| t.ok_or(format!("No token for {daemon} in the keychain."))),
            }
            .and_then(|known| {
                token = Some((daemon.clone(), known.clone()));
                poll(&daemon, &known)
            }) {
                // Switched daemons while the poll ran: its answer is the old daemon's.
                Ok(_) if active(app).as_ref() != Some(&daemon) => count,
                Ok((items, settled, panes)) => {
                    let (new, next, n) = step(seen.as_ref(), &daemon, &items, &panes, &settled);
                    new.into_iter().for_each(|item| notify(app, item));
                    seen = Some(next);
                    failed.clear();
                    Some(n)
                }
                // The count stays as last shown; the error is logged once per change.
                Err(why) => {
                    if why == wrong_token(&daemon) {
                        token = None;
                    }
                    if why != failed {
                        eprintln!("ayeaye-desktop: needs-me poll: {why}");
                        failed = why;
                    }
                    count
                }
            },
        };
        if shown != count
            && let (Some(tray), Some(n)) = (tray, shown)
        {
            let title = if n == 0 { String::new() } else { n.to_string() };
            if let Err(why) = tray
                .set_title(Some(&title))
                .and_then(|()| tray.set_tooltip(Some(format!("ayeaye: {n} waiting on you"))))
            {
                eprintln!("ayeaye-desktop: could not update the tray: {why}");
            }
            // Most Linux trays (waybar among them) draw neither title nor tooltip.
            if let Some((rgba, width, height)) = &base {
                let icon = Image::new_owned(badge(rgba, *width, *height, n), *width, *height);
                if let Err(why) = tray.set_icon(Some(icon)) {
                    eprintln!("ayeaye-desktop: could not badge the tray icon: {why}");
                }
            }
        }
        count = shown;
        std::thread::sleep(EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use tauri_plugin_global_shortcut::{Code, Modifiers};

    fn keys(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.key.as_str()).collect()
    }

    #[test]
    fn needs_me_follows_the_inbox_rule_and_keys() {
        let overview = json!({"panes": [
            {"id": "cachy/1", "state": "waiting", "name": "planner", "prompt": {"id": 7, "question": "Run it?"}},
            {"id": "cachy/2", "state": "done", "last": "All green"},
            {"id": "cachy/3", "state": "blocked", "prompt": {"id": "p-9", "command": "rm -rf x"}},
            {"id": "cachy/4", "state": "working"},
            {"id": "cachy/5", "state": "waiting", "session": "ayeaye-butler"},
            {"id": "cachy/6", "state": "waiting", "prompt": {"id": null}},
            {"state": "waiting"},
            {"id": 8, "state": "waiting"},
        ]});
        let items = needs_me(&overview);
        assert_eq!(
            keys(&items),
            [
                "inbox:cachy/1:7",
                "inbox:cachy/2:done",
                "inbox:cachy/3:p-9",
                "inbox:cachy/6:waiting"
            ]
        );
        assert_eq!(
            (items[0].title.as_str(), items[0].body.as_str()),
            ("planner", "Run it?")
        );
        assert_eq!(
            (items[1].title.as_str(), items[1].body.as_str()),
            ("cachy/2", "All green")
        );
        assert_eq!(items[2].body, "rm -rf x");
        assert_eq!(items[3].body, "waiting");
    }

    #[test]
    fn an_overview_without_panes_needs_nothing() {
        for overview in [json!({}), json!({"panes": "x"}), json!(null)] {
            assert!(needs_me(&overview).is_empty(), "{overview}");
        }
    }

    #[test]
    fn the_tray_counts_what_is_not_settled() {
        let items = needs_me(&json!({"panes": [
            {"id": "a/1", "state": "done"},
            {"id": "a/2", "state": "waiting"},
        ]}));
        assert_eq!(unsettled(&items, &[]), 2);
        assert_eq!(
            unsettled(&items, &["inbox:a/1:done".into(), "inbox:x:y".into()]),
            1
        );
    }

    /// One poll of `overview` on `daemon` after `seen`: the keys notified, and the next Seen.
    fn poll_of(seen: Option<&Seen>, daemon: &str, overview: Value) -> (Vec<String>, Seen) {
        let items = needs_me(&overview);
        let (new, next, _) = step(seen, daemon, &items, &pane_ids(&overview), &[]);
        (new.iter().map(|i| i.key.clone()).collect(), next)
    }

    #[test]
    fn step_notifies_each_new_key_once_and_reseeds_on_a_daemon_switch() {
        let one = needs_me(&json!({"panes": [{"id": "a/1", "state": "done"}]}));
        let two = json!({"panes": [
            {"id": "a/1", "state": "done"},
            {"id": "a/2", "state": "waiting", "prompt": {"id": 4}},
        ]});
        let settled = ["inbox:a/1:done".to_string()];
        let (new, seen, count) = step(None, "http://a", &one, &pane_ids(&two), &[]);
        assert!(new.is_empty(), "the first poll seeds");
        assert_eq!(count, 1);
        let items = needs_me(&two);
        let (new, seen, count) = step(Some(&seen), "http://a", &items, &pane_ids(&two), &settled);
        assert_eq!(
            keys(&new.into_iter().cloned().collect::<Vec<_>>()),
            ["inbox:a/2:4"]
        );
        assert_eq!(count, 1, "the settled item is not counted");
        let (new, seen) = poll_of(Some(&seen), "http://a", two.clone());
        assert!(new.is_empty(), "the same prompt is not repeated");
        let (new, seen) = poll_of(
            Some(&seen),
            "http://a",
            json!({"panes": [{"id": "a/2", "state": "waiting", "prompt": {"id": 5}}]}),
        );
        assert_eq!(new, ["inbox:a/2:5"], "a new prompt on the same pane");
        // Another daemon's first poll seeds, whatever was seen on the last one.
        let (new, seen) = poll_of(Some(&seen), "http://b", json!({"panes": []}));
        assert!(new.is_empty());
        assert_eq!(seen.daemon, "http://b");
        let (new, _) = poll_of(Some(&seen), "http://b", two);
        assert_eq!(new.len(), 2, "nothing of http://a's carried over");
    }

    #[test]
    fn a_pane_missing_for_a_poll_does_not_notify_again_on_its_return() {
        let waiting = json!({"panes": [{"id": "mac/1", "state": "waiting", "prompt": {"id": 3}}]});
        let (_, seen) = poll_of(None, "http://a", waiting.clone());
        // The satellite's stream drops: its panes leave the overview for a poll.
        let (new, seen) = poll_of(Some(&seen), "http://a", json!({"panes": []}));
        assert!(new.is_empty());
        let (new, seen) = poll_of(Some(&seen), "http://a", waiting.clone());
        assert!(new.is_empty(), "the same prompt after a blip: {new:?}");
        // Listed but working, then waiting on the same prompt again: a new event.
        let working = json!({"panes": [{"id": "mac/1", "state": "working"}]});
        let (_, seen) = poll_of(Some(&seen), "http://a", working);
        let (new, _) = poll_of(Some(&seen), "http://a", waiting);
        assert_eq!(new, ["inbox:mac/1:3"]);
    }

    #[test]
    fn a_key_is_forgotten_after_its_pane_is_missing_for_an_hour() {
        let waiting = json!({"panes": [{"id": "mac/1", "state": "waiting"}]});
        let (_, mut seen) = poll_of(None, "http://a", waiting.clone());
        for _ in 0..KEEP_ABSENT - 1 {
            seen = poll_of(Some(&seen), "http://a", json!({"panes": []})).1;
        }
        assert_eq!(seen.keys.len(), 1, "kept until the bound");
        seen = poll_of(Some(&seen), "http://a", json!({"panes": []})).1;
        assert!(seen.keys.is_empty(), "dropped at the bound");
        assert_eq!(poll_of(Some(&seen), "http://a", waiting).0.len(), 1);
    }

    #[test]
    fn the_badge_draws_the_count_in_the_bottom_right_only() {
        for size in [16u32, 22, 32, 512] {
            let n = size as usize;
            let base: Vec<u8> = (0..n * n * 4).map(|i| (i % 251) as u8).collect();
            assert_eq!(
                badge(&base, size, size, 0),
                base,
                "0 leaves the icon as it is"
            );
            let shown: Vec<Vec<u8>> = [1, 2, 10]
                .iter()
                .map(|c| badge(&base, size, size, *c))
                .collect();
            for one in &shown {
                assert_eq!(one.len(), base.len());
                for y in 0..n / 2 {
                    let row = y * n * 4;
                    assert_eq!(
                        one[row..row + n / 2 * 4],
                        base[row..row + n / 2 * 4],
                        "top-left at {size}"
                    );
                }
                assert_ne!(*one, base);
            }
            assert_ne!(shown[0], shown[1], "1 and 2 at {size}");
            assert_ne!(shown[1], shown[2], "2 and 9+ at {size}");
            assert_ne!(shown[0], shown[2], "1 and 9+ at {size}");
        }
        assert_eq!(
            badge(&[1, 2, 3], 4, 4, 3),
            [1, 2, 3],
            "a short buffer is left alone"
        );
    }

    /// A server answering `answers` in order, one per connection, returning the requests it saw.
    fn serve(answers: &[(&str, &str)]) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let answers: Vec<(String, String)> = answers
            .iter()
            .map(|(status, body)| (status.to_string(), body.to_string()))
            .collect();
        let seen = std::thread::spawn(move || {
            answers
                .into_iter()
                .map(|(status, body)| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap();
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                    String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
                })
                .collect()
        });
        (url, seen)
    }

    #[test]
    fn poll_reads_overview_and_settled_with_the_token() {
        let (url, seen) = serve(&[
            (
                "200 OK",
                r#"{"panes":[{"id":"a/1","state":"done"},{"id":"a/2","state":"working"}]}"#,
            ),
            ("200 OK", r#"{"settled":["inbox:a/1:done",7]}"#),
        ]);
        let (items, settled, panes) = poll(&url, "tok").unwrap();
        assert_eq!(keys(&items), ["inbox:a/1:done"]);
        assert_eq!(panes, HashSet::from(["a/1".to_string(), "a/2".to_string()]));
        assert_eq!(settled, ["inbox:a/1:done"]);
        let requests = seen.join().unwrap();
        assert!(
            requests[0].starts_with("get /api/overview "),
            "{}",
            requests[0]
        );
        assert!(
            requests[1].starts_with("get /api/settled "),
            "{}",
            requests[1]
        );
        for request in &requests {
            assert!(request.contains("x-voice-token: tok"), "{request}");
        }
    }

    #[test]
    fn poll_names_each_failure() {
        let (url, _) = serve(&[("401 Unauthorized", "{}")]);
        assert_eq!(
            poll(&url, "bad").unwrap_err(),
            format!("Wrong token for {url}.")
        );
        let (url, _) = serve(&[("200 OK", "{not json")]);
        let why = poll(&url, "tok").unwrap_err();
        assert!(
            why.starts_with(&format!("{url}/api/overview is not JSON")),
            "{why}"
        );
        let (url, _) = serve(&[("200 OK", "{}")]);
        assert_eq!(
            poll(&url, "tok").unwrap_err(),
            format!("{url}/api/overview has no panes list.")
        );
        let (url, _) = serve(&[("200 OK", r#"{"panes":[]}"#), ("500 Oops", "{}")]);
        assert_eq!(
            poll(&url, "tok").unwrap_err(),
            format!("{url}/api/settled answered 500.")
        );
        let (url, _) = serve(&[
            ("200 OK", r#"{"panes":[]}"#),
            ("200 OK", r#"{"settled":"x"}"#),
        ]);
        assert_eq!(
            poll(&url, "tok").unwrap_err(),
            format!("{url}/api/settled has no settled list.")
        );
    }

    #[test]
    fn hotkey_defaults_to_ctrl_alt_a_and_names_a_bad_value() {
        let dir = std::env::temp_dir().join(format!("ayeaye-hotkey-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let default: Shortcut = "CommandOrControl+Alt+A".parse().unwrap();
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            default,
            Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyA)
        );
        assert_eq!(hotkey(&file), Ok(default), "a missing file");
        std::fs::write(&file, r#"{"terminal": "kitty"}"#).unwrap();
        assert_eq!(hotkey(&file), Ok(default), "a missing key");
        std::fs::write(
            &file,
            r#"{"hotkey": "Shift+Super+F12", "terminal": "kitty"}"#,
        )
        .unwrap();
        assert_eq!(
            hotkey(&file),
            Ok(Shortcut::new(
                Some(Modifiers::SHIFT | Modifiers::SUPER),
                Code::F12
            ))
        );
        std::fs::write(&file, r#"{"hotkey": "Ctrl+Banana"}"#).unwrap();
        let why = hotkey(&file).unwrap_err();
        assert!(why.contains("\"Ctrl+Banana\""), "{why}");
        std::fs::write(&file, "{not json").unwrap();
        let why = hotkey(&file).unwrap_err();
        assert!(why.contains("settings.json"), "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_hotkey_hides_only_a_window_alex_is_looking_at() {
        // (visible, focused, minimized)
        assert!(hides(true, true, false));
        assert!(!hides(false, false, false), "hidden: show");
        assert!(
            !hides(true, false, false),
            "behind another window: bring forward"
        );
        assert!(!hides(true, true, true), "minimized: restore");
        assert!(!hides(false, true, false));
    }

    #[test]
    fn a_second_launch_shows_toggles_or_names_what_it_refuses() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(second_launch(&args(&[])), Ok(Launch::Show));
        assert_eq!(second_launch(&args(&["--toggle"])), Ok(Launch::Toggle));
        let nope = second_launch(&args(&["--nope"])).unwrap_err();
        assert!(nope.contains("--nope"), "{nope}");
        let extra = second_launch(&args(&["--toggle", "x"])).unwrap_err();
        assert!(extra.contains("\"x\""), "{extra}");
    }
}
