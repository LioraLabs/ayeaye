//! Butler's chat: HTTP exposes snapshots and specific actions, answered by the route pipeline.
use std::collections::VecDeque;
use std::future::Future;
use std::io::Write as _;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ayeaye_core::confirm::{self, Confirmed, Slot, TTL_MS, Write};
use ayeaye_core::transcript::ASSISTANT_ROLE;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::agent::Answered;
use crate::cliban::Failed;
use crate::verbs::{Answer, OKAY, Pipeline, Trace, unsure};

pub const MAX_TEXT: usize = 16 * 1024;
const MAX_MESSAGES: usize = 128;
/// Only this much of the conversation rides along with a request.
const SEED_TEXT: usize = 600;
/// A request after this long a silence starts a new conversation.
const IDLE: Duration = Duration::from_secs(10 * 60);

/// Deadlines are explicit so process tests can exercise real timeouts quickly.
#[derive(Clone, Copy)]
pub struct Limits {
    pub confirmation: Duration,
    /// The deadline a route-path answer is fitted inside.
    pub route: Duration,
    /// How long a route-path request runs before it says models are loading.
    pub notice: Duration,
    /// The silence after which a request starts a new conversation.
    pub idle: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            confirmation: Duration::from_secs(120),
            route: Duration::from_secs(120),
            notice: Duration::from_secs(3),
            idle: IDLE,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Message {
    role: String,
    text: String,
    error: bool,
    stop_reason: Option<String>,
    truncated: bool,
    #[serde(skip)]
    at: Instant,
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
    confirmations: Vec<Confirmation>,
    submissions: VecDeque<Submission>,
    error: Option<String>,
    notice: Option<String>,
    truncated: bool,
}
struct State {
    view: Snapshot,
    nonce: String,
    serial: u64,
    /// The single pending slot. Its hold, clear and every cancellation work on
    /// any `Pending` variant; only `Slot::confirm` is specific to `Confirm`.
    slot: Slot,
    /// What to say if the confirmed write now in flight is cut off.
    sending: Option<String>,
    /// The material behind the last settled answer; bounded by the pipeline
    /// and dropped on reset.
    material: Option<String>,
    /// Where the current conversation began: older messages stay on screen
    /// but never ride along with a request.
    since: Instant,
}
impl State {
    fn id(&mut self) -> String {
        self.serial += 1;
        format!("{}-{}-{}", self.nonce, self.view.generation, self.serial)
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
        self.view.connected = false;
        self.view.phase = "offline";
        self.view.error = Some(clip(&error.into(), MAX_TEXT).0);
        self.view.confirmations.clear();
        self.slot.clear();
        self.sending = None;
        self.material = None;
        self.view.version += 1;
    }
    fn message(&mut self, value: &Value) {
        let role = value["role"].as_str().unwrap_or("");
        if !matches!(role, "user" | ASSISTANT_ROLE) {
            return;
        }
        let (text, truncated) = clip(value["content"].as_str().unwrap_or(""), MAX_TEXT);
        let error = value["stopReason"] == "error";
        if role == ASSISTANT_ROLE {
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
            role: role.into(),
            text,
            error,
            stop_reason: value["stopReason"].as_str().map(|s| clip(s, 128).0),
            truncated,
            at: Instant::now(),
        });
    }
}

pub struct Manager {
    /// The pipeline answering the chat, or why there is none.
    route: Result<Arc<Pipeline>, String>,
    limits: Limits,
    state: Arc<Mutex<State>>,
    /// The request in flight.
    task: Mutex<Option<JoinHandle<()>>>,
    /// Where every turn and confirmation outcome is logged; `None` logs nothing.
    turns: Option<PathBuf>,
}
impl Manager {
    pub fn from_env() -> Arc<Self> {
        let route = Pipeline::from_settings(
            &crate::butler::Settings::from_env(),
            crate::config::locate_cliban(),
        )
        .map(Arc::new);
        let turns = crate::config::state_dir().map(|dir| dir.join("butler/turns.jsonl"));
        Self::build(route, Limits::default(), turns)
    }
    /// A Manager over the given pipeline, for tests.
    pub fn route(pipeline: Pipeline, limits: Limits) -> Arc<Self> {
        Self::build(Ok(Arc::new(pipeline)), limits, None)
    }
    /// A tested Manager that logs its turns to `turns`.
    pub fn logged(pipeline: Pipeline, limits: Limits, turns: PathBuf) -> Arc<Self> {
        Self::build(Ok(Arc::new(pipeline)), limits, Some(turns))
    }
    fn build(
        route: Result<Arc<Pipeline>, String>,
        limits: Limits,
        turns: Option<PathBuf>,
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
                    model: route
                        .as_ref()
                        .map(|pipeline| pipeline.model().to_string())
                        .unwrap_or_default(),
                    provider: "ayeaye",
                    session: "remote",
                    messages: VecDeque::new(),
                    confirmations: Vec::new(),
                    submissions: VecDeque::new(),
                    error: route.as_ref().err().cloned(),
                    notice: None,
                    truncated: false,
                },
                nonce: random.iter().map(|b| format!("{b:02x}")).collect(),
                serial: 0,
                slot: Slot::default(),
                sending: None,
                material: None,
                since: Instant::now(),
            })),
            route,
            limits,
            task: Mutex::new(None),
            turns,
        })
    }
    pub fn configure_app(&self, base: String, token: String) {
        if let Ok(pipeline) = &self.route {
            pipeline.serve_app(base, token);
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut guard = self.state.lock().unwrap();
        let s = &mut *guard;
        let mut view = s.view.clone();
        if self.route.is_ok() {
            // The confirmations are the slot, so a lapsed one
            // disappears on read.
            view.confirmations = match s.slot.current(now_ms()) {
                Some((confirm::Pending::Confirm { id, write }, expires_at)) => {
                    vec![Confirmation {
                        id: id.clone(),
                        title: write.title(),
                        message: write.body().into(),
                        expires_at,
                    }]
                }
                Some((confirm::Pending::Clarify(_), _)) | None => Vec::new(),
            };
        }
        view
    }

    pub async fn shutdown(&self) {
        self.abort_task();
    }

    fn abort_task(&self) {
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
    }

    /// The chat actions, answered by the pipeline.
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
                    if reset {
                        s.view.messages.clear();
                        s.material = None;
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
                // After a silence the request starts fresh: nothing pending,
                // no history, no material.
                let stale = s
                    .view
                    .messages
                    .back()
                    .is_some_and(|m| m.at.elapsed() > self.limits.idle);
                if stale {
                    s.slot.clear();
                    s.material = None;
                    s.since = Instant::now();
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
                    ) => confirmed = s.slot.confirm(&id, now, r).map(|c| (outcome(r), c)),
                    (Some(confirm::Pending::Confirm { .. }), Some(confirm::Reply::No)) => {
                        log(self.turns.as_deref(), json!({"event": "no"}));
                        s.slot.clear();
                        s.answer_aside(&request.text, WONT_SEND);
                        drop(s);
                        return Ok(json!({"request_id":null,"snapshot":self.snapshot()}));
                    }
                    (Some(confirm::Pending::Clarify(_)), Some(confirm::Reply::No)) => {
                        log(self.turns.as_deref(), json!({"event": "never_mind"}));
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
                    // A no with nothing pending is a cancel; just acknowledge it.
                    (None, Some(confirm::Reply::No)) => {
                        s.answer_aside(&request.text, OKAY);
                        drop(s);
                        return Ok(json!({"request_id":null,"snapshot":self.snapshot()}));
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
                    .filter(|m| m.at >= s.since && !m.error && !m.text.trim().is_empty())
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
                let material = s.material.clone();
                if let Some((event, confirmed)) = confirmed {
                    s.sending = Some(sending(&confirmed));
                    let work = logged_execute(self.turns.clone(), event, confirmed, pipeline);
                    return Ok(self.launch(s, generation, id, work));
                }
                let pipeline = Arc::clone(pipeline);
                let turns = self.turns.clone();
                let work = async move {
                    let resumed = asked.is_some();
                    let answer = match asked {
                        Some(c) => {
                            pipeline
                                .resume(c, &text, &history, material.as_deref(), deadline)
                                .await
                        }
                        None => {
                            pipeline
                                .answer(&text, &history, material.as_deref(), deadline)
                                .await
                        }
                    };
                    log(
                        turns.as_deref(),
                        json!({
                            "event": "turn",
                            "text": text,
                            "history": history,
                            "stale": stale,
                            "resumed": resumed,
                            "trace": answer.trace,
                            "reply": answer.reply,
                            "proposed": answer.proposal.is_some(),
                            "asked": answer.clarify.as_ref()
                                .map(|c| c.options.iter().map(|t| &t.id).collect::<Vec<_>>()),
                        }),
                    );
                    answer
                };
                Ok(self.launch(s, generation, id, work))
            }
            "interrupt" => {
                let _: Empty = parse(body)?;
                let mut s = self.state.lock().unwrap();
                // A pending confirmation or question survives an interrupt:
                // only a new request, a no, or expiry cancels it.
                if s.view.phase == "running" {
                    log(self.turns.as_deref(), json!({"event": "interrupt"}));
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
                    log(self.turns.as_deref(), json!({"event": "no"}));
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
                let work = logged_execute(self.turns.clone(), "yes", confirmed, pipeline);
                Ok(self.launch(s, generation, id, work))
            }
            _ => Err((404, "Unknown Butler action".into())),
        }
    }

    /// Start `work` as the request `id`. The task is stored before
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
        match &self.route {
            Ok(pipeline) => self.apply_route(pipeline, action, body).await,
            Err(why) => Err((503, why.clone())),
        }
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.state.lock().unwrap().fail("Butler owner closed");
        self.abort_task();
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
const NEVER_MIND: &str = "Okay, never mind.";
const WONT_SEND: &str = "Okay, I won't do it.";
const NOTHING_WAITING: &str = "There's nothing waiting for a yes or no, so I didn't do anything.";

fn outcome(reply: confirm::Reply) -> &'static str {
    match reply {
        confirm::Reply::Yes => "yes",
        confirm::Reply::No => "no",
        confirm::Reply::NewAgent => "new_one",
    }
}

/// Run a confirmed write, logging the whole write before it runs (so whatever
/// it was about to delete can be found again) and the reply when it is done.
fn logged_execute(
    turns: Option<PathBuf>,
    event: &'static str,
    confirmed: Confirmed,
    pipeline: &Arc<Pipeline>,
) -> impl Future<Output = Answer> + std::marker::Send + 'static {
    let write = format!("{:?}", confirmed.write());
    log(turns.as_deref(), json!({"event": event, "write": write}));
    let pipeline = Arc::clone(pipeline);
    async move {
        let answer = execute(confirmed, pipeline).await;
        log(
            turns.as_deref(),
            json!({"event": "done", "reply": answer.reply}),
        );
        answer
    }
}

/// Append one line to the turn log. A log that cannot be written never fails
/// the turn it describes.
// ponytail: grows forever; rotate if it ever gets large.
fn log(path: Option<&Path>, mut line: Value) {
    let Some(path) = path else { return };
    line["at"] = json!(now_ms());
    let _ = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        })
        .and_then(|mut file| writeln!(file, "{line}"));
}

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
    // A board write that failed keeps cliban's whole error for a follow-up.
    let mut material = None;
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
            | Write::Edit { .. }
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
        // A spawn always starts a new agent, so "new one" is a yes to it.
        (
            Write::Spawn {
                dir,
                agent,
                place,
                prompt,
                ..
            },
            Yes | NewAgent,
        ) => crate::verbs::spawn::execute(dir, agent, place, prompt, None, app.as_ref()).await,
        // A hand-off reads it as a fresh agent instead of the running one; a
        // running TuiOS agent becomes its parent.
        (
            Write::Handoff {
                dir,
                agent,
                place,
                prompt,
                pane,
                ..
            },
            _,
        ) => {
            let parent = pane.as_ref().map(|(id, _)| id.as_str()).filter(|id| {
                ayeaye_core::peer::PaneId::parse(id)
                    .is_ok_and(|id| ayeaye_core::tuios::is_window_id(id.pane()))
            });
            crate::verbs::spawn::execute(dir, agent, place, prompt, parent, app.as_ref()).await
        }
        (Write::Move { key, to, note, .. }, Yes) => {
            match pipeline.cliban().move_issue(key, to, note).await {
                Ok(_) => format!("Moved {key} to {to}."),
                Err(why) => {
                    material = failed_material(&why);
                    board_failed(&format!("{key} moved"), "move", why)
                }
            }
        }
        (
            Write::Capture {
                project,
                project_name,
                title,
                label,
                spec,
                priority,
                milestone,
            },
            Yes,
        ) => match pipeline
            .cliban()
            .add_issue(project, title, label, spec, priority, milestone.as_deref())
            .await
        {
            Ok(key) => format!("Made {key}, \"{title}\", in the {project_name} backlog."),
            Err(why) => {
                material = failed_material(&why);
                board_failed("the ticket was made", "make", why)
            }
        },
        (
            Write::Edit {
                key, change, args, ..
            },
            Yes,
        ) => {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match pipeline.cliban().run_with_input(&args, None).await {
                Ok(_) => format!("Updated {key}: {change}."),
                Err(why) => {
                    material = failed_material(&why);
                    board_failed(&format!("{key} was updated"), "change", why)
                }
            }
        }
        (Write::BlogIdea { .. } | Write::Notify { .. } | Write::Push { .. }, Yes) => {
            crate::verbs::perform(&confirmed).await
        }
        (Write::StopAgent { to, .. }, NewAgent) => {
            format!("That was about closing the {to}, not a new agent, so I didn't do it.")
        }
        (Write::StopAgent { pane, to, .. }, Yes) => {
            crate::verbs::stop_agent::close(pane, to, app.as_ref()).await
        }
        (Write::CleanUp { .. }, NewAgent) => {
            "That was about a clean-up, not a new agent, so I didn't do it.".to_string()
        }
        (
            Write::CleanUp {
                root,
                agents,
                prunes,
                ..
            },
            Yes,
        ) => {
            crate::verbs::clean_up::execute(root, agents, prunes, app.as_ref(), &pipeline.tmux())
                .await
        }
        (Write::Answer { to, .. }, NewAgent) => {
            format!("That was an answer for the {to}, not a new agent, so I didn't press anything.")
        }
        (
            Write::Answer {
                pane,
                to,
                key,
                said,
                question,
                prompt,
            },
            Yes,
        ) => {
            crate::verbs::answer_prompt::execute(
                pane,
                to,
                key,
                said,
                question.as_deref(),
                prompt.as_deref(),
                app.as_ref(),
            )
            .await
        }
    };
    Answer {
        reply,
        trace: Trace::default(),
        proposal: None,
        clarify: None,
        material,
    }
}
fn failed_material(why: &Failed) -> Option<String> {
    match why {
        Failed::Said(said) => crate::verbs::kept(said),
        Failed::TimedOut(_) => None,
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
            "I'm not sure the {agent} started in {place}: it was interrupted. I won't retry it; check TuiOS before asking again."
        ),
        Write::Move { key, .. } => format!(
            "I'm not sure {key} moved: it was interrupted. I won't retry it; check the board."
        ),
        Write::Capture { .. } => "I'm not sure the ticket was made: it was interrupted. I won't retry it; check the board.".to_string(),
        Write::Edit { key, .. } => format!(
            "I'm not sure {key} was updated: it was interrupted. I won't retry it; check the board."
        ),
        Write::BlogIdea { .. } => {
            "I'm not sure the idea was saved: it was interrupted. I won't retry it.".to_string()
        }
        Write::Notify { .. } | Write::Push { .. } => {
            "I'm not sure that reached your phone: it was interrupted. I won't retry it.".to_string()
        }
        Write::StopAgent { to, .. } => {
            crate::verbs::stop_agent::unsure_closed(to, "it was interrupted")
        }
        Write::CleanUp { .. } => "I'm not sure how much of the clean-up happened: it was interrupted. I won't retry it; ask me to clean up again to see what's left.".to_string(),
        Write::Answer { to, .. } => unsure(to, "the key press was interrupted"),
    }
}

async fn send(pane: &str, to: &str, text: &str, app: Option<crate::verbs::App>) -> String {
    match app {
        None => "I can't reach the app to send that.".to_string(),
        Some(app) => {
            let body = json!({"pane":pane,"text":text,"enter":true,"queue":true,"origin":"voice"});
            match app.post(ayeaye_core::http::route::SEND, &body).await {
                Ok((status, said)) => {
                    if status == 200 && said["ok"] == true {
                        if said["queued"] == true {
                            format!("Queued for the {to}; it goes in when it is at rest.")
                        } else {
                            format!("Sent to the {to}.")
                        }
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
    let mut material = None;
    let reply = match tokio::time::timeout(limits.route + OVERRUN, work).await {
        Ok(Ok(done)) => {
            proposal = done.proposal;
            clarify = done.clarify;
            material = done.material;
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
            // A confirmed write that overran may still have landed.
            "content": state.lock().unwrap().sending.clone()
                .unwrap_or_else(|| "That took too long, so I gave up on it.".into()),
            "stopReason": "stop",
        }),
    };
    let mut s = state.lock().unwrap();
    if current(&s) {
        s.sending = None;
        s.material = material;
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

    #[tokio::test(start_paused = true)]
    async fn a_confirmed_write_that_overran_says_it_may_not_have_landed() {
        let manager = Manager::build(Err(String::new()), Limits::default(), None);
        let limits = Limits {
            route: Duration::from_millis(50),
            ..Limits::default()
        };
        let (id, generation) = {
            let mut s = manager.state.lock().unwrap();
            s.sending = Some("I'm not sure that reached the work pane: cut off.".into());
            s.begin()
        };
        settle_route(
            Arc::clone(&manager.state),
            generation,
            id,
            limits,
            std::future::pending::<Answer>(),
        )
        .await;
        let s = manager.state.lock().unwrap();
        let said = s.view.messages.back().unwrap().text.clone();
        assert!(
            said.contains("I'm not sure that reached the work pane"),
            "{said}"
        );
        assert!(!said.contains("took too long"), "{said}");
    }

    fn held(manager: &Manager, id: &str) {
        let write = Write::Tell {
            pane: "p".into(),
            to: "work pane".into(),
            text: "hi".into(),
            relay: false,
            state: None,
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

    #[tokio::test]
    async fn a_failed_board_write_keeps_cliban_s_whole_error_as_material() {
        let (cliban, _) =
            crate::verbs::fakes::cliban("kept", "printf 'error: no\\nmore detail\\n' >&2; exit 1");
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline =
            Arc::new(Pipeline::from_settings(&settings, cliban.program.clone()).unwrap());
        let mut slot = confirm::Slot::default();
        let write = Write::Move {
            key: "A-1".into(),
            title: "t".into(),
            from: "todo".into(),
            to: "done".into(),
            note: String::new(),
        };
        slot.hold(
            confirm::Pending::Confirm {
                id: "c1".into(),
                write,
            },
            10,
        );
        let confirmed = slot.confirm("c1", 0, confirm::Reply::Yes).unwrap();
        let answer = execute(confirmed, pipeline).await;
        assert!(
            answer.reply.starts_with("I didn't move it"),
            "{}",
            answer.reply
        );
        assert!(answer.material.unwrap().contains("more detail"));
    }

    #[tokio::test]
    async fn a_failed_board_write_edit_keeps_cliban_s_whole_error_as_material() {
        let (cliban, _) = crate::verbs::fakes::cliban(
            "kept-edit",
            "printf 'error: no\\nmore detail\\n' >&2; exit 1",
        );
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline =
            Arc::new(Pipeline::from_settings(&settings, cliban.program.clone()).unwrap());
        let mut slot = confirm::Slot::default();
        let write = Write::Edit {
            key: "A-1".into(),
            title: "t".into(),
            change: "archive it".into(),
            args: vec!["issue".into(), "archive".into(), "A-1".into()],
            one_at_a_time: false,
        };
        slot.hold(
            confirm::Pending::Confirm {
                id: "c1".into(),
                write,
            },
            10,
        );
        let confirmed = slot.confirm("c1", 0, confirm::Reply::Yes).unwrap();
        let answer = execute(confirmed, pipeline).await;
        assert!(
            answer.reply.starts_with("I didn't change it"),
            "{}",
            answer.reply
        );
        assert!(answer.material.unwrap().contains("more detail"));
    }

    #[tokio::test]
    async fn a_pipeline_that_failed_to_build_is_reported_and_answers_503() {
        let manager = Manager::build(Err("why".into()), Limits::default(), None);
        assert_eq!(manager.snapshot().error.as_deref(), Some("why"));
        let answered = manager.action("send", br#"{"text":"hi"}"#).await;
        assert_eq!(answered.status, 503);
        assert!(answered.body.contains("why"), "{}", answered.body);
    }

    #[test]
    fn fail_clears_the_pending_slot() {
        let manager = Manager::build(Err(String::new()), Limits::default(), None);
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
        let manager = Manager::build(Err(String::new()), Limits::default(), None);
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
                Write::Edit {
                    key: "A-1".into(),
                    title: "t".into(),
                    change: "archive it".into(),
                    args: vec!["issue".into(), "archive".into(), "A-1".into()],
                    one_at_a_time: false,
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
                    priority: "medium".into(),
                    milestone: None,
                },
                "That wasn't about an agent, so I didn't do it.",
            ),
            (
                Write::Tell {
                    pane: "p".into(),
                    to: "work pane".into(),
                    text: "hi".into(),
                    relay: false,
                    state: None,
                },
                "That was a message for the work pane, not a new agent, so I didn't send it.",
            ),
            (
                Write::StopAgent {
                    pane: "p".into(),
                    to: "work pane".into(),
                    state: String::new(),
                    last: String::new(),
                },
                "That was about closing the work pane, not a new agent, so I didn't do it.",
            ),
            (
                Write::CleanUp {
                    place: "everywhere".into(),
                    root: "/r".into(),
                    agents: vec![],
                    prunes: vec![],
                    summary: String::new(),
                },
                "That was about a clean-up, not a new agent, so I didn't do it.",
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

    #[tokio::test]
    async fn a_yes_to_a_close_kills_the_pane_through_the_app() {
        let app = crate::verbs::fake_daemon(vec![(
            ayeaye_core::http::route::KILL,
            r#"{"ok":true}"#.into(),
        )])
        .await;
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Arc::new(
            Pipeline::from_settings(&settings, "/nonexistent/cliban".into())
                .unwrap()
                .with_app(Some(app)),
        );
        let mut slot = confirm::Slot::default();
        slot.hold(
            confirm::Pending::Confirm {
                id: "c1".into(),
                write: Write::StopAgent {
                    pane: "archbtw/%5".into(),
                    to: "codex agent in cook session, window 2".into(),
                    state: "waiting".into(),
                    last: String::new(),
                },
            },
            10,
        );
        let confirmed = slot.confirm("c1", 0, confirm::Reply::Yes).unwrap();
        let answer = execute(confirmed, pipeline).await;
        assert_eq!(
            answer.reply,
            "Closed the codex agent in cook session, window 2."
        );
    }

    #[tokio::test]
    async fn the_turn_log_holds_the_whole_write_at_the_yes_and_the_reply_when_it_is_done() {
        turn_log_through("confirm", br#"{"id":"c1","confirmed":true}"#).await;
    }

    #[tokio::test]
    async fn a_spoken_yes_logs_the_whole_write_and_the_reply_too() {
        turn_log_through("send", br#"{"text":"yes"}"#).await;
    }

    async fn turn_log_through(action: &str, body: &[u8]) {
        let dir =
            std::env::temp_dir().join(format!("ayeaye-turns-{}-{action}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let turns = dir.join("turns.jsonl");
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, "cliban".into()).unwrap();
        let manager = Manager::logged(pipeline, Limits::default(), turns.clone());
        let route = Arc::clone(manager.route.as_ref().unwrap());
        manager.apply_route(&route, "start", b"{}").await.unwrap();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        manager.state.lock().unwrap().slot.hold(
            confirm::Pending::Confirm {
                id: "c1".into(),
                write: Write::CleanUp {
                    place: "everywhere".into(),
                    root: "/checkouts".into(),
                    agents: vec![],
                    prunes: vec![confirm::Prune {
                        repo: "/elsewhere/r".into(),
                        branch: "demo-7-x".into(),
                        sha: sha.into(),
                        worktree: None,
                        finished: true,
                    }],
                    summary: String::new(),
                },
            },
            now_ms() + 60_000,
        );
        manager.apply_route(&route, action, body).await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let lines = loop {
            let text = std::fs::read_to_string(&turns).unwrap_or_default();
            let lines: Vec<Value> = text
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            if lines.iter().any(|l| l["event"] == "done") {
                break lines;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no done event in the turn log: {text}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let events: Vec<_> = lines.iter().filter_map(|l| l["event"].as_str()).collect();
        assert_eq!(events, ["yes", "done"]);
        assert!(
            lines[0]["write"].as_str().unwrap().contains(sha),
            "{}",
            lines[0]
        );
        assert_eq!(
            lines[1]["reply"],
            "Kept demo-7-x: /elsewhere/r is outside /checkouts."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tell_asks_for_the_queue_and_says_when_it_was_queued() {
        let (app, seen) = crate::verbs::fake_daemon_logged(vec![(
            "/api/send",
            200,
            r#"{"ok":true,"queued":true}"#.into(),
        )])
        .await;
        assert_eq!(
            send("d/w", "codex", "hi", Some(app)).await,
            "Queued for the codex; it goes in when it is at rest."
        );
        assert!(seen.lock().unwrap()[0].2.contains(r#""queue":true"#));
        let (typed, _) =
            crate::verbs::fake_daemon_logged(vec![("/api/send", 200, r#"{"ok":true}"#.into())])
                .await;
        assert_eq!(
            send("d/%1", "codex", "hi", Some(typed)).await,
            "Sent to the codex."
        );
    }
}
