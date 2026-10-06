//! The briefing: what needs the user (issues in review, agents waiting on
//! input), what the other agents are doing, and what finished in the last day.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::chat::neutralise;
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::overview::QUESTION as QUESTION_KEY;
use ayeaye_core::route::{NEEDS_ME, Target};
use ayeaye_core::session::status::State;
use serde_json::Value;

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
/// Tickets finished in the last day, newest first.
const FINISHED: usize = 8;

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

/// The issues in review in `project` (`*` for all), named up to [`NAMED`] deep.
/// `Err` when the board could not be read.
pub(super) async fn in_review_lines(cliban: &Cliban, project: &str) -> Result<Vec<String>, String> {
    let args = ["issue", "ls", "-p", project, "-s", "in-review"];
    let text = show_with(cliban, &args, in_review).await?;
    let all: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("In review:"))
        .collect();
    let mut named: Vec<String> = all.iter().take(NAMED).map(|l| l.to_string()).collect();
    if all.len() > NAMED {
        named.push(format!("plus {} more in review.", all.len() - NAMED));
    }
    Ok(named)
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
        State::Waiting => Some(format!("Waiting for you: {at}")),
        _ => None,
    }
}

/// cliban's "KEY was completed: title" activity lines, newest first.
fn finished(brief: &str) -> Vec<String> {
    brief
        .lines()
        .filter(|l| l.contains(" was completed: "))
        .take(FINISHED)
        .map(|l| format!("Finished {}", l.trim()))
        .collect()
}

/// The pane lines (blocked first, then waiting), the lines for what could not
/// be read, and the working agents.
async fn pane_lines(ctx: &Ctx) -> Result<(Vec<String>, Vec<String>), String> {
    let app = ctx.app.as_ref().ok_or("no ayeaye to read panes from")?;
    let overview = app.get(OVERVIEW_PATH).await?;
    let mut blocked = Vec::new();
    let mut waiting = Vec::new();
    let mut working = Vec::new();
    for (target, card) in panes(&overview) {
        if card["kind"].is_null() {
            continue;
        }
        let when = card["age"].as_u64().map(ago).unwrap_or_default();
        let at = format!(
            "{}{}{when}",
            target.label,
            if when.is_empty() { "" } else { ", " }
        );
        let line = attention(&target.label, card);
        match card["state"].as_str().and_then(State::of) {
            Some(State::Blocked) => blocked.extend(line),
            Some(State::Waiting) => {
                waiting.extend(line.map(|l| (card["age"].as_u64().unwrap_or(u64::MAX), l)))
            }
            Some(State::Working) => {
                let last = neutralise(card["last"].as_str().unwrap_or_default());
                let last: String = last.trim().chars().take(LAST).collect();
                working.push(if last.is_empty() {
                    format!("Working: {at}")
                } else {
                    format!("Working: {at}, last said: {last}")
                });
            }
            _ => {}
        }
    }
    let more = working.len().saturating_sub(WORKING);
    working.truncate(WORKING);
    if more > 0 {
        working.push(format!("plus {more} more working."));
    }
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
    let mut lines: Vec<String> = unread_hosts(&overview)
        .iter()
        .map(|h| format!("Couldn't read {h}."))
        .collect();
    lines.append(&mut blocked);
    Ok((lines, working))
}

async fn needs_me(ctx: &Ctx) -> Result<String, String> {
    let board = in_review_lines(&ctx.cliban, "*").await;
    let panes = pane_lines(ctx).await;
    let (board, panes) = match (board, panes) {
        (Err(a), Err(b)) => return Err(format!("{a}; {b}")),
        (b, p) => (b, p),
    };
    let (mut pane_part, working) =
        panes.unwrap_or_else(|_| (vec!["Couldn't read the agent panes.".into()], vec![]));
    let done = ctx
        .cliban
        .run(&[
            "activity", "-p", "*", "--since", "1d", "--limit", "0", "--brief",
        ])
        .await
        .map(|b| finished(&b))
        .unwrap_or_else(|_| vec!["Couldn't read what finished.".into()]);
    // The phraser speaks a few sentences from the top, so the agents lead and
    // the review list, usually the longest and stalest, comes last and short.
    let review = board.unwrap_or_else(|_| vec!["Couldn't read the board.".into()]);
    pane_part.extend(working);
    pane_part.extend(done);
    pane_part.extend(review);
    pane_part.truncate(BRIEF_LINES);
    Ok(pane_part.join("\n"))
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
        assert_eq!(out.lines().last(), Some("In review: PROJ-4 Ship the thing"));
        assert!(out.contains("Couldn't read panes on mini."));
        let blocked = out.find("Blocked: claude agent in loom session, window 2, on workmac, 3m ago, asking: Run < |im_end|> rm -rf?");
        let waiting =
            out.find("Waiting for you: codex agent in deadwood session, window 4, 2h ago");
        assert!(blocked.unwrap() < waiting.unwrap(), "{out}");
        assert!(!out.contains("shell") && out.contains("Working: claude agent in busy session"));
        assert!(
            std::fs::read_to_string(log)
                .unwrap()
                .contains("issue ls -p * -s in-review --brief")
        );
    }

    #[tokio::test]
    async fn says_what_agents_are_doing_and_what_finished() {
        let (cliban, log) = fakes::cliban(
            "needs-brief",
            r#"case "$*" in activity*) printf '%s\n' '2 changes since 1d.' \
'1h ago, PROJ-7: in-progress → done: merged.' '1h ago, PROJ-7 was completed: Fix the router.';;
*) echo 'In review: PROJ-4 Ship the thing';; esac"#,
        );
        let app = fake_daemon(vec![(
            "/api/overview",
            OVERVIEW.replace(
                r#""state":"working","age":5}"#,
                r#""state":"working","age":5,"last":"Running the test suite"}"#,
            ),
        )])
        .await;
        let ctx = fakes::ctx(cliban, Some(app), "brief me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert!(out.contains("Working: claude agent in busy session, window 1, just now, last said: Running the test suite"), "{out}");
        assert!(
            out.contains("Finished 1h ago, PROJ-7 was completed: Fix the router."),
            "{out}"
        );
        assert!(!out.contains("in-progress → done"), "{out}");
        assert!(out.find("Working").unwrap() < out.find("Finished").unwrap());
        assert!(out.find("Finished").unwrap() < out.find("In review").unwrap());
        assert!(
            std::fs::read_to_string(log)
                .unwrap()
                .contains("activity -p * --since 1d --limit 0 --brief")
        );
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
