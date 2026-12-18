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
//! A writer is the same shape for a write: it exports `WRITER`, goes in
//! [`WRITERS`], and adds its arms in [`readback`], `Write::title` and
//! `Write::body` (ayeaye-core `confirm.rs`), `butler_rpc::execute` and
//! `butler_rpc::sending`. A "new one" reply is accepted by spawn (= yes) and
//! handoff (= fresh agent), and refused by every other writer.
//!
//! A writer or verb that cannot tell which of two targets was meant returns
//! `Err(which(a, b))` and the pipeline asks "A, or B?" like any target ask,
//! the answer finishing the original request.
//!
//! A verb's free-text arguments come from the transcript, never from a model,
//! and whatever it reads off the board or a pane is untrusted data.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant};

use ayeaye_core::confirm::{Clarification, Confirmed, Write};
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::route::{
    ASK_BELOW, CANCEL, CHECKOUT, HOST, LAST_ANSWER, MILESTONE, PANE, SCHEDULE, SERVICE, TELL_AGENT,
    Target, UNREAD, asked, choose, heard, intent, normalise, should_ask, spoken,
};
use ayeaye_core::turns::follow_up;
use serde_json::Value;

use crate::butler::Settings;
use crate::cliban::Cliban;
use crate::phrase::{Phraser, finish};
use crate::router::{Routed, Router};
use crate::swap::Swap;

/// How a failed source names a host whose panes could not be read.
const PANES_ON: &str = "panes on ";

pub mod agents;
pub mod answer_prompt;
pub mod blog_idea;
pub mod capture_issue;
pub mod changes;
pub mod clean_up;
pub mod crew;
pub mod drops;
pub mod edit_issue;
pub mod find_issues;
pub mod fleet;
pub mod fumbled;
pub mod handoff;
pub mod last_answer;
pub mod move_issue;
pub mod needs_me;
pub mod push;
pub mod recap;
pub mod spawn;
pub mod status;
pub mod stop_agent;
pub mod tell;

/// This machine's own daemon, read over its HTTP API: it already merges the
/// satellites' panes and forwards a pane-qualified read to the host that owns
/// the pane, so one client covers every host.
#[derive(Clone)]
pub struct App {
    pub(crate) base: String,
    token: Option<String>,
}

impl App {
    /// `base` is `http://host:port`; with no token every read fails, saying so.
    pub fn new(base: String, token: Option<String>) -> App {
        App { base, token }
    }

    /// GET `path` (with its query) as JSON.
    pub async fn get(&self, path: &str) -> Result<Value, String> {
        let token = self
            .token
            .as_deref()
            .ok_or("ayeaye has no token to ask itself with")?;
        let reply = crate::peers::forward(&self.base, token, "GET", path, &[])
            .await
            .map_err(|why| format!("ayeaye did not answer: {why}"))?;
        if reply.status != 200 {
            return Err(format!("ayeaye answered HTTP {}", reply.status));
        }
        serde_json::from_slice(&reply.body).map_err(|_| "ayeaye's answer was not JSON".to_string())
    }

    /// POST `body` to `path`: the status and the JSON answer (`Null` when it is not JSON).
    pub async fn post(&self, path: &str, body: &Value) -> Result<(u16, Value), String> {
        let token = self
            .token
            .as_deref()
            .ok_or("ayeaye has no token to ask itself with")?;
        let reply =
            crate::peers::forward(&self.base, token, "POST", path, body.to_string().as_bytes())
                .await
                .map_err(|why| why.to_string())?;
        let said = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        Ok((reply.status, said))
    }
}

/// Where capture and device writes go, and the programs they run.
#[derive(Clone, Default)]
pub struct Devices {
    pub ideas: Option<PathBuf>, // BUTLER_IDEAS
    pub ntfy: Option<String>,   // BUTLER_NTFY
    pub drops: crate::drops::Drops,
    /// The Butler backend, for image reads.
    pub vision: Option<Swap>,
    /// Tests only: look external programs up here; `None` means `PATH`.
    pub bin: Option<PathBuf>,
    /// The TuiOS whose agents are checked before a worktree is removed.
    pub tuios: crate::tuios::Tuios,
}

fn program_in(bin: Option<&Path>, name: &str) -> String {
    match bin {
        Some(dir) => dir.join(name).display().to_string(),
        None => name.to_string(),
    }
}

/// Perform a confirmed write and say what happened.
pub async fn perform(confirmed: &Confirmed) -> String {
    perform_in(confirmed, None).await
}

pub(crate) async fn perform_in(confirmed: &Confirmed, bin: Option<&Path>) -> String {
    match confirmed.write() {
        Write::BlogIdea { file, idea } => blog_idea::append(file, idea).await,
        Write::Notify { url, text, .. } => push::notify(&program_in(bin, "curl"), url, text).await,
        Write::Push {
            text,
            paste,
            paste_token,
            topic,
            ntfy_token,
            ..
        } => {
            let drops = crate::drops::Drops {
                paste: Some(paste.clone()),
                paste_token: Some(paste_token.into()),
                topic: Some(topic.clone()),
                ntfy_token: Some(ntfy_token.into()),
            };
            push::push(&program_in(bin, "curl"), text, &drops).await
        }
        // butler_rpc executes these itself, with the pipeline's app and board.
        Write::Tell { .. }
        | Write::Move { .. }
        | Write::Capture { .. }
        | Write::Edit { .. }
        | Write::Spawn { .. }
        | Write::Handoff { .. }
        | Write::StopAgent { .. }
        | Write::CleanUp { .. }
        | Write::Answer { .. } => "I can't do that from here.".into(),
    }
}

/// What a verb runs against.
pub struct Ctx {
    pub cliban: Cliban,
    /// The daemon panes and hosts are read from; `None` reads none.
    pub app: Option<App>,
    /// The cook-managed homelab checkout; `None` when there is none.
    pub homelab: Option<PathBuf>,
    /// The live candidates this request was routed over.
    pub targets: Vec<Target>,
    /// What the user just said; free-text arguments come from here.
    pub text: String,
    /// The last three exchanges, as user and butler lines.
    pub turns: Vec<String>,
    /// Where checkouts live; `None` when there is no such place.
    pub checkouts: Option<PathBuf>,
    /// The model that writes prose for a write, where a writer needs one.
    pub phraser: Option<Phraser>,
    /// When the request must be finished by.
    pub deadline: Instant,
    pub devices: Devices,
    /// What Butler's previous answer was made from, if anything was kept.
    pub material: Option<String>,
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
pub const VERBS: &[Verb] = &[
    status::VERB,
    needs_me::VERB,
    changes::VERB,
    recap::VERB,
    crew::VERB,
    fleet::VERB,
    drops::VERB,
    agents::VERB,
    find_issues::VERB,
    handoff::READ,
    last_answer::VERB,
];

/// A writer's proposal: the write to confirm, or the reason there is none.
pub type Propose = for<'a> fn(
    &'a Ctx,
    Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>>;

/// A writer proposes one write from the transcript and the routed target; it
/// returns data and never acts.
pub struct Writer {
    pub intent: &'static str,
    pub propose: Propose,
}

/// Every write the route path can propose. One line per writer; a writer only
/// proposes, and nothing writes until the user confirms.
pub const WRITERS: &[Writer] = &[
    tell::WRITER,
    move_issue::WRITER,
    capture_issue::WRITER,
    spawn::WRITER,
    handoff::OUT_OF_SCOPE,
    handoff::HOMELAB,
    blog_idea::WRITER,
    push::WRITER,
    edit_issue::WRITER,
    stop_agent::WRITER,
    clean_up::WRITER,
    answer_prompt::WRITER,
];

/// The writer that serves `intent` for these words, if any: a homelab
/// request that only reads logs or status goes to its verb instead.
fn writer_for(intent: &str, text: &str) -> Option<&'static Writer> {
    WRITERS.iter().find(|w| {
        w.intent == intent && !(intent == handoff::HOMELAB.intent && handoff::reads(text))
    })
}

/// The transcript as lowercase words, padded with spaces so whole-word phrases
/// can be found by substring (see [`has`]).
pub(super) fn words(text: &str) -> String {
    format!(" {} ", ayeaye_core::confirm::words(text))
}

/// The transcript's words with any run of two or more of the `name`'s own
/// words (the user naming it) left out; a lone shared word stays, as it
/// may be the cue or the value.
pub(super) fn without_run(text: &str, name: &str) -> String {
    let said = words(text);
    let said: Vec<&str> = said.split_whitespace().collect();
    let named = words(name);
    let named: Vec<&str> = named.split_whitespace().collect();
    let run = |i: usize| {
        (2..=said.len() - i)
            .rev()
            .find(|&k| named.windows(k).any(|w| w == &said[i..i + k]))
    };
    let mut kept = vec![];
    let mut i = 0;
    while i < said.len() {
        match run(i) {
            Some(k) => i += k,
            None => {
                kept.push(said[i]);
                i += 1;
            }
        }
    }
    format!(" {} ", kept.join(" "))
}

/// Whether `phrase` is said as whole words in the output of [`words`].
pub(super) fn has(words: &str, phrase: &str) -> bool {
    words.contains(&format!(" {phrase} "))
}

/// The first line of `text`, fit to be read aloud: no markdown emphasis or
/// quotes, and cut on a word with "..." when it runs long.
pub(crate) fn gist(text: &str) -> String {
    const GIST: usize = 80;
    let plain = ayeaye_core::chat::neutralise(text).replace(['*', '`', '"'], "");
    let line = plain
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= GIST {
        return line.to_string();
    }
    let cut: String = line.chars().take(GIST).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(w, _)| w);
    format!("{}...", cut.trim_end_matches([',', ';', ':', ' ']))
}

/// What to say when it is not known whether a key press or send reached the pane.
pub(crate) fn unsure(to: &str, why: &str) -> String {
    format!(
        "I'm not sure that reached the {to}: {why}. I won't retry it; check the pane before sending again."
    )
}

/// What Butler says back before a write, so the user hears exactly what will happen.
pub fn readback(write: &Write) -> String {
    match write {
        Write::Tell {
            to,
            text,
            relay,
            state,
            ..
        } => {
            use ayeaye_core::session::status::State;
            let now = state.map(|s| {
                let queue = s == State::Working;
                format!(
                    " {}{}.",
                    agents::said(Some(s)),
                    if queue { ", so this will queue" } else { "" }
                )
            });
            match (relay, now) {
                (true, None) => format!(
                    "Its helpers can't take messages directly. Send \"{text}\" to their parent, the {to}, instead? Say yes to send it, or no to cancel."
                ),
                (true, Some(now)) => format!(
                    "Its helpers can't take messages directly. Their parent, the {to},{now} Send \"{text}\" to it instead? Say yes to send it, or no to cancel."
                ),
                (false, None) => {
                    format!("Send \"{text}\" to the {to}? Say yes to send it, or no to cancel.")
                }
                (false, Some(now)) => format!(
                    "The {to}{now} Send \"{text}\" to it? Say yes to send it, or no to cancel."
                ),
            }
        }
        Write::Spawn { summary, .. } if summary.starts_with(char::is_lowercase) => format!(
            "{} to {}? Say yes to start or no to cancel.",
            write.title(),
            summary.trim_end_matches(['?', '.', '!'])
        ),
        Write::Spawn { summary, .. } => format!(
            "{}? {summary} Say yes to start or no to cancel.",
            write.title()
        ),
        Write::Handoff {
            pane: Some((_, to)),
            agent,
            place,
            summary,
            ..
        } => format!(
            "I can't do that myself. Hand it to the {to}, or start a new {agent} in {place}? The task: {summary} Say yes for the {to}, new one for a new {agent}, or no to cancel."
        ),
        Write::Handoff {
            agent,
            place,
            summary,
            ..
        } => format!(
            "I can't do that myself. Start a {agent} in {place} with this task: {summary} Say yes to start it, or no to cancel."
        ),
        Write::Notify { text, full, .. } | Write::Push { text, full, .. } => {
            push::readback(text, *full)
        }
        Write::BlogIdea { idea, .. } => {
            format!("Save \"{idea}\" to your blog ideas? Say yes to save it, or no to cancel.")
        }
        Write::Move {
            key,
            title,
            from,
            to,
            ..
        } => format!(
            "Move {key}, \"{title}\", from {from} to {to}? Say yes to move it, or no to cancel."
        ),
        Write::Capture {
            project_name,
            title,
            priority,
            milestone,
            ..
        } => {
            let how = match priority.as_str() {
                "medium" | "none" => "a".to_string(),
                p if p.starts_with(['a', 'e', 'i', 'o', 'u']) => format!("an {p}-priority"),
                p => format!("a {p}-priority"),
            };
            let at = milestone
                .as_ref()
                .map_or(String::new(), |m| format!(", in the {m} milestone"));
            let with = if priority == "none" {
                " with no priority"
            } else {
                ""
            };
            format!(
                "Make {how} backlog ticket{with} in {project_name}{at}: \"{title}\"? Say yes to make it, or no to cancel."
            )
        }
        Write::Edit {
            key,
            title,
            change,
            one_at_a_time,
            ..
        } => {
            let once = if *one_at_a_time {
                "I'll do one change at a time: "
            } else {
                ""
            };
            format!("{once}{key}, \"{title}\": {change}? Say yes to change it, or no to cancel.")
        }
        Write::StopAgent {
            to, state, last, ..
        } => {
            // A quoted sentence already ends itself.
            let stop = if last.ends_with(['.', '!', '?']) {
                ""
            } else {
                "."
            };
            let doing = match (state.is_empty(), last.is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!(" It's {state}."),
                (true, false) => format!(" It last said \"{last}\"{stop}"),
                (false, false) => format!(" It's {state}, last said \"{last}\"{stop}"),
            };
            format!("Close the {to}?{doing} Say yes to close it, or no to cancel.")
        }
        Write::CleanUp { summary, .. } => {
            format!("{summary} Say yes to do it all, or no to cancel.")
        }
        Write::Answer {
            to,
            key,
            said,
            question: Some(q),
            ..
        } if *said == answer_prompt::said_key(key) => format!(
            "Press {said} in the {to}, while it asks \"{}\"? Say yes to press it, or no to cancel.",
            gist(q)
        ),
        Write::Answer {
            to,
            said,
            question: Some(q),
            ..
        } => format!(
            "In the {to}, answer \"{}\" with \"{said}\"? Say yes to answer it, or no to cancel.",
            gist(q)
        ),
        Write::Answer { to, said, .. } => {
            format!("Press {said} in the {to}? Say yes to press it, or no to cancel.")
        }
    }
}

/// The kinds of target the registered verbs and writers can use.
pub fn kinds() -> Vec<&'static str> {
    let mut kinds: Vec<&'static str> = VERBS
        .iter()
        .map(|v| v.intent)
        .chain(WRITERS.iter().map(|w| w.intent))
        .filter_map(ayeaye_core::route::intent)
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

/// A ticket as the board shows it, read by the key or number asked for.
pub(super) async fn ticket(ctx: &Ctx, asked: &str) -> Result<Value, String> {
    let sorry = || format!("I couldn't read {asked} from the board");
    let shown = ctx
        .cliban
        .run(&["issue", "show", asked, "--json"])
        .await
        .map_err(|_| sorry())?;
    serde_json::from_str(shown.trim()).map_err(|_| sorry())
}

/// The key and title a [`ticket`] says for itself.
pub(super) fn key_title(shown: &Value) -> Result<(&str, &str), String> {
    let text = |name: &str| shown[name].as_str().filter(|s| !s.is_empty());
    Ok((
        text("key").ok_or("the board didn't say which ticket that is")?,
        text("title").ok_or("the board didn't say what that ticket is called")?,
    ))
}

/// Priorities and the words that name them; the last is "no priority".
pub(super) const PRIORITIES: [(&str, &str); 5] = [
    ("urgent", "urgent"),
    ("high", "high"),
    ("medium", "medium"),
    ("low", "low"),
    ("none", "no priority"),
];

/// The phrase said last in `words` among `phrases`, as the priority it names.
fn last_named(
    words: &str,
    phrases: impl Iterator<Item = (&'static str, String)>,
) -> Option<&'static str> {
    phrases
        .filter_map(|(p, phrase)| words.rfind(&format!(" {phrase} ")).map(|at| (at, p)))
        .max()
        .map(|(_, p)| p)
}

/// The priority named last in `words` (see [`words`]), if any is named at all.
pub(super) fn priority_said(words: &str) -> Option<&'static str> {
    last_named(words, PRIORITIES.iter().map(|(p, w)| (*p, w.to_string())))
}

/// The open milestones of `project` as cliban lists them, `--stats` or not;
/// `None` when they cannot be read.
pub(super) async fn milestone_rows(ctx: &Ctx, project: &str, stats: bool) -> Option<Vec<Value>> {
    let mut args = vec![MILESTONE, "ls", "-p", project, "-s", "open"];
    if stats {
        args.push("--stats");
    }
    args.push("--json");
    rows(&ctx.cliban.run(&args).await.ok()?)
}

/// What the speaker is doing with the ticket the model read: only `Asked` is
/// a change. The words are the serde names, so a grammar, a prompt and the
/// parse of a reply share one vocabulary.
#[derive(serde::Deserialize, serde::Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Request {
    Asked,
    Negated,
    Reported,
    Hypothetical,
    Unclear,
}

impl Request {
    pub(super) const ALL: [Request; 5] = [
        Request::Asked,
        Request::Negated,
        Request::Reported,
        Request::Hypothetical,
        Request::Unclear,
    ];
}

/// The word the model and the board use for `t`.
pub(super) fn word<T: serde::Serialize>(t: T) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

/// The words for each of `all`.
pub(super) fn vocabulary<T: serde::Serialize + Copy>(all: &[T]) -> Vec<String> {
    all.iter().map(|t| word(*t)).collect()
}

pub(super) fn priorities() -> Vec<String> {
    PRIORITIES.iter().map(|(p, _)| p.to_string()).collect()
}

/// `names` as a parenthesised GBNF choice, `None` with none usable.
pub(super) fn choice(names: &[String]) -> Option<String> {
    crate::phrase::one_of(names).map(|c| format!("({c})"))
}

/// The grammar rules for a model's free text: `heard` is its short reasoning
/// and `text` a value. Neither has a quote, backslash or control character
/// unescaped, and neither has a length bound but the call's token limit: a
/// reply that runs out is cut mid-string and refused as unparsable.
pub(super) const TEXT_RULES: &str = "heard ::= [^\"\\\\\\x00-\\x1f]{1,200}\n\
     text ::= ([^\"\\\\\\x00-\\x1f] | \"\\\\\" [\"\\\\])+";

/// Room for the first few words [`starts`] answers with.
const START_TOKENS: usize = 40;

/// Where the model, told by `system` what to look for, hears it start in
/// `one`: its first words as `{"starts": ...}`, `""` when it heard none, `None`
/// when there is no model or its answer could not be read. The words saved
/// are then the user's own, found with [`from`].
pub(super) async fn starts(ctx: &Ctx, system: &str, one: &str) -> Option<String> {
    let phraser = ctx.phraser.as_ref()?;
    let grammar = format!(
        "root ::= {} text? {}\n{TEXT_RULES}",
        crate::phrase::lit("{\"starts\":\""),
        crate::phrase::lit("\"}")
    );
    let left = ctx.deadline.saturating_duration_since(Instant::now());
    let reply = phraser
        .constrained(
            system,
            &format!("They said: {one}"),
            &grammar,
            START_TOKENS,
            left,
        )
        .await
        .ok()?;
    let read: serde_json::Value = serde_json::from_str(reply.trim()).ok()?;
    read["starts"].as_str().map(String::from)
}

/// `one` from the word where `start`'s words are first said in a row, to the
/// end; `None` when they never are.
pub(super) fn from(one: &str, start: &str) -> Option<String> {
    use ayeaye_core::confirm::words;
    let want = words(start);
    let want: Vec<&str> = want.split_whitespace().collect();
    let said: Vec<&str> = one.split_whitespace().collect();
    let keyed: Vec<(usize, String)> = said
        .iter()
        .enumerate()
        .flat_map(|(i, w)| {
            words(w)
                .split_whitespace()
                .map(|t| (i, t.to_string()))
                .collect::<Vec<_>>()
        })
        .collect();
    let at = keyed.windows(want.len().max(1)).find(|run| {
        !want.is_empty() && run.iter().map(|(_, t)| t.as_str()).eq(want.iter().copied())
    })?[0]
        .0;
    Some(said[at..].join(" "))
}

/// The label names of one project; `Err` when they cannot be read.
pub(super) async fn label_names(ctx: &Ctx, project: &str) -> Result<Vec<String>, String> {
    let text = ctx
        .cliban
        .run(&["label", "ls", "-p", project, "--json"])
        .await?;
    let all = rows(&text).ok_or("the label list could not be read")?;
    Ok(all
        .iter()
        .map(|r| field(r, "name"))
        .filter(|n| !n.is_empty())
        .collect())
}

/// The label names the scoped project has, or every project's when unscoped;
/// none when they cannot be read, so a label is then simply not filtered on.
pub(super) async fn labels(ctx: &Ctx, key: Option<&str>) -> Vec<String> {
    let keys: Vec<String> = match key {
        Some(key) => vec![key.to_string()],
        None => ctx
            .targets
            .iter()
            .filter(|t| t.kind == "project")
            .map(|t| t.tail().to_string())
            .collect(),
    };
    let mut names = Vec::new();
    // ponytail: one label read per project in turn; fan out if boards grow large.
    for key in keys {
        for name in label_names(ctx, &key).await.unwrap_or_default() {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

const SHELLS: &[&str] = &["bash", "zsh", "fish", "sh", "nu", "dash"];

/// The hosts an overview names that could not be read, as failed sources.
pub fn unread_hosts(overview: &Value) -> Vec<String> {
    let here = overview["host"].as_str().unwrap_or("this machine");
    let mut failed = Vec::new();
    if overview["error"].is_string() {
        failed.push(format!("{PANES_ON}{here}"));
    }
    for host in overview["hosts"].as_array().into_iter().flatten() {
        let name = host["host"].as_str().unwrap_or_default();
        if name != here && host["error"].is_string() {
            failed.push(format!("{PANES_ON}{name}"));
        }
    }
    failed
}

/// Every host an overview names: this one first, then the satellites.
fn hosts(overview: &Value) -> Vec<String> {
    let mut names: Vec<String> = overview["host"]
        .as_str()
        .map(String::from)
        .into_iter()
        .collect();
    for host in overview["hosts"].as_array().into_iter().flatten() {
        if let Some(name) = host["host"].as_str()
            && !names.iter().any(|n| n == name)
        {
            names.push(name.to_string());
        }
    }
    names
}

/// The overview's cards, each with the target it is offered to the router as;
/// a card without a usable id or session is left out.
pub fn panes(overview: &Value) -> Vec<(Target, &Value)> {
    let here = overview["host"].as_str().unwrap_or_default();
    overview["panes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|card| {
            let (host, pane) = card["id"].as_str()?.split_once('/')?;
            let session = field(card, "session");
            if pane.is_empty() || session.is_empty() {
                return None;
            }
            let cmd = field(card, "cmd");
            let what = match card["kind"].as_str() {
                Some(kind) => format!("{kind} agent"),
                None if SHELLS.contains(&cmd.as_str()) => format!("{cmd} shell"),
                None => cmd,
            };
            let host = (host != here).then_some(host);
            Some((
                Target::pane(host, &session, &field(card, "name"), pane, &what),
                card,
            ))
        })
        .collect()
}

/// The overview card of the routed pane; why not, when it is gone.
pub(super) async fn card_for(ctx: &Ctx, target: Option<&Target>) -> Result<Value, String> {
    let target = target.ok_or("no pane was named")?;
    let app = ctx.app.as_ref().ok_or("no ayeaye to read panes from")?;
    let overview = app.get(OVERVIEW_PATH).await?;
    if let Some((_, card)) = panes(&overview)
        .into_iter()
        .find(|(t, _)| t.id == target.id)
    {
        return Ok(card.clone());
    }
    let host = target.id.rsplit_once('@').map(|(_, h)| h);
    Err(match host {
        Some(h) if unread_hosts(&overview).contains(&format!("{PANES_ON}{h}")) => {
            format!("{h} could not be read, so that pane is out of reach")
        }
        _ => "that pane is gone: it closed, or its host could not be read".into(),
    })
}

/// The live targets of the asked-for kinds, as the eval harness describes
/// them, and the sources that could not be read. `said` is the request and
/// its turns: a ticket number in it is a target whatever the ticket's status.
pub async fn candidates(
    said: &str,
    cliban: &Cliban,
    checkouts: Option<&Path>,
    app: Option<&App>,
    homelab: Option<&Path>,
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
        // The open tickets, plus any ticket whose number was said: "bump 42"
        // may mean a done or backlog one.
        let numbers: Vec<String> = normalise(said)
            .into_iter()
            .filter(|t| t.bytes().all(|b| b.is_ascii_digit()))
            .collect();
        let listed = cliban
            .run(&["issue", "ls", "-p", "*", "--all", "--json"])
            .await
            .ok()
            .and_then(|text| rows(&text));
        match listed {
            Some(listed) => {
                for row in listed {
                    let (key, status) = (field(&row, "key"), field(&row, "status"));
                    let number = key.rsplit_once('-').map_or("", |(_, n)| n);
                    let open = ["in-progress", "in-review", "blocked"].contains(&status.as_str())
                        && row["archived"].as_bool() != Some(true);
                    if !key.is_empty() && (open || numbers.iter().any(|n| n == number)) {
                        targets.push(Target::issue(&key, &status, &field(&row, "title")));
                    }
                }
            }
            None => failed.push("issues".to_string()),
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

    if (wants(PANE) || wants(HOST))
        && let Some(app) = app
    {
        match app.get(OVERVIEW_PATH).await {
            Ok(overview) => {
                if wants(PANE) {
                    targets.extend(panes(&overview).into_iter().map(|(t, _)| t));
                    failed.extend(unread_hosts(&overview));
                }
                if wants(HOST) {
                    targets.extend(hosts(&overview).iter().map(|h| Target::host(h)));
                }
            }
            Err(_) => failed.push(
                match (wants(PANE), wants(HOST)) {
                    (true, true) => "panes and hosts",
                    (true, false) => "panes",
                    _ => "hosts",
                }
                .to_string(),
            ),
        }
    }

    if wants(SERVICE)
        && let Some(root) = homelab
    {
        targets.extend(
            crate::butler::services(root)
                .iter()
                .map(|s| Target::service(s)),
        );
    }
    if homelab.is_some() {
        for checked in fleet::RECIPES.iter().filter(|r| wants(r.kind)) {
            let t = checked.target();
            if !targets.iter().any(|have| have.id == t.id) {
                targets.push(t);
            }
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
    /// Kev probabilities or binary choices from the shared model.
    pub intents: Vec<(String, f64)>,
    pub targets: Vec<(String, f64)>,
    pub shortlist: Vec<String>,
    pub prompt_tokens: Option<u64>,
    /// Why the phraser gave nothing, so a down phraser is not read as an
    /// ungrounded draft.
    pub phrase_error: Option<String>,
    /// When the reply fell back to the brief's lead: the brief, capped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// The draft thrown away, and the number (or "brief") that failed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// The number (or "brief") that failed the rejected draft.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejected: Option<String>,
    /// The tool loop took the turn, even if it then handed it back.
    #[serde(rename = "loop", skip_serializing_if = "std::ops::Not::not")]
    pub looped: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<fumbled::Call>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_ms: Option<u64>,
    /// The most prompt tokens one of the loop's requests reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_prompt_tokens: Option<u64>,
    /// Why the loop handed the turn back to the router's answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// The most characters of a brief the trace keeps.
const TRACE_BRIEF: usize = 2000;

pub struct Answer {
    pub reply: String,
    pub trace: Trace,
    /// The write awaiting the user's yes, if this reply asks for one.
    pub proposal: Option<Write>,
    /// The "A, or B?" this reply asks; the next answer finishes the request.
    pub clarify: Option<Clarification>,
    /// What this answer was made from, kept for a follow-up question about it.
    pub material: Option<String>,
}

/// Route, act, phrase: one request, no agent loop.
pub struct Pipeline {
    router: Router,
    phraser: Phraser,
    cliban: Cliban,
    checkouts: Option<PathBuf>,
    app: std::sync::OnceLock<Option<App>>,
    homelab: Option<PathBuf>,
    devices: Devices,
}

/// Exchanges of history that ride along: three, as user and butler lines.
const TURN_LINES: usize = 6;
const REASON: usize = 200;
/// The most lines of a verb's brief the phraser ever sees.
const BRIEF_LINES: usize = 40;
/// The most characters of a brief, matching what the phraser reads.
pub(crate) const BRIEF_CHARS: usize = 6000;
/// Under this much time left, the phraser is skipped for the brief's lead.
const PHRASE_FLOOR: Duration = Duration::from_secs(10);
/// What a cancel with nothing pending answers.
pub const OKAY: &str = "Okay.";
const SCHEDULE_UNAVAILABLE: &str = "Scheduling isn't available yet.";
const TOO_LONG: &str = "That took too long, so I gave up on it.";

fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// A verb's brief, capped once here so no verb has to cap its own.
fn cap(brief: &str) -> String {
    let brief = brief
        .lines()
        .take(BRIEF_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    brief.chars().take(BRIEF_CHARS).collect()
}

/// The most characters of what an answer was made from that are kept for a
/// follow-up: a verb's whole brief, or a failure's whole error text.
// ponytail: keeps the head; a tail-keeping cut if logs need their newest lines past it.
pub(crate) const MATERIAL: usize = 12_000;

/// `text` bounded to MATERIAL characters, as an answer's kept material.
pub(crate) fn kept(text: &str) -> Option<String> {
    Some(text.chars().take(MATERIAL).collect())
}

impl Pipeline {
    pub fn from_settings(settings: &Settings, cliban: String) -> Result<Pipeline, String> {
        Ok(Pipeline {
            router: Router::from_settings(settings)?,
            phraser: Phraser::from_settings(settings)?,
            cliban: Cliban::new(cliban),
            checkouts: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join("dev")),
            app: std::sync::OnceLock::new(),
            homelab: Some(PathBuf::from(&settings.homelab)).filter(|p| !p.as_os_str().is_empty()),
            devices: Devices {
                ideas: settings.ideas.as_ref().map(PathBuf::from),
                ntfy: settings.ntfy.clone(),
                drops: settings.drops.clone(),
                vision: Swap::at(&settings.backend).ok(),
                bin: None,
                tuios: crate::tuios::Tuios::new(),
            },
        })
    }

    /// The daemon panes and hosts are read from; `None` reads none.
    pub fn with_app(self, app: Option<App>) -> Pipeline {
        let _ = self.app.set(app);
        self
    }

    /// Reads the daemon at `base`, unless `with_app` already pinned one.
    pub(crate) fn serve_app(&self, base: String, token: String) {
        let _ = self.app.set(Some(App::new(base, Some(token))));
    }

    pub(crate) fn tuios(&self) -> crate::tuios::Tuios {
        self.devices.tuios.clone()
    }

    pub(crate) fn cliban(&self) -> Cliban {
        self.cliban.clone()
    }

    pub(crate) fn app(&self) -> Option<App> {
        self.app.get().cloned().flatten()
    }

    /// The homelab checkout services are listed from; `None` lists none.
    pub fn with_homelab(mut self, root: Option<PathBuf>) -> Pipeline {
        self.homelab = root;
        self
    }

    /// Where capture and device writes go; tests point these at fakes.
    pub fn with_devices(mut self, devices: Devices) -> Pipeline {
        self.devices = devices;
        self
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
    pub async fn answer(
        &self,
        text: &str,
        history: &[String],
        material: Option<&str>,
        deadline: Instant,
    ) -> Answer {
        self.run(text, history, material, deadline, None).await
    }

    /// The answer to the "A, or B?" in `asked`: it completes the original
    /// request when it picks one, and is routed afresh when it picks neither.
    pub async fn resume(
        &self,
        asked: Clarification,
        text: &str,
        history: &[String],
        material: Option<&str>,
        deadline: Instant,
    ) -> Answer {
        self.run(text, history, material, deadline, Some(asked))
            .await
    }

    async fn run(
        &self,
        text: &str,
        history: &[String],
        material: Option<&str>,
        deadline: Instant,
        asked: Option<Clarification>,
    ) -> Answer {
        let begun = Instant::now();
        let turns = &history[history.len().saturating_sub(TURN_LINES)..];
        let mut out = Answer {
            reply: String::new(),
            trace: Trace::default(),
            proposal: None,
            clarify: None,
            // An ask or a failed route keeps what the last answer was made from.
            material: material.map(str::to_string),
        };
        out.reply = self
            .route_and_act(text, turns, material, deadline, asked, &mut out)
            .await;
        out.trace.total_ms = ms(begun);
        out
    }

    async fn route_and_act(
        &self,
        text: &str,
        turns: &[String],
        material: Option<&str>,
        deadline: Instant,
        asked: Option<Clarification>,
        out: &mut Answer,
    ) -> String {
        let begun = Instant::now();
        let mut missed = None;
        if let Some(c) = &asked
            && c.intent == spawn::WRITER.intent
            && c.options.is_empty()
            && let Some((name, explicit)) = spawn::folder_reply(text)
        {
            match self.spawn_in(name, &c.text, deadline, out).await {
                Ok(reply) => return reply,
                Err(why) if explicit => return self.ask_folder(&c.text, why, out),
                Err(why) => missed = Some((&c.text, why)),
            }
        }
        let said = format!("{text} {}", turns.join(" "));
        let (targets, failed) = candidates(
            &said,
            &self.cliban,
            self.checkouts.as_deref(),
            self.app.get().and_then(Option::as_ref),
            self.homelab.as_deref(),
            &kinds(),
        )
        .await;
        if let Some(asked) = &asked
            && let Some(i) = choose(text, &asked.options)
        {
            out.trace.intent = Some(asked.intent.clone());
            out.trace.target = Some(asked.options[i].id.clone());
            out.trace.intent_p = Some(1.0);
            out.trace.target_p = Some(1.0);
            let (intent, target) = (asked.intent.clone(), asked.options[i].clone());
            let ctx = self.ctx(&asked.text, turns, targets, material, deadline);
            return self
                .act(&intent, Some(target), &ctx, &failed, deadline, out)
                .await;
        }
        let routed = self.router.route(text, turns, &targets, deadline).await;
        out.trace.route_ms = ms(begun);
        if let Some((original, why)) = missed
            && routed.as_ref().map_or(true, |r| {
                r.intent == spawn::WRITER.intent || fumbled::hands_off(r, turns)
            })
        {
            return self.ask_folder(original, why, out);
        }
        let Ok(routed) = routed else {
            if Instant::now() >= deadline {
                return TOO_LONG.into();
            }
            return "I can't reach my router right now, so I can't answer that.".into();
        };
        out.trace.intent = Some(routed.intent.clone());
        out.trace.target = routed.target.clone();
        out.trace.intent_p = Some(routed.intent_p);
        out.trace.target_p = Some(routed.target_p);
        out.trace.intents = routed.intents.clone();
        out.trace.targets = routed.targets.clone();
        out.trace.shortlist = routed.shortlist.clone();

        if routed.intent == spawn::WRITER.intent && routed.intent_p >= ASK_BELOW {
            let unresolved = self.router.shared() && routed.target.is_none();
            if let Some((name, request)) = spawn::destination(text, turns, unresolved) {
                return self
                    .spawn_in(name, &request, deadline, out)
                    .await
                    .unwrap_or_else(|why| self.ask_folder(&request, why, out));
            }
            if unresolved {
                return self.ask_folder(text, "", out);
            }
        }

        if fumbled::hands_off(&routed, turns) {
            let ctx = self.ctx(text, turns, targets.clone(), material, deadline);
            let looping = Instant::now();
            let write = fumbled::is_write(&routed, text);
            let said = fumbled::run(
                &ctx,
                write,
                &mut out.trace.calls,
                &mut out.trace.loop_prompt_tokens,
            )
            .await;
            out.trace.looped = true;
            out.trace.loop_ms = Some(ms(looping));
            match said {
                Ok(fumbled::Done::Said(said)) => {
                    out.material = said.material.or(out.material.take());
                    return said.reply;
                }
                Ok(fumbled::Done::Propose { intent, target }) => {
                    out.trace.intent = Some(intent.clone());
                    out.trace.target = target.as_ref().map(|t| t.id.clone());
                    let ctx = Ctx {
                        text: fumbled::request(text, turns),
                        ..ctx
                    };
                    return self
                        .act(&intent, target, &ctx, &failed, deadline, out)
                        .await;
                }
                Ok(fumbled::Done::Ask { intent, options }) => {
                    out.trace.intent = Some(intent.clone());
                    out.trace.target = None;
                    return if options.len() == 2 {
                        self.ask_which(&intent, &fumbled::request(text, turns), options, out)
                    } else {
                        STALE_WHICH.into()
                    };
                }
                Err(why) => out.trace.fallback = Some(why),
            }
        }

        let kinds = intent(&routed.intent).map_or(&[][..], |i| i.target_kinds);
        let reads = writer_for(&routed.intent, text).is_none()
            && VERBS.iter().any(|v| v.intent == routed.intent);
        let targetless =
            kinds.is_empty() || (!reads && !WRITERS.iter().any(|w| w.intent == routed.intent));
        let unsure = routed.target_p < ASK_BELOW;
        // A declined write target must not be filled from history ("fix it").
        let declined = self.router.shared() && !reads && !targetless && routed.target.is_none();
        // "Other" in the dictated message must not change the validated recipient.
        let shared_tell = self.router.shared() && routed.intent == TELL_AGENT;
        let followed = if targetless || declined || shared_tell {
            None
        } else {
            follow_up(
                text,
                turns,
                &targets,
                kinds,
                routed.target.as_deref(),
                unsure,
            )
        };
        let target_p = if followed.is_some() {
            1.0
        } else {
            sure_of_place(&routed, &targets)
        };
        if let Some(id) = &followed {
            out.trace.target = Some(id.clone());
        }
        // An optional target the router is unsure of is not acted on: a reader
        // runs untargeted, a writer asks which one it is.
        let untargeted = kinds.contains(&"none")
            && target_p < ASK_BELOW
            && (reads || (followed.is_none() && routed.target.is_none()));
        if untargeted {
            out.trace.target = None;
        }
        let targetless = targetless || untargeted;
        if should_ask(routed.intent_p, target_p, targetless) {
            return match ask(&routed, &targets, targetless, text) {
                Some((said, clarify)) => {
                    out.clarify = clarify;
                    said
                }
                None if declined && failed.is_empty() => STALE_WHICH.into(),
                None if failed.is_empty() => "Sorry, I didn't catch what you meant.".into(),
                None => format!(
                    "I couldn't list the {}, so I'm not sure what you mean.",
                    failed.join(" or the ")
                ),
            };
        }
        let target = followed
            .or(routed.target)
            .filter(|_| !untargeted)
            .and_then(|id| targets.iter().find(|t| t.id == id).cloned());
        let ctx = self.ctx(text, turns, targets, material, deadline);
        self.act(&routed.intent, target, &ctx, &failed, deadline, out)
            .await
    }

    fn ask_folder(&self, request: &str, why: &str, out: &mut Answer) -> String {
        out.trace.intent = Some(spawn::WRITER.intent.into());
        out.trace.intent_p = Some(1.0);
        let agent = match spawn::agent_of(request) {
            Ok(agent) => ayeaye_core::confirm::agent_label(agent),
            Err(why) => return why,
        };
        out.clarify = Some(clarification(spawn::WRITER.intent, request, vec![], None));
        let hint = if self
            .checkouts
            .as_deref()
            .is_some_and(|dir| dir.ends_with("dev") && dir.is_dir())
        {
            " You can say “dev” for ~/dev."
        } else {
            " Say a folder name or path."
        };
        format!("{why} Where should I start {agent}?{hint}")
            .trim_start()
            .to_string()
    }

    async fn spawn_in(
        &self,
        name: &str,
        original: &str,
        deadline: Instant,
        out: &mut Answer,
    ) -> Result<String, &'static str> {
        let intent = spawn::WRITER.intent;
        if name.is_empty() {
            return Err("Please pick one folder.");
        }
        let app = self.app.get().and_then(Option::as_ref);
        let mut options = spawn::directories(
            app,
            self.devices.bin.as_deref(),
            self.checkouts.as_deref(),
            name,
        )
        .await?;
        if options.is_empty() {
            return Err("I couldn't find that folder.");
        }
        out.trace.intent = Some(intent.into());
        out.trace.intent_p = Some(1.0);
        let mut request = original.to_string();
        if let Some(span) = spawn::directory_span(original, true)
            && !span.is_empty()
        {
            request.replace_range(span, name);
        }
        if options.len() > 1 {
            return Ok(self.ask_which(intent, &request, options, out));
        }
        let target = options.remove(0);
        out.trace.target = Some(target.id.clone());
        out.trace.target_p = Some(1.0);
        let ctx = self.ctx(&request, &[], vec![], None, deadline);
        Ok(self
            .act(intent, Some(target), &ctx, &[], deadline, out)
            .await)
    }

    fn ctx(
        &self,
        text: &str,
        turns: &[String],
        targets: Vec<Target>,
        material: Option<&str>,
        deadline: Instant,
    ) -> Ctx {
        Ctx {
            cliban: self.cliban.clone(),
            app: self.app.get().cloned().flatten(),
            homelab: self.homelab.clone(),
            targets,
            text: text.to_string(),
            turns: turns.to_vec(),
            checkouts: self.checkouts.clone(),
            phraser: Some(self.phraser.clone()),
            deadline,
            devices: self.devices.clone(),
            material: material.map(str::to_string),
        }
    }

    /// Everything after the routing decision: propose the write or read the
    /// brief, and phrase it. `ctx.text` is the request being served.
    async fn act(
        &self,
        intent: &str,
        target: Option<Target>,
        ctx: &Ctx,
        failed: &[String],
        deadline: Instant,
        out: &mut Answer,
    ) -> String {
        let failed = &relevant(failed, intent);
        let (text, turns) = (ctx.text.as_str(), ctx.turns.as_slice());
        let target = target.as_ref();
        let spoken = |failed: &[String]| incomplete(&needed(failed, target, turns));
        let begun = Instant::now();
        // A new answer: it replaces the material it was asked after.
        out.material = None;
        if let Some(writer) = writer_for(intent, text) {
            let proposed = (writer.propose)(ctx, target).await;
            out.trace.act_ms = ms(begun);
            // The writer may have read the overview itself: its unread hosts are
            // said once, in front, not inside the readback.
            let (readback, lifted) = match &proposed {
                Ok(write) => lift_hosts(&readback(write), true),
                Err(_) => (String::new(), Vec::new()),
            };
            let mut failed = failed.clone();
            merge(&mut failed, lifted);
            let mut said = match proposed {
                Ok(write) => {
                    let warning = spoken(&failed);
                    out.proposal = Some(write);
                    return warned(&warning, &readback);
                }
                Err(why) => match which_of(&why, &ctx.targets) {
                    Some(options) => return self.ask_which(intent, text, options, out),
                    None if why.starts_with(WHICH) => STALE_WHICH.into(),
                    // A question or a full sentence is spoken as it is.
                    None => {
                        out.material = kept(&why);
                        if why.ends_with(['?', '.']) {
                            let (why, lifted) = lift_hosts(&why, true);
                            merge(&mut failed, lifted);
                            why
                        } else {
                            format!("I can't do that: {why}.")
                        }
                    }
                },
            };
            said.push_str(&spoken(&failed));
            return said;
        }
        let Some(verb) = VERBS.iter().find(|v| v.intent == intent) else {
            return if intent == SCHEDULE {
                SCHEDULE_UNAVAILABLE.into()
            } else if intent == CANCEL {
                // A pending confirmation is cancelled before routing; here there is nothing to drop.
                OKAY.into()
            } else {
                "I can't do that from here yet.".into()
            };
        };

        let brief = (verb.run)(ctx, target).await;
        out.trace.act_ms = ms(begun);
        let brief = match brief {
            Ok(full) => {
                out.material = kept(&full);
                if intent == LAST_ANSWER {
                    out.material.clone().unwrap_or_default()
                } else {
                    cap(&full)
                }
            }
            Err(why) => {
                if let Some(options) = which_of(&why, &ctx.targets) {
                    return self.ask_which(intent, text, options, out);
                }
                if why.starts_with(WHICH) {
                    return STALE_WHICH.into();
                }
                out.material = kept(&why);
                let why = why.lines().next().unwrap_or_default();
                let mut said = format!(
                    "I couldn't answer that: {}.",
                    why.chars()
                        .take(REASON)
                        .collect::<String>()
                        .trim_end_matches('.')
                );
                said.push_str(&spoken(failed));
                return said;
            }
        };

        let (brief, lifted) = if intent == LAST_ANSWER {
            (brief, Vec::new())
        } else {
            lift_hosts(&brief, false)
        };
        let mut failed = failed.clone();
        merge(&mut failed, lifted);
        // A draft can swap two valid counts. Speak the briefing's own first line.
        if intent == needs_me::VERB.intent
            && normalise(text).starts_with(&["brief".into(), "me".into()])
        {
            let lead = ayeaye_core::route::lead(brief.lines().next().unwrap_or_default());
            return lead + &spoken(&failed);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let drafted = if left < PHRASE_FLOOR {
            out.trace.phrase_error = Some(format!("skipped with {left:?} left"));
            None
        } else {
            let begun = Instant::now();
            let drafted = self.phraser.phrase(text, turns, &brief, left).await;
            out.trace.phrase_ms = ms(begun);
            match drafted {
                Ok((said, tokens)) => {
                    out.trace.prompt_tokens = tokens;
                    Some(said)
                }
                Err(why) => {
                    out.trace.phrase_error = Some(why.to_string());
                    None
                }
            }
        };
        let had_draft = drafted.as_deref().is_some_and(|d| !d.trim().is_empty());
        let (mut said, rejected) = finish(&brief, drafted);
        if rejected.is_some() || !had_draft {
            out.trace.brief = Some(brief.chars().take(TRACE_BRIEF).collect());
        }
        if let Some(r) = rejected {
            out.trace.draft = Some(r.draft);
            out.trace.rejected = Some(r.why);
        }
        said.push_str(&spoken(&failed));
        said
    }

    /// Ask "A, or B?" on behalf of a writer or verb that returned [`which`].
    fn ask_which(
        &self,
        intent: &str,
        text: &str,
        options: Vec<Target>,
        out: &mut Answer,
    ) -> String {
        let clarify = clarification(intent, text, options, None);
        let said = clarify.question();
        out.clarify = Some(clarify);
        said
    }
}

/// What to add to a reply when some sources could not be listed: an offline
/// host is a fact, said once; anything else may leave the answer incomplete.
fn incomplete(failed: &[String]) -> String {
    let hosts: Vec<&str> = offline(failed).collect();
    let others: Vec<&str> = failed
        .iter()
        .map(String::as_str)
        .filter(|f| !f.starts_with(PANES_ON))
        .collect();
    let mut said = String::new();
    if !hosts.is_empty() {
        said += &format!(" I can't reach {}.", hosts.join(" or "));
    }
    if !others.is_empty() {
        said += &format!(
            " I couldn't list the {}, so this may be incomplete.",
            others.join(" or the ")
        );
    }
    said
}

/// The failed sources worth saying: an unread host is said when the answer
/// needed it (no target, so every host counts, or a pane on that host), never
/// for a pane on another host, and otherwise only if this conversation has
/// not heard it yet.
// ponytail: "heard" is read from the turns that ride along, so a host said
// further back, or past a turn's clipped length, is said again.
fn needed(failed: &[String], target: Option<&Target>, turns: &[String]) -> Vec<String> {
    let heard = |host: &str| {
        turns.iter().any(|t| {
            t.split("I can't reach ").skip(1).any(|r| {
                r.split('.')
                    .next()
                    .unwrap_or("")
                    .split(" or ")
                    .any(|h| h == host)
            })
        })
    };
    failed
        .iter()
        .filter(|f| match f.strip_prefix(PANES_ON) {
            Some(host) => match target {
                None => true,
                Some(t) if t.kind == PANE => t.id.ends_with(&format!("@{host}")),
                Some(_) => !heard(host),
            },
            None => true,
        })
        .cloned()
        .collect()
}

/// The hosts among failed sources whose panes could not be read.
fn offline(failed: &[String]) -> impl Iterator<Item = &str> {
    failed.iter().filter_map(|f| f.strip_prefix(PANES_ON))
}

/// Add `lifted` sources to `failed`, once each.
fn merge(failed: &mut Vec<String>, lifted: Vec<String>) {
    for h in lifted {
        if !failed.contains(&h) {
            failed.push(h);
        }
    }
}

/// The text without its unread-host sentences, and those hosts as failed
/// sources, so the suffix says an offline host once. Brief lines and spoken
/// readbacks both hold them, so it works a sentence at a time. With
/// `lead_only` (a writer's text, which holds what the user dictated) only the
/// sentences before the first other one are lifted.
fn lift_hosts(brief: &str, lead_only: bool) -> (String, Vec<String>) {
    let mut hosts = Vec::new();
    let mut leading = true;
    let kept: Vec<String> = brief
        .lines()
        .map(|l| {
            l.split_inclusive(". ")
                .filter(|s| {
                    let host = s
                        .trim_end()
                        .strip_prefix(UNREAD)
                        .and_then(|r| r.strip_prefix(' '))
                        .and_then(|r| r.strip_prefix(PANES_ON))
                        .and_then(|r| r.strip_suffix('.'));
                    match host {
                        Some(h) if leading || !lead_only => {
                            hosts.push(format!("{PANES_ON}{h}"));
                            false
                        }
                        _ => {
                            leading = false;
                            true
                        }
                    }
                })
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .zip(brief.lines())
        .filter(|(kept, line)| !kept.is_empty() || line.trim().is_empty())
        .map(|(kept, _)| kept)
        .collect();
    (kept.join("\n"), hosts)
}

/// A writer's readback with its warning in front, so the reply ends on the
/// yes/no question.
fn warned(warning: &str, readback: &str) -> String {
    match warning.trim_start() {
        "" => readback.to_string(),
        warning => format!("{warning} {readback}"),
    }
}

fn clarification(
    intent: &str,
    text: &str,
    options: Vec<Target>,
    heard: Option<String>,
) -> Clarification {
    Clarification {
        intent: intent.to_string(),
        text: text.to_string(),
        options,
        heard,
    }
}

/// "Did you mean X, or Y?" about whichever of the intent and the target the
/// router was unsure of; a target ask also carries the [`Clarification`] its
/// answer completes.
fn ask(
    routed: &Routed,
    targets: &[Target],
    targetless: bool,
    text: &str,
) -> Option<(String, Option<Clarification>)> {
    if !targetless && routed.target_p < ASK_BELOW {
        let mut options: Vec<Target> = Vec::new();
        for t in routed
            .targets
            .iter()
            .filter_map(|(id, _)| targets.iter().find(|t| &t.id == id))
        {
            if options.len() < 2 && !options.iter().any(|o| one_place(o, t)) {
                options.push(t.clone());
            }
        }
        if options.len() < 2 {
            return None;
        }
        let heard = heard(text, &options);
        let clarify = clarification(&routed.intent, text, options, heard);
        return Some((clarify.question(), Some(clarify)));
    }
    // ponytail: an intent ask is re-routed from its answer, not completed; a
    // Clarification would need to carry the intents.
    let options: Vec<String> = routed
        .intents
        .iter()
        .filter_map(|(name, _)| asked(name))
        .map(str::to_string)
        .take(2)
        .collect();
    match options.as_slice() {
        [a, b] => Some((format!("Did you mean {a}, or {b}?"), None)),
        _ => None,
    }
}

/// A project and the checkout it is known by: one place, said one way, so
/// never two options of one question.
pub(super) fn one_place(a: &Target, b: &Target) -> bool {
    let kinds = ["project", CHECKOUT];
    kinds.contains(&a.kind.as_str())
        && kinds.contains(&b.kind.as_str())
        && normalise(&spoken(a)) == normalise(&spoken(b))
}

/// How sure the router is of the place its target names: the target's
/// probability plus that of every other target that is [`one_place`] with it.
fn sure_of_place(routed: &Routed, targets: &[Target]) -> f64 {
    let find = |id: &str| targets.iter().find(|t| t.id == id);
    let Some(top) = routed.target.as_deref().and_then(find) else {
        return routed.target_p;
    };
    let others: f64 = routed
        .targets
        .iter()
        .filter(|(id, _)| *id != top.id && find(id).is_some_and(|t| one_place(top, t)))
        .map(|(_, p)| p)
        .sum();
    (routed.target_p + others).min(1.0)
}

pub(super) const WHICH: &str = "\u{0}which\u{0}";
const STALE_WHICH: &str = "Which one did you mean?";

/// The error a writer or verb returns when it cannot tell `a` from `b`; the
/// pipeline asks "A, or B?" instead of speaking it. Both must be among the
/// request's candidates, else it is spoken as a plain "which one".
// ponytail: a stringly-typed channel; a typed Propose result if more writers need it.
pub fn which(a: &Target, b: &Target) -> String {
    format!("{WHICH}{}\u{0}{}", a.id, b.id)
}

/// The two targets a [`which`] error names, when both are live.
fn which_of(why: &str, targets: &[Target]) -> Option<Vec<Target>> {
    let (a, b) = why.strip_prefix(WHICH)?.split_once('\u{0}')?;
    let find = |id| targets.iter().find(|t| t.id == id).cloned();
    Some(vec![find(a)?, find(b)?])
}

/// A daemon stand-in for verb tests: answers each request whose path starts
/// with a route's prefix with that route's JSON, anything else with 404.
#[cfg(test)]
pub(crate) async fn fake_daemon(routes: Vec<(&'static str, String)>) -> App {
    let routes = routes.into_iter().map(|(p, b)| (p, 200, b)).collect();
    fake_daemon_logged(routes).await.0
}

/// A request a [`fake_daemon_logged`] saw: method, path, body.
#[cfg(test)]
pub(crate) type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, String, String)>>>;

/// [`fake_daemon`] with a status per route, and a log of every request
/// (bodies read in full).
#[cfg(test)]
pub(crate) async fn fake_daemon_logged(routes: Vec<(&'static str, u16, String)>) -> (App, Seen) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Default::default();
    let log = std::sync::Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = Vec::new();
            loop {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap_or(0);
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let want = head
                        .to_ascii_lowercase()
                        .split("content-length:")
                        .nth(1)
                        .and_then(|r| r.split_whitespace().next()?.parse().ok())
                        .unwrap_or(0usize);
                    if body.len() >= want {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buf).to_string();
            let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
            let mut line = head.split(' ');
            let (method, path) = (line.next().unwrap_or(""), line.next().unwrap_or(""));
            log.lock()
                .unwrap()
                .push((method.into(), path.into(), body.into()));
            let (status, body) = routes
                .iter()
                .find(|(prefix, ..)| path.starts_with(prefix))
                .map_or(
                    (404, r#"{"error":"not found"}"#.to_string()),
                    |(_, s, b)| (*s, b.clone()),
                );
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    (
        App::new(format!("http://127.0.0.1:{port}"), Some("token".into())),
        seen,
    )
}

/// "3m ago", "2h ago".
pub(super) fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

/// The failed sources an intent could have used: a status answer is not
/// incomplete for a panes list it never reads.
fn relevant(failed: &[String], intent_name: &str) -> Vec<String> {
    let kinds = intent(intent_name).map_or(&[][..], |i| i.target_kinds);
    let uses = |k: &str| kinds.contains(&k);
    failed
        .iter()
        .filter(|f| match f.as_str() {
            "projects" => uses("project"),
            "milestone lists" => uses(MILESTONE),
            "issues" => uses("issue"),
            "hosts" => uses(HOST),
            "panes and hosts" => uses(PANE) || uses(HOST),
            p if p.starts_with(PANES_ON) || p == "panes" => uses(PANE),
            _ => true,
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ayeaye_core::route::AGENT_RECAP;

    #[test]
    fn an_offline_host_is_a_fact_said_once_and_leads_a_readback() {
        let failed = |f: &[&str]| f.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            incomplete(&failed(&["panes on mini"])),
            " I can't reach mini."
        );
        assert_eq!(
            incomplete(&failed(&["panes on workmac", "panes on mini"])),
            " I can't reach workmac or mini."
        );
        assert_eq!(
            incomplete(&failed(&["issues", "panes on mini"])),
            " I can't reach mini. I couldn't list the issues, so this may be incomplete."
        );
        let brief = "2 agents.\nCouldn't read panes on mini.\nCouldn't read the board.\nWaiting: x";
        assert_eq!(
            lift_hosts(brief, false),
            (
                "2 agents.\nCouldn't read the board.\nWaiting: x".to_string(),
                vec!["panes on mini".to_string()]
            )
        );
        let warning = incomplete(&failed(&["panes on workmac"]));
        let said = warned(&warning, "Say yes to send it?");
        assert_eq!(said, "I can't reach workmac. Say yes to send it?");
    }

    #[test]
    fn the_priority_named_last_wins_in_the_span_scanned() {
        assert_eq!(priority_said(&words("make it high")), Some("high"));
        assert_eq!(
            priority_said(&words("urgent, no, low priority")),
            Some("low")
        );
        assert_eq!(priority_said(&words("no priority")), Some("none"));
        assert_eq!(priority_said(&words("the highway")), None);
    }

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","name":"x","cmd":"node","active":true,"kind":"codex","state":"waiting"},
        {"id":"archbtw/%3","session":"ayeaye","name":"x","cmd":"fish","active":true,"kind":null,"state":null},
        {"id":"workmac/%7","session":"loom","name":"x","cmd":"node","active":true,"kind":"claude","state":"blocked"}],
        "hosts":[{"host":"archbtw"},{"host":"workmac"},{"host":"mini","error":"connecting"}]}"#;

    fn ids(targets: &[Target]) -> Vec<&str> {
        targets.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn a_project_and_its_checkout_are_one_option_and_one_place() {
        let targets = vec![
            Target::checkout("sdfkit"),
            Target::project("SDFKIT", "sdfkit"),
            Target::checkout("sdfkit-oss"),
            Target::service("deadwood"),
            Target::project("DEAD", "Deadwood"),
        ];
        let routed = |top: &str, ps: &[(&str, f64)]| Routed {
            intent: "spawn_agent".into(),
            target: Some(top.into()),
            agent: None,
            intent_p: 0.99,
            target_p: ps[0].1,
            shortlist: vec![],
            intents: vec![],
            targets: ps.iter().map(|(id, p)| (id.to_string(), *p)).collect(),
        };
        let sdf = routed(
            "checkout:sdfkit",
            &[
                ("checkout:sdfkit", 0.58),
                ("project:SDFKIT", 0.23),
                ("checkout:sdfkit-oss", 0.19),
            ],
        );
        // Sure of the place, so nothing is asked.
        assert!((sure_of_place(&sdf, &targets) - 0.81).abs() < 1e-9);
        // Asked anyway, the two options are different places.
        let (said, _) = ask(&sdf, &targets, false, "x").unwrap();
        assert_eq!(said, "Did you mean sdfkit, or sdfkit-oss?");
        // A service is somewhere else: still asked, by kind.
        let dead = routed(
            "service:deadwood",
            &[("service:deadwood", 0.48), ("project:DEAD", 0.32)],
        );
        assert_eq!(sure_of_place(&dead, &targets), 0.48);
        let (said, _) = ask(&dead, &targets, false, "x").unwrap();
        assert_eq!(
            said,
            "Did you mean the deadwood service, or the Deadwood project?"
        );
    }

    #[test]
    fn which_names_two_live_targets_and_nothing_else() {
        let (a, b) = (Target::project("A", "Ay"), Target::project("B", "Bee"));
        let live = [a.clone(), b.clone()];
        assert_eq!(
            which_of(&which(&a, &b), &live),
            Some(vec![a.clone(), b.clone()])
        );
        assert_eq!(
            which_of(&which(&a, &Target::project("C", "Sea")), &live),
            None
        );
        assert_eq!(which_of("no pane was named", &live), None);
        let stale = which(&a, &Target::project("C", "Sea"));
        assert!(stale.starts_with(WHICH) && which_of(&stale, &live).is_none());
    }

    #[tokio::test]
    async fn an_overlong_brief_is_capped_centrally() {
        fn long<'a>(
            _: &'a Ctx,
            _: Option<&'a Target>,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok((1..=100).map(|i| format!("line {i}\n")).collect()) })
        }
        let ctx = fakes::ctx(Cliban::new("/nonexistent/cliban".into()), None, "");
        let brief = cap(&long(&ctx, None).await.unwrap());
        assert_eq!(brief.lines().count(), BRIEF_LINES);
        assert!(brief.ends_with(&format!("line {BRIEF_LINES}")));
    }

    #[tokio::test]
    async fn a_brief_is_kept_past_the_cap_it_is_spoken_from_as_material() {
        let (cliban, _) = fakes::script(
            "material",
            "cliban",
            r#"case "$*" in "project show KITE --brief") printf 'x%.0s' $(seq 1 8000); echo ' END';; esac"#,
        );
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, cliban.display().to_string())
            .unwrap()
            .with_checkouts(None);
        let asked = clarification(
            "status",
            "how is kite going",
            vec![Target::project("KITE", "kite")],
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let done = pipeline.resume(asked, "kite", &[], None, deadline).await;
        let material = done.material.unwrap();
        assert!(material.contains(" END"));
        assert!(!cap(&material).contains("END"));
    }

    #[tokio::test]
    async fn a_single_overlong_line_is_capped_in_characters() {
        fn wide<'a>(
            _: &'a Ctx,
            _: Option<&'a Target>,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok("é".repeat(100_000)) })
        }
        let ctx = fakes::ctx(Cliban::new("/nonexistent/cliban".into()), None, "");
        let brief = cap(&wide(&ctx, None).await.unwrap());
        assert_eq!(brief.chars().count(), BRIEF_CHARS);
    }

    #[tokio::test]
    async fn a_dictated_unread_sentence_stays_in_the_readback_and_is_not_a_failed_source() {
        let overview = r#"{"host":"archbtw","panes":[
            {"id":"archbtw/%3","session":"ayeaye","name":"x","cmd":"node","kind":"codex","state":null}]}"#;
        let app = fake_daemon(vec![("/api/overview", overview.to_string())]).await;
        let mut ctx = fakes::ctx(
            Cliban::new("/nonexistent/cliban".into()),
            Some(app),
            "tell the codex to run. Couldn't read panes on mini. Then stop",
        );
        ctx.targets = vec![Target::pane(None, "ayeaye", "x", "%3", "codex")];
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, "/nonexistent/cliban".into()).unwrap();
        let mut out = Answer {
            reply: String::new(),
            trace: Trace::default(),
            proposal: None,
            clarify: None,
            material: None,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let target = ctx.targets.first().cloned();
        let said = pipeline
            .act(
                ayeaye_core::route::TELL_AGENT,
                target,
                &ctx,
                &[],
                deadline,
                &mut out,
            )
            .await;
        assert!(out.proposal.is_some(), "{said}");
        assert!(said.contains("Couldn't read panes on mini."), "{said}");
        assert!(!said.contains("I can't reach mini"), "{said}");
    }

    #[test]
    fn only_the_leading_unread_sentences_of_a_writer_text_are_lifted() {
        let text = "Couldn't read panes on a. Send it. Couldn't read panes on b. Done.";
        let (kept, hosts) = lift_hosts(text, true);
        assert_eq!(kept, "Send it. Couldn't read panes on b. Done.");
        assert_eq!(hosts, ["panes on a"]);
    }

    #[tokio::test]
    async fn panes_and_hosts_come_from_every_host_and_a_down_one_is_named() {
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.to_string())]).await;
        let cliban = Cliban::new("/nonexistent/cliban".into());
        let (targets, failed) =
            candidates("", &cliban, None, Some(&app), None, &[PANE, HOST]).await;
        assert_eq!(
            ids(&targets),
            [
                "pane:deadwood:%12",
                "pane:ayeaye:%3",
                "pane:loom:%7@workmac",
                "host:archbtw",
                "host:workmac",
                "host:mini",
            ]
        );
        assert_eq!(targets[0].label, "codex agent x in deadwood session");
        assert_eq!(targets[1].label, "fish shell x in ayeaye session");
        assert_eq!(
            targets[2].label,
            "claude agent x in loom session, on workmac"
        );
        assert_eq!(failed, ["panes on mini"]);
    }

    #[test]
    fn a_tuios_agent_goes_by_its_name_not_a_window() {
        let overview: Value = serde_json::from_str(fakes::TUIOS_TREE).unwrap();
        let labels: Vec<String> = panes(&overview).into_iter().map(|(t, _)| t.label).collect();
        assert_eq!(labels[0], "claude agent planner in probe session");
        let mut remote = overview.clone();
        remote["host"] = "elsewhere".into();
        remote["panes"][0]["name"] = "".into();
        assert_eq!(
            panes(&remote)[0].0.label,
            "claude agent in probe session, on desk"
        );
    }

    #[tokio::test]
    async fn an_unreadable_overview_fails_both_panes_and_hosts_when_both_are_wanted() {
        let app = App::new("http://127.0.0.1:1".into(), Some("token".into()));
        let cliban = Cliban::new("/nonexistent/cliban".into());
        let (_, failed) = candidates("", &cliban, None, Some(&app), None, &[PANE, HOST]).await;
        assert_eq!(failed, ["panes and hosts"]);
    }

    #[tokio::test]
    async fn an_unreachable_daemon_is_a_failed_source_not_an_empty_list() {
        let app = App::new("http://127.0.0.1:1".into(), Some("token".into()));
        let cliban = Cliban::new("/nonexistent/cliban".into());
        let (targets, failed) = candidates("", &cliban, None, Some(&app), None, &[PANE]).await;
        assert!(targets.is_empty());
        assert_eq!(failed, ["panes"]);
    }

    #[test]
    fn a_failed_source_counts_only_for_an_intent_that_reads_it() {
        let failed: Vec<String> = [
            "projects",
            "milestone lists",
            "issues",
            "panes",
            "panes on mini",
            "hosts",
            "panes and hosts",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            relevant(&failed, "status"),
            ["projects", "milestone lists", "issues"]
        );
        assert_eq!(relevant(&failed, "needs_me"), Vec::<String>::new());
        assert_eq!(relevant(&failed, "no-such-intent"), Vec::<String>::new());
    }

    /// The reply to "how is kite going" over a cliban that runs `board`.
    async fn kite_status(board: &str) -> String {
        let kite = vec![
            Target::project("KITE", "kite"),
            Target::project("TOY", "toy"),
        ];
        answer("status", "how is kite going", kite, "kite", board).await
    }

    async fn answer(
        intent: &str,
        text: &str,
        options: Vec<Target>,
        choice: &str,
        board: &str,
    ) -> String {
        let (cliban, _) = fakes::script("relevant-act", "cliban", board);
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.to_string())]).await;
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, cliban.display().to_string())
            .unwrap()
            .with_app(Some(app))
            .with_checkouts(None);
        let asked = clarification(intent, text, options, None);
        let deadline = Instant::now() + Duration::from_secs(5);
        pipeline
            .resume(asked, choice, &[], None, deadline)
            .await
            .reply
    }

    #[tokio::test]
    async fn a_status_answer_is_not_called_incomplete_for_panes_it_never_listed() {
        let said = kite_status(
            r#"case "$*" in "project show KITE --brief") echo 'Project KITE, kite.';; esac"#,
        )
        .await;
        assert!(said.contains("Project KITE"), "{said}");
        assert!(!said.contains("incomplete"), "{said}");
    }

    #[tokio::test]
    async fn an_unread_host_in_a_lead_is_said_once_as_a_fact() {
        // Status never reads a pane list, so only its brief names the host.
        let said = kite_status("true").await;
        assert_eq!(said.matches("I can't reach mini.").count(), 1, "{said}");
        assert!(!said.contains("Couldn't read"), "{said}");
    }

    #[test]
    fn an_unread_host_is_said_when_needed_or_once_a_conversation() {
        let failed: Vec<String> = ["issues", "panes on mini"].map(String::from).into();
        let local = Target::pane(None, "deadwood", "x", "%12", "codex agent");
        let remote = Target::pane(Some("mini"), "loom", "x", "%9", "claude agent");
        let project = Target::project("KITE", "kite");
        let heard = [
            "user: hi".to_string(),
            "butler: Done. I can't reach workmac or mini.".to_string(),
        ];
        assert_eq!(needed(&failed, None, &heard), failed);
        assert_eq!(needed(&failed, Some(&remote), &heard), failed);
        assert_eq!(needed(&failed, Some(&local), &[]), ["issues"]);
        assert_eq!(needed(&failed, Some(&project), &[]), failed);
        assert_eq!(needed(&failed, Some(&project), &heard), ["issues"]);
    }

    #[tokio::test]
    async fn an_unread_host_already_heard_is_not_said_again() {
        let (cliban, _) = fakes::script("relevant-act", "cliban", "true");
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.to_string())]).await;
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let pipeline = Pipeline::from_settings(&settings, cliban.display().to_string())
            .unwrap()
            .with_app(Some(app))
            .with_checkouts(None);
        let kite = vec![
            Target::project("KITE", "kite"),
            Target::project("TOY", "toy"),
        ];
        let asked = clarification("status", "how is kite going", kite, None);
        let history = ["butler: Kite is quiet. I can't reach mini.".to_string()];
        let deadline = Instant::now() + Duration::from_secs(5);
        let said = pipeline
            .resume(asked, "kite", &history, None, deadline)
            .await
            .reply;
        assert!(!said.contains("I can't reach"), "{said}");
    }

    #[tokio::test]
    async fn a_failed_answer_names_an_offline_host_like_any_other_reply() {
        let gone = Target::pane(Some("mini"), "loom", "x", "%9", "claude agent");
        let said = answer(
            AGENT_RECAP,
            "what is it doing",
            vec![
                gone.clone(),
                Target::pane(None, "deadwood", "x", "%12", "codex agent"),
            ],
            &gone.label,
            "true",
        )
        .await;
        assert!(said.starts_with("I couldn't answer that: "), "{said}");
        assert!(said.ends_with(" I can't reach mini."), "{said}");
        assert!(!said.contains("also couldn't"), "{said}");
    }

    #[tokio::test]
    async fn services_are_the_homelab_directories_cook_drives() {
        let root = std::env::temp_dir().join(format!("ayeaye-services-{}", std::process::id()));
        for (name, ctl) in [("immich", true), ("caddy", true), ("notes", false)] {
            let dir = root.join("services").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            if ctl {
                std::fs::write(dir.join("ctl.sh"), "").unwrap();
            }
        }
        let cliban = Cliban::new("/nonexistent/cliban".into());
        let (targets, failed) = candidates("", &cliban, None, None, Some(&root), &[SERVICE]).await;
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            ids(&targets),
            ["service:caddy", "service:immich", "service:gitea"]
        );
        assert_eq!(targets[1].label, "immich service");
        assert!(failed.is_empty());
    }

    #[tokio::test]
    async fn the_nas_is_a_host_when_a_homelab_is_set() {
        let root = std::env::temp_dir().join(format!("ayeaye-nas-host-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let cliban = Cliban::new("/nonexistent/cliban".into());
        let (targets, _) = candidates("", &cliban, None, None, Some(&root), &[HOST]).await;
        std::fs::remove_dir_all(&root).unwrap();
        assert!(ids(&targets).contains(&"host:nas"));
    }
}

/// Test support for verbs: a cliban that logs its argv and prints `body`
/// (a shell snippet that may branch on `$*`), and a context around it.
#[cfg(test)]
pub(crate) mod fakes {
    use super::*;

    /// An overview of TuiOS agents in a tree: a working planner, its two
    /// implementers (one waiting, one blocked), a verifier under the first,
    /// and an agent whose parent closed.
    pub const TUIOS_TREE: &str =
        include_str!("../../../../tests/fixtures/tuios/overview-tree.json");

    /// An executable `dir/program` that logs its argv to `dir/argv` and then
    /// runs `body`; returns the program and the log.
    pub fn script(name: &str, program: &str, body: &str) -> (PathBuf, PathBuf) {
        // Unique per call: tests run in parallel and may share a name.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ayeaye-fake-{name}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("argv");
        let program = dir.join(program);
        // Written by a child process: a write handle held in this one would be
        // inherited by any test forking at that moment, and exec of the script
        // would then fail with "Text file busy".
        let script = format!("#!/bin/sh\necho \"$*\" >> '{}'\n{body}\n", log.display());
        let written = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '%s' \"$2\" > \"$1\" && chmod 755 \"$1\"",
                "sh",
            ])
            .arg(&program)
            .arg(&script)
            .status()
            .unwrap();
        assert!(written.success());
        (program, log)
    }

    pub fn cliban(name: &str, body: &str) -> (Cliban, PathBuf) {
        let (program, log) = script(name, "cliban", body);
        (Cliban::new(program.display().to_string()), log)
    }

    pub fn ctx(cliban: Cliban, app: Option<App>, text: &str) -> Ctx {
        Ctx {
            cliban,
            app,
            homelab: None,
            targets: vec![],
            text: text.into(),
            turns: vec![],
            checkouts: None,
            phraser: None,
            deadline: Instant::now() + Duration::from_secs(60),
            devices: Devices::default(),
            material: None,
        }
    }
}
