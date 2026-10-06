//! Butler's router: an utterance in, an intent, a target and an agent out.
//!
//! Kev answers closed questions with a probability for every choice. The first
//! call asks what the user wants and which agent; the deterministic shortlist
//! then narrows the targets to the few of the right kind, and a second call
//! picks among them over the same state text, which Kev's prefix cache serves.
//! The questions are written here and nowhere else.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use ayeaye_core::chat::neutralise;
use ayeaye_core::route::{AGENTS, INTENTS, NEEDS_ME, Target, intent, normalise, shortlist};

use crate::swap::{Swap, Unreachable, within};

/// A cold llama-swap load is slow; this is per call.
const LIMIT: Duration = Duration::from_secs(90);
const NONE: &str = "none";
const SHORTLIST: usize = 5;

/// What Kev made of one utterance.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub intent: String,
    pub target: Option<String>,
    pub agent: Option<String>,
    pub intent_p: f64,
    pub target_p: f64,
    /// The target ids Kev was offered, empty when there was no second call.
    pub shortlist: Vec<String>,
    /// Kev's probabilities, best first, for asking "X or Y?".
    pub intents: Vec<(String, f64)>,
    pub targets: Vec<(String, f64)>,
}

pub struct Router {
    kev: Swap,
}

impl Router {
    pub fn new(kev: Swap) -> Router {
        Router { kev }
    }

    pub async fn route(
        &self,
        text: &str,
        context: &[String],
        targets: &[Target],
        deadline: Instant,
    ) -> Result<Routed, Unreachable> {
        // "Brief me" (the app's button, or said aloud) is the briefing, every time.
        if normalise(text).starts_with(&["brief".into(), "me".into()]) {
            return Ok(Routed {
                intent: NEEDS_ME.into(),
                target: None,
                agent: None,
                intent_p: 1.0,
                target_p: 0.0,
                shortlist: vec![],
                intents: vec![(NEEDS_ME.into(), 1.0)],
                targets: vec![],
            });
        }
        let state = if context.is_empty() {
            text.to_string()
        } else {
            format!(
                "Earlier in this conversation:\n{}\nNow the user says: {text}",
                context.join("\n")
            )
        };
        let state = neutralise(&state);
        let first = self
            .ask(
                &state,
                json!({"intent": intent_question(), "agent": agent_question()}),
                deadline,
            )
            .await?;
        let (intent_name, intent_p, intents) = answer(&first, "intent")?;
        let (agent, _, _) = answer(&first, "agent")?;
        let kinds = intent(&intent_name).map_or(&[][..], |i| i.target_kinds);
        let offered: Vec<&Target> = if kinds.is_empty() {
            Vec::new()
        } else {
            let ids: Vec<String> = shortlist(text, context, targets, Some(kinds), SHORTLIST)
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            // An id is a criteria key, which is not neutralised on the way to
            // Kev; one that neutralising would change is not offered at all.
            ids.iter()
                .filter_map(|id| targets.iter().find(|t| &t.id == id))
                .filter(|t| neutralise(&t.id) == t.id)
                .collect()
        };
        let (target, target_p, ranked) = if offered.is_empty() {
            (NONE.to_string(), 0.0, Vec::new())
        } else {
            let optional = kinds.contains(&NONE);
            let second = self
                .ask(
                    &state,
                    json!({"target": target_question(&offered, optional)}),
                    deadline,
                )
                .await?;
            answer(&second, "target")?
        };
        let keep = |name: String| (name != NONE).then_some(name);
        Ok(Routed {
            intent: intent_name,
            target: keep(target),
            agent: keep(agent),
            intent_p,
            target_p,
            shortlist: offered.iter().map(|t| t.id.clone()).collect(),
            intents,
            targets: ranked,
        })
    }

    async fn ask(
        &self,
        state: &str,
        questions: Value,
        deadline: Instant,
    ) -> Result<Value, Unreachable> {
        let body = json!({"state": state, "questions": questions});
        let left = deadline.saturating_duration_since(Instant::now());
        self.kev
            .post("/v1/systemone", &body, within(LIMIT, left))
            .await
    }
}

/// Descriptions only: the fine-tuned Kev learnt the intents from thousands of
/// labelled utterances, and the examples would double the question's tokens.
fn intent_question() -> Value {
    let criteria: serde_json::Map<String, Value> = INTENTS
        .iter()
        .map(|i| (i.name.to_string(), Value::String(i.description.to_string())))
        .collect();
    json!({"type": "choice", "instructions": "What does the user want Butler to do?", "criteria": criteria})
}

fn agent_question() -> Value {
    let mut criteria: serde_json::Map<String, Value> = AGENTS
        .iter()
        .map(|(name, what)| (name.to_string(), Value::String(what.to_string())))
        .collect();
    criteria.insert(NONE.into(), "No agent is being started".into());
    json!({"type": "choice", "instructions": "If the user wants to start a coding agent, which one?", "criteria": criteria})
}

/// Choice over the shortlist; `none` only where the verb can run without a
/// target, because Kev otherwise prefers it to a named entity.
fn target_question(offered: &[&Target], optional: bool) -> Value {
    let mut criteria: serde_json::Map<String, Value> = offered
        .iter()
        .map(|t| (t.id.clone(), Value::String(neutralise(&t.label))))
        .collect();
    if optional {
        criteria.insert(NONE.into(), "no specific target named".into());
    }
    let instructions = if optional {
        "Which one thing is the user talking about? Pick none if nothing specific is named or implied."
    } else {
        "Which one thing is the user talking about?"
    };
    json!({"type": "choice", "instructions": instructions, "criteria": criteria})
}

type Ranked = Vec<(String, f64)>;

/// `answers[name]` as (choice, its probability, every probability best first).
fn answer(reply: &Value, name: &str) -> Result<(String, f64, Ranked), Unreachable> {
    let garbled = || Unreachable::Garbled(format!("no usable {name} answer"));
    let got = &reply["answers"][name];
    let choice = got["choice"].as_str().ok_or_else(garbled)?;
    let probabilities = got["probabilities"].as_object().ok_or_else(garbled)?;
    let p = probabilities
        .get(choice)
        .and_then(Value::as_f64)
        .ok_or_else(garbled)?;
    let mut ranked: Vec<(String, f64)> = probabilities
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_f64()?)))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok((choice.to_string(), p, ranked))
}
