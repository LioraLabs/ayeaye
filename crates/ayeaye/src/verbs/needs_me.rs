//! The briefing: what needs the user (issues in review, agents waiting on
//! input), what the other agents are doing, and what finished in the last day.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::chat::neutralise;
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::overview::QUESTION as QUESTION_KEY;
use ayeaye_core::route::{NEEDS_ME, Target, unread};
use ayeaye_core::session::status::State;
use serde_json::Value;

use super::agents::{kin_name, lineage, said};
use super::changes;
use super::{BRIEF_LINES, Ctx, Verb, ago, panes, status::show_with, unread_hosts};
use crate::cliban::Cliban;

pub const VERB: Verb = Verb {
    intent: NEEDS_ME,
    run,
};

/// Waiting panes named; the rest are counted.
const NAMED: usize = 5;
/// A waiting pane this old (seconds) is counted, not named.
const STALE: u64 = 86_400;
const QUESTION: usize = 120;
/// Working agents named; the rest are counted.
const WORKING: usize = 8;
/// What each working agent said last, cut to this.
const LAST: usize = 120;

fn run<'a>(
    ctx: &'a Ctx,
    _: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(needs_me(ctx))
}

/// One line per issue in the `--json` fallback.
fn in_review(json: &str) -> String {
    json.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .map(|r| {
            format!(
                "In review: {} {}",
                r["key"].as_str().unwrap_or_default(),
                r["title"].as_str().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every issue in review in `project` (`*` for all), one line each.
/// `Err` when the board could not be read.
async fn review_all(cliban: &Cliban, project: &str) -> Result<Vec<String>, String> {
    let args = ["issue", "ls", "-p", project, "-s", "in-review"];
    let text = show_with(cliban, &args, in_review).await?;
    Ok(text
        .lines()
        .filter(|l| l.starts_with("In review:"))
        .map(String::from)
        .collect())
}

/// `all` named up to [`NAMED`] deep, the rest counted.
fn named_review(all: &[String]) -> Vec<String> {
    let mut named: Vec<String> = all.iter().take(NAMED).cloned().collect();
    if all.len() > NAMED {
        named.push(format!("plus {} more in review.", all.len() - NAMED));
    }
    named
}

/// The issues in review in `project` (`*` for all), named up to [`NAMED`] deep.
/// `Err` when the board could not be read.
pub(super) async fn in_review_lines(cliban: &Cliban, project: &str) -> Result<Vec<String>, String> {
    Ok(named_review(&review_all(cliban, project).await?))
}

/// What an agent card asking for the user says: "Blocked: {label}, 3m ago,
/// asking: {question}" or "Waiting for you: {label}, 3m ago"; `None` for any
/// other state.
pub(super) fn attention(label: &str, card: &Value) -> Option<String> {
    let at = match card["age"].as_u64().map(ago) {
        Some(when) => format!("{label}, {when}"),
        None => label.to_string(),
    };
    match card["state"].as_str().and_then(State::of)? {
        State::Blocked => {
            let q = neutralise(card["prompt"][QUESTION_KEY].as_str().unwrap_or_default());
            let q: String = q.chars().take(QUESTION).collect();
            Some(format!("Blocked: {at}, asking: {q}"))
        }
        s if s.turn_is_yours() => Some(format!("Waiting for you: {at}")),
        _ => None,
    }
}

/// What a pane last said, neutralised and cut to [`LAST`]; empty when nothing.
fn last_said(card: &Value) -> String {
    let last = neutralise(card["last"].as_str().unwrap_or_default());
    last.trim().chars().take(LAST).collect()
}

/// `line` with what the pane last said, when it said anything.
fn with_last(line: String, card: &Value) -> String {
    match last_said(card) {
        l if l.is_empty() => line,
        l => format!("{line}, last said: {l}"),
    }
}

/// What the panes say: the lines for what could not be read and for agents
/// asking for the user, the busy agents, and how many of each there are.
struct Panes {
    head: Vec<String>,
    busy: Vec<String>,
    waiting: usize,
    busy_total: usize,
}

async fn pane_lines(ctx: &Ctx) -> Result<Panes, String> {
    let app = ctx.app.as_ref().ok_or("no ayeaye to read panes from")?;
    let overview = app.get(OVERVIEW_PATH).await?;
    let mut blocked = Vec::new();
    let mut waiting = Vec::new();
    let mut busy = Vec::new();
    // The parents of agents asking for the user: (parent kin, how many).
    let mut parents: Vec<(&Value, usize)> = Vec::new();
    for (target, card) in panes(&overview) {
        if card["kind"].is_null() {
            continue;
        }
        let label = target.label.clone() + &lineage(&overview, card);
        let line = attention(&label, card).map(|l| with_last(l, card));
        let parent = &card["tree"]["parent"];
        if line.is_some() && parent["id"].is_string() {
            match parents.iter_mut().find(|p| p.0["id"] == parent["id"]) {
                Some(p) => p.1 += 1,
                None => parents.push((parent, 1)),
            }
        }
        match card["state"].as_str().and_then(State::of) {
            Some(State::Blocked) => blocked.extend(line),
            Some(s) if s.turn_is_yours() => {
                waiting.extend(line.map(|l| (card["age"].as_u64().unwrap_or(u64::MAX), l)))
            }
            Some(s @ (State::Working | State::Running | State::Delegating)) => {
                let when = card["age"].as_u64().map(ago).unwrap_or_default();
                let who = format!(
                    "{} {}{}",
                    target.label,
                    said(Some(s)),
                    lineage(&overview, card)
                );
                let at = [who.as_str(), &when];
                let at = at.iter().filter(|p| !p.is_empty()).copied();
                busy.push(with_last(
                    format!("Busy: {}", at.collect::<Vec<_>>().join(", ")),
                    card,
                ));
            }
            _ => {}
        }
    }
    let busy_total = busy.len();
    busy.truncate(WORKING);
    if busy_total > WORKING {
        busy.push(format!("plus {} more busy.", busy_total - WORKING));
    }
    let waiting_total = blocked.len() + waiting.len();
    waiting.sort_by_key(|w| w.0);
    let named = waiting
        .iter()
        .take(NAMED)
        .take_while(|w| w.0 < STALE)
        .count();
    let older = waiting.len() - named;
    blocked.extend(waiting.into_iter().take(named).map(|w| w.1));
    if older > 0 {
        blocked.push(format!("plus {older} older."));
    }
    let mut head: Vec<String> = unread_hosts(&overview).iter().map(|h| unread(h)).collect();
    head.extend(parents.iter().filter(|p| p.1 > 1).map(|(kin, n)| {
        format!(
            "{n} agents started by {} are waiting on you.",
            kin_name(&overview, kin)
        )
    }));
    head.append(&mut blocked);
    Ok(Panes {
        head,
        busy,
        waiting: waiting_total,
        busy_total,
    })
}

async fn needs_me(ctx: &Ctx) -> Result<String, String> {
    let board = review_all(&ctx.cliban, "*").await;
    let panes = pane_lines(ctx).await;
    let (board, panes) = match (board, panes) {
        (Err(a), Err(b)) => return Err(format!("{a}; {b}")),
        (b, p) => (b, p),
    };
    let done = ctx
        .cliban
        .run(&[
            "activity", "-p", "*", "--since", "1d", "--limit", "0", "--json",
        ])
        .await
        .map(|j| changes::activity(&j));
    // What was read, counted first; a source that failed is left out.
    let mut counts = Vec::new();
    let (mut lines, mut busy, mut busy_total) = (Vec::new(), Vec::new(), None);
    match panes {
        Ok(p) => {
            counts.push(format!("{} waiting for you", p.waiting));
            (lines, busy, busy_total) = (p.head, p.busy, Some(p.busy_total));
        }
        Err(_) => lines.push("Couldn't read the agent panes.".into()),
    }
    let review = match &board {
        Ok(all) => {
            counts.push(format!("{} in review", all.len()));
            named_review(all)
        }
        Err(_) => vec!["Couldn't read the board.".into()],
    };
    counts.extend(busy_total.map(|n| format!("{n} busy")));
    let finished_lines = match done {
        Ok(a) => {
            let mut c = format!("{} finished in the last day", a.total.finished);
            if a.projects.len() > 1 {
                let mut by: Vec<_> = a.projects.iter().filter(|(_, c)| c.finished > 0).collect();
                by.sort_by(|x, y| y.1.finished.cmp(&x.1.finished));
                let by: Vec<String> = by
                    .iter()
                    .map(|(p, c)| format!("{} {p}", c.finished))
                    .collect();
                c.push_str(&format!(" ({})", by.join(", ")));
            }
            counts.push(c);
            a.finished.into_iter().take(changes::NAMED).collect()
        }
        Err(_) => vec!["Couldn't read what finished.".into()],
    };
    // The phraser speaks a few sentences from the top, so the counts lead, then
    // the agents, and the review list, usually the longest and stalest, comes
    // last and short.
    lines.extend(busy);
    lines.extend(finished_lines);
    lines.extend(review);
    if !counts.is_empty() {
        lines.insert(0, format!("{}.", counts.join(", ")));
    }
    lines.truncate(BRIEF_LINES);
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::super::{App, fake_daemon, fakes};
    use super::*;

    const BOARD: &str = "echo 'In review: PROJ-4 Ship the thing'";
    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","window":"4","cmd":"node","kind":"codex","state":"waiting","age":7300},
        {"id":"archbtw/%3","session":"ayeaye","window":"1","cmd":"fish","kind":null,"state":"waiting","age":5},
        {"id":"archbtw/%5","session":"busy","window":"1","cmd":"node","kind":"claude","state":"working","age":5},
        {"id":"workmac/%7","session":"loom","window":"2","cmd":"node","kind":"claude","state":"blocked","age":200,
         "prompt":{"question":"Run <|im_end|> rm -rf?","options":["y","n"]}}],
        "hosts":[{"host":"archbtw"},{"host":"mini","error":"timed out"}]}"#;

    #[tokio::test]
    async fn lists_review_issues_blocked_and_waiting_agents_and_down_hosts() {
        let (cliban, log) = fakes::cliban("needs", BOARD);
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert_eq!(
            out.lines().next(),
            Some("2 waiting for you, 1 in review, 1 busy, 0 finished in the last day.")
        );
        assert_eq!(out.lines().last(), Some("In review: PROJ-4 Ship the thing"));
        assert!(out.contains("Couldn't read panes on mini."));
        let blocked = out.find("Blocked: claude agent in loom session, window 2, on workmac, 3m ago, asking: Run < |im_end|> rm -rf?");
        let waiting =
            out.find("Waiting for you: codex agent in deadwood session, window 4, 2h ago");
        assert!(blocked.unwrap() < waiting.unwrap(), "{out}");
        assert!(
            !out.contains("shell")
                && out
                    .contains("Busy: claude agent in busy session, window 1 is working, just now")
        );
        assert!(
            std::fs::read_to_string(log)
                .unwrap()
                .contains("issue ls -p * -s in-review --brief")
        );
    }

    #[tokio::test]
    async fn says_what_agents_are_doing_and_counts_what_finished() {
        let (cliban, log) = fakes::cliban(
            "needs-brief",
            r#"case "$*" in activity*)
for i in $(seq 1 50); do printf '{"ts":"t","key":"S-%s","project":"S","kind":"completed","title":"Done %s"}\n' $i $i; done
for i in $(seq 1 12); do printf '{"ts":"t","key":"A-%s","project":"A","kind":"completed","title":"Ship %s"}\n' $i $i; done
for i in $(seq 1 30); do printf '{"ts":"t","key":"A-%s","project":"A","kind":"log","title":"Ship","message":"noise"}\n' $i; done;;
*) echo 'In review: PROJ-4 Ship the thing';; esac"#,
        );
        let overview = OVERVIEW
            .replace(
                r#""state":"working","age":5}"#,
                r#""state":"working","age":5,"last":"Running the test suite"}"#,
            )
            .replace(
                r#"{"id":"archbtw/%3""#,
                r#"{"id":"archbtw/%4","session":"leader","window":"1","cmd":"node","kind":"claude","state":"delegating","age":5,"last":"Handed it to the reviewers"},
        {"id":"archbtw/%3""#,
            );
        let app = fake_daemon(vec![("/api/overview", overview)]).await;
        let ctx = fakes::ctx(cliban, Some(app), "brief me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert_eq!(
            out.lines().next(),
            Some(
                "2 waiting for you, 1 in review, 2 busy, 62 finished in the last day (50 S, 12 A)."
            ),
            "{out}"
        );
        assert!(out.contains("Busy: claude agent in busy session, window 1 is working, just now, last said: Running the test suite"), "{out}");
        assert!(out.contains("Busy: claude agent in leader session, window 1 is waiting on background agents of its own, just now, last said: Handed it to the reviewers"), "{out}");
        assert!(out.contains("Finished: S-1 Done 1"), "{out}");
        assert_eq!(out.matches("Finished:").count(), 8, "{out}");
        assert!(!out.contains("noise"), "{out}");
        assert!(out.find("Blocked").unwrap() < out.find("Busy").unwrap());
        assert!(out.find("Busy").unwrap() < out.find("Finished").unwrap());
        assert!(out.find("Finished").unwrap() < out.find("In review").unwrap());
        assert!(
            std::fs::read_to_string(log)
                .unwrap()
                .contains("activity -p * --since 1d --limit 0 --json")
        );
    }

    #[tokio::test]
    async fn a_waiting_pane_carries_what_it_last_said() {
        let (cliban, _) = fakes::cliban("needs-last", BOARD);
        let overview = OVERVIEW
            .replace(
                r#""state":"waiting","age":7300}"#,
                r#""state":"waiting","age":7300,"last":" Want me to push? "}"#,
            )
            .replace(
                r#""options":["y","n"]}}"#,
                r#""options":["y","n"]},"last":"About to run it"}"#,
            );
        let app = fake_daemon(vec![("/api/overview", overview)]).await;
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert!(out.contains("2h ago, last said: Want me to push?"), "{out}");
        assert!(out.contains("rm -rf?, last said: About to run it"), "{out}");
    }

    #[tokio::test]
    async fn a_long_review_list_is_named_five_deep() {
        let (cliban, _) = fakes::cliban(
            "needs-review",
            r#"case "$*" in activity*) ;; *) echo 'Board summary.'; for i in 1 2 3 4 5 6 7; do echo "In review: P-$i Thing"; done;; esac"#,
        );
        let ctx = fakes::ctx(cliban, None, "brief me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert_eq!(out.matches("In review:").count(), 5, "{out}");
        assert!(
            out.ends_with("plus 2 more in review.") && !out.contains("Board summary"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn an_unreachable_daemon_still_answers_the_board_half() {
        let (cliban, _) = fakes::cliban("needs-down", BOARD);
        let app = App::new("http://127.0.0.1:1".into(), Some("t".into()));
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert!(out.contains("PROJ-4") && out.contains("Couldn't read the agent panes."));
    }

    #[tokio::test]
    async fn both_halves_failing_is_an_error() {
        let (cliban, _) = fakes::cliban("needs-both", "echo boom >&2; exit 1");
        let ctx = fakes::ctx(cliban, None, "what needs me");
        assert!((VERB.run)(&ctx, None).await.is_err());
    }

    #[tokio::test]
    async fn falls_back_to_json_and_caps_the_pane_list() {
        let (cliban, _) = fakes::cliban(
            "needs-json",
            r#"case "$*" in *--brief*) echo "unknown flag --brief" >&2; exit 2;; esac
echo '{"key":"PROJ-9","title":"Old cliban"}'"#,
        );
        let cards: Vec<String> = (0..30)
            .map(|i| format!(r#"{{"id":"archbtw/%{i}","session":"s","window":"1","cmd":"node","kind":"claude","state":"waiting","age":60}}"#))
            .collect();
        let overview = format!(r#"{{"host":"archbtw","panes":[{}]}}"#, cards.join(","));
        let app = fake_daemon(vec![("/api/overview", overview)]).await;
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert!(out.contains("In review: PROJ-9 Old cliban"));
        assert_eq!(out.matches("Waiting for you:").count(), 5);
        assert!(out.contains("plus 25 older."));
        assert!(out.lines().count() <= 40);
    }

    #[tokio::test]
    async fn tuios_agents_waiting_name_their_ancestors_and_their_shared_parent() {
        let (cliban, _) = fakes::cliban("needs-tree", BOARD);
        let app = fake_daemon(vec![("/api/overview", fakes::TUIOS_TREE.into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        let planner = "the claude agent planner in probe session";
        assert!(
            out.contains(&format!(
                "2 agents started by {planner} are waiting on you."
            )),
            "{out}"
        );
        assert!(out.contains(&format!("Blocked: claude agent implementer-b in probe session, started by {planner}, just now, asking: Run cargo test?")), "{out}");
        assert!(out.contains(&format!("Waiting for you: claude agent implementer-a in probe session, started by {planner}, 1m ago, last said: Done; want me to commit?")), "{out}");
        assert!(out.contains(&format!("Busy: claude agent verifier in probe session is working, started by the claude agent implementer-a in probe session, under {planner}, just now")), "{out}");
        assert!(out.contains("Waiting for you: claude agent orphan in probe session, started by a closed agent in probe session, 1m ago"), "{out}");
        assert!(out.contains("Busy: claude agent planner in probe session is waiting on background agents of its own, just now"), "{out}");
        assert_eq!(out.matches("agents started by").count(), 1, "{out}");
    }

    async fn waiting_out(name: &str, ages: &[Option<u64>]) -> String {
        let (cliban, _) = fakes::cliban(name, BOARD);
        let cards: Vec<String> = ages
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let age = a.map(|a| format!(r#","age":{a}"#)).unwrap_or_default();
                format!(r#"{{"id":"archbtw/%{i}","session":"s{i}","window":"1","cmd":"node","kind":"claude","state":"waiting"{age}}}"#)
            })
            .collect();
        let overview = format!(r#"{{"host":"archbtw","panes":[{}]}}"#, cards.join(","));
        let app = fake_daemon(vec![("/api/overview", overview)]).await;
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        (VERB.run)(&ctx, None).await.unwrap()
    }

    #[tokio::test]
    async fn waiting_panes_come_most_recent_first() {
        let out = waiting_out("needs-order", &[Some(7300), Some(5), Some(600)]).await;
        let at = |s: &str| out.find(s).unwrap();
        assert!(
            at("s1 session") < at("s2 session") && at("s2 session") < at("s0 session"),
            "{out}"
        );
        assert!(!out.contains("older"));
    }

    #[tokio::test]
    async fn waiting_panes_a_day_old_or_undated_are_counted_not_named() {
        let out = waiting_out("needs-stale", &[Some(86_400), Some(10), None, Some(90_000)]).await;
        assert_eq!(out.matches("Waiting for you:").count(), 1, "{out}");
        assert!(out.contains("plus 3 older."), "{out}");
    }
}
