//! Asking TuiOS.
//!
//! The shell half of a split: this runs `tuios` and hands the text to
//! `ayeaye_core::tuios`, which decides what it means.
//!
//! Every per-window verb names its session (`-s`): a bare window uuid only
//! resolves in the most recently active session. The session comes from
//! `list-agents`, which is also the membership check: a client id reaches only
//! a window this server just listed.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ayeaye_core::agent::Agent as Spawnable;
use ayeaye_core::hierarchy::{TaskCard, task_cards};
use ayeaye_core::tuios::{self as core, Agent, Attention, Peeked, Started};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

use crate::command::{self, Failed};
use crate::config::Settings;

/// How long tuios gets to answer.
pub const LIMIT: Duration = Duration::from_secs(5);

/// How long [`Tuios::recent_tasks`] reuses a `task ls`.
const TASKS_TTL: Duration = Duration::from_secs(3);

/// A `task ls` read and when.
type TasksRead = Option<(Instant, Result<Vec<TaskCard>, Trouble>)>;

/// How long tuios waits for a started agent to reach its prompt.
const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a start gets before it is killed: the ready timeout plus a margin,
/// so tuios answers (naming its pane) before this fires, and both stay under
/// the 30 s a forwarded request gets.
const START_LIMIT: Duration = Duration::from_secs(READY_TIMEOUT.as_secs() + 5);

fn ready_timeout() -> String {
    format!("--ready-timeout={}", READY_TIMEOUT.as_millis())
}

/// The `--permission-mode` a bare Claude would take from `settings`, its
/// `defaultMode`.
///
/// tuios judges an agent pane's mode by its command line alone, so a Claude
/// started without the flag counts as asking first, whatever `defaultMode`
/// says, and is refused when it starts a child in its real mode (AYEAYE-208).
/// shortcut: user settings only, not a project's `.claude/settings*.json`; drop once tuios reads defaultMode.
fn mode_flag(settings: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(settings).ok()?;
    let mode = value.pointer("/permissions/defaultMode")?.as_str()?;
    (!mode.is_empty()).then(|| format!("--permission-mode={mode}"))
}

/// What a qualified pane id names, as far as this host's TuiOS is concerned.
#[expect(
    clippy::large_enum_variant,
    reason = "one per request, matched at once and never stored; a Box would cost every caller its Ok(Some(..)) pattern"
)]
pub enum Named {
    /// Not a qualified id, or a machine this registry does not know.
    Unroutable,
    /// A machine that is not this one; its name.
    Elsewhere(String),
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
    Named::Window(settings.tuios.agent(id.pane()).await)
}

/// A tuios to ask.
#[derive(Debug, Clone)]
pub struct Tuios {
    argv: Vec<String>,
    limit: Duration,
    /// What [`Tuios::follow`] last read; `None` until it has, and again while
    /// it cannot read. Shared by clones.
    latest: Arc<watch::Sender<Option<Arc<Snapshot>>>>,
    /// What [`Tuios::recent_tasks`] last read. Shared by clones.
    tasks: Arc<tokio::sync::Mutex<TasksRead>>,
    /// The phone fits this daemon holds. Shared by clones.
    pub fits: Arc<crate::fit::Fits>,
    /// Where claude transcripts are, for a question the screen lost.
    transcripts: crate::session::Agents,
    /// The user's Claude Code settings, whose `defaultMode` a started Claude
    /// is given as a flag.
    pub claude_settings: std::path::PathBuf,
}

/// Everything the board needs from TuiOS, read together.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub agents: Vec<Agent>,
    pub attention: Vec<Attention>,
    /// The peeked prompt of each window that has an approval or question.
    pub prompts: Vec<(String, Peeked)>,
}

impl Snapshot {
    /// One agent's card, with its inbox item and peeked prompt applied.
    pub fn card(
        &self,
        here: &ayeaye_core::peer::HostName,
        agent: &Agent,
    ) -> Option<ayeaye_core::overview::Card> {
        let peeked = self
            .prompts
            .iter()
            .find(|(window, _)| *window == agent.window)
            .map(|(_, peeked)| peeked);
        core::inbox_card(here, agent, &self.attention, peeked)
    }
}

/// The event types the follower listens to.
const EVENTS: &str =
    "agent-state,agent-message,attention,window-created,window-closed,window-exit,session-closed";
/// Events that arrive within this long of each other are one refresh.
const COALESCE: Duration = Duration::from_millis(100);
/// The most a burst of events may delay the next read.
const COALESCE_CAP: Duration = Duration::from_secs(1);
/// How long the follower waits before it subscribes again.
const RESTART: Duration = Duration::from_secs(3);
/// How much of a transcript's end is searched for an unanswered question.
const TRANSCRIPT_TAIL: u64 = 512 * 1024;
/// How long `respond` waits for the pane to move on: under [`LIMIT`].
const RESPOND_WAIT_MS: &str = "3000";

/// A running `tuios subscribe`: its lines, and the child, killed on drop.
pub struct Subscription {
    _child: tokio::process::Child,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl Subscription {
    /// The next line tuios printed; `None` when the stream ended.
    pub async fn next(&mut self) -> std::io::Result<Option<String>> {
        self.lines.next_line().await
    }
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
            latest: Arc::default(),
            tasks: Arc::default(),
            fits: Arc::default(),
            transcripts: crate::session::Agents::here(),
            claude_settings: std::path::Path::new(&std::env::var("HOME").unwrap_or_default())
                .join(".claude/settings.json"),
        }
    }

    /// A tuios spelled some other way: for the suite, which must never read
    /// somebody's real sessions.
    pub fn spelled(argv: &[&str], limit: Duration) -> Tuios {
        Tuios {
            argv: argv.iter().map(|word| word.to_string()).collect(),
            limit,
            latest: Arc::default(),
            tasks: Arc::default(),
            fits: Arc::default(),
            transcripts: crate::session::Agents::under("/nonexistent"),
            claude_settings: "/nonexistent/settings.json".into(),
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

    /// Every task card of every session.
    pub async fn tasks(&self) -> Result<Vec<TaskCard>, Trouble> {
        let said = self
            .ask(&["task", "ls", "--all-sessions", "--json"])
            .await?;
        task_cards(&said).map_err(Trouble::Unreadable)
    }

    /// [`Tuios::tasks`] as read up to [`TASKS_TTL`] ago, failure included: the
    /// overview's poll asks for it on every build. One read at a time; callers
    /// that arrive during it get its answer.
    pub async fn recent_tasks(&self) -> Result<Vec<TaskCard>, Trouble> {
        let mut cached = self.tasks.lock().await;
        if let Some((at, read)) = cached.as_ref()
            && at.elapsed() < TASKS_TTL
        {
            return read.clone();
        }
        let read = self.tasks().await;
        *cached = Some((Instant::now(), read.clone()));
        read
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

    /// What the terminal view shows: the screen and the scrollback above it, in colour.
    /// Keep polls small. Only an explicit history request reads all retained lines.
    pub async fn view(&self, agent: &Agent, history: bool) -> Result<String, Trouble> {
        let lines = if history {
            0
        } else {
            ayeaye_core::pane::POLL_LINES
        };
        self.ask(&[
            "capture-pane",
            "-s",
            &agent.session,
            "-w",
            &agent.window,
            "--ansi",
            "--scrollback",
            "--lines",
            &lines.to_string(),
        ])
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

    /// Paste text into the agent's window. tuios brackets it when the program
    /// in the pane has bracketed paste on (every agent harness does), so its
    /// newlines arrive as text and not as Enter; otherwise each would be Enter. The buffer is deleted by the
    /// paste, or here when the paste fails, so none is left behind.
    pub async fn paste_text(&self, agent: &Agent, text: &str) -> Result<(), Trouble> {
        static SENDS: AtomicU64 = AtomicU64::new(0);
        let buffer = format!(
            "ayeaye-{}-{}",
            std::process::id(),
            SENDS.fetch_add(1, Ordering::Relaxed)
        );
        self.ask(&["set-buffer", "-b", &buffer, "--", text]).await?;
        let pasted = self
            .ask(&[
                "paste-buffer",
                "-b",
                &buffer,
                "-d",
                "-s",
                &agent.session,
                "-w",
                &agent.window,
            ])
            .await;
        if pasted.is_err() {
            let _ = self.ask(&["delete-buffer", "-b", &buffer]).await;
        }
        pasted.map(drop)
    }

    /// Codex treats an immediate Enter as part of a typing burst. Let TuiOS
    /// bracket the paste, wait for the pane and submit with its harness key.
    pub async fn send_prompt(&self, agent: &Agent, text: &str) -> Result<(), Trouble> {
        let params = serde_json::json!({
            "session": agent.session, "window": agent.window, "text": text, "submit": true,
        });
        self.ask(&["call", "send-text", &params.to_string()])
            .await
            .map(drop)
    }

    /// Press Enter in the agent's window.
    pub async fn submit(&self, agent: &Agent) -> Result<(), Trouble> {
        self.send_key(agent, "Enter").await
    }

    /// Press one key in the agent's window: a `send-keys` word from
    /// [`core::key`], never a client's own text.
    pub async fn send_key(&self, agent: &Agent, key: &str) -> Result<(), Trouble> {
        // `--` so the key `-` is not read as a flag.
        self.ask(&[
            "send-keys",
            "-s",
            &agent.session,
            "-w",
            &agent.window,
            "--",
            key,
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

    /// Open a pane beside the agent, in its session and folder, running
    /// `command` in `sh`; give back its window id. The pane stays after the
    /// command exits, and reports its own state so it lists as an agent, which
    /// is what lets the terminal view open it.
    pub async fn run_command(&self, agent: &Agent, command: &str) -> Result<String, Trouble> {
        const SCRIPT: &str = "tuios set-agent-state working -m \"$1\" >/dev/null 2>&1
sh -c \"$1\"; status=$?
tuios set-agent-state done -m \"exit $status: $1\" >/dev/null 2>&1
exit $status";
        let first = command.lines().next().unwrap_or_default();
        let name: String = format!("$ {first}").chars().take(40).collect();
        // No folder known: tuios's own default rather than an empty --cwd.
        let cwd = if agent.cwd.is_empty() {
            "--keep-open".to_string()
        } else {
            format!("--cwd={}", agent.cwd)
        };
        let said = self
            .ask(&[
                "new-window",
                "-s",
                &agent.session,
                &name,
                &cwd,
                "--keep-open",
                "--no-focus",
                "--print-id",
                "--",
                "sh",
                "-c",
                SCRIPT,
                "sh",
                command,
            ])
            .await?;
        Ok(said.trim().to_string())
    }

    /// Every attention item of every session.
    pub async fn attention(&self) -> Result<Vec<Attention>, Trouble> {
        let said = self.ask(&["list-attention", "--json"]).await?;
        core::attention(&said).map_err(Trouble::Unreadable)
    }

    /// The prompt this agent is stopped on, if TuiOS can answer one.
    pub async fn peek(
        &self,
        agent: &Agent,
        attention: Option<&Attention>,
    ) -> Result<Option<Peeked>, Trouble> {
        let said = self
            .ask(&[
                "peek-prompt",
                "-s",
                &agent.session,
                "-w",
                &agent.window,
                "--json",
            ])
            .await?;
        let asked = self.pending_questions(agent).await;
        core::prompt(&said, attention, asked.as_ref()).map_err(Trouble::Unreadable)
    }

    /// The questions of an AskUserQuestion the agent's claude transcript has
    /// not answered, read from the transcript's tail.
    async fn pending_questions(&self, agent: &Agent) -> Option<ayeaye_core::json::Value> {
        let id = core::claude_session_id(agent)?.to_owned();
        let transcripts = self.transcripts.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Seek, SeekFrom};
            let mut file = std::fs::File::open(transcripts.transcript(&id)?).ok()?;
            let len = file.metadata().ok()?.len();
            file.seek(SeekFrom::Start(len.saturating_sub(TRANSCRIPT_TAIL)))
                .ok()?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).ok()?;
            core::pending_questions(&String::from_utf8_lossy(&bytes))
        })
        .await
        .ok()?
    }

    /// Choose option `n` of the prompt `prompt_id`. TuiOS refuses when the
    /// prompt has changed; its message is passed through.
    pub async fn respond(&self, agent: &Agent, prompt_id: &str, n: &str) -> Result<(), Trouble> {
        let said = self
            .ask(&[
                "respond",
                "-s",
                &agent.session,
                "-w",
                &agent.window,
                "--prompt-id",
                prompt_id,
                "choose",
                n,
                "--json",
                "--timeout",
                RESPOND_WAIT_MS,
            ])
            .await;
        // On exit 1 tuios prints {"error":...,"success":false}: say its words.
        let text = match said {
            Ok(text) | Err(Trouble::Refused(text)) => text,
            Err(other) => return Err(other),
        };
        let value = serde_json::from_str::<serde_json::Value>(&text).ok();
        if value.as_ref().and_then(|v| v.get("success")) == Some(&serde_json::Value::Bool(true)) {
            return Ok(());
        }
        Err(Trouble::Refused(
            value
                .and_then(|v| Some(v.get("error")?.as_str()?.to_string()))
                .unwrap_or(text),
        ))
    }

    /// Start `tuios subscribe`: one JSON object per line, forever.
    pub fn subscribe(&self) -> Result<Subscription, Trouble> {
        let mut command = tokio::process::Command::new(&self.argv[0]);
        command
            .args(&self.argv[1..])
            .args(["subscribe", "--types", EVENTS])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|why| Trouble::NotRun(Failed::NotStarted(why.to_string())))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Trouble::Unreadable("tuios subscribe has no stdout".to_string()))?;
        Ok(Subscription {
            _child: child,
            lines: BufReader::new(stdout).lines(),
        })
    }

    /// Read agents, attention and the prompts of agents that are asking.
    pub async fn refresh(&self) -> Result<Snapshot, Trouble> {
        let agents = self.agents().await?;
        let attention = self.attention().await?;
        let mut prompts = Vec::new();
        for agent in &agents {
            let Some(item) = core::asking(&attention, &agent.window) else {
                continue;
            };
            // A peek that fails costs that agent its prompt, not the board.
            match self.peek(agent, Some(item)).await {
                Ok(Some(peeked)) => prompts.push((agent.window.clone(), peeked)),
                Ok(None) => {}
                Err(trouble) => eprintln!("ayeaye: {trouble}"),
            }
        }
        Ok(Snapshot {
            agents,
            attention,
            prompts,
        })
    }

    /// What the follower last published, if it is running and has read.
    pub fn latest(&self) -> Option<Arc<Snapshot>> {
        self.latest.borrow().clone()
    }

    /// A receiver that wakes when the published snapshot changes.
    pub fn changes(&self) -> watch::Receiver<Option<Arc<Snapshot>>> {
        self.latest.subscribe()
    }

    fn publish(&self, next: Option<Snapshot>) {
        self.latest.send_if_modified(|now| {
            if now.as_deref() == next.as_ref() {
                return false;
            }
            *now = next.map(Arc::new);
            true
        });
    }

    /// Keep [`Tuios::latest`] current: read once, then again after each
    /// subscribe event, and subscribe again if the stream ends. Spawned from
    /// `main` only. While it cannot read, nothing is published, so the board
    /// asks TuiOS directly and shows the trouble.
    pub fn follow(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut told = String::new();
            loop {
                if let Err(why) = me.follow_once(&mut told).await
                    && why != told
                {
                    // Once per distinct trouble: no tuios installed is not a
                    // line every three seconds.
                    eprintln!("ayeaye: tuios follow: {why}");
                    told = why;
                }
                me.publish(None);
                tokio::time::sleep(RESTART).await;
            }
        });
    }

    /// One subscription, until it ends. Subscribe first, read second, so an
    /// event between the two is not lost.
    async fn follow_once(&self, told: &mut String) -> Result<(), String> {
        let mut events = self.subscribe().map_err(|t| t.to_string())?;
        loop {
            let snapshot = self.refresh().await.map_err(|t| t.to_string())?;
            self.publish(Some(snapshot));
            // A read worked, so a trouble that returns is news again.
            told.clear();
            // Any line but the greeting means "read again": a gap, an event,
            // or something this does not know are all handled the same way.
            loop {
                match events.next().await.map_err(|e| e.to_string())? {
                    None => return Err("subscribe ended".to_string()),
                    Some(line) if is_greeting(&line) => {}
                    Some(_) => break,
                }
            }
            // A steady stream must not hold the refresh back past this.
            let deadline = tokio::time::Instant::now() + COALESCE_CAP;
            while let Ok(more) = tokio::time::timeout(COALESCE, events.next()).await {
                if more.map_err(|e| e.to_string())?.is_none() {
                    return Err("subscribe ended".to_string());
                }
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
            }
        }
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
        task: Option<&str>,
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
        // The agent claims this TuiOS task card.
        if let Some(task) = task {
            args.insert(4, format!("--task={task}"));
        }
        if agent.name() == "claude"
            && let Some(flag) = std::fs::read_to_string(&self.claude_settings)
                .ok()
                .and_then(|text| mode_flag(&text))
        {
            args.insert(4, flag);
        }
        if !prompt.is_empty() {
            args.extend(["--".to_string(), prompt.to_string()]);
        }
        self.started(args).await
    }

    /// Make a worktree of `repo` on `branch` with an agent running `prompt`
    /// in it, and give back what tuios printed: an exit 0 is the success, the
    /// shape is tuios's to change.
    pub async fn worktree_new(
        &self,
        branch: &str,
        repo: &str,
        agent: Spawnable,
        prompt: &str,
    ) -> Result<String, Trouble> {
        let mut argv = self.argv.clone();
        argv.extend([
            "worktree".to_string(),
            "new".to_string(),
            branch.to_string(),
            format!("--repo={repo}"),
            format!("--agent={}", agent.command()),
            "--detach".to_string(),
            format!("--prompt={prompt}"),
            "--json".to_string(),
        ]);
        let ran = command::run(&argv, START_LIMIT.max(self.limit))
            .await
            .map_err(Trouble::NotRun)?;
        if !ran.ok {
            let said = if ran.stderr.trim().is_empty() {
                ran.stdout
            } else {
                ran.stderr
            };
            return Err(Trouble::Refused(said));
        }
        Ok(ran.stdout)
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

fn is_greeting(line: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(line)
        .is_ok_and(|v| v.get("type").and_then(|t| t.as_str()) == Some("subscribed"))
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

#[cfg(test)]
mod tests {
    use super::mode_flag;

    #[test]
    fn mode_flag_is_the_settings_default_mode() {
        assert_eq!(
            mode_flag(r#"{"permissions":{"defaultMode":"auto","allow":[]}}"#).as_deref(),
            Some("--permission-mode=auto")
        );
        assert_eq!(mode_flag(r#"{"permissions":{"allow":[]}}"#), None);
        assert_eq!(mode_flag(r#"{"permissions":{"defaultMode":""}}"#), None);
        assert_eq!(mode_flag("not json"), None);
    }
}
