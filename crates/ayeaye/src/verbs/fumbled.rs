//! A turn the router fumbled, handed to a bounded loop on the phraser model.
//!
//! With history behind it, a route of `choose` or `out_of_scope`, or one under
//! [`ASK_BELOW`], is usually a follow-up the router has no row for;
//! `last_answer`, `cancel` and `homelab_action` stay with the router. The model gets the read verbs as tools and Butler's
//! last material in view, and its final sentences are the reply. A write call
//! is only a proposal: the loop stops, the writer proposes for the target the
//! user clearly named (checked against the live candidates), and an unclear one
//! becomes a question. A reply that cannot be trusted falls back to the
//! router's own answer for the turn.

use std::time::Instant;

use ayeaye_core::chat::neutralise;
use ayeaye_core::route::{
    ASK_BELOW, CANCEL, CLEAN_UP, DROP, EDIT_ISSUE, HOMELAB_ACTION, LAST_ANSWER, MOVE_ISSUE,
    OUT_OF_SCOPE, SPAWN_AGENT, TELL_AGENT, Target, intent, shortlist, ungrounded,
};
use ayeaye_core::transcript::{ARGUMENTS, ASSISTANT_ROLE};
use serde_json::{Value, json};

use super::{Ctx, PHRASE_FLOOR, VERBS, WRITERS, handoff, kept, writer_for};
use crate::phrase::{Phraser, clip};
use crate::ramble::without_thinking;
use crate::router::Routed;

/// The most tool calls one turn may make.
const CAP: usize = 4;
/// The most characters of one tool's output the model reads.
const OUTPUT: usize = 1500;
/// The most characters of the last answer's material the model reads.
const MATERIAL: usize = 3000;
/// The most characters of one earlier turn the model reads.
const TURN: usize = 300;
/// The most candidate ids named in the prompt.
// ponytail: the tool schemas alone are ~5.8k chars; the worst case is roughly
// 6-7.5k tokens against the phraser's 8k context. `trace.loop_prompt_tokens`
// shows how close turns come. Ceiling: count tokens before sending and trim.
const CANDIDATES: usize = 40;
const NUDGE: &str = "Answer in plain spoken sentences, without calling a tool.";
const FUMBLED: &[&str] = &["choose", OUT_OF_SCOPE];
/// Routes the loop never takes, however unsure: the router's own answer to a
/// question about the last answer is that answer's material, and a cancel has
/// nothing to read. The loop read a host for "no, I have to get it" and
/// answered "don't mark it done" from nothing, both right on the router's path.
/// A homelab job is a write or a log read the loop has no tool for: it read
/// fleet health for "reboot my machine".
const KEPT: &[&str] = &[LAST_ANSWER, CANCEL, HOMELAB_ACTION];

const SYSTEM: &str = "You are Butler, a spoken assistant for one person's homelab and coding boards. \
Reply in one to three plain spoken sentences: no markdown, no lists, no symbols. \
Use the tools to look things up; at most 4 tool calls. \
What you said last and the material behind it is yours to use: when the user asks about your previous answer (a file, an error, a name), answer from it without a tool. \
When the user answers a question you asked, finish the original request. \
You cannot change anything yourself: never say you changed, moved, created or sent something. To change something, call its WRITE tool with the target the user named; the change waits for the user's yes. \
Never state a ticket, agent or service fact you did not read from a tool result or the material. \
Never ask \"yes or no\". \
The user's words come from speech-to-text and mangle names: \"stfkit\" or \"SDF kit\" is SDFKIT, \"eighty two\" is 82. \
Pass a tool's target only as one of these ids:\n";

/// Whether this routed turn goes to the loop instead of the router's answer.
pub fn hands_off(routed: &Routed, turns: &[String]) -> bool {
    let intent = routed.intent.as_str();
    !turns.is_empty()
        && !KEPT.contains(&intent)
        && (FUMBLED.contains(&intent) || routed.intent_p < ASK_BELOW)
}

/// Whether the router sent this turn to a real write, which a prose reply
/// cannot stand in for (`out_of_scope` is its "no row" bucket, not a write).
pub fn is_write(routed: &Routed, text: &str) -> bool {
    routed.intent != OUT_OF_SCOPE && writer_for(&routed.intent, text).is_some()
}

/// A tool the loop called, for the trace.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Call {
    pub tool: String,
    pub target: Option<String>,
    /// Why the call was turned away, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// How a finished loop ended.
pub enum Done {
    Said(Said),
    /// A write to propose through its writer, for this target if it takes one.
    Propose {
        intent: String,
        target: Option<Target>,
    },
    /// A write whose target was not clearly named: ask between these (0 to 2).
    Ask {
        intent: String,
        options: Vec<Target>,
    },
}

/// A finished loop: the reply, and the tool output it was made from.
pub struct Said {
    pub reply: String,
    /// `None` when no tool ran: the previous material stands.
    pub material: Option<String>,
}

/// What the model's first move was, for the eval.
#[derive(Debug)]
pub enum Step {
    /// A read tool, and the live target id its argument resolved to.
    Read {
        intent: String,
        target: Option<String>,
    },
    /// A write tool, and the live target id it was clearly given.
    Write {
        intent: String,
        target: Option<String>,
    },
    /// A write whose target is not clearly named: the loop would ask.
    Ask,
    /// Answered from the conversation, without a tool.
    Reply(String),
    /// The loop would hand the turn back, and why.
    Fallback(String),
}

fn is_read(name: &str) -> bool {
    VERBS.iter().any(|v| {
        v.intent == name
            && v.intent != handoff::READ.intent
            && v.intent != LAST_ANSWER
            && v.intent != DROP
    })
}

fn kinds_of(name: &str) -> Vec<&'static str> {
    intent(name).map_or(Vec::new(), |i| {
        i.target_kinds
            .iter()
            .copied()
            .filter(|k| *k != "none")
            .collect()
    })
}

/// The tools: every read verb, then every writer (which only ends the loop).
fn tools() -> Vec<Value> {
    let reads = VERBS.iter().map(|v| v.intent).filter(|n| is_read(n));
    let one = |name: &str, write: bool| {
        let said = intent(name).map_or("", |i| i.description);
        let properties = if kinds_of(name).is_empty() {
            json!({})
        } else {
            json!({"target": {"type": "string", "description": "a candidate id, e.g. project:SDFKIT or issue:SDFKIT-82"}})
        };
        json!({"type": "function", "function": {
            "name": name,
            "description": if write { format!("WRITE (proposes a change): {said}") } else { said.to_string() },
            "parameters": {"type": "object", "properties": properties},
        }})
    };
    reads
        .map(|n| one(n, false))
        .chain(WRITERS.iter().map(|w| one(w.intent, true)))
        .collect()
}

fn message(role: &str, content: &str) -> Value {
    json!({"role": role, "content": neutralise(content)})
}

/// The system and user messages: the candidates the model may name, the
/// conversation, the last answer's material and what was just said.
fn start(text: &str, turns: &[String], material: Option<&str>, targets: &[Target]) -> Vec<Value> {
    let mut ids: Vec<String> = Vec::new();
    let near = shortlist(text, turns, targets, None, 8);
    let wanted = ["project", "pane", "service", "host"];
    for t in targets.iter().filter(|t| wanted.contains(&t.kind.as_str())) {
        ids.push(format!("{} ({})", t.id, clip(&t.label, 40)));
    }
    ids.truncate(CANDIDATES - near.len().min(8));
    for (id, _) in near {
        if !ids.iter().any(|s| s.split(' ').next() == Some(id.as_str())) {
            ids.push(id);
        }
    }
    let system = format!("{SYSTEM}{}", ids.join("\n"));
    let mut user: Vec<String> = turns.iter().map(|t| clip(t, TURN).to_string()).collect();
    if let Some(m) = material {
        user.push(format!(
            "Material from your last answer:\n{}",
            clip(m, MATERIAL)
        ));
    }
    user.push(text.to_string());
    vec![
        message("system", &system),
        message("user", &user.join("\n")),
    ]
}

/// A model's message: its words without any `<think>`, and the calls it made
/// as (id, name, arguments).
struct Msg {
    text: String,
    calls: Vec<(String, String, Value)>,
    raw_calls: Value,
    tokens: Option<u64>,
}

fn parse(raw: &Value, tokens: Option<u64>) -> Msg {
    let text = without_thinking(raw["content"].as_str().unwrap_or_default());
    let raw_calls = raw["tool_calls"].clone();
    let calls = raw_calls
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let f = &c["function"];
            let args = match &f[ARGUMENTS] {
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                other => other.clone(),
            };
            (
                c["id"].as_str().unwrap_or("call").to_string(),
                f["name"].as_str().unwrap_or_default().to_string(),
                args,
            )
        })
        .collect();
    Msg {
        text: text.to_string(),
        calls,
        raw_calls,
        tokens,
    }
}

/// Why a plain reply cannot be trusted, if it cannot: empty, a "yes or no"
/// question, a change answered without being made (`unread_write`: a routed
/// write with no read behind the reply), or a number that nothing in `known`
/// holds.
fn distrust(reply: &str, known: &[&str], unread_write: bool) -> Option<String> {
    let lower = reply.to_lowercase().replace(',', "");
    if reply.is_empty() {
        return Some("it said nothing".into());
    }
    if lower.contains("yes or no") || lower.contains("yes/no") {
        return Some("it asked yes or no".into());
    }
    if unread_write {
        return Some("it answered a change without making it".into());
    }
    ungrounded(reply, known).map(|n| format!("it said {n}, which nothing it read holds"))
}

/// One model turn, asked again once if it leaked a tool call as text.
async fn turn(
    phraser: &Phraser,
    messages: &[Value],
    tools: &[Value],
    made: usize,
    deadline: Instant,
) -> Result<Msg, String> {
    let mut sent = messages.to_vec();
    for attempt in 0..2 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left < PHRASE_FLOOR {
            return Err(format!("skipped with {left:?} left"));
        }
        let (raw, tokens) = phraser
            .chat(&sent, tools, made >= CAP, left)
            .await
            .map_err(|why| why.to_string())?;
        let said = parse(&raw, tokens);
        if !said.text.contains("<tool_call>") && !said.text.contains("<function=") {
            return Ok(said);
        }
        if attempt == 0 {
            sent.push(message("user", NUDGE));
        }
    }
    Err("it leaked a tool call twice".into())
}

/// The live target a tool's argument names, among the kinds the intent takes:
/// an id, an id in other case, or the argument as the tail of `<kind>:`.
fn resolve<'a>(name: &str, arg: &str, targets: &'a [Target]) -> Option<&'a Target> {
    let kinds = kinds_of(name);
    let mut pool = targets.iter().filter(|t| kinds.contains(&t.kind.as_str()));
    let is = |t: &&Target, id: &str| t.id.eq_ignore_ascii_case(id);
    pool.clone()
        .find(|t| t.id == arg)
        .or_else(|| pool.clone().find(|t| is(t, arg)))
        .or_else(|| {
            kinds
                .iter()
                .find_map(|k| pool.find(|t| is(t, &format!("{k}:{arg}"))))
        })
}

/// The writes the loop may propose; every other writer hands the turn back.
fn is_writer(name: &str) -> bool {
    [SPAWN_AGENT, TELL_AGENT, EDIT_ISSUE, MOVE_ISSUE, CLEAN_UP].contains(&name)
}

/// The request being finished: when the last turn is Butler's question and the
/// user asked something before it, that ask followed by what was just said.
pub fn request(text: &str, turns: &[String]) -> String {
    if let Some((last, before)) = turns.split_last()
        && last.starts_with("butler: ")
        && last.ends_with('?')
        && let Some(asked) = before.iter().rev().find_map(|t| t.strip_prefix("user: "))
    {
        return format!("{asked} {text}");
    }
    text.to_string()
}

/// The least a clear winner must lead the runner-up by. Measured with cook,
/// cook-video, notes, a notes service and a PPU project: "I meant notes." after
/// the DevNotes request leads cook by 0.195 (notes 0.94, cook 0.75), and the
/// DevNotes request itself leads notes by 0.086 (cook 0.93, notes 0.85).
// ponytail: a fixed lead on lexical scores, tuned on those two cases; it asks
// too often when many names share words. Ceiling: a per-kind or learned margin.
const MARGIN: f64 = 0.15;

/// The target a write call is for, or the (up to two) the user might have
/// meant. Only what the user said counts: the model's argument is accepted when
/// it is live and is the one the user's words (and the conversation) clearly
/// name; anything else is a question, never a guess.
fn pick(
    name: &str,
    args: &Value,
    text: &str,
    turns: &[String],
    targets: &[Target],
    shared: bool,
) -> Result<Option<Target>, Vec<Target>> {
    let kinds = kinds_of(name);
    if kinds.is_empty() {
        return Ok(None);
    }
    let optional = intent(name).is_some_and(|i| i.target_kinds.contains(&"none"));
    let same = |a: &Target, b: &Target| a.id == b.id || super::one_place(a, b);
    let mut named: Vec<(&Target, f64)> = Vec::new();
    for (id, s) in shortlist(text, turns, targets, Some(&kinds), 8) {
        if let Some(t) = targets.iter().find(|t| t.id == id)
            && s >= ASK_BELOW
            && !named.iter().any(|(n, _)| same(n, t))
        {
            named.push((t, s));
        }
    }
    // An optional target the user never named is proposed untargeted, not asked.
    let miss = || {
        if optional && named.is_empty() {
            return Ok(None);
        }
        Err(named.iter().take(2).map(|(t, _)| (*t).clone()).collect())
    };
    let Some(arg) = target_arg(args) else {
        return if optional { Ok(None) } else { miss() };
    };
    let Some(t) = resolve(name, arg, targets) else {
        return miss();
    };
    if shared
        && name == TELL_AGENT
        && !super::tell::message(text)
            .is_some_and(|(_, who)| crate::router::clear_recipient(&who, targets, &t.id))
    {
        return miss();
    }
    match named.as_slice() {
        [(first, _)] if same(first, t) => Ok(Some(t.clone())),
        [(first, a), (_, b), ..] if same(first, t) && a - b >= MARGIN => Ok(Some(t.clone())),
        _ => miss(),
    }
}

fn target_arg(args: &Value) -> Option<&str> {
    args["target"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The model's first move, for the eval: the same request the live loop sends.
pub async fn first_step(
    phraser: &Phraser,
    text: &str,
    turns: &[String],
    material: Option<&str>,
    targets: &[Target],
    write: bool,
    deadline: Instant,
) -> Step {
    let messages = start(text, turns, material, targets);
    let said = match turn(phraser, &messages, &tools(), 0, deadline).await {
        Ok(said) => said,
        Err(why) => return Step::Fallback(why),
    };
    match said.calls.first() {
        None => {
            let known = [material.unwrap_or(""), &turns.join("\n"), text];
            match distrust(&said.text, &known, write) {
                Some(why) => Step::Fallback(why),
                None => Step::Reply(said.text),
            }
        }
        Some((_, name, args)) if is_writer(name) => {
            match pick(name, args, text, turns, targets, phraser.shared) {
                Ok(target) => Step::Write {
                    intent: name.clone(),
                    target: target.map(|t| t.id),
                },
                Err(_) => Step::Ask,
            }
        }
        Some((_, name, _)) if !is_read(name) => Step::Fallback(format!("it wanted {name}")),
        Some((_, name, args)) => Step::Read {
            intent: name.clone(),
            target: target_arg(args)
                .and_then(|a| resolve(name, a, targets))
                .map(|t| t.id.clone()),
        },
    }
}

/// Run the loop for a turn. `calls` gathers what was called and `peak` the most
/// prompt tokens a request reported, even when the loop then gives the turn
/// back with `Err(why)`. `write` is whether the router sent the turn to a write.
pub async fn run(
    ctx: &Ctx,
    write: bool,
    calls: &mut Vec<Call>,
    peak: &mut Option<u64>,
) -> Result<Done, String> {
    let phraser = ctx.phraser.as_ref().ok_or("there is no phraser")?;
    let tools = tools();
    let mut messages = start(&ctx.text, &ctx.turns, ctx.material.as_deref(), &ctx.targets);
    let mut outputs: Vec<String> = Vec::new();
    let mut made = 0;
    loop {
        let said = turn(phraser, &messages, &tools, made, ctx.deadline).await?;
        *peak = (*peak).max(said.tokens);
        if said.calls.is_empty() {
            let reply = said.text;
            let seen = outputs.join("\n");
            let turns = ctx.turns.join("\n");
            let known = [
                ctx.material.as_deref().unwrap_or(""),
                &seen,
                &turns,
                &ctx.text,
            ];
            if let Some(why) = distrust(&reply, &known, write && outputs.is_empty()) {
                return Err(why);
            }
            return Ok(Done::Said(Said {
                reply,
                material: if outputs.is_empty() {
                    None
                } else {
                    kept(&seen)
                },
            }));
        }
        if made >= CAP {
            return Err("it kept calling tools".into());
        }
        messages.push(json!({
            "role": ASSISTANT_ROLE,
            "content": neutralise(&said.text),
            "tool_calls": said.raw_calls,
        }));
        for (id, name, args) in said.calls {
            made += 1;
            let result = if made > CAP {
                "No more tool calls this turn.".to_string()
            } else if !is_read(&name) {
                if WRITERS.iter().any(|w| w.intent == name) && !is_writer(&name) {
                    return Err(format!("it wanted {name}"));
                }
                if is_writer(&name) {
                    let picked = pick(
                        &name,
                        &args,
                        &ctx.text,
                        &ctx.turns,
                        &ctx.targets,
                        phraser.shared,
                    );
                    let mut call = Call {
                        tool: name.clone(),
                        target: target_arg(&args).map(String::from),
                        refused: None,
                    };
                    let done = match picked {
                        Ok(target) => {
                            call.target = target.as_ref().map(|t| t.id.clone());
                            Done::Propose {
                                intent: name,
                                target,
                            }
                        }
                        Err(options) => {
                            call.refused = Some("Not clearly named.".into());
                            Done::Ask {
                                intent: name,
                                options,
                            }
                        }
                    };
                    calls.push(call);
                    return Ok(done);
                }
                let why = format!("There is no tool called {name}.");
                calls.push(Call {
                    tool: name.clone(),
                    target: None,
                    refused: Some(why.clone()),
                });
                why
            } else {
                let arg = target_arg(&args);
                let target = arg.map(|a| resolve(&name, a, &ctx.targets));
                match target {
                    Some(None) => {
                        let arg = arg.unwrap_or_default();
                        let why = format!("No live target {arg}.");
                        calls.push(Call {
                            tool: name.clone(),
                            target: Some(arg.to_string()),
                            refused: Some(why.clone()),
                        });
                        why
                    }
                    _ => {
                        let target = target.flatten();
                        let verb = VERBS.iter().find(|v| v.intent == name);
                        let ran = (verb.ok_or("no such verb")?.run)(ctx, target).await;
                        calls.push(Call {
                            tool: name.clone(),
                            target: target.map(|t| t.id.clone()),
                            refused: None,
                        });
                        let text = ran.unwrap_or_else(|why| why);
                        outputs.push(text.clone());
                        clip(&text, OUTPUT).to_string()
                    }
                }
            };
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": neutralise(&result),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routed(intent: &str, intent_p: f64) -> Routed {
        Routed {
            intent: intent.into(),
            target: None,
            agent: None,
            intent_p,
            target_p: 0.0,
            shortlist: vec![],
            intents: vec![],
            targets: vec![],
        }
    }

    #[test]
    fn only_a_fumbled_or_unsure_route_with_history_is_handed_off() {
        let history = vec!["user: how is sdf kit".to_string()];
        assert!(hands_off(&routed("choose", 0.99), &history));
        assert!(hands_off(&routed("status", 0.5), &history));
        assert!(!hands_off(&routed("choose", 0.5), &[]));
        assert!(!hands_off(&routed("status", 0.9), &history));
        assert!(!hands_off(&routed(LAST_ANSWER, 0.99), &history));
        assert!(!hands_off(&routed(LAST_ANSWER, 0.3), &history));
        assert!(!hands_off(&routed(CANCEL, 0.3), &history));
        assert!(!hands_off(&routed(HOMELAB_ACTION, 0.99), &history));
        assert!(!hands_off(&routed(HOMELAB_ACTION, 0.3), &history));
    }

    #[test]
    fn a_reply_that_cannot_be_trusted_is_distrusted() {
        assert!(distrust("", &[], false).is_some());
        assert!(distrust("Shall I restart it, yes or no?", &[], false).is_some());
        assert!(distrust("Build 41 shipped.", &["build 41"], false).is_none());
        assert!(distrust("There are 99 open.", &["3 open"], false).is_some());
        // A number the user just said is grounded.
        assert!(distrust("Moving 82.", &["move 82"], false).is_none());
        // A change answered with no read behind it is not trusted.
        assert!(distrust("I moved it.", &[], true).is_some());
        assert!(distrust("I moved it.", &[], false).is_none());
    }

    const DEVNOTES: &str = "Spawn a Codex agent, tell it to write a note in DevNotes, and to look up the Open Montage GitHub repository. Give me a brief on whether or not it suits my video production needs, specifically for the videos like the Cook trailer and the upcoming PPU video.";

    fn places() -> Vec<Target> {
        let mut t: Vec<Target> = ["cook", "cook-video", "notes", "ayeaye", "loom"]
            .map(Target::checkout)
            .into();
        t.push(Target::project("PPU", "ppu.toys"));
        t
    }

    fn asked(name: &str, arg: &str, text: &str, turns: &[String]) -> Result<Option<String>, usize> {
        let args = json!({"target": arg});
        pick(name, &args, text, turns, &places(), false)
            .map(|t| t.map(|t| t.id))
            .map_err(|o| o.len())
    }

    fn devnotes_turns() -> Vec<String> {
        vec![
            format!("user: {DEVNOTES}"),
            "butler: Did you mean notes, or ppu.toys?".into(),
        ]
    }

    #[test]
    fn a_checkout_the_user_did_not_choose_is_asked_about() {
        let turns = devnotes_turns();
        let said = "I meant notes.";
        assert!(asked("spawn_agent", "checkout:cook", said, &turns).is_err());
        assert_eq!(
            asked("spawn_agent", "checkout:notes", said, &turns),
            Ok(Some("checkout:notes".into()))
        );
        // The first request alone, with unrelated history, never settles on cook.
        let before = vec!["user: how is sdf kit".to_string()];
        assert!(asked("spawn_agent", "checkout:cook", DEVNOTES, &before).is_err());
    }

    #[test]
    fn a_service_and_a_checkout_of_one_name_are_two_places() {
        let mut t = places();
        t.push(Target::service("notes"));
        let turns = devnotes_turns();
        let pick_in = |arg: &str| {
            pick(
                "spawn_agent",
                &json!({"target": arg}),
                "I meant notes.",
                &turns,
                &t,
                false,
            )
        };
        assert!(pick_in("checkout:notes").is_err());
        assert!(pick_in("service:notes").is_err());
        assert_eq!(pick_in("checkout:notes").unwrap_err().len(), 2);
    }

    #[test]
    fn the_request_is_finished_with_the_answer() {
        let turns = devnotes_turns();
        assert_eq!(
            request("I meant notes.", &turns),
            format!("{DEVNOTES} I meant notes.")
        );
        let statement = vec!["user: hi".to_string(), "butler: Hello.".to_string()];
        assert_eq!(request("I meant notes.", &statement), "I meant notes.");
        assert_eq!(request("x", &[]), "x");
    }

    #[test]
    fn only_five_writes_are_proposed() {
        for w in [
            "spawn_agent",
            "tell_agent",
            "edit_issue",
            "move_issue",
            "clean_up",
        ] {
            assert!(is_writer(w), "{w}");
        }
        for w in ["stop_agent", "push_phone", "status"] {
            assert!(!is_writer(w), "{w}");
        }
    }

    #[test]
    fn a_loop_cannot_pick_a_recipient_from_the_message_body() {
        let targets = [
            Target::pane(None, "ocean", "", "7", "codex agent"),
            Target::pane(None, "notes", "", "3", "claude agent"),
        ];
        let picked = pick(
            TELL_AGENT,
            &json!({"target":"pane:ocean:7"}),
            "Tell it to test ocean",
            &["user: How is notes?".into()],
            &targets,
            true,
        );
        assert!(picked.is_err(), "{picked:?}");
    }

    #[test]
    fn a_target_that_is_not_live_or_not_given_is_asked_about() {
        let turns = devnotes_turns();
        assert!(asked("tell_agent", "%1", "tell it to stop", &turns).is_err());
        let none = pick(
            "tell_agent",
            &json!({}),
            "tell it to stop",
            &turns,
            &places(),
            false,
        );
        assert!(none.is_err());
        // A writer with no target takes none, whatever the model passed.
        let free = pick(
            "blog_idea",
            &json!({"target": "%1"}),
            "note it",
            &turns,
            &places(),
            false,
        );
        assert!(matches!(free, Ok(None)));
    }

    #[test]
    fn an_optional_target_the_user_never_named_is_proposed_untargeted() {
        let turns = vec![
            "user: clean up".to_string(),
            "butler: Should I clean up the agents, the branches, the worktrees, or everything?"
                .to_string(),
        ];
        for junk in ["pane:_float_cook:1.1", "everything"] {
            let args = json!({"target": junk});
            let got = pick("clean_up", &args, "the agents", &turns, &places(), false);
            assert!(matches!(got, Ok(None)), "{junk}: {got:?}");
        }
        // A required target still asks.
        assert!(asked("tell_agent", "pane:_float_cook:1.1", "the agents", &turns).is_err());
    }
}
