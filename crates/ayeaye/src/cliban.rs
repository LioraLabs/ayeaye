//! Running cliban.
//!
//! The board page reads the same cliban the terminal does, through its `--json`
//! output rather than the SQLite file underneath, so list and show semantics —
//! archival, ordering, relations — stay cliban's problem. This is the whole of
//! the effect: a program, some arguments, and a bounded wait. What the output
//! means is `ayeaye_core::board`'s.

use std::time::Duration;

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

/// The cliban this daemon runs.
#[derive(Debug, Clone)]
pub struct Cliban {
    /// The program to run, already resolved — see `config::choose_cliban`.
    pub program: String,
    /// How long it gets. A field rather than a constant read inside, so a test
    /// can observe the timeout without waiting out the real one.
    pub timeout: Duration,
}

impl Cliban {
    pub fn new(program: String) -> Cliban {
        Cliban {
            program,
            timeout: TIMEOUT,
        }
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
        let said = |why: String| Failed::Said(why);
        let mut command = tokio::process::Command::new(&self.program);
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
    async fn add_issue_without_a_key_is_an_error() {
        let (c, _) = fakes::cliban("nokey", "echo nope");
        assert!(
            c.add_issue("TST", "t", "idea", "", "medium", None)
                .await
                .is_err()
        );
    }
}
