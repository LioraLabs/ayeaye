//! Opens Alex's own terminal attached to an agent's tuios pane.
//!
//! Everything the page sends is validated here before any process runs, and
//! reaches a process only as one argv element: no shell string is built,
//! except the macOS `.command` script, whose every word goes through `quote`.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// `<app_config_dir>/settings.json`. Unknown keys are ignored, so other
/// features add their own.
#[derive(Debug, Default, Deserialize)]
pub struct Settings {
    /// The terminal program, a name on PATH or an absolute path, then any
    /// arguments, split like shell words (`wezterm start --`).
    pub terminal: Option<String>,
    /// The editor for drafts, split like shell words (`code -w`).
    pub editor: Option<String>,
    /// Daemon host name -> tuios host name, or "local".
    #[serde(default)]
    pub hosts: HashMap<String, String>,
    /// tuios host name -> ssh alias for a shell there; else its tuios addr.
    #[serde(default)]
    pub ssh: HashMap<String, String>,
}

/// What a machines-view gesture opens on a host.
#[derive(Debug, Clone, Copy)]
pub enum Kind<'a> {
    Shell,
    Session { session: &'a str, create: bool },
}

/// One `tuios hosts --json` entry: its name and the address ssh reaches.
#[derive(Debug, Deserialize)]
pub struct TuiosHost {
    pub host: String,
    pub addr: String,
}

/// What one gesture runs: tuios steps in order, then the terminal's command.
#[derive(Debug, PartialEq)]
pub struct Plan {
    pub tuios: Vec<Vec<String>>,
    pub attach: Vec<String>,
}

/// The window id rule tuios and Claude share: a hex head, then hex or dash.
/// Copied from ayeaye-core's session::claude::valid_id (outside this workspace).
fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let Some((head, tail)) = bytes.split_at_checked(8) else {
        return false;
    };
    head.iter()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && tail
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

/// A host or session name: never empty, never a flag, nothing a shell or
/// tuios's `HOST:SESSION` addressing would read as syntax.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

/// The tuios steps and attach command for `pane` (`<daemon host>/<window>`)
/// in `session`. Both arguments are checked before `local_host` or
/// `tuios_hosts` (each a process) is asked, and those only when needed.
pub fn plan(
    pane: &str,
    session: &str,
    lazygit: bool,
    settings: &Settings,
    settings_file: &Path,
    local_host: impl FnOnce() -> Result<String, String>,
    tuios_hosts: impl FnOnce() -> Result<Vec<String>, String>,
) -> Result<Plan, String> {
    let (host, window) = pane
        .split_once('/')
        .filter(|(host, window)| valid_name(host) && valid_id(window))
        .ok_or_else(|| format!("Not a pane id: {pane:?}."))?;
    if !valid_name(session) {
        return Err(format!("Not a session name: {session:?}."));
    }
    let remote = remote_host(host, settings, settings_file, local_host, |mapped| {
        Ok(tuios_hosts()?.iter().any(|known| known == mapped))
    })?;
    let target = match remote {
        Some(remote) => format!("{remote}:{session}"),
        None => session.to_string(),
    };
    let mut tuios = vec![argv(&["tuios", "focus-window", "-s", &target, window])];
    if lazygit {
        // Outside a pane, a new window starts in the focused pane's directory.
        tuios.push(argv(&[
            "tuios",
            "new-window",
            "-s",
            &target,
            "lazygit",
            "lazygit",
        ]));
    }
    let attach = match remote {
        Some(remote) => argv(&["tuios", "attach", "--host", remote, session]),
        None => argv(&["tuios", "attach", session]),
    };
    Ok(Plan { tuios, attach })
}

/// Daemon host `host` as tuios knows it: `None` for this machine, else a
/// tuios [hosts] member. `local_host` runs first; `is_tuios_host` only for
/// a valid name that is not this machine.
fn remote_host<'a>(
    host: &'a str,
    settings: &'a Settings,
    settings_file: &Path,
    local_host: impl FnOnce() -> Result<String, String>,
    is_tuios_host: impl FnOnce(&str) -> Result<bool, String>,
) -> Result<Option<&'a str>, String> {
    let mapped = settings.hosts.get(host).map_or(host, String::as_str);
    match mapped == "local" || mapped == local_host()? {
        true => Ok(None),
        false if valid_name(mapped) && is_tuios_host(mapped)? => Ok(Some(mapped)),
        false => Err(format!(
            "Unknown host {mapped}: add it with tuios hosts add, or map it under hosts in {}.",
            settings_file.display()
        )),
    }
}

/// The command a machines-view gesture runs in Alex's terminal for daemon
/// host `host`. Every argument is checked before `local_host` or
/// `tuios_hosts` (each a process) is asked. `login_shell` is `$SHELL`.
pub fn machine_plan(
    host: &str,
    kind: Kind,
    settings: &Settings,
    settings_file: &Path,
    login_shell: Option<&str>,
    local_host: impl FnOnce() -> Result<String, String>,
    tuios_hosts: impl FnOnce() -> Result<Vec<TuiosHost>, String>,
) -> Result<Vec<String>, String> {
    if !valid_name(host) {
        return Err(format!("Not a host name: {host:?}."));
    }
    if let Kind::Session { session, .. } = kind
        && !valid_name(session)
    {
        return Err(format!("Not a session name: {session:?}."));
    }
    let mut known = Vec::new();
    let remote = remote_host(host, settings, settings_file, local_host, |mapped| {
        known = tuios_hosts()?;
        Ok(known.iter().any(|known| known.host == mapped))
    })?;
    Ok(match (kind, remote) {
        (Kind::Session { session, create }, remote) => {
            let mut words = vec!["tuios", "attach"];
            if let Some(remote) = remote {
                words.extend(["--host", remote]);
            }
            if create {
                words.push("-c");
            }
            words.push(session);
            argv(&words)
        }
        (Kind::Shell, None) => {
            let shell = login_shell.filter(|shell| shell.starts_with('/'));
            argv(&[shell.unwrap_or("/bin/sh"), "-l"])
        }
        (Kind::Shell, Some(remote)) => {
            let alias = match settings.ssh.get(remote) {
                Some(alias) => alias.as_str(),
                None => known
                    .iter()
                    .find(|known| known.host == remote)
                    .map_or(remote, |known| known.addr.as_str()),
            };
            // ssh takes user@host too; each side is still a plain name, so never a flag.
            let valid = match alias.split_once('@') {
                Some((user, host)) => valid_name(user) && valid_name(host),
                None => valid_name(alias),
            };
            if !valid {
                return Err(format!(
                    "Not an ssh alias for {remote}: {alias:?}: set ssh.{remote} in {} to a name from ~/.ssh/config.",
                    settings_file.display()
                ));
            }
            argv(&["ssh", alias])
        }
    })
}

/// The hosts in `tuios hosts --json`.
pub fn tuios_hosts(json: &str) -> Result<Vec<TuiosHost>, String> {
    #[derive(Deserialize)]
    struct Hosts {
        hosts: Vec<TuiosHost>,
    }
    serde_json::from_str::<Hosts>(json)
        .map(|hosts| hosts.hosts)
        .map_err(|why| format!("Cannot read tuios hosts --json: {why}."))
}

/// The host names in `tuios hosts --json`.
pub fn host_names(json: &str) -> Result<Vec<String>, String> {
    tuios_hosts(json).map(|hosts| hosts.into_iter().map(|host| host.host).collect())
}

/// The flag after which a terminal runs its command.
fn exec_flag(program: &str) -> Option<&'static str> {
    match basename(program) {
        "kitty" => None,
        "gnome-terminal" => Some("--"),
        "xfce4-terminal" => Some("-x"), // -e would take one command string
        _ => Some("-e"),
    }
}

pub(crate) fn basename(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

/// `words` (a program and its arguments) followed by the program's exec
/// flag, unless the words already end in it or in `--`.
fn with_exec_flag(mut words: Vec<String>) -> Vec<String> {
    if let Some(flag) = exec_flag(&words[0])
        && words.last().is_none_or(|last| last != flag && last != "--")
    {
        words.push(flag.to_string());
    }
    words
}

/// A program setting split like shell words (never by a shell), or None
/// when it is unset or blank. An unbalanced quote is refused, naming
/// `source` (where the setting came from).
pub(crate) fn setting_words(
    setting: Option<&str>,
    source: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(setting) = setting else {
        return Ok(None);
    };
    match shlex::split(setting) {
        Some(words) if words.is_empty() => Ok(None),
        Some(words) => Ok(Some(words)),
        None => Err(format!(
            "Cannot read {source} ({setting:?}): a quote is not closed."
        )),
    }
}

/// Where the `terminal` setting lives, for `setting_words`'s errors.
fn terminal_source(settings_file: &Path) -> String {
    format!("\"terminal\" in {}", settings_file.display())
}

/// The setting's words when its program is `found`, else an error naming the fix.
fn found_setting(
    words: Vec<String>,
    settings_file: &Path,
    found: impl Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    match found(&words[0]) {
        true => Ok(words),
        false => Err(format!(
            "Terminal {} not found: install it or change \"terminal\" in {}.",
            words[0],
            settings_file.display()
        )),
    }
}

/// The resolved terminal prefix: the setting, else `$TERMINAL`, else the
/// first known terminal `found`; on macOS, else `open -a` iTerm or Terminal.
/// `found` answers for a name on PATH or an absolute path.
pub fn terminal_prefix(
    setting: Option<&str>,
    env_terminal: Option<&str>,
    macos: bool,
    settings_file: &Path,
    found: impl Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    let with_flag = |words: Vec<String>| match macos {
        true => macos_ghostty(with_exec_flag(words), false),
        false => with_exec_flag(words),
    };
    if let Some(words) = setting_words(setting, &terminal_source(settings_file))? {
        return found_setting(words, settings_file, found).map(with_flag);
    }
    let settings_file = settings_file.display();
    let known = ["ghostty", "kitty", "alacritty", "gnome-terminal"];
    if let Some(program) = env_terminal
        .filter(|program| !program.is_empty())
        .into_iter()
        .chain(known)
        .find(|program| found(program))
    {
        return Ok(with_flag(vec![program.to_string()]));
    }
    if macos {
        let app = match found("/Applications/iTerm.app") {
            true => "iTerm",
            false => "Terminal",
        };
        return Ok(argv(&["open", "-a", app]));
    }
    Err(format!(
        "No terminal found: install one of {}, or set \"terminal\" in {settings_file}.",
        known.join(", ")
    ))
}

const GHOSTTY: &str = "/Applications/Ghostty.app/Contents/MacOS/ghostty";

/// macOS ghostty's CLI cannot open a window; its app bundle can. A ghostty
/// prefix becomes the bundle: its binary run in the foreground for a bare
/// `ghostty` when `foreground`, else `open -na Ghostty.app --args`. Any
/// other prefix is returned as it is.
fn macos_ghostty(mut words: Vec<String>, foreground: bool) -> Vec<String> {
    match (basename(&words[0]) == "ghostty", foreground) {
        (true, true) if words[0] == "ghostty" => words[0] = GHOSTTY.into(),
        (true, false) => {
            let mut prefix = argv(&["open", "-na", "Ghostty.app", "--args"]);
            prefix.extend(words.into_iter().skip(1));
            return prefix;
        }
        _ => {}
    }
    words
}

/// How to wait for a command to exit.
#[derive(Debug, PartialEq)]
pub enum Waiter {
    /// A terminal prefix that blocks until its command exits.
    Terminal(Vec<String>),
    /// No terminal can block: the caller runs `open -nWt <file>`.
    OpenText,
}

/// `prefix` with the flags that make its terminal block until the command
/// exits instead of handing it to a running instance. On macOS Ghostty and
/// kitty stay running after their last window closes, so they get the flag
/// that makes them quit with it.
fn blocking(mut prefix: Vec<String>, macos: bool) -> Vec<String> {
    let has = |prefix: &[String], word: &str| prefix.iter().any(|have| have == word);
    // macOS kitty outlives its last window, single instance or not.
    let quit = "macos_quit_when_last_window_closed=yes";
    if macos && basename(&prefix[0]) == "kitty" && !has(&prefix, quit) {
        prefix.splice(1..1, ["-o".to_string(), quit.to_string()]);
    }
    let (at, flag): (usize, &[&str]) = match basename(&prefix[0]) {
        "gnome-terminal" => (1, &["--wait"]),
        "konsole" => (1, &["--nofork"]),
        "xfce4-terminal" => (1, &["--disable-server"]),
        "ghostty" if macos => (1, &["--quit-after-last-window-closed=true"]),
        "ghostty" => (1, &["--gtk-single-instance=false"]),
        "kitty" if has(&prefix, "--single-instance") => {
            (1, &["--wait-for-single-instance-window-close"])
        }
        "wezterm" => match prefix.iter().position(|word| word == "start") {
            Some(start) => (start + 1, &["--always-new-process"]),
            None => return prefix,
        },
        _ => return prefix,
    };
    // Dedup keys on the last word, the one that names the flag.
    if flag.last().is_some_and(|last| !has(&prefix, last)) {
        prefix.splice(at..at, flag.iter().map(|word| word.to_string()));
    }
    prefix
}

/// The terminal prefix that blocks until its command exits. Off macOS it is
/// `terminal_prefix`'s with its wait flags. On macOS, where `open` cannot
/// wait, it is the setting, else the first app bundle binary `found` run in
/// the foreground, else `Waiter::OpenText`.
pub fn waiting_prefix(
    setting: Option<&str>,
    env_terminal: Option<&str>,
    macos: bool,
    settings_file: &Path,
    found: impl Fn(&str) -> bool,
) -> Result<Waiter, String> {
    if !macos {
        let prefix = terminal_prefix(setting, env_terminal, false, settings_file, found)?;
        return Ok(Waiter::Terminal(blocking(prefix, false)));
    }
    if let Some(words) = setting_words(setting, &terminal_source(settings_file))? {
        let words = found_setting(macos_ghostty(words, true), settings_file, found)?;
        return Ok(Waiter::Terminal(blocking(with_exec_flag(words), true)));
    }
    let bundles = [
        GHOSTTY,
        "/Applications/kitty.app/Contents/MacOS/kitty",
        "/Applications/Alacritty.app/Contents/MacOS/alacritty",
    ];
    Ok(match bundles.into_iter().find(|bundle| found(bundle)) {
        Some(bundle) => Waiter::Terminal(blocking(with_exec_flag(vec![bundle.to_string()]), true)),
        None => Waiter::OpenText,
    })
}

/// The terminal command running `argv`.
pub fn wrap(prefix: &[String], argv: &[String]) -> Vec<String> {
    prefix.iter().chain(argv).cloned().collect()
}

/// One shell word that means exactly `word`.
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The `.command` script `open -a` runs: it deletes itself, then becomes
/// `argv`, its program by the absolute path `which` gives, because
/// Terminal.app runs the script with its own PATH.
fn command_script(
    argv: &[String],
    which: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let program = which(&argv[0]).ok_or_else(|| {
        format!(
            "Cannot find {} on your login PATH: install it or add its directory to PATH in your shell's login profile.",
            argv[0]
        )
    })?;
    let words: Vec<String> = std::iter::once(&program)
        .chain(&argv[1..])
        .map(|word| quote(word))
        .collect();
    Ok(format!(
        "#!/bin/sh\nrm -f -- \"$0\"\nexec {}\n",
        words.join(" ")
    ))
}

/// `argv` as a process on the login PATH with tuios's pane variables
/// removed, so the child acts as Alex outside any pane.
pub(crate) fn command(argv: &[String]) -> Command {
    let mut command = outside_pane(argv);
    command.env("PATH", login_path()); // also where std looks up argv[0]
    command
}

/// `argv` as a process with tuios's pane variables and the AppImage's own
/// variables removed (see `appimage_undone`), started in the directory the
/// AppImage was launched from, the environment otherwise as it is.
pub(crate) fn outside_pane(argv: &[String]) -> Command {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("TUIOS_") {
            command.env_remove(key);
        }
    }
    for (key, value) in outside_appimage() {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    // AppRun starts the app in $APPDIR/usr; the runtime keeps where it was
    // launched from in OWD.
    if std::env::var_os("APPDIR").is_some_and(|appdir| !appdir.is_empty())
        && let Some(owd) = std::env::var_os("OWD").filter(|owd| Path::new(owd).is_dir())
    {
        command.current_dir(&owd).env("PWD", owd);
    }
    command
}

/// This process's `appimage_undone`, worked out once.
fn outside_appimage() -> &'static [(OsString, Option<OsString>)] {
    static UNDONE: std::sync::OnceLock<Vec<(OsString, Option<OsString>)>> =
        std::sync::OnceLock::new();
    UNDONE.get_or_init(|| match std::env::var_os("APPDIR") {
        Some(appdir) if !appdir.is_empty() => appimage_undone(std::env::vars_os(), &appdir),
        _ => Vec::new(),
    })
}

/// What a child of an AppImage needs changed, as (variable, new value or
/// None to remove), so that it sees the environment the AppImage started in.
/// The runtime sets APPDIR (the mount), APPIMAGE, ARGV0 and OWD; AppRun and
/// its gtk hook set PYTHONDONTWRITEBYTECODE and GTK_THEME, point the GTK
/// and Python variables into the mount, and put mount entries (plus a
/// /usr/share in XDG_DATA_DIRS) ahead of every search list. AppRun keeps no
/// originals, so a variable it overwrote outright is removed, not restored.
fn appimage_undone(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    appdir: &OsStr,
) -> Vec<(OsString, Option<OsString>)> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    // TARGET_APPIMAGE and REDIRECT_APPIMAGE are AppImageLauncher's.
    const SET_OUTRIGHT: [&str; 8] = [
        "APPDIR",
        "TARGET_APPIMAGE",
        "REDIRECT_APPIMAGE",
        "APPIMAGE",
        "ARGV0",
        "OWD",
        "PYTHONDONTWRITEBYTECODE",
        "GTK_THEME",
    ];
    let mount = appdir.as_bytes();
    let in_mount = |entry: &[u8]| {
        entry
            .strip_prefix(mount)
            .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
    };
    let mut undone = Vec::new();
    for (key, value) in vars {
        if SET_OUTRIGHT.iter().any(|name| key == *name) {
            undone.push((key, None));
            continue;
        }
        let mut entries: Vec<&[u8]> = value.as_bytes().split(|byte| *byte == b':').collect();
        let Some(last_mount) = entries.iter().rposition(|entry| in_mount(entry)) else {
            continue;
        };
        // The gtk hook's own /usr/share comes right after the mount entries.
        if key == "XDG_DATA_DIRS" && entries.get(last_mount + 1) == Some(&&b"/usr/share"[..]) {
            entries.remove(last_mount + 1);
        }
        entries.retain(|entry| !in_mount(entry));
        // AppRun leaves a trailing `:` on a list that was unset; a user's
        // own trailing empty entry looks the same and goes with it.
        if entries.last().is_some_and(|entry| entry.is_empty()) {
            entries.pop();
        }
        let value = (!entries.is_empty()).then(|| OsString::from_vec(entries.join(&b':')));
        undone.push((key, value));
    }
    undone
}

/// What a finished process left: its status, stdout and stderr.
struct Finished {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

/// Runs `command` with stdin closed; past `timeout` it is killed and the
/// error names the timeout. Readers on their own threads, so neither a full
/// pipe nor a lingering grandchild holding a pipe can outlast the timeout.
fn finish(mut command: Command, shown: &str, timeout: Duration) -> Result<Finished, String> {
    use std::io::Read;
    let deadline = Instant::now() + timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|why| format!("Cannot run {shown}: {why}."))?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut text);
            }
            let _ = send.send(String::from_utf8_lossy(&text).into_owned());
        });
        receive
    };
    let stdout = read(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = read(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            outcome => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match outcome {
                    Err(why) => format!("Lost {shown}: {why}."),
                    _ => format!("{shown} did not finish within {timeout:?} and was stopped."),
                });
            }
        }
    };
    let left = || deadline.saturating_duration_since(Instant::now());
    Ok(Finished {
        status,
        stdout: stdout.recv_timeout(left()).unwrap_or_default(),
        stderr: stderr.recv_timeout(left()).unwrap_or_default(),
    })
}

/// Runs one step to completion, for at most 10 s; a failure names it with
/// stderr's last line.
pub fn run(argv: &[String]) -> Result<String, String> {
    run_within(argv, Duration::from_secs(10))
}

fn run_within(argv: &[String], timeout: Duration) -> Result<String, String> {
    let shown = argv.join(" ");
    let output = finish(command(argv), &shown, timeout)?;
    match output.status.success() {
        true => Ok(output.stdout),
        false => {
            let last = output
                .stderr
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty());
            Err(format!(
                "{shown} failed ({}): {}",
                output.status,
                last.unwrap_or("no message").trim()
            ))
        }
    }
}

/// The full command for terminal `prefix` running `argv`: `open -a` runs a
/// `.command` script, `open … --args` and terminal binaries take `argv` itself.
fn launch_argv(prefix: &[String], argv: &[String]) -> Result<Vec<String>, String> {
    match prefix.first().map(String::as_str) {
        Some("open") if !prefix.iter().any(|word| word == "--args") => {
            Ok(wrap(prefix, &[script_file(argv)?]))
        }
        Some(_) => Ok(wrap(prefix, argv)),
        None => Err("No terminal to launch.".into()),
    }
}

/// Opens the terminal `prefix` running `argv`. `wait` blocks until it exits.
pub fn launch(
    prefix: &[String],
    argv: &[String],
    wait: bool,
    settings_file: &Path,
) -> Result<(), String> {
    if wait && prefix.first().is_some_and(|program| program == "open") {
        return Err(format!(
            "open cannot wait for the terminal to close: set \"terminal\" in {} to a terminal binary.",
            settings_file.display()
        ));
    }
    let full = launch_argv(prefix, argv)?;
    let mut child = command(&full)
        .stdin(Stdio::null())
        .spawn()
        .map_err(|why| format!("Cannot start {}: {why}.", full[0]))?;
    if !wait {
        std::thread::spawn(move || child.wait());
        return Ok(());
    }
    let status = child
        .wait()
        .map_err(|why| format!("Lost {}: {why}.", full[0]))?;
    match status.success() {
        true => Ok(()),
        false => Err(format!("{} exited with {status}.", full[0])),
    }
}

/// Writes the `.command` script for `argv` and returns its path.
fn script_file(argv: &[String]) -> Result<String, String> {
    let script = command_script(argv, |name| {
        which(name).map(|path| path.to_string_lossy().into_owned())
    })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let path = std::env::temp_dir().join(format!("ayeaye-{}-{nanos}.command", std::process::id()));
    let fail = |why: std::io::Error| format!("Cannot write {}: {why}.", path.display());
    let mut file = private_file(&path, 0o700).map_err(fail)?;
    std::io::Write::write_all(&mut file, script.as_bytes()).map_err(fail)?;
    Ok(path.to_string_lossy().into_owned())
}

/// A new file at `path` for Alex alone, created with `mode` (0600, or 0700
/// for a script); it fails when the path already exists.
pub(crate) fn private_file(path: &Path, mode: u32) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

/// The login shell's PATH ahead of this process's own. Without one (no
/// `$SHELL`, as in a macOS GUI launch, or it failed) Homebrew's directories
/// go ahead instead.
fn merge_path(login: Option<&str>, process: Option<&OsStr>) -> OsString {
    let mut path = OsString::from(
        login
            .filter(|login| !login.is_empty())
            .unwrap_or("/opt/homebrew/bin:/usr/local/bin"),
    );
    if let Some(process) = process.filter(|process| !process.is_empty()) {
        path.push(":");
        path.push(process);
    }
    path
}

/// PATH as Alex's login shell sets it, ahead of this process's, asked once:
/// an app started from a desktop or Finder gets a minimal PATH without tuios
/// or most terminals.
fn login_path() -> &'static OsString {
    static PATH: std::sync::OnceLock<OsString> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let login = std::env::var("SHELL")
            .ok()
            .and_then(|shell| shell_path(&shell));
        let process = match outside_appimage().iter().find(|(key, _)| key == "PATH") {
            Some((_, path)) => path.clone(),
            None => std::env::var_os("PATH"),
        };
        merge_path(login.as_deref(), process.as_deref())
    })
}

/// `shell -lc 'printf %s "$PATH"'`, killed after 3 s; outside the AppImage,
/// as a profile that appends to PATH would keep the mount entries.
fn shell_path(shell: &str) -> Option<String> {
    let command = outside_pane(&[shell.into(), "-lc".into(), r#"printf %s "$PATH""#.into()]);
    let output = finish(command, shell, Duration::from_secs(3)).ok()?;
    output.status.success().then_some(output.stdout)
}

/// `name` as a file on the login PATH, or `name` itself when it is a path.
pub(crate) fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        return Path::new(name).exists().then(|| name.into());
    }
    std::env::split_paths(login_path())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// The arguments `terminal_prefix` and `waiting_prefix` take, from this
/// machine: the setting, `$TERMINAL`, the OS and the login PATH.
fn on_this_machine<T>(
    settings: &Settings,
    settings_file: &Path,
    pick: impl FnOnce(Option<&str>, Option<&str>, bool, &Path, &dyn Fn(&str) -> bool) -> T,
) -> T {
    let env_terminal = std::env::var("TERMINAL").ok();
    pick(
        settings.terminal.as_deref(),
        env_terminal.as_deref(),
        cfg!(target_os = "macos"),
        settings_file,
        &|name| which(name).is_some(),
    )
}

/// The terminal Alex configured, or the first one installed.
pub fn resolve(settings: &Settings, settings_file: &Path) -> Result<Vec<String>, String> {
    on_this_machine(
        settings,
        settings_file,
        |setting, env, macos, file, found| terminal_prefix(setting, env, macos, file, found),
    )
}

/// The terminal Alex configured, or the first one installed, in a form
/// that blocks until its command exits.
pub fn resolve_waiting(settings: &Settings, settings_file: &Path) -> Result<Waiter, String> {
    on_this_machine(
        settings,
        settings_file,
        |setting, env, macos, file, found| waiting_prefix(setting, env, macos, file, found),
    )
}

/// One gesture: read settings, check the pane, resolve the terminal, focus
/// the pane (and open lazygit), then open the terminal attached. The page's
/// arguments are checked before any process runs, and nothing changes in
/// tuios until the terminal is known good.
pub fn open(settings_file: &Path, pane: &str, session: &str, lazygit: bool) -> Result<(), String> {
    let settings = crate::load_json::<Settings>(settings_file)?;
    let plan = plan(
        pane,
        session,
        lazygit,
        &settings,
        settings_file,
        || run(&argv(&["uname", "-n"])).map(|host| host.trim().to_string()),
        || host_names(&run(&argv(&["tuios", "hosts", "--json"]))?),
    )?;
    let prefix = resolve(&settings, settings_file)?;
    for step in &plan.tuios {
        run(step)?;
    }
    launch(&prefix, &plan.attach, false, settings_file)
}

/// One machines-view gesture: read settings, check the arguments, resolve
/// the terminal, then open it running the shell or session on `host`.
pub fn open_machine(settings_file: &Path, host: &str, kind: Kind) -> Result<(), String> {
    let settings = crate::load_json::<Settings>(settings_file)?;
    let shell = std::env::var("SHELL").ok();
    let command = machine_plan(
        host,
        kind,
        &settings,
        settings_file,
        shell.as_deref(),
        || run(&argv(&["uname", "-n"])).map(|host| host.trim().to_string()),
        || tuios_hosts(&run(&argv(&["tuios", "hosts", "--json"]))?),
    )?;
    let prefix = resolve(&settings, settings_file)?;
    launch(&prefix, &command, false, settings_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: &str = "1d138001-03ea-425a-b866-ceb3683f2e61";
    const SESSION: &str = "ayeaye-ayeaye-215-desktop";
    const CFG: &str = "/cfg/settings.json";

    fn settings(hosts: &[(&str, &str)]) -> Settings {
        Settings {
            terminal: None,
            editor: None,
            hosts: hosts
                .iter()
                .map(|(from, to)| (from.to_string(), to.to_string()))
                .collect(),
            ssh: HashMap::new(),
        }
    }

    fn plan_for(
        pane: &str,
        session: &str,
        lazygit: bool,
        hosts: &[(&str, &str)],
    ) -> Result<Plan, String> {
        plan(
            pane,
            session,
            lazygit,
            &settings(hosts),
            Path::new("/cfg/settings.json"),
            || Ok("cachy".into()),
            || Ok(vec!["workmac".to_string()]),
        )
    }

    #[test]
    fn a_local_pane_is_focused_then_attached() {
        let plan = plan_for(&format!("cachy/{WINDOW}"), SESSION, false, &[]).unwrap();
        assert_eq!(
            plan,
            Plan {
                tuios: vec![argv(&["tuios", "focus-window", "-s", SESSION, WINDOW])],
                attach: argv(&["tuios", "attach", SESSION]),
            }
        );
    }

    #[test]
    fn a_remote_pane_goes_through_tuios_host_addressing() {
        let target = format!("workmac:{SESSION}");
        let plan = plan_for(&format!("workmac/{WINDOW}"), SESSION, true, &[]).unwrap();
        assert_eq!(
            plan,
            Plan {
                tuios: vec![
                    argv(&["tuios", "focus-window", "-s", &target, WINDOW]),
                    argv(&["tuios", "new-window", "-s", &target, "lazygit", "lazygit"]),
                ],
                attach: argv(&["tuios", "attach", "--host", "workmac", SESSION]),
            }
        );
    }

    #[test]
    fn a_mapped_host_uses_its_tuios_name_or_local() {
        let pane = format!("archbtw/{WINDOW}");
        let local = plan_for(&pane, SESSION, false, &[("archbtw", "local")]).unwrap();
        assert_eq!(local.attach, argv(&["tuios", "attach", SESSION]));
        let remote = plan_for(&pane, SESSION, false, &[("archbtw", "workmac")]).unwrap();
        assert_eq!(
            remote.attach,
            argv(&["tuios", "attach", "--host", "workmac", SESSION])
        );
    }

    #[test]
    fn a_local_pane_never_asks_tuios_for_hosts() {
        let asked = std::cell::Cell::new(false);
        let plan = plan(
            &format!("cachy/{WINDOW}"),
            SESSION,
            false,
            &Settings::default(),
            Path::new("/cfg/settings.json"),
            || Ok("cachy".into()),
            || {
                asked.set(true);
                Ok(vec![])
            },
        )
        .unwrap();
        assert!(!asked.get(), "asked tuios for hosts");
        assert_eq!(plan.attach, argv(&["tuios", "attach", SESSION]));
    }

    #[test]
    fn a_bad_argument_is_refused_before_any_process_runs() {
        for (pane, session) in [
            ("cachy/nope", SESSION),
            (&format!("cachy/{WINDOW}") as &str, "-x"),
        ] {
            let why = plan(
                pane,
                session,
                false,
                &Settings::default(),
                Path::new("/cfg/settings.json"),
                || panic!("ran uname"),
                || panic!("ran tuios hosts"),
            )
            .unwrap_err();
            assert!(why.starts_with("Not a "), "{why}");
        }
    }

    #[test]
    fn an_unknown_host_names_both_fixes() {
        let why = plan_for(&format!("mini/{WINDOW}"), SESSION, false, &[]).unwrap_err();
        assert_eq!(
            why,
            "Unknown host mini: add it with tuios hosts add, or map it under hosts in /cfg/settings.json."
        );
    }

    #[test]
    fn every_malformed_argument_is_refused() {
        for (pane, session) in [
            (format!("cachy/{}", "ZZ138001-03ea"), SESSION.to_string()),
            (format!("cachy/{}", "1d13"), SESSION.to_string()),
            (WINDOW.to_string(), SESSION.to_string()),
            (format!("-x/{WINDOW}"), SESSION.to_string()),
            (format!("a;b/{WINDOW}"), SESSION.to_string()),
            (format!("cachy/{WINDOW}/x"), SESSION.to_string()),
            (format!("cachy/{WINDOW}"), "-x".to_string()),
            (format!("cachy/{WINDOW}"), "a;b".to_string()),
            (format!("cachy/{WINDOW}"), "w:s".to_string()),
            (format!("cachy/{WINDOW}"), String::new()),
        ] {
            assert!(
                plan_for(&pane, &session, false, &[]).is_err(),
                "{pane} {session}"
            );
        }
        // A mapping cannot smuggle a flag in either.
        assert!(
            plan_for(
                &format!("cachy2/{WINDOW}"),
                SESSION,
                false,
                &[("cachy2", "-x")]
            )
            .is_err()
        );
    }

    #[test]
    fn tuios_host_names_are_read_from_its_json() {
        let json = r#"{"hosts":[{"host":"workmac","addr":"workmac"}],"total":1}"#;
        assert_eq!(host_names(json).unwrap(), vec!["workmac".to_string()]);
        assert!(host_names("nope").is_err());
    }

    #[test]
    fn the_terminal_is_the_setting_then_env_then_the_first_installed() {
        let all = |_: &str| true;
        assert_eq!(
            terminal_prefix(Some("kitty"), Some("foot"), false, Path::new(CFG), all).unwrap(),
            argv(&["kitty"])
        );
        assert_eq!(
            terminal_prefix(None, Some("foot"), false, Path::new(CFG), all).unwrap(),
            argv(&["foot", "-e"])
        );
        let only = |name: &'static str| move |probe: &str| probe == name;
        assert_eq!(
            terminal_prefix(None, Some("foot"), false, Path::new(CFG), only("alacritty")).unwrap(),
            argv(&["alacritty", "-e"])
        );
        assert_eq!(
            terminal_prefix(None, None, false, Path::new(CFG), only("gnome-terminal")).unwrap(),
            argv(&["gnome-terminal", "--"])
        );
        assert_eq!(
            terminal_prefix(
                Some("/opt/ghostty/bin/ghostty"),
                None,
                false,
                Path::new(CFG),
                all
            )
            .unwrap(),
            argv(&["/opt/ghostty/bin/ghostty", "-e"])
        );
    }

    #[test]
    fn a_missing_terminal_is_a_readable_error() {
        let none = |_: &str| false;
        let why = terminal_prefix(Some("wezterm"), None, false, Path::new(CFG), none).unwrap_err();
        assert!(why.contains("Terminal wezterm not found"), "{why}");
        assert!(why.contains("/cfg/settings.json"), "{why}");
        let why = terminal_prefix(None, None, false, Path::new(CFG), none).unwrap_err();
        assert!(why.contains("No terminal found"), "{why}");
        assert!(why.contains("/cfg/settings.json"), "{why}");
    }

    #[test]
    fn macos_falls_back_to_iterm_then_terminal() {
        let iterm = |probe: &str| probe == "/Applications/iTerm.app";
        assert_eq!(
            terminal_prefix(None, None, true, Path::new(CFG), iterm).unwrap(),
            argv(&["open", "-a", "iTerm"])
        );
        assert_eq!(
            terminal_prefix(None, None, true, Path::new(CFG), |_: &str| false).unwrap(),
            argv(&["open", "-a", "Terminal"])
        );
    }

    #[test]
    fn macos_opens_ghostty_through_its_app_bundle() {
        let ghostty = argv(&["open", "-na", "Ghostty.app", "--args", "-e"]);
        let only = |probe: &str| probe == "ghostty";
        assert_eq!(
            terminal_prefix(None, None, true, Path::new(CFG), only).unwrap(),
            ghostty
        );
        assert_eq!(
            terminal_prefix(
                Some("/Applications/Ghostty.app/Contents/MacOS/ghostty"),
                None,
                true,
                Path::new(CFG),
                |_: &str| true
            )
            .unwrap(),
            ghostty
        );
        assert_eq!(
            launch_argv(&ghostty, &argv(&["tuios", "attach", "s"])).unwrap(),
            argv(&[
                "open",
                "-na",
                "Ghostty.app",
                "--args",
                "-e",
                "tuios",
                "attach",
                "s"
            ])
        );
        // Off macOS the binary itself takes -e.
        assert_eq!(
            terminal_prefix(None, None, false, Path::new(CFG), only).unwrap(),
            argv(&["ghostty", "-e"])
        );
    }

    #[test]
    fn open_cannot_pretend_to_wait() {
        for prefix in [
            argv(&["open", "-a", "Terminal"]),
            argv(&["open", "-na", "Ghostty.app", "--args", "-e"]),
        ] {
            let why = launch(&prefix, &argv(&["true"]), true, Path::new(CFG)).unwrap_err();
            assert!(why.contains("cannot wait"), "{why}");
            assert!(why.contains("/cfg/settings.json"), "{why}");
        }
    }

    /// `vars` after the AppImage runtime, the gtk hook and AppRun ran, by the
    /// formats in linuxdeploy's AppRun and hook, with `A` for the mount.
    fn after_apprun(user: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        let get = |key: &str| {
            user.iter()
                .find(|(name, _)| *name == key)
                .map_or("", |(_, value)| *value)
        };
        let hook_xdg = format!("A/usr/share:/usr/share:{}", get("XDG_DATA_DIRS"));
        let mut env: Vec<(String, String)> = user
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        env.retain(|(key, _)| {
            !matches!(
                &key[..],
                "PATH" | "XDG_DATA_DIRS" | "PYTHONPATH" | "PERLLIB"
            )
        });
        for (key, value) in [
            ("APPDIR", "A".to_string()),
            ("APPIMAGE", "/home/a/Apps/ayeaye.AppImage".into()),
            ("ARGV0", "ayeaye.AppImage".into()),
            ("OWD", "/home/a".into()),
            ("TARGET_APPIMAGE", "/home/a/Apps/ayeaye.AppImage".into()),
            ("REDIRECT_APPIMAGE", "1".into()),
            ("GTK_DATA_PREFIX", "A".into()),
            ("GTK_THEME", "Adwaita:dark".into()),
            ("GTK_EXE_PREFIX", "A//usr".into()),
            ("GTK_PATH", "A//usr/lib/gtk-3.0".into()),
            (
                "GDK_PIXBUF_MODULE_FILE",
                "A//usr/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache".into(),
            ),
            ("PYTHONHOME", "A/usr/".into()),
            ("PYTHONDONTWRITEBYTECODE", "1".into()),
            (
                "PATH",
                format!(
                    "A/usr/bin/:A/usr/sbin/:A/usr/games/:A/bin/:A/sbin/:{}",
                    get("PATH")
                ),
            ),
            (
                "LD_LIBRARY_PATH",
                "A/usr/lib/:A/usr/lib/x86_64-linux-gnu/:A/lib64/:".into(),
            ),
            (
                "PYTHONPATH",
                format!("A/usr/share/pyshared/:{}", get("PYTHONPATH")),
            ),
            (
                "PERLLIB",
                format!("A/usr/share/perl5/:A/usr/lib/perl5/:{}", get("PERLLIB")),
            ),
            ("GIO_MODULE_DIR", "A//usr/lib/gio/modules".into()),
            ("XDG_DATA_DIRS", format!("A/usr/share/:{hook_xdg}")),
            (
                "GSETTINGS_SCHEMA_DIR",
                "A/usr/share/glib-2.0/schemas/:A//usr/share/glib-2.0/schemas".into(),
            ),
        ] {
            env.push((key.into(), value));
        }
        let mount = "/tmp/.mount_ayeayeX";
        env.into_iter()
            .map(|(key, value)| {
                let value = value.split(':').map(|entry| match entry.strip_prefix('A') {
                    Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                        format!("{mount}{rest}")
                    }
                    _ => entry.to_string(),
                });
                (key.into(), value.collect::<Vec<_>>().join(":").into())
            })
            .collect()
    }

    /// The user's environment back from `appimage_undone`.
    fn undone(user: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut env = after_apprun(user);
        for (key, value) in appimage_undone(env.clone(), OsStr::new("/tmp/.mount_ayeayeX")) {
            env.retain(|(name, _)| *name != key);
            if let Some(value) = value {
                env.push((key, value));
            }
        }
        let mut env: Vec<(String, String)> = env
            .into_iter()
            .map(|(key, value)| (key.into_string().unwrap(), value.into_string().unwrap()))
            .collect();
        env.sort();
        env
    }

    fn sorted(vars: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut vars: Vec<_> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        vars.sort();
        vars
    }

    #[test]
    fn a_child_of_the_appimage_gets_the_environment_it_started_in() {
        let user = [
            // An empty entry the user put in the middle stays.
            ("PATH", "/home/a/bin::/usr/bin"),
            ("EDITOR", "nvim"),
            ("PERLLIB", "/home/a/perl"),
            ("PYTHONPATH", "/home/a/py"),
            ("XDG_DATA_DIRS", "/usr/share:/var/lib/flatpak/exports/share"),
            // A sibling mount is not this one.
            ("NOTES", "/tmp/.mount_ayeayeXY/notes"),
        ];
        assert_eq!(undone(&user), sorted(&user));
    }

    #[test]
    fn a_list_the_user_never_set_is_removed_again() {
        let user = [("PATH", "/usr/bin"), ("HOME", "/home/a")];
        assert_eq!(undone(&user), sorted(&user));
    }

    #[test]
    fn without_mount_entries_nothing_changes() {
        let vars = [("PATH".into(), "/usr/bin:/tmp/.mount_other/bin".into())];
        assert!(appimage_undone(vars, OsStr::new("/tmp/.mount_ayeayeX")).is_empty());
    }

    #[test]
    fn the_login_path_goes_ahead_of_the_process_path() {
        let process = Some(OsStr::new("/usr/bin:/bin"));
        assert_eq!(
            merge_path(Some("/home/user/.local/bin:/usr/bin"), process),
            OsString::from("/home/user/.local/bin:/usr/bin:/usr/bin:/bin")
        );
        assert_eq!(
            merge_path(None, process),
            OsString::from("/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
        );
        assert_eq!(
            merge_path(Some(""), None),
            OsString::from("/opt/homebrew/bin:/usr/local/bin")
        );
    }

    #[test]
    fn the_login_path_comes_from_printf_in_a_login_shell() {
        // The bare PATH value, not `env` output to parse.
        let path = shell_path("sh").unwrap();
        assert!(!path.is_empty() && !path.contains('\n'), "{path:?}");
        assert!(!path.starts_with("PATH="), "{path:?}");
        assert!(
            std::env::split_paths(&path).any(|dir| dir.join("sh").is_file()),
            "{path:?}"
        );
        assert_eq!(shell_path("/no/such/shell"), None);
    }

    #[test]
    fn a_step_that_hangs_is_stopped_and_named() {
        let started = Instant::now();
        let why = run_within(&argv(&["sleep", "30"]), Duration::from_millis(200)).unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(why, "sleep 30 did not finish within 200ms and was stopped.");
        assert_eq!(
            run_within(&argv(&["echo", "hi"]), Duration::from_secs(5)).unwrap(),
            "hi\n"
        );
        let why = run_within(
            &argv(&["sh", "-c", "echo nope >&2; exit 3"]),
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(why.ends_with(": nope"), "{why}");
    }

    #[test]
    fn the_script_file_is_private_from_creation() {
        use std::os::unix::fs::PermissionsExt;
        let path = script_file(&argv(&["true"])).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn the_macos_script_quotes_every_word() {
        let which = |name: &str| (name == "tuios").then(|| "/opt/homebrew/bin/tuios".to_string());
        let script = command_script(&argv(&["tuios", "attach", "it's; rm -rf ~"]), which);
        assert_eq!(
            script.unwrap(),
            "#!/bin/sh\nrm -f -- \"$0\"\nexec '/opt/homebrew/bin/tuios' 'attach' 'it'\\''s; rm -rf ~'\n"
        );
        let why = command_script(&argv(&["nope"]), which).unwrap_err();
        assert!(why.contains("Cannot find nope on your login PATH"), "{why}");
    }

    #[test]
    fn the_terminal_setting_carries_arguments() {
        let all = |_: &str| true;
        let prefix =
            |setting: &str| terminal_prefix(Some(setting), None, false, Path::new(CFG), all);
        assert_eq!(
            prefix("kitty --single-instance").unwrap(),
            argv(&["kitty", "--single-instance"])
        );
        assert_eq!(
            prefix("wezterm start --").unwrap(),
            argv(&["wezterm", "start", "--"])
        );
        assert_eq!(
            prefix("alacritty --class 'my term'").unwrap(),
            argv(&["alacritty", "--class", "my term", "-e"])
        );
        assert_eq!(prefix("foot -e").unwrap(), argv(&["foot", "-e"]));
        // Only the program is looked up.
        let only_kitty = |probe: &str| probe == "kitty";
        assert!(terminal_prefix(Some("kitty -1"), None, false, Path::new(CFG), only_kitty).is_ok());
        // Blank means unset.
        assert_eq!(
            terminal_prefix(Some("  "), None, false, Path::new(CFG), only_kitty).unwrap(),
            argv(&["kitty"])
        );
    }

    #[test]
    fn an_unbalanced_quote_in_the_setting_is_refused() {
        for macos in [false, true] {
            let why = terminal_prefix(Some("kitty 'x"), None, macos, Path::new(CFG), |_: &str| {
                true
            })
            .unwrap_err();
            assert!(why.contains("/cfg/settings.json"), "{why}");
            assert!(why.contains("quote"), "{why}");
            let why = waiting_prefix(Some("kitty \"x"), None, macos, Path::new(CFG), |_: &str| {
                true
            })
            .unwrap_err();
            assert!(why.contains("/cfg/settings.json"), "{why}");
        }
    }

    fn waiting(setting: Option<&str>, macos: bool, found: impl Fn(&str) -> bool) -> Waiter {
        waiting_prefix(setting, None, macos, Path::new(CFG), found).unwrap()
    }

    #[test]
    fn linux_terminals_get_their_wait_flags() {
        let all = |_: &str| true;
        let only = |name: &'static str| move |probe: &str| probe == name;
        let cases = [
            (
                None,
                only("gnome-terminal"),
                argv(&["gnome-terminal", "--wait", "--"]),
            ),
            (
                None,
                only("ghostty"),
                argv(&["ghostty", "--gtk-single-instance=false", "-e"]),
            ),
            (None, only("kitty"), argv(&["kitty"])),
            (None, only("alacritty"), argv(&["alacritty", "-e"])),
        ];
        for (setting, found, want) in cases {
            assert_eq!(waiting(setting, false, found), Waiter::Terminal(want));
        }
        for (setting, want) in [
            (
                "kitty --single-instance",
                argv(&[
                    "kitty",
                    "--wait-for-single-instance-window-close",
                    "--single-instance",
                ]),
            ),
            (
                "wezterm start --",
                argv(&["wezterm", "start", "--always-new-process", "--"]),
            ),
            (
                "gnome-terminal --wait",
                argv(&["gnome-terminal", "--wait", "--"]),
            ),
            ("konsole", argv(&["konsole", "--nofork", "-e"])),
            // -x runs the rest as argv; -e would take one command string.
            (
                "xfce4-terminal",
                argv(&["xfce4-terminal", "--disable-server", "-x"]),
            ),
        ] {
            assert_eq!(
                waiting(Some(setting), false, all),
                Waiter::Terminal(want),
                "{setting}"
            );
        }
        let why = waiting_prefix(None, None, false, Path::new(CFG), |_: &str| false).unwrap_err();
        assert!(why.contains("No terminal found"), "{why}");
    }

    #[test]
    fn macos_waits_on_a_bundle_binary_in_the_foreground() {
        const GHOSTTY: &str = "/Applications/Ghostty.app/Contents/MacOS/ghostty";
        const KITTY: &str = "/Applications/kitty.app/Contents/MacOS/kitty";
        const ALACRITTY: &str = "/Applications/Alacritty.app/Contents/MacOS/alacritty";
        // On macOS Ghostty and kitty outlive their last window without these.
        const QUIT_GHOSTTY: &str = "--quit-after-last-window-closed=true";
        const QUIT_KITTY: &str = "macos_quit_when_last_window_closed=yes";
        let only = |name: &'static str| move |probe: &str| probe == name;
        assert_eq!(
            waiting(None, true, only(GHOSTTY)),
            Waiter::Terminal(argv(&[GHOSTTY, QUIT_GHOSTTY, "-e"]))
        );
        assert_eq!(
            waiting(None, true, only(KITTY)),
            Waiter::Terminal(argv(&[KITTY, "-o", QUIT_KITTY]))
        );
        assert_eq!(
            waiting(None, true, only(ALACRITTY)),
            Waiter::Terminal(argv(&[ALACRITTY, "-e"]))
        );
        // iTerm and Terminal cannot block.
        let apps = |probe: &str| probe == "/Applications/iTerm.app";
        assert_eq!(waiting(None, true, apps), Waiter::OpenText);
        // The setting comes first; a bare ghostty means its bundle binary.
        let all = |_: &str| true;
        assert_eq!(
            waiting(Some("ghostty"), true, all),
            Waiter::Terminal(argv(&[GHOSTTY, QUIT_GHOSTTY, "-e"]))
        );
        assert_eq!(
            waiting(Some("kitty"), true, all),
            Waiter::Terminal(argv(&["kitty", "-o", QUIT_KITTY]))
        );
        // A flag already in the setting is not added twice.
        assert_eq!(
            waiting(
                Some("kitty -o macos_quit_when_last_window_closed=yes"),
                true,
                all
            ),
            Waiter::Terminal(argv(&["kitty", "-o", QUIT_KITTY]))
        );
        // A single-instance kitty may be the instance, so it needs both.
        assert_eq!(
            waiting(Some("kitty --single-instance"), true, all),
            Waiter::Terminal(argv(&[
                "kitty",
                "--wait-for-single-instance-window-close",
                "-o",
                QUIT_KITTY,
                "--single-instance"
            ]))
        );
        assert_eq!(
            waiting(Some("/opt/homebrew/bin/alacritty"), true, all),
            Waiter::Terminal(argv(&["/opt/homebrew/bin/alacritty", "-e"]))
        );
        let why =
            waiting_prefix(Some("wezterm"), None, true, Path::new(CFG), only(KITTY)).unwrap_err();
        assert!(why.contains("Terminal wezterm not found"), "{why}");
        // launch itself still refuses to wait on open.
        assert!(
            launch(
                &argv(&["open", "-a", "Terminal"]),
                &argv(&["true"]),
                true,
                Path::new(CFG)
            )
            .is_err()
        );
    }

    #[test]
    fn wrap_puts_the_argv_after_the_prefix() {
        assert_eq!(
            wrap(&argv(&["ghostty", "-e"]), &argv(&["tuios", "attach", "s"])),
            argv(&["ghostty", "-e", "tuios", "attach", "s"])
        );
    }

    fn workmac() -> Vec<TuiosHost> {
        vec![TuiosHost {
            host: "workmac".into(),
            addr: "workmac.lan".into(),
        }]
    }

    fn machine_for(host: &str, kind: Kind, settings: &Settings) -> Result<Vec<String>, String> {
        machine_plan(
            host,
            kind,
            settings,
            Path::new(CFG),
            Some("/usr/bin/fish"),
            || Ok("cachy".into()),
            || Ok(workmac()),
        )
    }

    fn session(create: bool) -> Kind<'static> {
        Kind::Session {
            session: SESSION,
            create,
        }
    }

    #[test]
    fn a_session_attaches_locally_or_through_tuios_host_addressing() {
        let none = Settings::default();
        assert_eq!(
            machine_for("cachy", session(false), &none).unwrap(),
            argv(&["tuios", "attach", SESSION])
        );
        assert_eq!(
            machine_for("cachy", session(true), &none).unwrap(),
            argv(&["tuios", "attach", "-c", SESSION])
        );
        assert_eq!(
            machine_for("workmac", session(false), &none).unwrap(),
            argv(&["tuios", "attach", "--host", "workmac", SESSION])
        );
        assert_eq!(
            machine_for("workmac", session(true), &none).unwrap(),
            argv(&["tuios", "attach", "--host", "workmac", "-c", SESSION])
        );
        assert_eq!(
            machine_for(
                "archbtw",
                session(false),
                &settings(&[("archbtw", "local")])
            )
            .unwrap(),
            argv(&["tuios", "attach", SESSION])
        );
    }

    #[test]
    fn a_bad_machine_argument_is_refused_before_any_process_runs() {
        let bad = [
            ("cachy", "a:b"),
            ("cachy", "-x"),
            ("cachy", ""),
            ("-x", SESSION),
            ("", SESSION),
        ];
        for (host, name) in bad {
            for kind in [
                Kind::Session {
                    session: name,
                    create: false,
                },
                Kind::Session {
                    session: name,
                    create: true,
                },
            ] {
                let why = machine_plan(
                    host,
                    kind,
                    &Settings::default(),
                    Path::new(CFG),
                    None,
                    || panic!("ran uname"),
                    || panic!("ran tuios hosts"),
                )
                .unwrap_err();
                assert!(why.starts_with("Not a "), "{host} {name}: {why}");
            }
        }
        let why = machine_plan(
            "-x",
            Kind::Shell,
            &Settings::default(),
            Path::new(CFG),
            None,
            || panic!("ran uname"),
            || panic!("ran tuios hosts"),
        )
        .unwrap_err();
        assert_eq!(why, "Not a host name: \"-x\".");
    }

    #[test]
    fn an_unknown_machine_names_both_fixes() {
        for kind in [Kind::Shell, session(false)] {
            assert_eq!(
                machine_for("mini", kind, &Settings::default()).unwrap_err(),
                "Unknown host mini: add it with tuios hosts add, or map it under hosts in /cfg/settings.json."
            );
        }
    }

    #[test]
    fn a_local_shell_is_the_login_shell_else_sh() {
        assert_eq!(
            machine_for("cachy", Kind::Shell, &Settings::default()).unwrap(),
            argv(&["/usr/bin/fish", "-l"])
        );
        for shell in [None, Some("fish"), Some("")] {
            let command = machine_plan(
                "cachy",
                Kind::Shell,
                &Settings::default(),
                Path::new(CFG),
                shell,
                || Ok("cachy".into()),
                || panic!("ran tuios hosts"),
            )
            .unwrap();
            assert_eq!(command, argv(&["/bin/sh", "-l"]), "{shell:?}");
        }
    }

    #[test]
    fn a_remote_shell_is_ssh_to_the_setting_else_the_tuios_addr() {
        assert_eq!(
            machine_for("workmac", Kind::Shell, &Settings::default()).unwrap(),
            argv(&["ssh", "workmac.lan"])
        );
        let mut settings = Settings::default();
        settings.ssh.insert("workmac".into(), "work".into());
        assert_eq!(
            machine_for("workmac", Kind::Shell, &settings).unwrap(),
            argv(&["ssh", "work"])
        );
    }

    #[test]
    fn a_remote_shell_takes_a_user_at_host_addr() {
        let command = machine_plan(
            "workmac",
            Kind::Shell,
            &Settings::default(),
            Path::new(CFG),
            None,
            || Ok("cachy".into()),
            || {
                Ok(vec![TuiosHost {
                    host: "workmac".into(),
                    addr: "gaurav@buildbox".into(),
                }])
            },
        )
        .unwrap();
        assert_eq!(command, argv(&["ssh", "gaurav@buildbox"]));
    }

    #[test]
    fn a_bad_ssh_alias_is_refused_naming_the_settings_file() {
        for alias in ["-oProxyCommand=x", "a@", "@b", "a@b@c", "-x@b", "a@-oX"] {
            let mut settings = Settings::default();
            settings.ssh.insert("workmac".into(), alias.into());
            let why = machine_for("workmac", Kind::Shell, &settings).unwrap_err();
            assert!(
                why.contains("Not an ssh alias for workmac"),
                "{alias}: {why}"
            );
            assert!(why.contains("/cfg/settings.json"), "{why}");
        }
    }

    #[test]
    fn tuios_hosts_carry_their_addr() {
        let json = r#"{"hosts":[{"host":"workmac","addr":"w.lan","cores":14}],"total":1}"#;
        let hosts = tuios_hosts(json).unwrap();
        assert_eq!(
            (hosts[0].host.as_str(), hosts[0].addr.as_str()),
            ("workmac", "w.lan")
        );
    }
}
