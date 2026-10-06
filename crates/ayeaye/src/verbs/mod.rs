//! What Butler does once the router has chosen an intent.
//!
//! A verb is one file exporting a `VERB` const: the intent it answers and an
//! async function from the context and the routed target to the brief the
//! phraser will speak from. The context carries the transcript's text and the
//! last three turns, so a verb that needs free text reads it there and its
//! signature never changes. Adding one means writing that file, adding
//! `pub mod name;` and putting `name::VERB` in [`VERBS`]; nothing else in the
//! request path changes. Later verb work starts here.
//!
//! A verb's free-text arguments come from the transcript, never from a model,
//! and whatever it reads off the board or a pane is untrusted data.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant};

use ayeaye_core::route::{
    ASK_BELOW, CHECKOUT, MILESTONE, OUT_OF_SCOPE, Target, asked, intent, should_ask, spoken,
};
use serde_json::Value;

use crate::butler::Settings;
use crate::cliban::Cliban;
use crate::phrase::{Phraser, finish};
use crate::router::{Routed, Router};
use crate::swap::Swap;

pub mod status;

/// What a verb runs against.
pub struct Ctx {
    pub cliban: Cliban,
    /// The live candidates this request was routed over.
    pub targets: Vec<Target>,
    /// What the user just said; free-text arguments come from here.
    pub text: String,
    /// The last three exchanges, as user and butler lines.
    pub turns: Vec<String>,
}

/// A verb's run: the brief to speak from, or the reason it could not be had.
pub type Run = for<'a> fn(
    &'a Ctx,
    Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

pub struct Verb {
    pub intent: &'static str,
    pub run: Run,
}

/// Every verb the route path can act on. One line per verb.
pub const VERBS: &[Verb] = &[status::VERB];

/// The kinds of target the registered verbs can use.
pub fn kinds() -> Vec<&'static str> {
    let mut kinds: Vec<&'static str> = VERBS
        .iter()
        .filter_map(|v| ayeaye_core::route::intent(v.intent))
        .flat_map(|i| i.target_kinds.iter().copied())
        .filter(|k| *k != "none")
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    kinds
}

/// Parse cliban's `--json` output, one object per line; `None` when any line
/// is not one, so a half-read list counts as a failed source.
fn rows(text: &str) -> Option<Vec<Value>> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l.trim()).ok())
        .collect()
}

/// Milestone lists run this many at a time.
const FAN_OUT: usize = 8;

fn field(row: &Value, name: &str) -> String {
    row[name].as_str().unwrap_or_default().to_string()
}

/// The live targets of the asked-for kinds, as the eval harness describes
/// them, and the sources that could not be read.
pub async fn candidates(
    cliban: &Cliban,
    checkouts: Option<&Path>,
    kinds: &[&str],
) -> (Vec<Target>, Vec<String>) {
    let wants = |k: &str| kinds.contains(&k);
    let mut targets = Vec::new();
    let mut failed = Vec::new();

    // Projects are listed for their own sake and as the parents of milestones.
    let mut projects: Vec<(String, String)> = Vec::new();
    if wants("project") || wants(MILESTONE) {
        match cliban.run(&["project", "ls", "--json"]).await {
            Ok(text) => match rows(&text) {
                Some(listed) => {
                    for row in listed {
                        let (key, name) = (field(&row, "key"), field(&row, "name"));
                        if key.is_empty() {
                            continue;
                        }
                        if wants("project") {
                            targets.push(Target::project(&key, &name));
                        }
                        projects.push((key, name));
                    }
                }
                None => failed.push("projects".to_string()),
            },
            Err(_) => failed.push("projects".to_string()),
        }
    }

    if wants(MILESTONE) {
        let mut found = Vec::new();
        let mut broken = false;
        for chunk in projects.chunks(FAN_OUT) {
            let mut set = tokio::task::JoinSet::new();
            for (key, name) in chunk.iter().cloned() {
                let cliban = cliban.clone();
                set.spawn(async move {
                    let text = cliban
                        .run(&[MILESTONE, "ls", "-p", &key, "-s", "open", "--json"])
                        .await;
                    (key, name, text)
                });
            }
            while let Some(done) = set.join_next().await {
                match done {
                    Ok((key, name, Ok(text))) => found.push((key, name, text)),
                    _ => broken = true,
                }
            }
        }
        found.sort();
        for (key, name, text) in found {
            match rows(&text) {
                Some(listed) => {
                    for row in listed {
                        let milestone = field(&row, "name");
                        if !milestone.is_empty() {
                            targets.push(Target::milestone(&key, &milestone, &name));
                        }
                    }
                }
                None => broken = true,
            }
        }
        if broken {
            failed.push("milestone lists".to_string());
        }
    }

    if wants("issue") {
        let mut set = tokio::task::JoinSet::new();
        for status in ["in-progress", "in-review", "blocked"] {
            let cliban = cliban.clone();
            set.spawn(async move {
                (
                    status,
                    cliban
                        .run(&["issue", "ls", "-p", "*", "-s", status, "--json"])
                        .await,
                )
            });
        }
        let mut found = Vec::new();
        let mut broken = false;
        while let Some(done) = set.join_next().await {
            match done {
                Ok((status, Ok(text))) => found.push((status, text)),
                _ => broken = true,
            }
        }
        found.sort();
        for (status, text) in found {
            match rows(&text) {
                Some(listed) => {
                    for row in listed {
                        let (key, title) = (field(&row, "key"), field(&row, "title"));
                        if !key.is_empty() {
                            targets.push(Target::issue(&key, status, &title));
                        }
                    }
                }
                None => broken = true,
            }
        }
        if broken {
            failed.push("issues".to_string());
        }
    }

    if wants(CHECKOUT) {
        if let Some(root) = checkouts {
            let mut names: Vec<String> = std::fs::read_dir(root)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| !n.starts_with('.'))
                .collect();
            names.sort();
            targets.extend(names.iter().map(|n| Target::checkout(n)));
        }
    }
    (targets, failed)
}

/// Where Butler's reply came from, for one request.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct Trace {
    pub route_ms: u64,
    pub act_ms: u64,
    pub phrase_ms: u64,
    pub total_ms: u64,
    pub intent: Option<String>,
    pub target: Option<String>,
    pub intent_p: Option<f64>,
    pub target_p: Option<f64>,
    pub prompt_tokens: Option<u64>,
    /// Why the phraser gave nothing, so a down phraser is not read as an
    /// ungrounded draft.
    pub phrase_error: Option<String>,
}

pub struct Answer {
    pub reply: String,
    pub trace: Trace,
}

/// Route, act, phrase: one request, no agent loop.
pub struct Pipeline {
    router: Router,
    phraser: Phraser,
    cliban: Cliban,
    checkouts: Option<PathBuf>,
}

/// Exchanges of history that ride along: three, as user and butler lines.
const TURN_LINES: usize = 6;
const REASON: usize = 200;
/// Under this much time left, the phraser is skipped for the brief's lead.
const PHRASE_FLOOR: Duration = Duration::from_secs(10);
const TOO_LONG: &str = "That took too long, so I gave up on it.";

fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

impl Pipeline {
    pub fn from_settings(settings: &Settings, cliban: String) -> Result<Pipeline, String> {
        let swap = |base: &str, what: &str| Swap::at(base).map_err(|why| format!("{what}: {why}"));
        Ok(Pipeline {
            router: Router::new(swap(&settings.router, "BUTLER_ROUTER")?),
            phraser: Phraser::new(
                swap(&settings.backend, "BUTLER_BACKEND")?,
                settings.phraser.clone(),
            ),
            cliban: Cliban::new(cliban),
            checkouts: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join("dev")),
        })
    }

    /// Where checkouts are listed from; `None` lists none.
    pub fn with_checkouts(mut self, root: Option<PathBuf>) -> Pipeline {
        self.checkouts = root;
        self
    }

    pub fn model(&self) -> &str {
        self.phraser.model()
    }

    /// One answer, finished by `deadline`: every model call is clamped to
    /// the time left, and a brief already read is spoken from rather than lost.
    pub async fn answer(&self, text: &str, history: &[String], deadline: Instant) -> Answer {
        let begun = Instant::now();
        let mut trace = Trace::default();
        let turns = &history[history.len().saturating_sub(TURN_LINES)..];
        let reply = self.run(text, turns, deadline, &mut trace).await;
        trace.total_ms = ms(begun);
        Answer { reply, trace }
    }

    async fn run(
        &self,
        text: &str,
        turns: &[String],
        deadline: Instant,
        trace: &mut Trace,
    ) -> String {
        let begun = Instant::now();
        let (targets, failed) = candidates(&self.cliban, self.checkouts.as_deref(), &kinds()).await;
        let routed = self.router.route(text, turns, &targets, deadline).await;
        trace.route_ms = ms(begun);
        let Ok(routed) = routed else {
            if Instant::now() >= deadline {
                return TOO_LONG.into();
            }
            return "I can't reach my router right now, so I can't answer that.".into();
        };
        trace.intent = Some(routed.intent.clone());
        trace.target = routed.target.clone();
        trace.intent_p = Some(routed.intent_p);
        trace.target_p = Some(routed.target_p);

        let verb = VERBS.iter().find(|v| v.intent == routed.intent);
        let kinds = intent(&routed.intent).map_or(&[][..], |i| i.target_kinds);
        let targetless = kinds.is_empty() || kinds.contains(&"none") || verb.is_none();
        if should_ask(routed.intent_p, routed.target_p, targetless) {
            return ask(&routed, &targets, targetless).unwrap_or_else(|| {
                if failed.is_empty() {
                    "Sorry, I didn't catch what you meant.".into()
                } else {
                    format!(
                        "I couldn't list the {}, so I'm not sure what you mean.",
                        failed.join(" or the ")
                    )
                }
            });
        }
        if routed.intent == OUT_OF_SCOPE {
            return "That's not something I can do directly.".into();
        }
        let Some(verb) = verb else {
            return "I can't do that from here yet.".into();
        };

        let begun = Instant::now();
        let ctx = Ctx {
            cliban: self.cliban.clone(),
            targets,
            text: text.to_string(),
            turns: turns.to_vec(),
        };
        let target = routed
            .target
            .as_ref()
            .and_then(|id| ctx.targets.iter().find(|t| &t.id == id));
        let brief = (verb.run)(&ctx, target).await;
        trace.act_ms = ms(begun);
        let brief = match brief {
            Ok(brief) => brief,
            Err(why) => {
                let why = why.lines().next().unwrap_or_default();
                let mut said = format!(
                    "I couldn't read the board: {}.",
                    why.chars()
                        .take(REASON)
                        .collect::<String>()
                        .trim_end_matches('.')
                );
                if !failed.is_empty() {
                    said.push_str(&format!(
                        " I also couldn't list the {}.",
                        failed.join(" or the ")
                    ));
                }
                return said;
            }
        };

        let left = deadline.saturating_duration_since(Instant::now());
        let drafted = if left < PHRASE_FLOOR {
            trace.phrase_error = Some(format!("skipped with {left:?} left"));
            None
        } else {
            let begun = Instant::now();
            let drafted = self.phraser.phrase(text, turns, &brief, left).await;
            trace.phrase_ms = ms(begun);
            match drafted {
                Ok((said, tokens)) => {
                    trace.prompt_tokens = tokens;
                    Some(said)
                }
                Err(why) => {
                    trace.phrase_error = Some(why.to_string());
                    None
                }
            }
        };
        let mut said = finish(&brief, drafted);
        if !failed.is_empty() {
            said.push_str(&format!(
                " I couldn't list the {}, so this may be incomplete.",
                failed.join(" or the ")
            ));
        }
        said
    }
}

/// "Did you mean X, or Y?" about whichever of the intent and the target the
/// router was unsure of.
fn ask(routed: &Routed, targets: &[Target], targetless: bool) -> Option<String> {
    let options: Vec<String> = if !targetless && routed.target_p < ASK_BELOW {
        routed
            .targets
            .iter()
            .filter_map(|(id, _)| targets.iter().find(|t| &t.id == id))
            .map(spoken)
            .take(2)
            .collect()
    } else {
        routed
            .intents
            .iter()
            .filter_map(|(name, _)| asked(name))
            .map(str::to_string)
            .take(2)
            .collect()
    };
    match options.as_slice() {
        [a, b] => Some(format!("Did you mean {a}, or {b}?")),
        _ => None,
    }
}
