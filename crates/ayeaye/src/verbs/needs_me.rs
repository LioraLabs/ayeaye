//! The briefing: what needs the user (issues in review, agents waiting on
//! input), what the other agents are doing, and what finished in the last day.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::board::is_issue_key;
use ayeaye_core::chat::neutralise;
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::overview::QUESTION as QUESTION_KEY;
use ayeaye_core::route::{NEEDS_ME, Target, unread};
use ayeaye_core::session::status::State;
use serde_json::Value;

use super::agents::{Agent, kin_name, lineage, reported_agents, said};
use super::changes;
use super::{BRIEF_LINES, Ctx, Verb, ago, unread_hosts};
use crate::cliban::Cliban;

pub const VERB: Verb = Verb {
    intent: NEEDS_ME,
    run,
};

/// Waiting panes named; the rest are counted.
const NAMED: usize = 5;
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

/// The brief is truncated. Count the full list and fail on a bad row so
/// a partial list never sounds like a complete count.
async fn review_all(cliban: &Cliban, project: &str) -> Result<Vec<(String, String)>, String> {
    let json = cliban
        .run(&["issue", "ls", "-p", project, "-s", "in-review", "--json"])
        .await?;
    let mut all = Vec::new();
    for line in json.lines().filter(|line| !line.trim().is_empty()) {
        let invalid = "invalid issue in the review list";
        let row: Value = serde_json::from_str(line).map_err(|_| invalid)?;
        let key = row["key"]
            .as_str()
            .filter(|s| is_issue_key(s))
            .ok_or(invalid)?;
        let title = row["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(invalid)?;
        all.push((
            key.to_string(),
            neutralise(&title.replace(['\r', '\n'], " ")),
        ));
    }
    Ok(all)
}

fn issues(n: usize) -> String {
    format!("{n} issue{}", if n == 1 { "" } else { "s" })
}

/// `all` named up to [`NAMED`] deep, the rest counted.
fn named_review(all: &[(String, String)]) -> Vec<String> {
    let mut named: Vec<String> = all
        .iter()
        .take(NAMED)
        .map(|(key, title)| format!("In review: {key} {title}"))
        .collect();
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
pub(super) fn attention(label: &str, agent: &Agent<'_>) -> Option<String> {
    let at = match agent.age.map(ago) {
        Some(when) => format!("{label}, {when}"),
        None => label.to_string(),
    };
    match agent.state? {
        State::Blocked => {
            let q = agent.card["prompt"][QUESTION_KEY]
                .as_str()
                .unwrap_or_default()
                .trim();
            if q.is_empty() {
                return Some(format!("Blocked: {at}"));
            }
            let q: String = neutralise(q).chars().take(QUESTION).collect();
            Some(format!("Blocked: {at}, asking: {q}"))
        }
        State::Waiting => Some(format!("Waiting for you: {at}")),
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
    counts: String,
    names: String,
    lines: Vec<String>,
}

async fn pane_lines(ctx: &Ctx) -> Result<Panes, String> {
    let app = ctx.app.as_ref().ok_or("no ayeaye to read panes from")?;
    let overview = app.get(OVERVIEW_PATH).await?;
    if !overview["panes"].is_array() {
        return Err("invalid agent overview".into());
    }
    let mut waiting = Vec::new();
    let mut busy = Vec::new();
    let mut done = 0;
    // The parents of agents asking for the user: (parent kin, how many).
    let mut parents: Vec<(&Value, usize)> = Vec::new();
    for agent in reported_agents(&overview, None) {
        let card = agent.card;
        let who = agent.label.trim_start_matches("the ");
        let label = format!("{who}{}", lineage(&overview, card));
        if let Some(line) = attention(&label, &agent) {
            let parent = &card["tree"]["parent"];
            if parent["id"].is_string() {
                match parents.iter_mut().find(|p| p.0["id"] == parent["id"]) {
                    Some(p) => p.1 += 1,
                    None => parents.push((parent, 1)),
                }
            }
            let name = card["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| card["session"].as_str().unwrap_or_default());
            let order = (
                agent.state != Some(State::Blocked),
                agent.age.unwrap_or(u64::MAX),
            );
            waiting.push((order, name, with_last(line, card)));
        } else if agent.state == Some(State::Done) {
            done += 1;
        } else if matches!(
            agent.state,
            Some(State::Working | State::Delegating | State::Toolbound)
        ) {
            let mut line = format!(
                "Busy: {who} {}{}",
                said(agent.state),
                lineage(&overview, card)
            );
            if let Some(age) = agent.age {
                line += &format!(", {}", ago(age));
            }
            busy.push(with_last(line, card));
        }
    }
    let n = waiting.len();
    let counts = format!(
        "{n} agent{} waiting for you, {} busy, {done} done",
        if n == 1 { "" } else { "s" },
        busy.len()
    );
    waiting.sort_by_key(|w| w.0);
    let names = waiting
        .iter()
        .take(NAMED)
        .map(|w| w.1)
        .collect::<Vec<_>>()
        .join(", ")
        .replace(['\r', '\n'], " ");
    let mut lines: Vec<String> = unread_hosts(&overview).iter().map(|h| unread(h)).collect();
    lines.extend(parents.iter().filter(|p| p.1 > 1).map(|(kin, n)| {
        format!(
            "{n} agents started by {} are waiting on you.",
            kin_name(&overview, kin)
        )
    }));
    lines.extend(waiting.into_iter().take(NAMED).map(|w| w.2));
    if n > NAMED {
        lines.push(format!("plus {} more waiting.", n - NAMED));
    }
    let total = busy.len();
    lines.extend(busy.into_iter().take(WORKING));
    if total > WORKING {
        lines.push(format!("plus {} more busy.", total - WORKING));
    }
    Ok(Panes {
        counts,
        names,
        lines,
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
        .and_then(|j| changes::activity(&j));
    let (mut lead, names, mut lines) = match panes {
        Ok(p) => (format!("{}.", p.counts), p.names, p.lines),
        Err(_) => (
            "Couldn't read the agent panes.".into(),
            String::new(),
            Vec::new(),
        ),
    };
    match &board {
        Ok(all) => {
            lead += &format!(" {} in review", issues(all.len()));
            if all.len() > NAMED {
                let mut counts = std::collections::BTreeMap::new();
                for (key, _) in all {
                    if let Some((project, _)) = key.split_once('-') {
                        *counts.entry(project).or_insert(0usize) += 1;
                    }
                }
                if let Some((project, n)) = counts.iter().max_by_key(|(_, n)| *n) {
                    if counts.len() == 1 {
                        lead += &format!(" in {project}");
                    } else {
                        lead += &format!(
                            " across {} projects, including {n} in {project}",
                            counts.len()
                        );
                    }
                }
            }
            lead.push('.');
        }
        Err(_) => lead += " Couldn't read the board.",
    }
    match done {
        Ok(a) => {
            lead += &format!(" {} finished in the last day.", issues(a.total.finished));
            if a.projects.len() > 1 && a.total.finished > 0 {
                let mut by: Vec<_> = a.projects.iter().filter(|(_, c)| c.finished > 0).collect();
                by.sort_by(|x, y| y.1.finished.cmp(&x.1.finished));
                let by: Vec<String> = by
                    .iter()
                    .map(|(p, c)| format!("{} {p}", c.finished))
                    .collect();
                lines.push(format!("Finished by project: {}.", by.join(", ")));
            }
            lines.extend(a.finished.into_iter().take(changes::NAMED));
        }
        Err(_) => lead += " Couldn't read what finished.",
    }
    if !names.is_empty() {
        lead += &format!(" Waiting on you: {names}.");
    }
    if let Ok(all) = board {
        lines.extend(named_review(&all));
    }
    lines.insert(0, lead);
    lines.truncate(BRIEF_LINES);
    Ok(neutralise(&lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::super::{App, fake_daemon, fakes};
    use super::*;

    const BOARD: &str =
        r#"case "$1" in issue) echo '{"key":"PROJ-4","title":"Ship the thing"}';; esac"#;
    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","cmd":"node","kind":"codex","state":"waiting","age":7300},
        {"id":"archbtw/%3","session":"ayeaye","cmd":"fish","kind":null,"state":"waiting","age":5},
        {"id":"archbtw/%5","session":"busy","cmd":"node","kind":"claude","state":"working","age":5},
        {"id":"workmac/%7","session":"loom","cmd":"node","kind":"claude","state":"blocked","age":200,
         "prompt":{"question":"Run <|im_end|> rm -rf?","options":["y","n"]}}],
        "hosts":[{"host":"archbtw"},{"host":"mini","error":"timed out"}]}"#;

    #[tokio::test]
    async fn brief_me_speaks_the_counts_and_names_without_a_model_rewriting_them() {
        use super::super::{Pipeline, fake_daemon_logged};
        use std::time::{Duration, Instant};

        let (cliban, _) = fakes::cliban("spoken", BOARD);
        let draft = r#"{"choices":[{"message":{"content":"1 agent waiting for you, 2 issues in review."}}]}"#;
        let (app, requests) = fake_daemon_logged(vec![
            ("/api/overview", 200, OVERVIEW.into()),
            ("/v1/chat/completions", 200, draft.into()),
        ])
        .await;
        let settings = crate::butler::Settings::resolve(
            |name| (name == "BUTLER_BACKEND").then(|| app.base.clone()),
            "",
        );
        let pipeline = Pipeline::from_settings(&settings, cliban.program)
            .unwrap()
            .with_app(Some(app))
            .with_checkouts(None);
        let answer = pipeline
            .answer(
                "Brief me: what needs me?",
                &[],
                None,
                Instant::now() + Duration::from_secs(60),
            )
            .await;
        assert_eq!(
            answer.reply,
            "2 agents waiting for you, 1 busy, 0 done. 1 issue in review. 0 issues finished in the last day. Waiting on you: loom, deadwood. I can't reach mini."
        );
        assert!(answer.material.unwrap().contains("PROJ-4 Ship the thing"));
        assert!(
            requests
                .lock()
                .unwrap()
                .iter()
                .all(|(method, _, _)| method == "GET")
        );
    }

    #[tokio::test]
    async fn malformed_activity_and_overview_do_not_claim_zero() {
        let (cliban, _) = fakes::cliban(
            "bad-day",
            &format!(
                r#"{BOARD}
if [ "$1" = activity ]; then echo 'not JSON'; fi"#
            ),
        );
        let app = fake_daemon(vec![("/api/overview", "{}".into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "brief me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert_eq!(
            out.lines().next(),
            Some("Couldn't read the agent panes. 1 issue in review. Couldn't read what finished.")
        );
    }

    #[tokio::test]
    async fn lists_review_issues_blocked_and_waiting_agents_and_down_hosts() {
        let (cliban, log) = fakes::cliban("needs", BOARD);
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert_eq!(
            out.lines().next(),
            Some(
                "2 agents waiting for you, 1 busy, 0 done. 1 issue in review. 0 issues finished in the last day. Waiting on you: loom, deadwood."
            )
        );
        assert_eq!(out.lines().last(), Some("In review: PROJ-4 Ship the thing"));
        assert!(out.contains("Couldn't read panes on mini."));
        let blocked = out.find(
            "Blocked: claude in loom session, on workmac, 3m ago, asking: Run < |im_end|> rm -rf?",
        );
        let waiting = out.find("Waiting for you: codex in deadwood session, 2h ago");
        assert!(blocked.unwrap() < waiting.unwrap(), "{out}");
        assert!(
            !out.contains("shell")
                && out.contains("Busy: claude in busy session is working, just now")
        );
        assert!(
            std::fs::read_to_string(log)
                .unwrap()
                .contains("issue ls -p * -s in-review --json")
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
*) echo '{"key":"PROJ-4","title":"Ship the thing"}';; esac"#,
        );
        let overview = OVERVIEW
            .replace(
                r#""state":"working","age":5}"#,
                r#""state":"working","age":5,"last":"Running the test suite"}"#,
            )
            .replace(
                r#"{"id":"archbtw/%3""#,
                r#"{"id":"archbtw/%4","session":"leader","cmd":"node","kind":"claude","state":"working","age":5,"last":"Handed it to the reviewers"},
        {"id":"archbtw/%3""#,
            );
        let app = fake_daemon(vec![("/api/overview", overview)]).await;
        let ctx = fakes::ctx(cliban, Some(app), "brief me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert_eq!(
            out.lines().next(),
            Some(
                "2 agents waiting for you, 2 busy, 0 done. 1 issue in review. 62 issues finished in the last day. Waiting on you: loom, deadwood."
            ),
            "{out}"
        );
        assert!(out.contains("Busy: claude in busy session is working, just now, last said: Running the test suite"), "{out}");
        assert!(out.contains("Busy: claude in leader session is working, just now, last said: Handed it to the reviewers"), "{out}");
        assert!(out.contains("Finished by project: 50 S, 12 A."), "{out}");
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
    async fn counts_the_full_review_list_before_naming_five() {
        let (cliban, _) = fakes::cliban(
            "needs-review",
            r#"case "$*" in
"issue ls -p * -s in-review --json") echo '{"key":"Q-1","title":"Other"}'; for i in $(seq 1 439); do printf '{"key":"P-%s","title":"Thing"}\n' "$i"; done;;
*--brief) for i in $(seq 1 24); do echo "In review: P-$i Thing"; done;; esac"#,
        );
        let ctx = fakes::ctx(cliban, None, "brief me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert!(
            out.contains("440 issues in review across 2 projects, including 439 in P"),
            "{out}"
        );
        assert_eq!(out.matches("In review:").count(), 5, "{out}");
        assert!(out.ends_with("plus 435 more in review."), "{out}");
    }

    #[tokio::test]
    async fn malformed_review_rows_never_become_a_partial_or_zero_count() {
        for bad in ["{", "{}", r#"{"key":"P-2","title":false}"#] {
            let script = format!(
                r#"{BOARD}
if [ "$1" = issue ]; then echo '{bad}'; fi"#
            );
            let (cliban, _) = fakes::cliban("needs-bad", &script);
            let app = fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
            let ctx = fakes::ctx(cliban, Some(app), "brief me");
            let out = (VERB.run)(&ctx, None).await.unwrap();
            assert!(out.contains("Couldn't read the board."), "{out}");
            assert!(
                !out.contains("in review") && !out.contains("PROJ-4"),
                "{out}"
            );
        }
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
    async fn caps_the_pane_list_without_guessing_relative_ages() {
        let (cliban, _) = fakes::cliban("needs-json", BOARD);
        let cards: Vec<String> = (0..30)
            .map(|i| format!(r#"{{"id":"archbtw/%{i}","session":"s","cmd":"node","kind":"claude","state":"waiting","age":60}}"#))
            .collect();
        let overview = format!(r#"{{"host":"archbtw","panes":[{}]}}"#, cards.join(","));
        let app = fake_daemon(vec![("/api/overview", overview)]).await;
        let ctx = fakes::ctx(cliban, Some(app), "what needs me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert!(out.contains("In review: PROJ-4 Ship the thing"));
        assert_eq!(out.matches("Waiting for you:").count(), 5);
        assert!(out.contains("plus 25 more waiting."));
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
        assert!(
            out.contains("Busy: claude agent planner in probe session is working, just now"),
            "{out}"
        );
        assert_eq!(out.matches("agents started by").count(), 1, "{out}");
    }

    async fn waiting_out(name: &str, ages: &[Option<u64>]) -> String {
        let (cliban, _) = fakes::cliban(name, BOARD);
        let cards: Vec<String> = ages
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let age = a.map(|a| format!(r#","age":{a}"#)).unwrap_or_default();
                format!(r#"{{"id":"archbtw/%{i}","session":"s{i}","cmd":"node","kind":"claude","state":"waiting"{age}}}"#)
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
    async fn pending_agents_with_null_ages_are_named_without_an_invented_time() {
        let out = waiting_out("needs-stale", &[Some(86_400), Some(10), None, Some(90_000)]).await;
        assert_eq!(out.matches("Waiting for you:").count(), 4, "{out}");
        assert!(out.lines().any(|l| l.ends_with("s2 session")), "{out}");
        assert!(!out.contains("older"), "{out}");
    }

    #[tokio::test]
    async fn counts_pending_agents_once_and_separates_done_and_busy() {
        let overview = r#"{"host":"desk","panes":[
            {"id":"desk/1","session":"app","kind":"claude","name":"runner","state":"working","prompt":{"question":"Proceed?"}},
            {"id":"desk/2","session":"app","kind":"codex","name":"reader","state":"done"},
            {"id":"desk/3","session":"app","kind":"codex","name":"builder","state":"waiting","age":null},
            {"id":"desk/4","session":"app","kind":"codex","name":"writer","state":"working","tree":{"task":{"blocked":true}}},
            {"id":"desk/5","session":"app","kind":"codex","name":"tester","state":"working"},
            {"id":"desk/6","session":"ayeaye-butler","kind":"codex","state":"waiting"},
            {"id":"lost/7","session":"app","kind":"codex","name":"offline","state":"waiting"}],
            "hosts":[{"host":"desk"},{"host":"lost","error":"timed out"}]}"#;
        let (cliban, _) = fakes::cliban("needs-mixed", BOARD);
        let app = fake_daemon(vec![("/api/overview", overview.into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "brief me");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        let lead = out.lines().next().unwrap();
        assert!(
            lead.contains("3 agents waiting for you, 1 busy, 1 done"),
            "{out}"
        );
        assert!(lead.contains("runner, writer, builder"), "{out}");
        assert!(
            !out.contains("ayeaye-butler") && !out.contains("offline"),
            "{out}"
        );
        assert!(out.contains("Couldn't read panes on lost."), "{out}");
        assert_eq!(out.matches("Blocked:").count(), 2, "{out}");
        assert_eq!(out.matches("asking:").count(), 1, "{out}");
        assert_eq!(out.matches("Waiting for you:").count(), 1, "{out}");
    }
}
