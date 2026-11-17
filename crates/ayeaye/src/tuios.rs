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

use ayeaye_core::agent::Agent as Spawnable;
use ayeaye_core::peer::{HostName, PaneId};
use ayeaye_core::tuios::{self as core, Agent, Started};

use crate::command::{self, Failed};
use crate::config::Settings;

/// How long tuios gets to answer; the same five seconds tmux gets.
pub const LIMIT: Duration = Duration::from_secs(5);

/// How long tuios waits for a started agent to reach its prompt.
const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a start gets before it is killed: the ready timeout plus a margin,
/// so tuios answers (naming its pane) before this fires, and both stay under
/// the 30 s a forwarded request gets.
const START_LIMIT: Duration = Duration::from_secs(READY_TIMEOUT.as_secs() + 5);

fn ready_timeout() -> String {
    format!("--ready-timeout={}", READY_TIMEOUT.as_millis())
}

/// What a qualified pane id names, as far as this host's TuiOS is concerned.
pub enum Named {
    /// Not a qualified id, or a machine this registry does not know.
    Unroutable,
    /// A machine that is not this one; its name.
    Elsewhere(String),
    /// A pane on this machine that is not a TuiOS window (a tmux pane).
    NotWindow(HostName, PaneId),
    /// A TuiOS window id on this machine, looked up in what tuios just listed.
    Window(Result<Option<Agent>, Trouble>),
}

/// Read a qualified id once: where it points, and for a TuiOS window whether
/// tuios lists it. The only way a client id reaches a window.
pub async fn resolve(settings: &Settings, qualified: &str) -> Named {
    let Ok((peer, id)) = settings.peers.route(qualified) else {
        return Named::Unroutable;
    };
    if !peer.is_here() {
        return Named::Elsewhere(peer.name().as_str().to_string());
    }
    if !core::is_window_id(id.pane()) {
        return Named::NotWindow(peer.name().clone(), id);
    }
    Named::Window(settings.tuios.agent(id.pane()).await)
}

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

    /// Start an agent in a session (made if missing) and say which window it is.
    ///
    /// The prompt is the agent's own argv after `--`, not `--prompt` or a queued
    /// message: those are lost when the agent stops on a question first (Claude
    /// in a new folder asks whether to trust it), while an argv prompt runs once
    /// the person answers. A blocked start is still `Ok`, with `waits` set: its
    /// pane exists and must be named. An empty prompt starts the agent bare.
    pub async fn start_agent(
        &self,
        agent: Spawnable,
        session: &str,
        cwd: &str,
        prompt: &str,
    ) -> Result<Started, Trouble> {
        let mut args = vec![
            "start-agent".to_string(),
            agent.command().to_string(),
            format!("--session={session}"),
            format!("--cwd={cwd}"),
            ready_timeout(),
            "--json".to_string(),
        ];
        if !prompt.is_empty() {
            args.extend(["--".to_string(), prompt.to_string()]);
        }
        self.started(args).await
    }

    /// Start an agent as a child of `parent`, in the parent's session, so list-agents
    /// shows the link. Blocked comes back as in [`Tuios::start_agent`].
    pub async fn delegate(
        &self,
        parent: &Agent,
        agent: Spawnable,
        cwd: &str,
        prompt: &str,
    ) -> Result<Started, Trouble> {
        // The task is delegate's one positional: words after `--` go to the
        // agent. A leading space keeps a task that starts with `-` from being
        // read as a flag.
        let task = if prompt.starts_with('-') {
            format!(" {prompt}")
        } else {
            prompt.to_string()
        };
        self.started(vec![
            "delegate".to_string(),
            task,
            format!("--parent={}", parent.window),
            format!("--session={}", parent.session),
            format!("--agent={}", agent.command()),
            format!("--cwd={cwd}"),
            ready_timeout(),
            "--json".to_string(),
        ])
        .await
    }

    /// Queue a message for the agent: tuios types it once the agent is at rest,
    /// never over a prompt it waits on.
    pub async fn queue(&self, agent: &Agent, text: &str) -> Result<(), Trouble> {
        self.ask(&[
            "queue",
            &format!("--session={}", agent.session),
            &format!("--window={}", agent.window),
            "--json",
            "--",
            text,
        ])
        .await
        .map(drop)
    }

    /// Run start-agent or delegate. A blocked start exits 1 but prints the JSON
    /// naming its pane, so stdout is read whatever the exit code.
    async fn started(&self, args: Vec<String>) -> Result<Started, Trouble> {
        let mut argv = self.argv.clone();
        argv.extend(args);
        let ran = command::run(&argv, START_LIMIT.max(self.limit))
            .await
            .map_err(Trouble::NotRun)?;
        match core::started(&ran.stdout) {
            Ok(started) => Ok(started),
            Err(_) if !ran.ok => Err(Trouble::Refused(if ran.stderr.trim().is_empty() {
                ran.stdout
            } else {
                ran.stderr
            })),
            Err(why) => Err(Trouble::Unreadable(why)),
        }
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
