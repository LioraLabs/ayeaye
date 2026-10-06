//! Follow-ups: "it", "that one", "the other agent" resolved against the
//! entities of the last turns. Deterministic, and bounded by the turns it is
//! given: nothing older than them is ever consulted.

use crate::route::{Target, normalise, shortlist};

/// The score at which a target counts as named.
const NAMED: f64 = 0.8;
const IT: &[&str] = &["it", "its", "that", "this", "there", "them"];

/// The target id a follow-up refers to, or `None`.
///
/// `it` yields the entity the turns mention last, but only when the router was
/// `unsure`: a confident router already saw the turns. `other` yields the next
/// target of that entity's kind, when the router was unsure or picked exactly
/// the entity the user is turning away from (`routed`). An utterance that names
/// a target of `kinds` is not a follow-up.
pub fn follow_up(
    text: &str,
    turns: &[String],
    targets: &[Target],
    kinds: &[&str],
    routed: Option<&str>,
    unsure: bool,
) -> Option<String> {
    let toks = normalise(text);
    let has = |words: &[&str]| toks.iter().any(|t| words.contains(&t.as_str()));
    let other = has(&["other"]);
    if !(other || has(IT)) {
        return None;
    }
    let named = shortlist(text, &[], targets, Some(kinds), 1);
    if named.first().is_some_and(|(_, s)| *s >= NAMED) {
        return None;
    }
    // The first entity named, newest line first, best first within a line.
    let first = |user: Option<bool>| {
        turns.iter().rev().find_map(|line| {
            if user.is_some_and(|u| u != line.starts_with("user:")) {
                return None;
            }
            shortlist(line, &[], targets, Some(kinds), 1)
                .into_iter()
                .find(|(_, s)| *s >= NAMED)
                .map(|(id, _)| id)
        })
    };
    if !other {
        // "It" is the user's topic: their own lines first, since a reply
        // names everything it reports on.
        return first(Some(true))
            .or_else(|| first(Some(false)))
            .filter(|_| unsure);
    }
    let last = &first(None)?;
    if !(unsure || routed == Some(last.as_str())) {
        return None;
    }
    let kind = &targets.iter().find(|t| t.id == *last)?.kind;
    shortlist(&turns.join(" . "), &[], targets, Some(&[kind.as_str()]), 5)
        .into_iter()
        .map(|(id, _)| id)
        .find(|id| id != last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{self, Value};

    fn candidates() -> Vec<Target> {
        let text = include_str!("../../../tests/butler-eval/candidates.json");
        let Ok(Value::Map(top)) = json::parse(text) else {
            panic!("candidates.json is not an object")
        };
        let Some((_, Value::Map(targets))) = top.into_iter().find(|(k, _)| k == "targets") else {
            panic!("no targets")
        };
        targets
            .into_iter()
            .map(|(id, v)| Target {
                id,
                kind: v.get("kind").and_then(Value::text).unwrap_or("").into(),
                label: v.get("label").and_then(Value::text).unwrap_or("").into(),
            })
            .collect()
    }

    fn turns(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    fn resolve(
        text: &str,
        lines: &[&str],
        kinds: &[&str],
        routed: Option<&str>,
        unsure: bool,
    ) -> Option<String> {
        follow_up(text, &turns(lines), &candidates(), kinds, routed, unsure)
    }

    #[test]
    fn the_other_agent_is_the_other_pane() {
        let ctx = [
            "user: tell the ayeaye agent to run the tests again",
            "butler: Send 'run the tests again' to the codex agent in ayeaye window one?",
        ];
        let got = resolve(
            "no, the other agent",
            &ctx,
            &["pane"],
            Some("pane:ayeaye:1.1"),
            false,
        );
        assert_eq!(got.as_deref(), Some("pane:ayeaye:2.1"));
        assert_eq!(
            resolve("no, the other agent", &ctx, &["pane"], None, false),
            None
        );
    }

    #[test]
    fn it_is_the_last_mentioned_entity_when_the_router_is_unsure() {
        let cases = [
            (
                "ok restart it",
                vec![
                    "user: what's going on with immich?",
                    "butler: Immich is up but the machine learning container restarted twice this morning.",
                ],
                vec!["service", "host"],
                "service:immich",
            ),
            (
                "tell it to keep going",
                vec![
                    "user: any subagents on the sdf kit claude in window one?",
                    "butler: Yes, two, both reading files.",
                    "user: ok",
                ],
                vec!["pane"],
                "pane:sdfkit:1.1",
            ),
            (
                "ok mark it done",
                vec![
                    "user: where's ayeaye 121 at?",
                    "butler: It's in review; blog ideas and spoken rambles from the phone.",
                ],
                vec!["issue"],
                "issue:AYEAYE-121",
            ),
            (
                "and what changed there since yesterday?",
                vec![
                    "user: what's the status on sdf kit",
                    "butler: SDFKIT has one issue in progress, retargeting clips onto any modelled pose, and the v0.2 fractals milestone is open.",
                ],
                vec!["project", "milestone", "issue"],
                "project:SDFKIT",
            ),
        ];
        for (text, ctx, kinds, want) in cases {
            assert_eq!(
                resolve(text, &ctx, &kinds, None, true).as_deref(),
                Some(want),
                "{text}"
            );
            assert_eq!(
                resolve(text, &ctx, &kinds, None, false),
                None,
                "{text} when sure"
            );
        }
    }

    #[test]
    fn naming_the_target_is_not_a_follow_up() {
        let ctx = ["user: what's the status on sdf kit"];
        let got = resolve("how's sdf kit going", &ctx, &["project"], None, true);
        assert_eq!(got, None);
    }
}
