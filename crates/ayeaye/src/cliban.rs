//! Running cliban.
//!
//! The board page reads the same cliban the terminal does, through its `--json`
//! output rather than the SQLite file underneath, so list and show semantics —
//! archival, ordering, relations — stay cliban's problem. This is the whole of
//! the effect: a program, some arguments, and a bounded wait. What the output
//! means is `ayeaye_core::board`'s.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long cliban gets to answer.
///
/// The daemon's own `timeout=15`. Long enough that a cold SQLite open on a
/// spinning disk is not a failure, short enough that a wedged subprocess is a
/// stated reason rather than a request that never returns.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// Why a cliban run failed: it never answered, or here is what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    TimedOut(Duration),
    Said(String),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failed::TimedOut(limit) => {
                write!(
                    out,
                    "cliban did not answer within {} seconds",
                    limit.as_secs_f32()
                )
            }
            Failed::Said(why) => out.write_str(why),
        }
    }
}

/// Answers by key, each with when it was read. Shared by clones.
type Cached<K, V> = Arc<Mutex<HashMap<K, (Instant, V)>>>;

/// The cliban this daemon runs.
#[derive(Debug, Clone)]
pub struct Cliban {
    /// The program to run, already resolved — see `config::choose_cliban`.
    pub program: String,
    /// How long it gets. A field rather than a constant read inside, so a test
    /// can observe the timeout without waiting out the real one.
    pub timeout: Duration,
    /// Recent issue lookups, so the overview's once-a-second poll does not run
    /// cliban once a second per agent. Shared by clones.
    lookups: Cached<String, Option<Issue>>,
    /// Recent ready lists, by project and milestone. Shared by clones.
    readies: Cached<(String, String), Vec<ReadyRow>>,
}

/// One row of `cliban issue ls --ready --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyRow {
    pub key: String,
    pub title: String,
    pub priority: Option<String>,
}

/// Read that NDJSON, one row per line. A line that is not an object with a
/// key is skipped, so one odd row costs itself and not the list.
pub fn ready_rows(text: &str) -> Vec<ReadyRow> {
    use ayeaye_core::json::{self, Value};
    text.lines()
        .filter_map(|line| {
            let row = json::parse(line).ok()?;
            let text_of = |name: &str| row.get(name).and_then(Value::text);
            Some(ReadyRow {
                key: text_of("key")
                    .filter(|key| ayeaye_core::board::is_issue_key(key))?
                    .to_string(),
                title: text_of("title").unwrap_or("").to_string(),
                priority: text_of("priority").map(str::to_string),
            })
        })
        .collect()
}

/// An issue's key and milestone, as far as the overview needs one.
pub type Issue = (String, Option<String>);

/// How long a lookup answer, found or not, is reused.
pub const LOOKUP_TTL: Duration = Duration::from_secs(30);

/// How long one overview lookup may take before it counts as "no issue".
pub const LOOKUP_LIMIT: Duration = Duration::from_secs(2);

impl Cliban {
    pub fn new(program: String) -> Cliban {
        Cliban {
            program,
            timeout: TIMEOUT,
            lookups: Arc::default(),
            readies: Arc::default(),
        }
    }

    /// The issue for the git branch checked out in `dir` (`issue current`).
    pub async fn issue_in(&self, dir: &str) -> Option<Issue> {
        self.lookup(
            format!("dir:{dir}"),
            Some(dir),
            &["issue", "current", "--json"],
        )
        .await
    }

    /// The issue `key` names (`issue show`).
    pub async fn issue(&self, key: &str) -> Option<Issue> {
        if !ayeaye_core::board::is_issue_key(key) {
            return None;
        }
        self.lookup(
            format!("key:{key}"),
            None,
            &["issue", "show", key, "--json"],
        )
        .await
    }

    /// The ready tickets of one milestone, cached for [`LOOKUP_TTL`]. A cliban
    /// that fails or runs past [`LOOKUP_LIMIT`] is no rows, cached like rows.
    pub async fn ready(&self, project: &str, milestone: &str) -> Vec<ReadyRow> {
        let slot = (project.to_string(), milestone.to_string());
        if let Ok(readies) = self.readies.lock()
            && let Some((at, rows)) = readies.get(&slot)
            && at.elapsed() < LOOKUP_TTL
        {
            return rows.clone();
        }
        let args = [
            "issue", "ls", "--ready", "-p", project, "-m", milestone, "--json",
        ];
        let rows = tokio::time::timeout(LOOKUP_LIMIT, self.run_in(None, &args, None))
            .await
            .ok()
            .and_then(Result::ok)
            .map(|out| ready_rows(&out))
            .unwrap_or_default();
        if let Ok(mut readies) = self.readies.lock() {
            readies.insert(slot, (Instant::now(), rows.clone()));
        }
        rows
    }

    /// One cached lookup. A failure is cached like an answer: a pane outside
    /// any ticket branch is the common case, and asking again each poll would
    /// cost the same every time.
    async fn lookup(&self, slot: String, dir: Option<&str>, args: &[&str]) -> Option<Issue> {
        {
            let mut lookups = self.lookups.lock().ok()?;
            if let Some((at, hit)) = lookups.get(&slot)
                && at.elapsed() < LOOKUP_TTL
            {
                return hit.clone();
            }
            // Claimed before the run: a poll or sweep arriving meanwhile reads
            // "nothing yet" instead of starting a second cliban for the slot.
            lookups.insert(slot.clone(), (Instant::now(), None));
        }
        // The overview polls each second, so a slow cliban costs this lookup,
        // not the poll: it is cut at LOOKUP_LIMIT (the child dies on drop).
        let found = tokio::time::timeout(LOOKUP_LIMIT, self.run_in(dir, args, None))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|out| ayeaye_core::hierarchy::issue(&out));
        self.lookups
            .lock()
            .ok()?
            .insert(slot, (Instant::now(), found.clone()));
        found
    }

    /// Run it, and return its stdout or a reason.
    ///
    /// The reason is cliban's own stderr where it has any, its exit code where
    /// it does not, and the spawn error where it never started — the daemon's
    /// three cases, in its order. Every one of them ends up drawn on the board
    /// page, so a reason that says nothing is a panel that explains nothing.
    ///
    /// Output decodes lossily rather than failing. A single undecodable byte
    /// somewhere in a ticket title is not a reason to answer nothing about the
    /// whole board.
    pub async fn run(&self, args: &[&str]) -> Result<String, String> {
        self.run_with_input(args, None)
            .await
            .map_err(|why| why.to_string())
    }

    /// [`run`](Self::run), with `input` piped to its stdin when there is any.
    pub async fn run_with_input(
        &self,
        args: &[&str],
        input: Option<&str>,
    ) -> Result<String, Failed> {
        self.run_in(None, args, input).await
    }

    /// [`run_with_input`](Self::run_with_input), from directory `dir` when given.
    async fn run_in(
        &self,
        dir: Option<&str>,
        args: &[&str],
        input: Option<&str>,
    ) -> Result<String, Failed> {
        let said = |why: String| Failed::Said(why);
        let mut command = tokio::process::Command::new(&self.program);
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        command
            .args(args)
            .stdin(if input.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            })
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            // Without this, a request that gave up waiting would leave the
            // child it started running behind it, and a page that retries
            // would stack another one on top.
            .kill_on_drop(true);

        let output = async {
            let mut child = command.spawn()?;
            let stdin = child.stdin.take();
            // Written while the output is read, so an input larger than the
            // pipe cannot wait on a cliban that is waiting on its own output.
            let feed = async {
                if let (Some(input), Some(mut stdin)) = (input, stdin) {
                    use tokio::io::AsyncWriteExt;
                    // A cliban that exits without reading it is its own answer
                    // below, not a failure to write.
                    let _ = stdin.write_all(input.as_bytes()).await;
                }
            };
            let (_, out) = tokio::join!(feed, child.wait_with_output());
            out
        };
        let finished = match tokio::time::timeout(self.timeout, output).await {
            Ok(Ok(finished)) => finished,
            // The program is named because the reason is read by someone
            // finding out that this machine's PATH is not the one they meant.
            Ok(Err(why)) => return Err(said(format!("{}: {why}", self.program))),
            Err(_) => return Err(Failed::TimedOut(self.timeout)),
        };

        if !finished.status.success() {
            let complaint = String::from_utf8_lossy(&finished.stderr).trim().to_string();
            if !complaint.is_empty() {
                return Err(said(complaint));
            }
            return Err(said(match finished.status.code() {
                Some(code) => format!("cliban exited {code}"),
                // No code means a signal, which is the shape a `kill` or an
                // out-of-memory takes. The daemon says "cliban exited -15"
                // here, because Python reports a signal as a negative return
                // code; this says what happened instead, since the reason is
                // read by a person looking at a board that did not load.
                None => "cliban was killed before it answered".to_string(),
            }));
        }
        // Taken whole when it is already text, which is every real answer:
        // `from_utf8_lossy` would copy a couple of hundred kilobytes of board
        // on every request to prove what the bytes already are.
        Ok(String::from_utf8(finished.stdout)
            .unwrap_or_else(|not_text| String::from_utf8_lossy(not_text.as_bytes()).into_owned()))
    }

    /// Move issue `key` to `status`, recording `note` on the move.
    pub async fn move_issue(&self, key: &str, status: &str, note: &str) -> Result<String, Failed> {
        self.run_with_input(&["issue", "mv", key, status, "--note", note], None)
            .await
    }

    /// File a new issue and return its key. A title is a positional argument
    /// and cliban reads a leading dash as a flag, so one that would be is
    /// refused; the description goes in on stdin.
    pub async fn add_issue(
        &self,
        project: &str,
        title: &str,
        label: &str,
        description: &str,
        priority: &str,
        milestone: Option<&str>,
    ) -> Result<String, Failed> {
        if title.starts_with('-') {
            return Err(Failed::Said(
                "a ticket title cannot start with a dash".into(),
            ));
        }
        let milestone = milestone.map(|m| format!("--milestone={m}"));
        let mut args = vec![
            "issue",
            "add",
            title,
            "--project",
            project,
            "--label",
            label,
            "--priority",
            priority,
            "--description-file",
            "-",
            "--json",
        ];
        args.extend(milestone.as_deref());
        let out = self.run_with_input(&args, Some(description)).await?;
        out.lines()
            .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .and_then(|v| v["key"].as_str().map(str::to_string))
            .ok_or_else(|| Failed::Said("cliban did not say which key it made".into()))
    }
}

#[cfg(test)]
mod tests {
    use crate::verbs::fakes;

    #[tokio::test]
    async fn stdin_reaches_the_program() {
        let (c, _) = fakes::cliban("stdin", "cat");
        assert_eq!(
            c.run_with_input(&["x"], Some("hello")).await.unwrap(),
            "hello"
        );
        // And without input it is closed, not inherited.
        assert_eq!(c.run(&["x"]).await.unwrap(), "");
    }

    #[tokio::test]
    async fn a_hang_is_a_typed_timeout() {
        let (mut c, _) = fakes::cliban("hang", "sleep 5");
        c.timeout = std::time::Duration::from_millis(100);
        let why = c.move_issue("K-1", "done", "n").await.unwrap_err();
        assert!(matches!(why, super::Failed::TimedOut(_)), "{why:?}");
        assert!(why.to_string().contains("did not answer"));
    }

    #[tokio::test]
    async fn a_large_input_does_not_deadlock_against_chatty_output() {
        let (c, _) = fakes::cliban("big", "yes | head -c 300000; cat >/dev/null");
        let input = "x".repeat(1_000_000);
        let out = c.run_with_input(&["x"], Some(&input)).await.unwrap();
        assert_eq!(out.len(), 300_000);
    }

    #[tokio::test]
    async fn add_issue_pipes_the_description_and_returns_the_key() {
        let (c, log) = fakes::cliban(
            "add",
            r#"d=$(cat); printf '%s' "$d" > "$(dirname "$0")/stdin"; echo '{"key":"TST-7"}'"#,
        );
        assert_eq!(
            c.add_issue("TST", "A title", "idea", "body", "urgent", None)
                .await,
            Ok("TST-7".into())
        );
        let stdin = std::fs::read_to_string(log.with_file_name("stdin")).unwrap();
        assert_eq!(stdin, "body");
        let argv = std::fs::read_to_string(log).unwrap();
        assert_eq!(
            argv.trim(),
            "issue add A title --project TST --label idea --priority urgent --description-file - --json"
        );
    }

    #[tokio::test]
    async fn add_issue_names_the_milestone_with_an_equals() {
        let (c, log) = fakes::cliban("ms", r#"echo '{"key":"TST-8"}'"#);
        c.add_issue("TST", "t", "idea", "", "low", Some("-odd name"))
            .await
            .unwrap();
        let argv = std::fs::read_to_string(log).unwrap();
        assert!(
            argv.trim()
                .ends_with("--priority low --description-file - --json --milestone=-odd name")
        );
    }

    #[tokio::test]
    async fn add_issue_never_reads_a_title_as_a_flag() {
        let (c, log) = fakes::cliban("dash", r#"echo "{\"key\":\"TST-1\"}""#);
        assert!(
            c.add_issue("TST", "--help", "idea", "", "medium", None)
                .await
                .is_err()
        );
        assert!(!log.exists());
    }

    #[tokio::test]
    async fn issue_lookups_run_in_the_directory_and_are_cached() {
        let (c, log) = fakes::cliban(
            "current",
            r#"echo "$PWD" >> "$(dirname "$0")/dirs"; echo '{"key":"TST-3","milestone":"M"}'"#,
        );
        let dir = std::env::temp_dir();
        let dir = dir.to_str().unwrap();
        let want = Some(("TST-3".to_string(), Some("M".to_string())));
        assert_eq!(c.issue_in(dir).await, want);
        assert_eq!(c.clone().issue_in(dir).await, want);
        let dirs = std::fs::read_to_string(log.with_file_name("dirs")).unwrap();
        assert_eq!(dirs.lines().count(), 1, "the second lookup is cached");
        assert_eq!(
            std::fs::canonicalize(dirs.trim()).unwrap(),
            std::fs::canonicalize(dir).unwrap()
        );
        assert_eq!(c.issue("not a key").await, None);
    }

    #[tokio::test]
    async fn a_slow_lookup_is_cut_short_and_not_run_twice() {
        let (c, log) = fakes::cliban("slow", r#"echo x >> "$(dirname "$0")/runs"; sleep 5"#);
        let started = std::time::Instant::now();
        let (a, b) = tokio::join!(c.issue("TST-1"), c.issue("TST-1"));
        assert_eq!((a, b), (None, None));
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        let runs = std::fs::read_to_string(log.with_file_name("runs")).unwrap();
        assert_eq!(runs.lines().count(), 1, "one cliban for one slot");
    }

    #[tokio::test]
    async fn add_issue_without_a_key_is_an_error() {
        let (c, _) = fakes::cliban("nokey", "echo nope");
        assert!(
            c.add_issue("TST", "t", "idea", "", "medium", None)
                .await
                .is_err()
        );
    }
}

#[cfg(test)]
mod ready_tests {
    use super::ready_rows;

    #[test]
    fn ready_rows_skip_lines_that_are_not_tickets() {
        let rows = ready_rows(
            "{\"key\":\"X-1\",\"title\":\"One\",\"priority\":\"high\"}\nnoise\n{\"key\":\"nope\"}\n{\"key\":\"X-2\",\"title\":\"Two\"}\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].priority.as_deref(), Some("high"));
        assert_eq!(rows[1].priority, None);
        assert!(ready_rows("").is_empty());
    }
}
