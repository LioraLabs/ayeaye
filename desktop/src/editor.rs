//! Ctrl-I: a draft goes through Alex's own editor and comes back.
//!
//! The page sends only the agent, the text and the caret line, all checked
//! here. The draft lives in a private file for the length of one call, and
//! every process gets its words as argv, never through a shell.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::terminal::{self, Waiter, basename, private_file, setting_words};

/// The longest draft the editor round trip takes.
const MAX_TEXT: usize = 256 * 1024;

/// `agent` reduced to `[a-z0-9-]{1,40}` for the file name: each run of
/// other characters becomes one dash, and no dash ends it.
fn slug(agent: &str) -> String {
    let mut slug = String::new();
    for c in agent.chars().map(|c| c.to_ascii_lowercase()) {
        match c {
            'a'..='z' | '0'..='9' => slug.push(c),
            _ if !slug.is_empty() && !slug.ends_with('-') => slug.push('-'),
            _ => {}
        }
        if slug.len() == 40 {
            break;
        }
    }
    slug.trim_end_matches('-').to_string()
}

/// The page's arguments checked: the agent's slug, or what is wrong.
fn checked(agent: &str, text: &str, line: u32) -> Result<String, String> {
    if text.len() > MAX_TEXT {
        return Err(format!(
            "The draft is {} KiB; the editor takes at most 256 KiB.",
            text.len().div_ceil(1024)
        ));
    }
    if line == 0 {
        return Err("Line numbers start at 1, not 0.".into());
    }
    match slug(agent) {
        slug if slug.is_empty() => Err(format!(
            "Not an agent name: {:?}.",
            agent.chars().take(40).collect::<String>()
        )),
        slug => Ok(slug),
    }
}

/// The editor's words: the `editor` setting, then `$VISUAL`, then
/// `$EDITOR`, each split like shell words, else `nvim`.
fn editor_words(
    setting: Option<&str>,
    visual: Option<&str>,
    env_editor: Option<&str>,
    settings_file: &Path,
) -> Result<Vec<String>, String> {
    let sources = [
        (
            setting,
            format!("\"editor\" in {}", settings_file.display()),
        ),
        (visual, "$VISUAL".into()),
        (env_editor, "$EDITOR".into()),
    ];
    for (value, source) in sources {
        if let Some(words) = setting_words(value, &source)? {
            return Ok(words);
        }
    }
    Ok(vec!["nvim".into()])
}

/// `editor` with its program as the absolute path `which` finds, so the
/// trampoline starts it without looking anything up.
fn located(
    mut editor: Vec<String>,
    settings_file: &Path,
    which: impl Fn(&str) -> Option<PathBuf>,
) -> Result<Vec<String>, String> {
    let path = which(&editor[0]).ok_or_else(|| {
        format!(
            "Editor {} not found on your login PATH: install it or set \"editor\" in {}.",
            editor[0],
            settings_file.display()
        )
    })?;
    editor[0] = utf8(&path)?;
    Ok(editor)
}

/// A GUI editor told to wait: it blocks until the file is closed, so it
/// runs directly and its own exit status counts.
fn waits_itself(editor: &[String]) -> bool {
    let flags: &[&str] = match basename(&editor[0]) {
        "code" | "codium" | "subl" | "zed" => &["-w", "--wait"],
        "mvim" | "gvim" => &["-f", "--nofork"],
        "vimr" => &["--wait"],
        _ => return false,
    };
    editor[1..]
        .iter()
        .any(|word| flags.contains(&word.as_str()))
}

/// Deletes its files when dropped, so every return, error or panic leaves none.
struct Remove(Vec<PathBuf>);

impl Drop for Remove {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// `dir`, made and kept readable by Alex alone.
fn private_dir(dir: &Path) -> Result<(), String> {
    let fail = |why: std::io::Error| format!("Cannot use {}: {why}.", dir.display());
    fs::create_dir_all(dir).map_err(fail)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(fail)?;
    }
    Ok(())
}

/// Writes `text` to the first free `<dir>/ayeaye-<slug>-<n>.md`, created
/// 0600, its path handed to `made` before anything is written.
fn new_draft(dir: &Path, slug: &str, text: &str, made: &mut Remove) -> Result<PathBuf, String> {
    for n in 1..1000 {
        let path = dir.join(format!("ayeaye-{slug}-{n}.md"));
        let fail = |why: std::io::Error| format!("Cannot write {}: {why}.", path.display());
        let mut file = match private_file(&path, 0o600) {
            Ok(file) => file,
            Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(why) => return Err(fail(why)),
        };
        made.0.push(path.clone());
        file.write_all(text.as_bytes()).map_err(fail)?;
        return Ok(path);
    }
    Err(format!(
        "Cannot make a draft file in {}: ayeaye-{slug}-1..999.md all exist.",
        dir.display()
    ))
}

fn utf8(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| format!("Cannot pass {} to the editor: not UTF-8.", path.display()))
}

/// The trampoline the terminal runs: this binary records the editor's exit
/// status, which terminals do not pass on. Every word is its own argv element.
fn trampoline_argv(exe: &Path, status: &Path, editor: &[String]) -> Result<Vec<String>, String> {
    let mut argv = vec![
        utf8(exe)?,
        "--edit-status".into(),
        utf8(status)?,
        "--".into(),
    ];
    argv.extend_from_slice(editor);
    Ok(argv)
}

/// The edited text, or None when it is the draft unchanged or blank. The
/// one newline an editor adds is dropped when the draft had none.
fn read_back(old: &str, mut new: String) -> Option<String> {
    if !old.ends_with('\n') && new.ends_with('\n') {
        new.pop();
    }
    (new != old && !new.trim().is_empty()).then_some(new)
}

/// What the trampoline recorded, when it recorded a number.
fn recorded(status: &Path) -> Option<i32> {
    fs::read_to_string(status).ok()?.trim().parse().ok()
}

/// The exit code the trampoline records when the editor cannot start.
const CANNOT_START: i32 = 127;

/// One Ctrl-I: `text` goes to a private draft file, `editor` edits it, and
/// the result comes back only on exit 0 with changed, non-blank text.
///
/// A GUI editor that waits runs directly; any other runs in `waiter`'s
/// terminal through the trampoline. `run(prefix, argv)` runs `argv` to its
/// end, in the terminal `prefix` unless it is empty, and says whether it
/// exited 0. The draft and status files are gone when this returns, and
/// errors name `settings_file` where a setting is the fix.
#[allow(clippy::too_many_arguments)] // the seam: where, the page's three, then what tests inject
pub fn edit(
    dir: &Path,
    settings_file: &Path,
    agent: &str,
    text: &str,
    line: u32,
    editor: &[String],
    waiter: impl FnOnce() -> Result<Waiter, String>,
    run: impl FnOnce(&[String], &[String]) -> Result<bool, String>,
) -> Result<Option<String>, String> {
    let slug = checked(agent, text, line)?;
    let direct = waits_itself(editor);
    let waiter = match direct {
        true => None,
        false => Some(waiter()?),
    };
    private_dir(dir)?;
    let mut made = Remove(Vec::new());
    let draft = new_draft(dir, &slug, text, &mut made)?;
    let mut argv = editor.to_vec();
    if matches!(basename(&editor[0]), "vim" | "nvim") {
        argv.push(format!("+{line}"));
    }
    argv.push(utf8(&draft)?);
    let saved = match waiter {
        None => run(&[], &argv)?,
        Some(Waiter::OpenText) => run(&[], &["open".into(), "-nWt".into(), utf8(&draft)?])?,
        Some(Waiter::Terminal(prefix)) => {
            let status = draft.with_extension("status");
            let _ = fs::remove_file(&status); // left by a crash; the draft's name was free
            private_file(&status, 0o600)
                .map_err(|why| format!("Cannot write {}: {why}.", status.display()))?;
            made.0.push(status.clone());
            let exe = std::env::current_exe()
                .map_err(|why| format!("Cannot find this program to wait on the editor: {why}."))?;
            let ran = run(&prefix, &trampoline_argv(&exe, &status, &argv)?);
            // The status file is the editor's word; the terminal's is only
            // needed when the editor never got to record one.
            let settings_file = settings_file.display();
            match (recorded(&status), ran) {
                (Some(CANNOT_START), _) => {
                    return Err(format!(
                        "{} could not start: install it, or set \"editor\" in {settings_file}.",
                        editor[0]
                    ));
                }
                (Some(code), _) => code == 0,
                (None, Err(why)) => return Err(why),
                (None, Ok(_)) => {
                    return Err(format!(
                        "{} returned before the editor finished: it hands off to a running instance. Set \"terminal\" in {settings_file} to one that waits.",
                        prefix[0]
                    ));
                }
            }
        }
    };
    if !saved {
        return Ok(None);
    }
    let back = fs::read_to_string(&draft)
        .map_err(|why| format!("Cannot read the edited draft {}: {why}.", draft.display()))?;
    Ok(read_back(text, back))
}

/// Runs `argv` here with this terminal's stdio; true when it exits 0.
fn run_here(argv: &[String]) -> Result<bool, String> {
    terminal::command(argv)
        .status()
        .map(|status| status.success())
        .map_err(|why| format!("Cannot start {}: {why}.", argv[0]))
}

/// `edit_draft`: checks the page's arguments before reading settings or
/// starting anything, then edits with Alex's configured editor and terminal.
/// Drafts go in `<cache_dir>/drafts/`, which alone is made 0700.
pub fn open(
    cache_dir: &Path,
    settings_file: &Path,
    agent: &str,
    text: &str,
    line: u32,
) -> Result<Option<String>, String> {
    checked(agent, text, line)?;
    let settings = crate::load_json::<terminal::Settings>(settings_file)?;
    let env = |key| std::env::var(key).ok();
    let editor = editor_words(
        settings.editor.as_deref(),
        env("VISUAL").as_deref(),
        env("EDITOR").as_deref(),
        settings_file,
    )?;
    let editor = located(editor, settings_file, terminal::which)?;
    edit(
        &cache_dir.join("drafts"),
        settings_file,
        agent,
        text,
        line,
        &editor,
        || terminal::resolve_waiting(&settings, settings_file),
        |prefix, argv| match prefix.is_empty() {
            true => run_here(argv),
            false => terminal::launch(prefix, argv, true, settings_file).map(|()| true),
        },
    )
}

/// Records the editor's exit code in `status_file` (made 0600 by `edit`;
/// only written here), nonzero when it cannot start or is killed, and
/// returns it. The editor shares this terminal's stdio; `open` already
/// made argv[0] an absolute path, so nothing is looked up here.
pub fn record_status(status_file: &Path, argv: &[String]) -> i32 {
    let code = match terminal::outside_pane(argv).status() {
        Ok(status) => status.code().unwrap_or(128),
        Err(why) => {
            eprintln!("ayeaye-desktop: cannot start {}: {why}", argv[0]);
            CANNOT_START
        }
    };
    let written = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(status_file)
        .and_then(|mut file| file.write_all(code.to_string().as_bytes()));
    if let Err(why) = written {
        eprintln!(
            "ayeaye-desktop: cannot record the editor's exit in {}: {why}",
            status_file.display()
        );
    }
    code
}

/// `<exe> --edit-status <status file> -- <editor argv…>`, as main() gets it.
pub fn trampoline(args: &[String]) -> i32 {
    match args {
        [_, flag, status, dash, editor @ ..]
            if flag == "--edit-status" && dash == "--" && !editor.is_empty() =>
        {
            record_status(Path::new(status), editor)
        }
        _ => {
            eprintln!("ayeaye-desktop: usage: --edit-status <status file> -- <editor> <args…>");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const CFG: &str = "/cfg/settings.json";

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    /// A fresh, not yet created directory for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ayeaye-editor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn left_in(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A stub editor: `sh -c <body>` with the draft file as `$1`.
    fn stub(body: &str) -> Vec<String> {
        words(&["sh", "-c", body, "stub"])
    }

    #[cfg(unix)]
    fn mode(path: &str) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// The terminal "term" without a terminal: its argv is the trampoline,
    /// run in this process. Records the draft's and status file's modes.
    fn in_term(
        modes: &RefCell<Vec<u32>>,
    ) -> impl FnOnce(&[String], &[String]) -> Result<bool, String> + '_ {
        move |prefix, argv| {
            assert_eq!(prefix, ["term"]);
            #[cfg(unix)]
            modes
                .borrow_mut()
                .extend([mode(argv.last().unwrap()), mode(&argv[2])]);
            Ok(trampoline(argv) == 0)
        }
    }

    fn term() -> Result<Waiter, String> {
        Ok(Waiter::Terminal(words(&["term"])))
    }

    fn edit_with(dir: &Path, text: &str, editor: &[String]) -> Result<Option<String>, String> {
        let modes = RefCell::new(Vec::new());
        let result = edit(
            dir,
            Path::new(CFG),
            "cachy/4eb1b62f",
            text,
            1,
            editor,
            term,
            in_term(&modes),
        );
        #[cfg(unix)]
        assert_eq!(
            *modes.borrow(),
            [0o600, 0o600],
            "draft and status while editing"
        );
        result
    }

    #[test]
    fn a_rewritten_draft_comes_back_and_its_files_are_gone() {
        let dir = scratch("round");
        let editor = stub(r#"grep -qx old "$1" && printf 'new text\n' > "$1""#);
        assert_eq!(
            edit_with(&dir, "old", &editor).unwrap().as_deref(),
            Some("new text")
        );
        assert_eq!(left_in(&dir), Vec::<String>::new());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
    }

    #[test]
    fn a_nonzero_exit_keeps_the_draft_even_when_the_file_changed() {
        let dir = scratch("cq");
        let editor = stub(r#"printf 'new\n' > "$1"; exit 1"#);
        assert_eq!(edit_with(&dir, "old", &editor).unwrap(), None);
        assert_eq!(left_in(&dir), Vec::<String>::new());
    }

    #[test]
    fn an_unchanged_or_blanked_file_gives_nothing() {
        let dir = scratch("same");
        for body in [":", r#"printf 'old\n' > "$1""#, r#"printf ' \n\n' > "$1""#] {
            assert_eq!(edit_with(&dir, "old", &stub(body)).unwrap(), None, "{body}");
        }
        assert_eq!(left_in(&dir), Vec::<String>::new());
    }

    /// `cache` with a settings.json holding `settings`, for `open`.
    fn with_settings(cache: &Path, settings: &str) -> PathBuf {
        fs::create_dir_all(cache).unwrap();
        let file = cache.join("settings.json");
        fs::write(&file, settings).unwrap();
        file
    }

    #[cfg(unix)]
    #[test]
    fn open_keeps_drafts_in_a_private_drafts_dir_and_leaves_the_cache_dir_alone() {
        use std::os::unix::fs::PermissionsExt;
        let cache = scratch("open");
        let code = cache.join("code");
        let file = with_settings(&cache, &format!(r#"{{"editor": "{} -w"}}"#, code.display()));
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o755)).unwrap();
        // A GUI editor that waits runs directly: no terminal is involved.
        let drafts = cache.join("drafts");
        fs::write(
            &code,
            format!(
                "#!/bin/sh\ncase \"$2\" in {}/*) printf new > \"$2\";; esac\n",
                drafts.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&code, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            open(&cache, &file, "a", "old", 1).unwrap().as_deref(),
            Some("new")
        );
        let mode = |dir: &Path| fs::metadata(dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&drafts), 0o700);
        assert_eq!(mode(&cache), 0o755);
        assert_eq!(left_in(&drafts), Vec::<String>::new());
    }

    #[test]
    fn an_editor_not_on_the_login_path_is_named_before_any_terminal_runs() {
        let cache = scratch("unfound");
        // A terminal that cannot be found either: the editor is checked first.
        let file = with_settings(
            &cache,
            r#"{"editor": "no-such-editor-235 -u NONE", "terminal": "/nonexistent/term"}"#,
        );
        let why = open(&cache, &file, "a", "old", 1).unwrap_err();
        assert_eq!(
            why,
            format!(
                "Editor no-such-editor-235 not found on your login PATH: install it or set \"editor\" in {}.",
                file.display()
            )
        );
        assert!(!cache.join("drafts").exists());
    }

    #[test]
    fn only_the_newline_the_editor_added_is_dropped() {
        assert_eq!(read_back("a", "b\n".into()).as_deref(), Some("b"));
        assert_eq!(read_back("a\n", "b\n".into()).as_deref(), Some("b\n"));
        assert_eq!(read_back("a", "b\n\n".into()).as_deref(), Some("b\n"));
        assert_eq!(read_back("a\n", "a\n".into()), None);
    }

    #[test]
    fn an_editor_that_cannot_start_says_so_and_leaves_nothing() {
        let dir = scratch("spawn");
        let why = edit_with(&dir, "old", &words(&["/nonexistent/nvim"])).unwrap_err();
        assert!(
            why.contains("/nonexistent/nvim could not start")
                && why.contains("\"editor\" in /cfg/settings.json"),
            "{why}"
        );
        assert_eq!(left_in(&dir), Vec::<String>::new());
        // A GUI editor that waits runs directly.
        let why = edit(
            &dir,
            Path::new(CFG),
            "a",
            "old",
            1,
            &words(&["/nonexistent/code", "-w"]),
            || panic!("a waiting GUI editor needs no terminal"),
            |_, argv| run_here(argv),
        )
        .unwrap_err();
        assert!(why.contains("Cannot start /nonexistent/code"), "{why}");
        assert_eq!(left_in(&dir), Vec::<String>::new());
    }

    #[test]
    fn a_terminal_that_returns_before_the_editor_finished_is_an_error() {
        let dir = scratch("handed-off");
        // konsole without --nofork: it hands the command to a running
        // instance and exits 0 before the trampoline records anything.
        let why = edit(
            &dir,
            Path::new(CFG),
            "a",
            "old",
            1,
            &words(&["nvim"]),
            term,
            |_, _| Ok(true),
        )
        .unwrap_err();
        assert!(
            why.contains("term returned before the editor finished")
                && why.contains("\"terminal\" in /cfg/settings.json"),
            "{why}"
        );
        assert_eq!(left_in(&dir), Vec::<String>::new());
    }

    #[test]
    fn a_terminal_that_fails_before_the_editor_ran_is_the_error() {
        let dir = scratch("term-fails");
        let why = edit(
            &dir,
            Path::new(CFG),
            "a",
            "old",
            1,
            &words(&["nvim"]),
            term,
            |_, _| Err("kitty exited with 1.".into()),
        )
        .unwrap_err();
        assert_eq!(why, "kitty exited with 1.");
        assert_eq!(left_in(&dir), Vec::<String>::new());
    }

    #[test]
    fn bad_arguments_are_refused_before_any_file_is_written() {
        let dir = scratch("refused");
        let big = "x".repeat(MAX_TEXT + 1);
        for (agent, text, line, says) in [
            ("", "hi", 1, "Not an agent name"),
            ("/../..", "hi", 1, "Not an agent name"),
            ("é!", "hi", 1, "Not an agent name"),
            ("a", big.as_str(), 1, "at most 256 KiB"),
            ("a", "hi", 0, "start at 1"),
        ] {
            let why = edit(
                &dir,
                Path::new(CFG),
                agent,
                text,
                line,
                &words(&["nvim"]),
                || panic!("refused before the terminal"),
                |_, _| panic!("refused before the editor"),
            )
            .unwrap_err();
            assert!(why.contains(says), "{agent:?} {line}: {why}");
            assert!(!dir.exists(), "{agent:?}: nothing written");
        }
    }

    #[test]
    fn the_draft_file_is_named_for_the_agent_and_takes_a_free_number() {
        let dir = scratch("names");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ayeaye-cachy-4eb1b62f-1.md"), "someone's").unwrap();
        let seen = RefCell::new(Vec::new());
        edit(
            &dir,
            Path::new(CFG),
            "Cachy/4eb1B62f",
            "x",
            1,
            &words(&["code", "--wait"]),
            term,
            |_, argv| {
                seen.borrow_mut().extend_from_slice(argv);
                Ok(false)
            },
        )
        .unwrap();
        let draft = dir.join("ayeaye-cachy-4eb1b62f-2.md");
        assert_eq!(
            seen.into_inner(),
            words(&["code", "--wait", draft.to_str().unwrap()])
        );
        assert_eq!(left_in(&dir), ["ayeaye-cachy-4eb1b62f-1.md"]);
        assert_eq!(slug(&"ab-".repeat(30)).len(), 40);
        assert_eq!(slug("--a__b--"), "a-b");
    }

    #[test]
    fn vim_and_nvim_get_the_line_and_others_do_not() {
        let dir = scratch("line");
        let argv_for = |editor: &[&str], waiter: Waiter| {
            let seen = RefCell::new((Vec::new(), Vec::new()));
            // Only the argv matters; a terminal that records nothing errs.
            let _ = edit(
                &dir,
                Path::new(CFG),
                "a",
                "x",
                3,
                &words(editor),
                || Ok(waiter),
                |prefix, argv| {
                    *seen.borrow_mut() = (prefix.to_vec(), argv.to_vec());
                    Ok(false)
                },
            );
            seen.into_inner()
        };
        let (prefix, argv) = argv_for(&["/usr/bin/nvim"], Waiter::Terminal(words(&["kitty"])));
        assert_eq!(prefix, ["kitty"]);
        assert_eq!(
            argv[1..4],
            words(&["--edit-status", argv[2].as_str(), "--"])
        );
        assert!(argv[2].ends_with("ayeaye-a-1.status"), "{argv:?}");
        assert_eq!(argv[4..6], words(&["/usr/bin/nvim", "+3"]));
        assert!(argv[6].ends_with("ayeaye-a-1.md"), "{argv:?}");
        let (_, argv) = argv_for(&["vim", "-u", "NONE"], Waiter::Terminal(words(&["kitty"])));
        assert_eq!(argv[4..7], words(&["vim", "-u", "NONE"]));
        assert_eq!(argv[7], "+3");
        let (prefix, argv) = argv_for(&["code", "-w"], Waiter::OpenText);
        assert!(prefix.is_empty());
        assert_eq!(argv.len(), 3, "{argv:?}");
        assert_eq!(argv[..2], words(&["code", "-w"]));
        let (_, argv) = argv_for(&["emacs"], Waiter::Terminal(words(&["kitty"])));
        assert_eq!(argv.len(), 6, "no line for emacs: {argv:?}");
    }

    #[test]
    fn with_no_blocking_terminal_the_default_text_editor_is_waited_on() {
        let dir = scratch("open-text");
        let seen = RefCell::new(Vec::new());
        edit(
            &dir,
            Path::new(CFG),
            "a",
            "x",
            1,
            &words(&["nvim"]),
            || Ok(Waiter::OpenText),
            |prefix, argv| {
                assert!(prefix.is_empty());
                seen.borrow_mut().extend_from_slice(argv);
                Ok(false)
            },
        )
        .unwrap();
        let seen = seen.into_inner();
        assert_eq!(seen[..2], words(&["open", "-nWt"]));
        assert!(seen[2].ends_with("ayeaye-a-1.md"), "{seen:?}");
    }

    #[test]
    fn only_gui_editors_told_to_wait_skip_the_terminal() {
        for editor in [
            &["code", "-w"][..],
            &["/usr/local/bin/codium", "--wait"],
            &["mvim", "-f"],
            &["vimr", "--wait"],
            &["subl", "-w"],
            &["zed", "--wait"],
            &["gvim", "--nofork"],
        ] {
            assert!(waits_itself(&words(editor)), "{editor:?}");
        }
        for editor in [&["code"][..], &["nvim"], &["vimr", "-w"], &["emacs", "-w"]] {
            assert!(!waits_itself(&words(editor)), "{editor:?}");
        }
    }

    #[test]
    fn the_editor_is_the_setting_then_visual_then_editor_then_nvim() {
        let file = Path::new("/cfg/settings.json");
        let pick = |setting, visual, editor| editor_words(setting, visual, editor, file);
        assert_eq!(
            pick(Some("code -w"), Some("vim"), Some("vi")).unwrap(),
            ["code", "-w"]
        );
        assert_eq!(
            pick(Some(" "), Some("'my vim' -u NONE"), Some("vi")).unwrap(),
            ["my vim", "-u", "NONE"]
        );
        assert_eq!(pick(None, Some(""), Some("vi")).unwrap(), ["vi"]);
        assert_eq!(pick(None, None, None).unwrap(), ["nvim"]);
        let why = pick(Some("code 'x"), None, None).unwrap_err();
        assert!(why.contains("\"editor\" in /cfg/settings.json"), "{why}");
        let why = pick(None, Some("vim \"x"), None).unwrap_err();
        assert!(why.contains("$VISUAL") && why.contains("quote"), "{why}");
    }

    #[test]
    fn the_trampoline_records_the_editors_exit_code() {
        let dir = scratch("trampoline");
        fs::create_dir_all(&dir).unwrap();
        let status = dir.join("s.status");
        for (argv, code) in [
            (words(&["sh", "-c", "exit 3"]), 3),
            (words(&["true"]), 0),
            (words(&["/nonexistent/editor"]), CANNOT_START),
            (words(&["sh", "-c", "kill -9 $$"]), 128),
        ] {
            fs::write(&status, "stale").unwrap();
            let mut args = words(&["exe", "--edit-status", status.to_str().unwrap(), "--"]);
            args.extend(argv.clone());
            assert_eq!(trampoline(&args), code, "{argv:?}");
            assert_eq!(
                fs::read_to_string(&status).unwrap(),
                code.to_string(),
                "{argv:?}"
            );
        }
        for args in [
            words(&["exe", "--edit-status", "s"]),
            words(&["exe", "--edit-status", "s", "--"]),
            words(&["exe", "--edit-status", "s", "nvim", "f"]),
        ] {
            assert_eq!(trampoline(&args), 2, "{args:?}");
        }
        // It only writes: a status file `edit` did not make stays unmade.
        let missing = dir.join("missing.status");
        assert_eq!(record_status(&missing, &words(&["true"])), 0);
        assert!(!missing.exists());
    }
}
