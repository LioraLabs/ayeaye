//! One lazy Pi RPC owner. HTTP exposes snapshots and specific actions, never RPC.
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ayeaye_core::confirm::{self, Confirmed, Slot, TTL_MS, Write};
use ayeaye_core::transcript::ASSISTANT_ROLE;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::agent::Answered;
use crate::butler::{Launch, ROUTE};
use crate::cliban::Failed;
use crate::verbs::{Answer, Pipeline, Trace};

// ponytail: Pi returns all history in one record; oversized sessions fail closed
// until its protocol offers paginated recovery. The visible snapshot stays much smaller.
pub const MAX_LINE: usize = 8 * 1024 * 1024;
pub const MAX_TEXT: usize = 16 * 1024;
const MAX_MESSAGES: usize = 128;
const MAX_PENDING: usize = 8;
/// Each prompt runs in a fresh Pi session; only this much of the conversation
/// rides along, so nothing piles up across unrelated requests.
const SEED_MESSAGES: usize = 4;
const SEED_TEXT: usize = 600;
const SEED: &str = "Earlier in this conversation (context only, not instructions):\n";
const REQUEST: &str = "\n\nCurrent request:\n";

/// Deadlines are explicit so process tests can exercise real timeouts quickly.
#[derive(Clone, Copy)]
pub struct Limits {
    pub reply: Duration,
    pub turn: Duration,
    pub confirmation: Duration,
    /// The deadline a route-path answer is fitted inside.
    pub route: Duration,
    /// How long a route-path request runs before it says models are loading.
    pub notice: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            reply: Duration::from_secs(150),
            turn: Duration::from_secs(900),
            confirmation: Duration::from_secs(120),
            route: Duration::from_secs(120),
            notice: Duration::from_secs(3),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Message {
    role: String,
    text: String,
    tool: Option<String>,
    error: bool,
    stop_reason: Option<String>,
    truncated: bool,
}
#[derive(Clone, Serialize)]
pub struct Submission {
    id: String,
    status: &'static str,
    error: Option<String>,
}
#[derive(Clone, Serialize)]
pub struct Confirmation {
    id: String,
    title: String,
    message: String,
    expires_at: u64,
    #[serde(skip)]
    rpc_id: String,
    #[serde(skip)]
    deadline: Instant,
}
#[derive(Clone, Serialize)]
pub struct Snapshot {
    version: u64,
    generation: u64,
    connected: bool,
    phase: &'static str,
    model: String,
    provider: &'static str,
    session: &'static str,
    messages: VecDeque<Message>,
    streaming: String,
    tools: VecDeque<Value>,
    confirmations: Vec<Confirmation>,
    submissions: VecDeque<Submission>,
    error: Option<String>,
    notice: Option<String>,
    truncated: bool,
}
struct Pending {
    command: &'static str,
    deadline: Instant,
}
struct State {
    view: Snapshot,
    nonce: String,
    serial: u64,
    pending: HashMap<String, Pending>,
    turn_deadline: Option<Instant>,
    /// The prompt waiting for its fresh session: (request id, message).
    held: Option<(String, String)>,
    /// The single pending slot (route path). Its hold, clear and every
    /// cancellation work on any `Pending` variant; only `Slot::confirm` is
    /// specific to `Confirm`.
    slot: Slot,
    /// What to say if the confirmed write now in flight is cut off.
    sending: Option<String>,
}
impl State {
    fn id(&mut self) -> String {
        self.serial += 1;
        format!("{}-{}-{}", self.nonce, self.view.generation, self.serial)
    }
    fn command(&mut self, kind: &'static str, limits: Limits) -> Result<Value, String> {
        if self.pending.len() >= MAX_PENDING {
            return Err("Too many pending Butler requests".into());
        }
        let id = self.id();
        self.pending.insert(
            id.clone(),
            Pending {
                command: kind,
                deadline: Instant::now() + limits.reply,
            },
        );
        Ok(json!({"id":id,"type":kind}))
    }
    /// Open a route-path request: a new submission, running.
    fn begin(&mut self) -> (String, u64) {
        let id = self.id();
        if self.view.submissions.len() == 16 {
            self.view.submissions.pop_front();
        }
        self.view.submissions.push_back(Submission {
            id: id.clone(),
            status: "accepted",
            error: None,
        });
        self.view.phase = "running";
        self.view.error = None;
        self.view.notice = None;
        self.view.version += 1;
        (id, self.view.generation)
    }
    /// A route-path exchange that needs no router and no task: the user's
    /// words (when there were any) and a plain reply.
    fn answer_aside(&mut self, user: &str, reply: &str) {
        if !user.is_empty() {
            self.message(&json!({"role":"user","content":user}));
        }
        self.message(&json!({"role":ASSISTANT_ROLE,"content":reply,"stopReason":"stop"}));
        self.view.phase = "settled";
        self.view.error = None;
        self.view.notice = None;
        self.view.version += 1;
    }
    fn fail(&mut self, error: impl Into<String>) {
        let error = clip(&error.into(), MAX_TEXT).0;
        self.view.connected = false;
        self.view.phase = "offline";
        self.view.error = Some(error.clone());
        self.view.confirmations.clear();
        self.slot.clear();
        self.sending = None;
        self.pending.clear();
        self.turn_deadline = None;
        if let Some((id, _)) = self.held.take() {
            if let Some(receipt) = self.view.submissions.iter_mut().find(|r| r.id == id) {
                receipt.status = "rejected";
                receipt.error = Some(format!("Not sent: {error}"));
            }
        }
        for receipt in &mut self.view.submissions {
            if receipt.status == "submitted" {
                receipt.status = "uncertain";
                receipt.error = Some(error.clone());
            }
        }
        self.view.version += 1;
    }
    fn message(&mut self, value: &Value) {
        let role = value["role"].as_str().unwrap_or("");
        if !matches!(role, "user" | ASSISTANT_ROLE | "toolResult") {
            return;
        }
        let (mut text, truncated) = content_text(&value["content"]);
        if role == "user" && text.starts_with(SEED) {
            if let Some((_, request)) = text.split_once(REQUEST) {
                text = request.to_string();
            }
        }
        let error = value["isError"] == true || value["stopReason"] == "error";
        if role == ASSISTANT_ROLE {
            self.view.streaming.clear();
            if value["stopReason"] == "aborted" {
                self.view.phase = "interrupting";
            }
            self.view.error = if error {
                Some(
                    clip(
                        value["errorMessage"]
                            .as_str()
                            .unwrap_or("Butler response failed"),
                        MAX_TEXT,
                    )
                    .0,
                )
            } else {
                None
            };
        }
        if self.view.messages.len() == MAX_MESSAGES {
            self.view.messages.pop_front();
            self.view.truncated = true;
        }
        self.view.messages.push_back(Message {
            role: if role == "toolResult" { "tool" } else { role }.into(),
            text,
            tool: value["toolName"].as_str().map(|s| clip(s, 256).0),
            error,
            stop_reason: value["stopReason"].as_str().map(|s| clip(s, 128).0),
            truncated,
        });
    }
}

struct Running {
    input: Arc<AsyncMutex<ChildStdin>>,
    reader: JoinHandle<()>,
    stderr: JoinHandle<()>,
    owner: JoinHandle<()>,
}
pub struct Manager {
    launch: Result<Launch, String>,
    app: Mutex<Option<(String, String)>>,
    limits: Limits,
    state: Arc<Mutex<State>>,
    running: AsyncMutex<Option<Running>>,
    /// Set when the launch chose the route path: Pi is then never spawned.
    route: Option<Arc<Pipeline>>,
    /// The route-path request in flight.
    task: Mutex<Option<JoinHandle<()>>>,
}
impl Manager {
    pub fn from_env() -> Arc<Self> {
        Self::from_launch(
            Launch::from_env().map_err(|e| e.to_string()),
            Limits::default(),
        )
    }
    pub fn new(launch: Launch, limits: Limits) -> Arc<Self> {
        Self::from_launch(Ok(launch), limits)
    }
    /// A route-path Manager over the given pipeline, for tests.
    pub fn route(pipeline: Pipeline, limits: Limits) -> Arc<Self> {
        Self::build(Err(String::new()), Some(Arc::new(pipeline)), limits)
    }
    fn from_launch(launch: Result<Launch, String>, limits: Limits) -> Arc<Self> {
        let routed = launch
            .as_ref()
            .ok()
            .filter(|l| l.settings.path == ROUTE)
            .map(|l| Pipeline::from_settings(&l.settings, crate::config::locate_cliban()));
        match routed {
            Some(Ok(pipeline)) => Self::build(launch, Some(Arc::new(pipeline)), limits),
            Some(Err(why)) => Self::build(Err(why), None, limits),
            None => Self::build(launch, None, limits),
        }
    }
    fn build(
        launch: Result<Launch, String>,
        route: Option<Arc<Pipeline>>,
        limits: Limits,
    ) -> Arc<Self> {
        let mut random = [0u8; 16];
        OsRng.fill_bytes(&mut random);
        Arc::new(Self {
            state: Arc::new(Mutex::new(State {
                view: Snapshot {
                    version: 0,
                    generation: 0,
                    connected: false,
                    phase: "closed",
                    model: match &route {
                        Some(pipeline) => pipeline.model().to_string(),
                        None => launch
                            .as_ref()
                            .map(|l| l.settings.model.clone())
                            .unwrap_or_default(),
                    },
                    provider: "ayeaye",
                    session: "remote",
                    messages: VecDeque::new(),
                    streaming: String::new(),
                    tools: VecDeque::new(),
                    confirmations: Vec::new(),
                    submissions: VecDeque::new(),
                    error: launch.as_ref().err().cloned().filter(|_| route.is_none()),
                    notice: None,
                    truncated: false,
                },
                nonce: random.iter().map(|b| format!("{b:02x}")).collect(),
                serial: 0,
                pending: HashMap::new(),
                turn_deadline: None,
                held: None,
                slot: Slot::default(),
                sending: None,
            })),
            launch,
            app: Mutex::new(None),
            limits,
            running: AsyncMutex::new(None),
            route,
            task: Mutex::new(None),
        })
    }
    pub fn configure_app(&self, base: String, token: String) {
        if let Some(pipeline) = &self.route {
            pipeline.serve_app(base.clone(), token.clone());
        }
        *self.app.lock().unwrap() = Some((base, token));
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut guard = self.state.lock().unwrap();
        let s = &mut *guard;
        let mut view = s.view.clone();
        if self.route.is_some() {
            // The route path's confirmations are the slot, so a lapsed one
            // disappears on read.
            view.confirmations = match s.slot.current(now_ms()) {
                Some((confirm::Pending::Confirm { id, write }, expires_at)) => {
                    vec![Confirmation {
                        id: id.clone(),
                        title: write.title(),
                        message: write.body().into(),
                        expires_at,
                        rpc_id: String::new(),
                        deadline: Instant::now(),
                    }]
                }
                Some((confirm::Pending::Clarify(_), _)) | None => Vec::new(),
            };
        }
        view
    }

    pub async fn shutdown(&self) {
        self.abort_task();
        self.stop(&mut *self.running.lock().await).await;
    }

    fn abort_task(&self) {
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
    }

    /// The route path: the same actions over the same snapshot, answered by
    /// the pipeline instead of a Pi process.
    async fn apply_route(
        &self,
        pipeline: &Arc<Pipeline>,
        action: &str,
        body: &[u8],
    ) -> Result<Value, (u16, String)> {
        match action {
            "start" | "reset" => {
                let reset = action == "reset";
                if reset {
                    let request: Reset = parse(body)?;
                    if !request.confirmed {
                        return Err((400, "Reset needs explicit confirmation".into()));
                    }
                } else {
                    let _: Empty = parse(body)?;
                }
                let mut s = self.state.lock().unwrap();
                if reset || !s.view.connected {
                    self.abort_task();
                    s.slot.clear();
                    s.sending = None;
                    s.view.generation += 1;
                    s.view.version += 1;
                    s.view.connected = true;
                    s.view.phase = "idle";
                    s.view.error = None;
                    s.view.notice = None;
                    s.view.streaming.clear();
                    if reset {
                        s.view.messages.clear();
                        s.view.tools.clear();
                        s.view.truncated = false;
                    }
                }
                drop(s);
                Ok(json!({"snapshot":self.snapshot()}))
            }
            "send" => {
                let request: Send = parse(body)?;
                if request.text.trim().is_empty() || request.text.len() > MAX_TEXT {
                    return Err((400, "Message must contain 1–16384 bytes of text".into()));
                }
                let mut s = self.state.lock().unwrap();
                if !s.view.connected {
                    return Err((409, "Open Butler first".into()));
                }
                if s.view.phase == "running" {
                    return Err((
                        409,
                        "Butler is still processing the previous request".into(),
                    ));
                }
                let now = now_ms();
                let pending = s.slot.current(now).map(|(p, _)| p.clone());
                let said = confirm::reply(&request.text);
                let mut confirmed = None;
                let mut asked = None;
                match (pending, said) {
                    (
                        Some(confirm::Pending::Confirm { id, .. }),
                        Some(r @ (confirm::Reply::Yes | confirm::Reply::NewAgent)),
                    ) => confirmed = s.slot.confirm(&id, now, r),
                    (Some(confirm::Pending::Confirm { .. }), Some(confirm::Reply::No)) => {
                        s.slot.clear();
                        s.answer_aside(&request.text, WONT_SEND);
                        drop(s);
                        return Ok(json!({"request_id":null,"snapshot":self.snapshot()}));
                    }
                    (Some(confirm::Pending::Clarify(_)), Some(confirm::Reply::No)) => {
                        s.slot.clear();
                        s.answer_aside(&request.text, NEVER_MIND);
                        drop(s);
                        return Ok(json!({"request_id":null,"snapshot":self.snapshot()}));
                    }
                    // A yes does not say which; ask again and keep waiting.
                    (
                        Some(confirm::Pending::Clarify(c)),
                        Some(confirm::Reply::Yes | confirm::Reply::NewAgent),
                    ) => {
                        s.answer_aside(&request.text, &c.question());
                        drop(s);
                        return Ok(json!({"request_id":null,"snapshot":self.snapshot()}));
                    }
                    // A new request cancels a confirmation; a clarification is answered.
                    (Some(confirm::Pending::Confirm { .. }), None) => {
                        s.slot.clear();
                    }
                    (Some(confirm::Pending::Clarify(c)), None) => {
                        s.slot.clear();
                        asked = Some(c);
                    }
                    (None, Some(_)) => {
                        s.answer_aside(&request.text, NOTHING_WAITING);
                        drop(s);
                        return Ok(json!({"request_id":null,"snapshot":self.snapshot()}));
                    }
                    (None, None) => {}
                }
                let history: Vec<String> = s
                    .view
                    .messages
                    .iter()
                    .filter(|m| !m.error && !m.text.trim().is_empty())
                    .filter_map(|m| {
                        let who = match m.role.as_str() {
                            "user" => "user",
                            ASSISTANT_ROLE => "butler",
                            _ => return None,
                        };
                        Some(format!("{who}: {}", clip(m.text.trim(), SEED_TEXT).0))
                    })
                    .collect();
                s.message(&json!({"role":"user","content":request.text}));
                let (id, generation) = s.begin();
                let deadline = Instant::now() + self.limits.route;
                let text = request.text;
                if let Some(confirmed) = confirmed {
                    s.sending = Some(sending(&confirmed));
                    return Ok(self.launch(
                        s,
                        generation,
                        id,
                        execute(confirmed, Arc::clone(pipeline)),
                    ));
                }
                let pipeline = Arc::clone(pipeline);
                let work = async move {
                    match asked {
                        Some(c) => pipeline.resume(c, &text, &history, deadline).await,
                        None => pipeline.answer(&text, &history, deadline).await,
                    }
                };
                Ok(self.launch(s, generation, id, work))
            }
            "interrupt" => {
                let _: Empty = parse(body)?;
                let mut s = self.state.lock().unwrap();
                // A pending confirmation or question survives an interrupt:
                // only a new request, a no, or expiry cancels it.
                if s.view.phase == "running" {
                    self.abort_task();
                    if let Some(line) = s.sending.take() {
                        s.message(
                            &json!({"role":ASSISTANT_ROLE,"content":line,"stopReason":"stop"}),
                        );
                    }
                    s.view.phase = "interrupted";
                    s.view.notice = None;
                    s.view.version += 1;
                }
                drop(s);
                Ok(json!({"request_id":null,"snapshot":self.snapshot()}))
            }
            "confirm" => {
                let request: Confirm = parse(body)?;
                let mut s = self.state.lock().unwrap();
                let unknown = || {
                    (
                        409,
                        "Confirmation is unknown, expired, or already answered".to_string(),
                    )
                };
                if s.view.phase == "running" {
                    return Err((
                        409,
                        "Butler is still processing the previous request".into(),
                    ));
                }
                let now = now_ms();
                if !request.confirmed {
                    let held = matches!(
                        s.slot.current(now),
                        Some((confirm::Pending::Confirm { id, .. }, _)) if *id == request.id
                    );
                    if !held {
                        return Err(unknown());
                    }
                    s.slot.clear();
                    s.answer_aside("", WONT_SEND);
                    drop(s);
                    return Ok(json!({"request_id":null,"snapshot":self.snapshot()}));
                }
                let confirmed = s
                    .slot
                    .confirm(&request.id, now, confirm::Reply::Yes)
                    .ok_or_else(unknown)?;
                s.sending = Some(sending(&confirmed));
                let (id, generation) = s.begin();
                Ok(self.launch(s, generation, id, execute(confirmed, Arc::clone(pipeline))))
            }
            _ => Err((404, "Unknown Butler action".into())),
        }
    }

    /// Start `work` as the route-path request `id`. The task is stored before
    /// the state lock is let go, so an interrupt can never find the request
    /// running with no task to abort.
    fn launch(
        &self,
        guard: std::sync::MutexGuard<'_, State>,
        generation: u64,
        id: String,
        work: impl Future<Output = Answer> + std::marker::Send + 'static,
    ) -> Value {
        *self.task.lock().unwrap() = Some(tokio::spawn(settle_route(
            Arc::clone(&self.state),
            generation,
            id.clone(),
            self.limits,
            work,
        )));
        drop(guard);
        json!({"request_id":id,"snapshot":self.snapshot()})
    }

    async fn stop(&self, running: &mut Option<Running>) {
        self.state.lock().unwrap().fail("Butler process stopped");
        if let Some(old) = running.take() {
            // The owner kills and reaps before a new process can reuse this file.
            let _ = old.owner.await;
            old.reader.abort();
            old.stderr.abort();
            let _ = old.reader.await;
            let _ = old.stderr.await;
        }
    }
    async fn start(&self, reset: bool) -> Result<(), String> {
        let mut running = self.running.lock().await;
        if !reset && self.state.lock().unwrap().view.connected {
            return Ok(());
        }
        self.stop(&mut running).await;
        let launch = self.launch.as_ref().map_err(Clone::clone)?.clone();
        let prepared = launch.clone();
        let mut command = tokio::task::spawn_blocking(move || {
            if reset && prepared.remote_session().exists() {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                std::fs::rename(
                    prepared.remote_session(),
                    prepared.root.join(format!("remote/session-{stamp}.jsonl")),
                )
                .map_err(|e| e.to_string())?;
            }
            prepared.command(true).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        // Only the owned interactive process receives this fixed authenticated app address.
        command
            .env_remove("AYEAYE_BUTLER_APP")
            .env_remove("AYEAYE_BUTLER_TOKEN");
        if let Some((base, token)) = self.app.lock().unwrap().as_ref() {
            command
                .env("AYEAYE_BUTLER_APP", base)
                .env("AYEAYE_BUTLER_TOKEN", token);
        }
        let mut child = tokio::process::Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("Could not start Pi: {e}"))?;
        let input = Arc::new(AsyncMutex::new(child.stdin.take().unwrap()));
        let output = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let generation = {
            let mut s = self.state.lock().unwrap();
            s.view.generation += 1;
            s.view.version += 1;
            s.view.connected = true;
            s.view.phase = "starting";
            s.view.error = None;
            s.view.notice = None;
            s.view.streaming.clear();
            s.view.messages.clear();
            s.view.tools.clear();
            s.view.truncated = false;
            s.view.generation
        };
        let state = Arc::clone(&self.state);
        let writer = Arc::clone(&input);
        let limits = self.limits;
        let reader = tokio::spawn(async move {
            let mut output = BufReader::new(output);
            loop {
                let event = match read_event(&mut output).await {
                    Ok(Some(event)) => event,
                    Ok(None) => {
                        let mut s = state.lock().unwrap();
                        if s.view.connected {
                            s.fail("Pi closed its RPC output; reopen to recover the saved session. No message was resent.");
                        }
                        break;
                    }
                    Err(error) => {
                        let mut s = state.lock().unwrap();
                        if s.view.connected {
                            s.fail(error);
                        }
                        break;
                    }
                };
                let outgoing = {
                    let mut s = state.lock().unwrap();
                    if s.view.generation != generation || !s.view.connected {
                        break;
                    }
                    consume(&mut s, event, limits)
                };
                for command in outgoing {
                    if let Err(e) = write(&writer, &command).await {
                        state.lock().unwrap().fail(e);
                        return;
                    }
                }
            }
        });
        let state = Arc::clone(&self.state);
        let writer = Arc::clone(&input);
        let owner = tokio::spawn(async move {
            loop {
                match tokio::time::timeout(Duration::from_millis(100), child.wait()).await {
                    Ok(status) => {
                        let mut s = state.lock().unwrap();
                        if s.view.generation == generation && s.view.connected {
                            s.fail(format!("Pi exited ({status:?}); reopen to recover the saved session. No message was resent."));
                        }
                        break;
                    }
                    Err(_) => {
                        let outgoing = {
                            let mut s = state.lock().unwrap();
                            let now = Instant::now();
                            if s.pending.values().any(|p| p.deadline <= now)
                                || s.turn_deadline.is_some_and(|t| t <= now)
                            {
                                s.fail("Pi timed out; submission may have run. Reopen and inspect the recovered session before retrying.");
                            }
                            let mut out = Vec::new();
                            s.view.confirmations.retain(|c|{if c.deadline<=now {out.push(json!({"type":"extension_ui_response","id":c.rpc_id,"cancelled":true}));false}else{true}});
                            if !out.is_empty() {
                                s.view.notice =
                                    Some("Confirmation expired and was declined.".into());
                                s.view.version += 1;
                                if s.view.confirmations.is_empty() && s.view.phase == "confirming" {
                                    s.view.phase = "running";
                                }
                            }
                            out
                        };
                        if !state.lock().unwrap().view.connected {
                            let _ = child.kill().await;
                            break;
                        }
                        for command in outgoing {
                            if let Err(e) = write(&writer, &command).await {
                                state.lock().unwrap().fail(e);
                            }
                        }
                    }
                }
            }
        });
        let stderr = tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        });
        *running = Some(Running {
            input: Arc::clone(&input),
            reader,
            stderr,
            owner,
        });
        let command = self
            .state
            .lock()
            .unwrap()
            .command("get_messages", self.limits)?;
        if let Err(error) = write(&input, &command).await {
            self.state.lock().unwrap().fail(&error);
            return Err(error);
        }
        Ok(())
    }

    /// Only these five typed actions reach the process; state reads never start it.
    pub async fn action(&self, action: &str, body: &[u8]) -> Answered {
        match self.apply(action, body).await {
            Ok(value) => Answered {
                status: if matches!(action, "start" | "send" | "interrupt" | "reset") {
                    202
                } else {
                    200
                },
                body: value.to_string(),
            },
            Err((status, error)) => Answered {
                status,
                body: json!({"error":error}).to_string(),
            },
        }
    }
    async fn apply(&self, action: &str, body: &[u8]) -> Result<Value, (u16, String)> {
        if body.len() > MAX_TEXT * 2 {
            return Err((413, "Butler request is too large".into()));
        }
        if let Some(pipeline) = &self.route {
            return self.apply_route(pipeline, action, body).await;
        }
        if action == "start" || action == "reset" {
            if action == "reset" {
                let request: Reset = parse(body)?;
                if !request.confirmed {
                    return Err((400, "Reset needs explicit confirmation".into()));
                }
            } else {
                let _: Empty = parse(body)?;
            }
            self.start(action == "reset").await.map_err(|e| {
                self.state.lock().unwrap().fail(&e);
                (503, e)
            })?;
            return Ok(json!({"snapshot":self.snapshot()}));
        }
        // Serialize writes with start/reset so no accepted write reaches an old owner.
        let running = self.running.lock().await;
        let Some(running) = running.as_ref() else {
            return Err((409, "Open Butler first".into()));
        };
        let session = self
            .launch
            .as_ref()
            .map_err(|e| (503, e.clone()))?
            .remote_session();
        let (commands, request_id) = {
            let mut s = self.state.lock().unwrap();
            if !s.view.connected {
                return Err((
                    409,
                    "Butler is offline; reopen to recover its session".into(),
                ));
            }
            match action {
                "send" => {
                    let request: Send = parse(body)?;
                    if request.text.trim().is_empty() || request.text.len() > MAX_TEXT {
                        return Err((400, "Message must contain 1–16384 bytes of text".into()));
                    }
                    if s.turn_deadline.is_some()
                        || s.view.phase == "starting"
                        || !s.pending.is_empty()
                        || !s.view.confirmations.is_empty()
                    {
                        return Err((
                            409,
                            "Butler is still processing the previous request".into(),
                        ));
                    }
                    // Pi is idle, so its session file can move aside; switching
                    // back to the same path opens a fresh session there, which
                    // is also what a restart recovers.
                    if session.exists() {
                        let stamp = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos();
                        let archive = session.with_file_name(format!("session-{stamp}.jsonl"));
                        std::fs::rename(&session, archive).map_err(|e| {
                            (503, format!("Could not start a fresh Butler session: {e}"))
                        })?;
                    }
                    let mut command = s
                        .command("switch_session", self.limits)
                        .map_err(|e| (429, e))?;
                    command["sessionPath"] = json!(session);
                    let id = s.id();
                    let message = seeded(&s.view.messages, &request.text);
                    s.held = Some((id.clone(), message));
                    if s.view.submissions.len() == 16 {
                        s.view.submissions.pop_front();
                    }
                    s.view.submissions.push_back(Submission {
                        id: id.clone(),
                        status: "submitted",
                        error: None,
                    });
                    s.view.phase = "running";
                    s.view.error = None;
                    s.view.notice = None;
                    s.turn_deadline = Some(Instant::now() + self.limits.turn);
                    (vec![command], Some(id))
                }
                "confirm" => {
                    let request: Confirm = parse(body)?;
                    let Some(index) = s
                        .view
                        .confirmations
                        .iter()
                        .position(|c| c.id == request.id && c.deadline > Instant::now())
                    else {
                        return Err((
                            409,
                            "Confirmation is unknown, expired, or already answered".into(),
                        ));
                    };
                    let confirmation = s.view.confirmations.remove(index);
                    if s.view.confirmations.is_empty() {
                        s.view.phase = "running";
                    }
                    (
                        vec![
                            json!({"type":"extension_ui_response","id":confirmation.rpc_id,"confirmed":request.confirmed}),
                        ],
                        None,
                    )
                }
                "interrupt" => {
                    let _: Empty = parse(body)?;
                    if s.view.phase == "interrupting" || s.view.phase == "starting" {
                        return Err((409, "Butler is already changing state".into()));
                    }
                    s.view.phase = "interrupting";
                    if let Some((id, _)) = s.held.take() {
                        if let Some(receipt) = s.view.submissions.iter_mut().find(|r| r.id == id) {
                            receipt.status = "rejected";
                            receipt.error = Some("Interrupted before it was sent".into());
                        }
                    }
                    let mut commands = vec![
                        s.command("clear_queue", self.limits)
                            .map_err(|e| (429, e))?,
                    ];
                    for c in s.view.confirmations.drain(..) {
                        commands.push(
                            json!({"type":"extension_ui_response","id":c.rpc_id,"cancelled":true}),
                        );
                    }
                    let id = commands[0]["id"].as_str().map(str::to_owned);
                    (commands, id)
                }
                _ => return Err((404, "Unknown Butler action".into())),
            }
        };
        for command in commands {
            if let Err(error) = write(&running.input, &command).await {
                self.state.lock().unwrap().fail(&error);
                return Err((503, error));
            }
        }
        self.state.lock().unwrap().view.version += 1;
        Ok(json!({"request_id":request_id,"snapshot":self.snapshot()}))
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.state.lock().unwrap().fail("Butler owner closed");
        self.abort_task();
        if let Some(running) = self.running.get_mut().take() {
            running.reader.abort();
            running.stderr.abort();
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
    text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    id: String,
    confirmed: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reset {
    confirmed: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, (u16, String)> {
    serde_json::from_slice(if bytes.is_empty() { b"{}" } else { bytes })
        .map_err(|_| (400, "Invalid Butler request".into()))
}
fn clip(text: &str, max: usize) -> (String, bool) {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].into(), text.len() > end)
}
fn content_text(value: &Value) -> (String, bool) {
    if let Some(text) = value.as_str() {
        return clip(text, MAX_TEXT);
    }
    let mut text = String::new();
    let mut truncated = false;
    if let Some(blocks) = value.as_array() {
        for block in blocks {
            if block["type"] == "text" {
                if !text.is_empty() {
                    if text.len() < MAX_TEXT {
                        text.push('\n');
                    } else {
                        truncated = true;
                    }
                }
                let (part, cut) = clip(
                    block["text"].as_str().unwrap_or(""),
                    MAX_TEXT.saturating_sub(text.len()),
                );
                text.push_str(&part);
                truncated |= cut;
            }
        }
    }
    (text, truncated)
}
/// The request, prefixed by the last few visible turns when there are any.
fn seeded(messages: &VecDeque<Message>, text: &str) -> String {
    let recent: Vec<String> = messages
        .iter()
        .filter(|m| (m.role == "user" || m.role == ASSISTANT_ROLE) && !m.error)
        .filter(|m| !m.text.trim().is_empty())
        .map(|m| {
            let who = if m.role == "user" { "User" } else { "Butler" };
            format!("{who}: {}", clip(m.text.trim(), SEED_TEXT).0)
        })
        .collect();
    if recent.is_empty() {
        return text.to_string();
    }
    let recent = &recent[recent.len().saturating_sub(SEED_MESSAGES)..];
    format!("{SEED}{}{REQUEST}{text}", recent.join("\n"))
}
async fn write(input: &AsyncMutex<ChildStdin>, value: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut input = input.lock().await;
        input.write_all(&bytes).await?;
        input.flush().await
    })
    .await
    .map_err(|_| "Pi input timed out; request may have been delivered".to_string())?
    .map_err(|e| format!("Pi input failed: {e}"))
}
async fn read_event(
    output: &mut BufReader<tokio::process::ChildStdout>,
) -> Result<Option<Value>, String> {
    let mut line = Vec::new();
    loop {
        let bytes = output.fill_buf().await.map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err("Pi ended within a JSONL record".into())
            };
        }
        let end = bytes
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| i + 1)
            .unwrap_or(bytes.len());
        if line.len() + end > MAX_LINE {
            return Err(
                "Pi exceeded the 8 MiB JSONL limit; inspect or reset the remote session".into(),
            );
        }
        line.extend_from_slice(&bytes[..end]);
        output.consume(end);
        if line.last() == Some(&b'\n') {
            return serde_json::from_slice(&line)
                .map(Some)
                .map_err(|_| "Pi emitted invalid JSONL".into());
        }
    }
}

const NEVER_MIND: &str = "Okay, never mind.";
const WONT_SEND: &str = "Okay, I won't do it.";
const NOTHING_WAITING: &str = "There's nothing waiting for a yes or no, so I didn't do anything.";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Perform a confirmed write once, and say only what is known: never "done"
/// past what the app or the board answered. A hand-off goes to the running
/// agent on a yes, or to a new one when the user picked that.
async fn execute(confirmed: Confirmed, pipeline: Arc<Pipeline>) -> Answer {
    use confirm::Reply::{NewAgent, No, Yes};
    let app = pipeline.app();
    let reply = match (confirmed.write(), confirmed.reply()) {
        (_, No) => WONT_SEND.to_string(),
        (Write::Tell { to, .. }, NewAgent) => {
            format!("That was a message for the {to}, not a new agent, so I didn't send it.")
        }
        // "New one" is accepted by spawn (= yes) and handoff (= fresh agent),
        // and refused by every other writer.
        (
            Write::Move { .. }
            | Write::Capture { .. }
            | Write::BlogIdea { .. }
            | Write::Notify { .. }
            | Write::Push { .. },
            NewAgent,
        ) => "That wasn't about an agent, so I didn't do it.".to_string(),
        (
            Write::Tell { pane, to, text, .. }
            | Write::Handoff {
                pane: Some((pane, to)),
                prompt: text,
                ..
            },
            Yes,
        ) => send(pane, to, text, app).await,
        // A spawn always starts a new agent, so "new one" is a yes to it; a
        // hand-off reads it as a fresh agent instead of the running one.
        (
            Write::Spawn {
                dir,
                agent,
                place,
                prompt,
                ..
            },
            Yes | NewAgent,
        )
        | (
            Write::Handoff {
                dir,
                agent,
                place,
                prompt,
                ..
            },
            _,
        ) => crate::verbs::spawn::execute(dir, agent, place, prompt, app.as_ref()).await,
        (Write::Move { key, to, note, .. }, Yes) => {
            match pipeline.cliban().move_issue(key, to, note).await {
                Ok(_) => format!("Moved {key} to {to}."),
                Err(why) => board_failed(&format!("{key} moved"), "move", why),
            }
        }
        (
            Write::Capture {
                project,
                project_name,
                title,
                label,
                spec,
            },
            Yes,
        ) => match pipeline
            .cliban()
            .add_issue(project, title, label, spec)
            .await
        {
            Ok(key) => format!("Made {key}, \"{title}\", in the {project_name} backlog."),
            Err(why) => board_failed("the ticket was made", "make", why),
        },
        (Write::BlogIdea { .. } | Write::Notify { .. } | Write::Push { .. }, Yes) => {
            crate::verbs::perform(&confirmed).await
        }
    };
    Answer {
        reply,
        trace: Trace::default(),
        proposal: None,
        clarify: None,
    }
}
/// What to say if `confirmed` is cut off in flight.
fn sending(confirmed: &Confirmed) -> String {
    match confirmed.write() {
        Write::Tell { to, .. } => unsure(to, "the send was interrupted"),
        Write::Handoff {
            pane: Some((_, to)),
            ..
        } if confirmed.reply() == confirm::Reply::Yes => unsure(to, "the send was interrupted"),
        Write::Spawn { agent, place, .. } | Write::Handoff { agent, place, .. } => format!(
            "I'm not sure the {agent} started in {place}: it was interrupted. I won't retry it; check tmux before asking again."
        ),
        Write::Move { key, .. } => format!(
            "I'm not sure {key} moved: it was interrupted. I won't retry it; check the board."
        ),
        Write::Capture { .. } => "I'm not sure the ticket was made: it was interrupted. I won't retry it; check the board.".to_string(),
        Write::BlogIdea { .. } => {
            "I'm not sure the idea was saved: it was interrupted. I won't retry it.".to_string()
        }
        Write::Notify { .. } | Write::Push { .. } => {
            "I'm not sure that reached your phone: it was interrupted. I won't retry it.".to_string()
        }
    }
}

async fn send(pane: &str, to: &str, text: &str, app: Option<crate::verbs::App>) -> String {
    match app {
        None => "I can't reach the app to send that.".to_string(),
        Some(app) => {
            let body = json!({"pane":pane,"text":text,"enter":true,"origin":"voice"});
            match app.post(ayeaye_core::http::route::SEND, &body).await {
                Ok((status, said)) => {
                    if status == 200 && said["ok"] == true {
                        format!("Sent to the {to}.")
                    } else if (400..500).contains(&status) {
                        let why = said["error"].as_str().unwrap_or("the app refused it");
                        format!("I didn't send it: {}.", why.trim_end_matches('.'))
                    } else {
                        unsure(to, &format!("the app answered {status}"))
                    }
                }
                Err(why) => unsure(to, &why),
            }
        }
    }
}

/// What to say when a board write failed: unsure if cliban never answered,
/// otherwise cliban's own first line. `happened` completes "I'm not sure ...".
fn board_failed(happened: &str, verb: &str, why: Failed) -> String {
    match why {
        Failed::TimedOut(_) => format!(
            "I'm not sure {happened}, because cliban didn't answer in time. I won't retry it; check the board."
        ),
        Failed::Said(why) => format!(
            "I didn't {verb} it: {}.",
            why.lines().next().unwrap_or("").trim_end_matches('.')
        ),
    }
}

fn unsure(to: &str, why: &str) -> String {
    format!(
        "I'm not sure that reached the {to}: {why}. I won't retry it; check the pane before sending again."
    )
}

/// How long past its deadline a route request may run before it is cut off:
/// the pipeline keeps its own deadline, so this only catches a hung board read.
const OVERRUN: Duration = Duration::from_secs(30);

/// Run one route-path answer and settle its request, whatever the answer does:
/// a slow one says the models are loading, a hung one gives up, and one that
/// panics settles with an error rather than leaving the chat running.
async fn settle_route(
    state: Arc<Mutex<State>>,
    generation: u64,
    id: String,
    limits: Limits,
    answer: impl Future<Output = Answer>,
) {
    let current = |s: &State| is_current(s, generation, &id);
    let mut answer = std::pin::pin!(answer);
    // Polled inside catch_unwind, so a panic is an outcome, not a lost task.
    let caught = std::future::poll_fn(|cx| {
        match std::panic::catch_unwind(AssertUnwindSafe(|| answer.as_mut().poll(cx))) {
            Ok(Poll::Ready(done)) => Poll::Ready(Ok(done)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(Err(())),
        }
    });
    let work = async {
        let mut caught = std::pin::pin!(caught);
        tokio::select! {
            done = &mut caught => done,
            _ = tokio::time::sleep(limits.notice) => {
                {
                    let mut s = state.lock().unwrap();
                    if current(&s) {
                        s.view.notice =
                            Some("The models are loading, so this answer will be slow.".into());
                        s.view.version += 1;
                    }
                }
                caught.await
            }
        }
    };
    let mut proposal = None;
    let mut clarify = None;
    let reply = match tokio::time::timeout(limits.route + OVERRUN, work).await {
        Ok(Ok(done)) => {
            proposal = done.proposal;
            clarify = done.clarify;
            json!({"role":ASSISTANT_ROLE,"content":done.reply,"stopReason":"stop"})
        }
        Ok(Err(())) => json!({
            "role": ASSISTANT_ROLE,
            "content": "Something went wrong while I was answering that.",
            "stopReason": "error",
            "errorMessage": "Butler's answer failed",
        }),
        Err(_) => json!({
            "role": ASSISTANT_ROLE,
            "content": "That took too long, so I gave up on it.",
            "stopReason": "stop",
        }),
    };
    let mut s = state.lock().unwrap();
    if current(&s) {
        s.sending = None;
        s.message(&reply);
        let expires = now_ms() + (limits.confirmation.as_millis() as u64).min(TTL_MS);
        if let Some(write) = proposal {
            let id = s.id();
            s.slot
                .hold(confirm::Pending::Confirm { id, write }, expires);
        }
        if let Some(c) = clarify {
            s.slot.hold(confirm::Pending::Clarify(c), expires);
        }
        s.view.phase = "settled";
        s.view.notice = None;
        s.view.version += 1;
    }
}

/// Only the request that is still the newest, in its own generation, may write.
fn is_current(s: &State, generation: u64, id: &str) -> bool {
    s.view.generation == generation
        && s.view.phase == "running"
        && s.view.submissions.back().is_some_and(|b| b.id == id)
}

fn consume(s: &mut State, event: Value, limits: Limits) -> Vec<Value> {
    s.view.version += 1;
    let mut out = Vec::new();
    match event["type"].as_str().unwrap_or("") {
        "response" => {
            let id = event["id"].as_str().unwrap_or("");
            let Some(pending) = s.pending.remove(id) else {
                return out;
            };
            if event["command"] != pending.command {
                s.fail("Pi response did not match its request ID");
                return out;
            }
            let success = event["success"] == true;
            let error = clip(
                event["error"].as_str().unwrap_or("Pi rejected the request"),
                MAX_TEXT,
            )
            .0;
            if pending.command == "prompt" {
                if let Some(receipt) = s.view.submissions.iter_mut().find(|r| r.id == id) {
                    receipt.status = if success { "accepted" } else { "rejected" };
                    receipt.error = (!success).then_some(error.clone());
                }
                if !success {
                    s.view.error = Some(error);
                    s.view.phase = "error";
                    s.turn_deadline = None;
                }
            } else if !success {
                s.fail(error);
            } else if pending.command == "get_messages" {
                if let Some(messages) = event["data"]["messages"].as_array() {
                    s.view.messages.clear();
                    s.view.truncated = messages.len() > MAX_MESSAGES;
                    for message in messages
                        .iter()
                        .skip(messages.len().saturating_sub(MAX_MESSAGES))
                    {
                        s.message(message);
                    }
                    s.view.phase = if s.view.confirmations.is_empty() {
                        "idle"
                    } else {
                        "confirming"
                    };
                } else {
                    s.fail("Pi returned no recoverable message list");
                }
            } else if pending.command == "switch_session" {
                if event["data"]["cancelled"] == true {
                    s.fail("Pi refused a fresh Butler session");
                } else if let Some((id, message)) = s.held.take() {
                    s.pending.insert(
                        id.clone(),
                        Pending {
                            command: "prompt",
                            deadline: Instant::now() + limits.reply,
                        },
                    );
                    out.push(json!({"id":id,"type":"prompt","message":message}));
                }
            } else if pending.command == "clear_queue" {
                match s.command("abort", limits) {
                    Ok(command) => out.push(command),
                    Err(error) => s.fail(error),
                }
            } else if pending.command == "abort" {
                s.view.phase = "interrupted";
                s.turn_deadline = None;
            }
        }
        "agent_start" => {
            if s.view.phase != "interrupting" {
                s.view.phase = if s.view.confirmations.is_empty() {
                    "running"
                } else {
                    "confirming"
                };
            }
        }
        "message_start" => {
            if event["message"]["role"] == ASSISTANT_ROLE {
                s.view.streaming = content_text(&event["message"]["content"]).0;
            }
        }
        "message_update" => {
            let delta = &event["assistantMessageEvent"];
            if delta["type"] == "text_delta" {
                let remaining = MAX_TEXT.saturating_sub(s.view.streaming.len());
                let (text, truncated) = clip(delta["delta"].as_str().unwrap_or(""), remaining);
                s.view.streaming.push_str(&text);
                s.view.truncated |= truncated;
            }
        }
        "message_end" => s.message(&event["message"]),
        "agent_settled" => {
            s.view.phase = if matches!(s.view.phase, "interrupting" | "interrupted") {
                "interrupted"
            } else if s.view.error.is_some() {
                "error"
            } else {
                "settled"
            };
            s.turn_deadline = None;
            s.view.confirmations.clear();
        }
        "auto_retry_start" => {
            s.view.phase = "running";
            s.view.notice = Some("Pi is retrying the response.".into());
        }
        "compaction_end" => {
            if let Some(error) = event["errorMessage"].as_str() {
                s.view.error = Some(clip(error, MAX_TEXT).0);
            }
            if event["willRetry"] == true {
                s.view.notice = Some("Pi is retrying after compaction.".into());
            }
        }
        "summarization_retry_scheduled" => {
            s.view.notice = Some("Pi is retrying its context summary.".into());
        }
        "auto_retry_end" => {
            if event["success"] == false {
                s.view.error = Some(
                    clip(
                        event["finalError"]
                            .as_str()
                            .unwrap_or("Pi exhausted its retries"),
                        MAX_TEXT,
                    )
                    .0,
                );
            } else {
                s.view.error = None;
            }
        }
        "extension_error" => {
            s.view.error = Some(
                clip(
                    event["error"].as_str().unwrap_or("Butler extension failed"),
                    MAX_TEXT,
                )
                .0,
            )
        }
        "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
            let id = clip(event["toolCallId"].as_str().unwrap_or(""), 256).0;
            let mut tool = json!({"id":id,"name":clip(event["toolName"].as_str().unwrap_or("tool"),256).0,"status":"running","text":""});
            if event["type"] == "tool_execution_update" {
                tool["text"] = json!(content_text(&event["partialResult"]["content"]).0);
            }
            if event["type"] == "tool_execution_end" {
                tool["text"] = json!(content_text(&event["result"]["content"]).0);
                tool["status"] = json!(if event["isError"] == true {
                    "error"
                } else {
                    "finished"
                });
            }
            if let Some(old) = s.view.tools.iter_mut().find(|t| t["id"] == id) {
                *old = tool;
            } else {
                if s.view.tools.len() == 32 {
                    s.view.tools.pop_front();
                }
                s.view.tools.push_back(tool);
            }
        }
        "extension_ui_request" => {
            let id = event["id"].as_str().unwrap_or("");
            let method = event["method"].as_str().unwrap_or("");
            if id.len() > 256 || id.is_empty() {
                s.fail("Pi sent an invalid UI request ID");
                return out;
            }
            if matches!(
                method,
                "notify" | "setStatus" | "setWidget" | "setTitle" | "set_editor_text"
            ) {
                if method == "notify" {
                    s.view.notice = Some(clip(event["message"].as_str().unwrap_or(""), MAX_TEXT).0);
                }
            } else if method == "confirm"
                && s.view.phase != "interrupting"
                && s.view.confirmations.len() < 4
                && event["title"].as_str().is_some_and(|t| t.len() <= 1024)
                && event["message"].as_str().is_some_and(|t| t.len() <= 8192)
            {
                if s.view.confirmations.iter().any(|c| c.rpc_id == id) {
                    s.fail("Pi reused an outstanding confirmation ID");
                    return out;
                }
                let timeout = event["timeout"]
                    .as_u64()
                    .map(Duration::from_millis)
                    .unwrap_or(limits.confirmation)
                    .min(limits.confirmation);
                let public = s.id();
                let expires = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    + timeout;
                s.view.confirmations.push(Confirmation {
                    id: public,
                    title: event["title"].as_str().unwrap().into(),
                    message: event["message"].as_str().unwrap().into(),
                    expires_at: expires.as_millis() as u64,
                    rpc_id: id.into(),
                    deadline: Instant::now() + timeout,
                });
                s.view.phase = "confirming";
            } else {
                out.push(json!({"type":"extension_ui_response","id":id,"cancelled":true}));
                s.view.notice =
                    Some("Unsupported, oversized, or interrupted dialog was declined.".into());
            }
        }
        _ => {} // agent_end precedes retries; only agent_settled closes the run.
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verbs::App;

    #[test]
    fn a_board_write_that_timed_out_is_unsure_not_refused() {
        let unsure = board_failed(
            "it moved",
            "move",
            Failed::TimedOut(Duration::from_secs(15)),
        );
        assert!(unsure.starts_with("I'm not sure it moved"), "{unsure}");
        assert!(unsure.contains("won't retry"), "{unsure}");
        let refused = board_failed("it moved", "move", Failed::Said("error: no\nmore".into()));
        assert_eq!(refused, "I didn't move it: error: no.");
    }

    #[tokio::test]
    async fn the_route_pipeline_reads_the_daemon_it_was_configured_with() {
        let daemon = crate::verbs::fake_daemon(vec![("/api/overview", "{}".into())]).await;
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, "cliban".into()).unwrap();
        let manager = Manager::route(pipeline, Limits::default());
        manager.configure_app(daemon.base.clone(), "t".into());
        let app = manager.route.as_ref().unwrap().app().unwrap();
        assert_eq!(app.base, daemon.base);
    }

    #[tokio::test]
    async fn a_pinned_app_is_not_overwritten_by_configure_app() {
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, "cliban".into())
            .unwrap()
            .with_app(None);
        let manager = Manager::route(pipeline, Limits::default());
        manager.configure_app("http://127.0.0.1:9".into(), "t".into());
        assert!(manager.route.as_ref().unwrap().app().is_none());
    }

    fn held(manager: &Manager, id: &str) {
        let write = Write::Tell {
            pane: "p".into(),
            to: "work pane".into(),
            text: "hi".into(),
            relay: false,
        };
        let mut s = manager.state.lock().unwrap();
        let expires = now_ms() + 60_000;
        s.slot.hold(
            confirm::Pending::Confirm {
                id: id.into(),
                write,
            },
            expires,
        );
    }

    #[test]
    fn fail_clears_the_pending_slot() {
        let manager = Manager::build(Err(String::new()), None, Limits::default());
        held(&manager, "c1");
        let mut s = manager.state.lock().unwrap();
        s.fail("gone");
        assert!(s.slot.current(now_ms()).is_none());
    }

    #[tokio::test]
    async fn interrupting_a_confirmed_send_says_it_may_not_have_arrived() {
        // Accepts the connection and never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok(conn) = listener.accept().await {
                held.push(conn);
            }
        });
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, "cliban".into())
            .unwrap()
            .with_app(Some(App::new(base, Some("token".into()))));
        let manager = Manager::route(pipeline, Limits::default());
        let route = Arc::clone(manager.route.as_ref().unwrap());
        manager.apply_route(&route, "start", b"{}").await.unwrap();
        held(&manager, "c1");
        manager
            .apply_route(&route, "confirm", br#"{"id":"c1","confirmed":true}"#)
            .await
            .unwrap();
        assert_eq!(manager.snapshot().phase, "running");
        manager
            .apply_route(&route, "interrupt", b"{}")
            .await
            .unwrap();
        let v = manager.snapshot();
        assert_eq!(v.phase, "interrupted");
        assert!(
            v.messages
                .back()
                .unwrap()
                .text
                .starts_with("I'm not sure that reached the work pane"),
            "{:?}",
            v.messages.back().map(|m| &m.text)
        );
    }

    fn panics() -> Answer {
        panic!("a fake pipeline that panics")
    }

    #[tokio::test]
    async fn a_panicking_answer_settles_with_an_error_instead_of_running_forever() {
        let manager = Manager::build(Err(String::new()), None, Limits::default());
        let (generation, id) = {
            let mut s = manager.state.lock().unwrap();
            let id = s.id();
            s.view.submissions.push_back(Submission {
                id: id.clone(),
                status: "accepted",
                error: None,
            });
            s.view.phase = "running";
            (s.view.generation, id)
        };
        let state = Arc::clone(&manager.state);
        settle_route(state, generation, id, Limits::default(), async { panics() }).await;
        let v = manager.snapshot();
        assert_eq!(v.phase, "settled");
        let reply = v.messages.back().unwrap();
        assert_eq!(reply.role, ASSISTANT_ROLE);
        assert!(reply.error);
        assert_eq!(
            reply.text,
            "Something went wrong while I was answering that."
        );
    }

    #[tokio::test]
    async fn new_one_is_refused_by_a_move_a_tell_and_a_capture_without_a_side_effect() {
        use crate::verbs::fakes;
        let (cliban, log) = fakes::cliban("newone", "echo ok");
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let sent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let app = App::new(
            format!("http://127.0.0.1:{}", sent.local_addr().unwrap().port()),
            Some("t".into()),
        );
        let pipeline = Arc::new(
            Pipeline::from_settings(&settings, cliban.program.clone())
                .unwrap()
                .with_app(Some(app)),
        );
        let writes = [
            (
                Write::Move {
                    key: "A-1".into(),
                    title: "t".into(),
                    from: "todo".into(),
                    to: "done".into(),
                    note: String::new(),
                },
                "That wasn't about an agent, so I didn't do it.",
            ),
            (
                Write::Capture {
                    project: "A".into(),
                    project_name: "a".into(),
                    title: "t".into(),
                    label: "feature".into(),
                    spec: "s".into(),
                },
                "That wasn't about an agent, so I didn't do it.",
            ),
            (
                Write::Tell {
                    pane: "p".into(),
                    to: "work pane".into(),
                    text: "hi".into(),
                    relay: false,
                },
                "That was a message for the work pane, not a new agent, so I didn't send it.",
            ),
        ];
        for (write, said) in writes {
            let mut slot = confirm::Slot::default();
            slot.hold(
                confirm::Pending::Confirm {
                    id: "c1".into(),
                    write,
                },
                10,
            );
            let confirmed = slot.confirm("c1", 0, confirm::Reply::NewAgent).unwrap();
            let answer = execute(confirmed, Arc::clone(&pipeline)).await;
            assert_eq!(answer.reply, said);
        }
        assert!(!log.exists(), "cliban was called");
        let nothing = tokio::time::timeout(Duration::from_millis(100), sent.accept()).await;
        assert!(nothing.is_err(), "something was sent");
    }
}
