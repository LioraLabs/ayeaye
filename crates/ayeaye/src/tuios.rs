//! Asking TuiOS.
//!
//! The same split as [`crate::tmux`]: this runs `tuios` and hands the text to
//! `ayeaye_core::tuios`, which decides what it means.
//!
//! Every per-window verb names its session (`-s`): a bare window uuid only
//! resolves in the most recently active session. The session comes from
//! `list-agents`, which is also the membership check: a client id reaches only
//! a window this server just listed.

use std::fmt;
use std::time::Duration;

use ayeaye_core::tuios::{self as core, Agent};

use crate::command::{self, Failed};

/// How long tuios gets to answer; the same five seconds tmux gets.
pub const LIMIT: Duration = Duration::from_secs(5);

/// A tuios to ask.
#[derive(Debug, Clone)]
pub struct Tuios {
    argv: Vec<String>,
    limit: Duration,
}

impl Default for Tuios {
    fn default() -> Tuios {
        Tuios::new()
    }
}

impl Tuios {
    /// The tuios on this machine's PATH.
    pub fn new() -> Tuios {
        Tuios {
            argv: vec!["tuios".to_string()],
            limit: LIMIT,
        }
    }

    /// A tuios spelled some other way: for the suite, which must never read
    /// somebody's real sessions.
    pub fn spelled(argv: &[&str], limit: Duration) -> Tuios {
        Tuios {
            argv: argv.iter().map(|word| word.to_string()).collect(),
            limit,
        }
    }

    /// Run one tuios command and give back what it printed.
    pub async fn ask(&self, args: &[&str]) -> Result<String, Trouble> {
        let mut argv = self.argv.clone();
        argv.extend(args.iter().map(|word| word.to_string()));
        match command::run(&argv, self.limit).await {
            Ok(ran) if ran.ok => Ok(ran.stdout),
            Ok(ran) => Err(Trouble::Refused(if ran.stderr.trim().is_empty() {
                ran.stdout
            } else {
                ran.stderr
            })),
            Err(why) => Err(Trouble::NotRun(why)),
        }
    }

    /// Every agent pane of every session.
    pub async fn agents(&self) -> Result<Vec<Agent>, Trouble> {
        let said = self
            .ask(&["list-agents", "--all-sessions", "--json"])
            .await?;
        core::agents(&said).map_err(Trouble::Unreadable)
    }

    /// The agent with this window id, if tuios lists one.
    pub async fn agent(&self, window: &str) -> Result<Option<Agent>, Trouble> {
        Ok(self
            .agents()
            .await?
            .into_iter()
            .find(|agent| agent.window == window))
    }

    /// The agent's screen as text.
    pub async fn capture(&self, agent: &Agent) -> Result<String, Trouble> {
        self.ask(&["capture-pane", "-s", &agent.session, "-w", &agent.window])
            .await
    }

    /// Type text into the agent's window. No shell: the text is one argv word.
    pub async fn send_text(&self, agent: &Agent, text: &str) -> Result<(), Trouble> {
        // `--` so text that starts with `-` is typed, not read as a flag.
        self.ask(&[
            "send-text",
            "-s",
            &agent.session,
            "-w",
            &agent.window,
            "--",
            text,
        ])
        .await
        .map(drop)
    }

    /// Press Enter in the agent's window.
    pub async fn submit(&self, agent: &Agent) -> Result<(), Trouble> {
        self.ask(&[
            "send-keys",
            "-s",
            &agent.session,
            "-w",
            &agent.window,
            "Enter",
        ])
        .await
        .map(drop)
    }

    /// Close the agent's window.
    pub async fn close(&self, agent: &Agent) -> Result<(), Trouble> {
        self.ask(&["close-window", "-s", &agent.session, &agent.window])
            .await
            .map(drop)
    }

    /// Write `key=value` pairs into the agent's rail meta, as AyeAye's source.
    pub async fn set_agent_meta(&self, agent: &Agent, pairs: &[String]) -> Result<(), Trouble> {
        let mut args = vec![
            "set-agent-meta",
            "-s",
            &agent.session,
            "-w",
            &agent.window,
            "--source",
            "ayeaye",
        ];
        args.extend(pairs.iter().map(String::as_str));
        self.ask(&args).await.map(drop)
    }

    /// What `tuios --version` printed.
    pub async fn version(&self) -> Result<String, Trouble> {
        self.ask(&["--version"]).await
    }
}

/// Why tuios gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// It could not be run, or did not finish inside the limit.
    NotRun(Failed),
    /// It ran, and refused.
    Refused(String),
    /// It answered something that is not the list it was asked for.
    Unreadable(String),
}

impl fmt::Display for Trouble {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Trouble::NotRun(why) => write!(out, "tuios: {why}"),
            Trouble::Refused(said) => write!(out, "tuios: {}", said.trim()),
            Trouble::Unreadable(why) => write!(out, "tuios: unreadable answer: {why}"),
        }
    }
}
