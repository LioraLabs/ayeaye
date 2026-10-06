//! What changed on the board since a time, from cliban's `activity --json` rows.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use ayeaye_core::route::{MILESTONE, Target, WHAT_CHANGED, normalise};
use serde_json::Value;

use super::{Ctx, Verb};

pub const VERB: Verb = Verb {
    intent: WHAT_CHANGED,
    run,
};

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(changes(ctx, target))
}

/// cliban's `--since` for what the user said; a day when they said nothing.
fn since(text: &str) -> String {
    let toks = normalise(text);
    let said = format!(" {} ", toks.join(" "));
    let has = |p: &str| said.contains(&format!(" {p} "));
    if let Some(i) = toks.iter().position(|t| t == "hour" || t == "hours")
        && i > 0
        && toks[i - 1].chars().all(|c| c.is_ascii_digit())
    {
        return format!("{}h", toks[i - 1]);
    }
    if has("few hours") || has("couple of hours") {
        "4h".into()
    } else if has("this morning") || has("today") {
        "today".into()
    } else if has("yesterday") || has("last night") {
        "yesterday".into()
    } else if has("this week") || has("past week") || has("last week") {
        "7d".into()
    } else {
        "1d".into()
    }
}

/// The window as it is spoken.
fn spoken_since(since: &str) -> String {
    match since {
        "1d" => "the last day".into(),
        "7d" => "the last week".into(),
        "today" | "yesterday" => since.into(),
        h => match h.strip_suffix('h') {
            Some(n) => format!("the last {n} hours"),
            None => h.into(),
        },
    }
}

/// Named lines per list (finished, blocked) and the cut for one spoken note.
pub(super) const NAMED: usize = 8;
const NOTE_CHARS: usize = 160;

/// A log line as it is said aloud: no tag, commit hashes, links, heading marks or backticks.
pub(super) fn spoken_note(text: &str) -> String {
    let text = text.trim();
    let text = match text.strip_prefix('[').and_then(|t| t.split_once("] ")) {
        Some((_, rest)) => rest,
        None => text,
    };
    let flat = text
        .lines()
        .map(|l| l.trim_start().trim_start_matches('#'))
        .collect::<Vec<_>>()
        .join(" ")
        .replace('`', "");
    let mut dropped_sha = false;
    let words: Vec<&str> = flat
        .split_whitespace()
        .filter(|w| {
            let bare = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            let sha = (7..=40).contains(&bare.len())
                && bare.chars().all(|c| c.is_ascii_hexdigit())
                && bare.chars().any(|c| c.is_ascii_digit())
                && bare.chars().any(|c| matches!(c, 'a'..='f' | 'A'..='F'));
            dropped_sha |= sha;
            !sha && !w.contains("://")
        })
        .collect();
    let mut out = words.join(" ");
    if dropped_sha && let Some(head) = out.strip_suffix(" as") {
        out = head.to_string();
    }
    if out.chars().count() <= NOTE_CHARS {
        return out;
    }
    let cut: String = out.chars().take(NOTE_CHARS).collect();
    cut.rsplit_once(' ')
        .map_or(cut.clone(), |(head, _)| head.into())
}

/// "from → to" and the note after it, from a status row's message.
fn moved(message: &str) -> (&str, &str, &str) {
    let (path, note) = message.split_once(": ").unwrap_or((message, ""));
    let (from, to) = path.split_once(" → ").unwrap_or(("", path));
    (from, to, note)
}

/// What happened to tickets, by kind.
#[derive(Default, Clone, Copy)]
pub(super) struct Counts {
    pub finished: usize,
    started: usize,
    review: usize,
    blocked: usize,
    created: usize,
}

impl Counts {
    fn is_empty(&self) -> bool {
        self.spoken().is_empty()
    }

    fn spoken(&self) -> String {
        [
            ("finished", self.finished),
            ("started", self.started),
            ("sent to review", self.review),
            ("blocked", self.blocked),
            ("created", self.created),
        ]
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(w, n)| format!("{n} {w}"))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// `activity --json` read once: counts overall and per project, and the
/// "Finished: KEY title" / "Blocked: KEY title" lines, newest first.
pub(super) struct Activity {
    pub total: Counts,
    pub projects: BTreeMap<String, Counts>,
    pub finished: Vec<String>,
    blocked: Vec<String>,
}

pub(super) fn activity(json: &str) -> Activity {
    let mut a = Activity {
        total: Counts::default(),
        projects: BTreeMap::new(),
        finished: vec![],
        blocked: vec![],
    };
    for r in rows(json) {
        let (from, to, _) = moved(r["message"].as_str().unwrap_or_default());
        let bump: fn(&mut Counts) = match r["kind"].as_str() {
            Some("completed") => |c| c.finished += 1,
            Some("created") => |c| c.created += 1,
            Some("status") if to == "in-progress" && from == "backlog" => |c| c.started += 1,
            Some("status") if to == "in-review" => |c| c.review += 1,
            Some("status") if to == "blocked" => |c| c.blocked += 1,
            _ => continue,
        };
        bump(&mut a.total);
        bump(a.projects.entry(field(&r, "project")).or_default());
        let line = |label| format!("{label}: {} {}", field(&r, "key"), field(&r, "title"));
        match r["kind"].as_str() {
            Some("completed") => a.finished.push(line("Finished")),
            _ if to == "blocked" => a.blocked.push(line("Blocked")),
            _ => {}
        }
    }
    a
}

fn rows(json: &str) -> Vec<Value> {
    json.lines()
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect()
}

fn field(r: &Value, k: &str) -> String {
    r[k].as_str().unwrap_or_default().to_string()
}

/// Counts first, then per project, then the tickets that finished or blocked.
fn board(json: &str, since: &str) -> String {
    let a = activity(json);
    let when = spoken_since(since);
    if a.total.is_empty() {
        return format!(
            "Since {when}: no ticket finished, started, went to review, was blocked or was created."
        );
    }
    let mut out = vec![format!("Since {when}: {}.", a.total.spoken())];
    if a.projects.len() > 1 {
        out.extend(
            a.projects
                .iter()
                .map(|(p, c)| format!("{p}: {}.", c.spoken())),
        );
    }
    out.extend(a.finished.into_iter().take(NAMED));
    out.extend(a.blocked.into_iter().take(NAMED));
    out.join("\n")
}

/// Status moves shown for one ticket.
const MOVES: usize = 5;

/// One ticket: its name, the newest log line as the news, then its latest moves.
fn ticket(json: &str, tail: &str, since: &str) -> String {
    let rows = rows(json);
    let name = rows
        .iter()
        .find(|r| r["key"].is_string())
        .map_or(tail.to_string(), |r| {
            format!("{} {}", field(r, "key"), field(r, "title"))
                .trim()
                .to_string()
        });
    let mut out = vec![];
    if let Some(r) = rows.iter().find(|r| r["kind"] == "log") {
        out.push(format!(
            "Latest note: {}",
            spoken_note(&field(r, "message"))
        ));
    }
    out.extend(
        rows.iter()
            .filter(|r| r["kind"] == "status")
            .take(MOVES)
            .map(|r| {
                let message = field(r, "message");
                let (from, to, note) = moved(&message);
                let (from, to) = (from.replace('-', " "), to.replace('-', " "));
                let route = if from.is_empty() {
                    format!("to {to}")
                } else {
                    format!("from {from} to {to}")
                };
                match spoken_note(note).as_str() {
                    "" => format!("Moved {route}."),
                    n => format!("Moved {route}, {n}."),
                }
            }),
    );
    if out.is_empty() {
        let key = name.split(' ').next().unwrap_or(tail);
        return format!("{key}: nothing changed since {}.", spoken_since(since));
    }
    out.insert(0, format!("{name}."));
    out.join("\n")
}

async fn changes(ctx: &Ctx, target: Option<&Target>) -> Result<String, String> {
    let since = since(&ctx.text);
    let tail = target.map_or("", |t| t.tail());
    let mut args = vec!["activity"];
    match target.map(|t| t.kind.as_str()) {
        Some("project") => args.extend(["-p", tail]),
        Some(MILESTONE) => {
            let (key, name) = tail.split_once('/').unwrap_or(("", tail));
            args.extend(["-p", key, "-m", name]);
        }
        Some("issue") => args.extend(["--issue", tail]),
        _ => args.extend(["-p", "*"]),
    }
    args.extend(["--since", &since, "--limit", "0", "--json"]);
    let json = ctx.cliban.run(&args).await?;
    Ok(if target.is_some_and(|t| t.kind == "issue") {
        ticket(&json, tail, &since)
    } else {
        board(&json, &since)
    })
}

#[cfg(test)]
mod tests {
    use super::super::fakes;
    use super::*;

    async fn argv(text: &str, target: Option<&Target>, name: &str) -> String {
        let (cliban, log) = fakes::cliban(name, "echo changed");
        let ctx = fakes::ctx(cliban, None, text);
        (VERB.run)(&ctx, target).await.unwrap();
        std::fs::read_to_string(log).unwrap().trim().to_string()
    }

    #[tokio::test]
    async fn since_comes_from_the_words() {
        assert_eq!(
            argv("what happened since this morning", None, "c1").await,
            "activity -p * --since today --limit 0 --json"
        );
        assert!(
            argv("anything in the last three hours", None, "c2")
                .await
                .contains("--since 3h ")
        );
        assert!(
            argv("what changed yesterday", None, "c3")
                .await
                .contains("--since yesterday ")
        );
        assert!(argv("this week", None, "c4").await.contains("--since 7d "));
        assert!(
            argv("in the last few hours", None, "c5")
                .await
                .contains("--since 4h ")
        );
        assert!(
            argv("what changed", None, "c6")
                .await
                .contains("--since 1d ")
        );
    }

    #[tokio::test]
    async fn scope_comes_from_the_target() {
        let p = Target::project("SDF", "SDF kit");
        assert!(
            argv("what changed", Some(&p), "s1")
                .await
                .contains("-p SDF --since")
        );
        let m = Target::milestone("SDF", "Beta", "SDF kit");
        assert!(
            argv("what changed", Some(&m), "s2")
                .await
                .contains("-p SDF -m Beta --since")
        );
        let i = Target::issue("SDF-4", "in-progress", "x");
        assert!(
            argv("what changed", Some(&i), "s3")
                .await
                .contains("--issue SDF-4 --since")
        );
    }

    const BOARD: &str = r#"{"ts":"5","key":"A-3","project":"A","kind":"completed","title":"Third","message":"done"}
{"ts":"4","key":"A-2","project":"A","kind":"status","title":"Second","message":"backlog → in-progress"}
{"ts":"4","key":"B-1","project":"B","kind":"completed","title":"First","message":"done"}
{"ts":"3","key":"A-1","project":"A","kind":"completed","title":"Zero","message":"done"}
{"ts":"3","key":"A-4","project":"A","kind":"status","title":"Four","message":"in-progress → in-review"}
{"ts":"3","key":"B-2","project":"B","kind":"status","title":"Stuck","message":"in-progress → blocked: waiting"}
{"ts":"2","key":"A-9","project":"A","kind":"log","title":"Nine","message":"secret chatter"}"#;

    async fn run_with(body: &str, text: &str, target: Option<&Target>, name: &str) -> String {
        let (cliban, _) = fakes::cliban(name, &format!("cat <<'EOF'\n{body}\nEOF"));
        let ctx = fakes::ctx(cliban, None, text);
        (VERB.run)(&ctx, target).await.unwrap()
    }

    #[tokio::test]
    async fn counts_lead_and_logs_stay_out() {
        let log: String = (0..15)
            .map(|i| format!("{{\"kind\":\"log\",\"project\":\"A\",\"key\":\"A-{i}\",\"message\":\"chatter\"}}\n"))
            .collect();
        let out = run_with(&format!("{log}{BOARD}"), "what changed", None, "b1").await;
        let mut lines = out.lines();
        assert_eq!(
            lines.next().unwrap(),
            "Since the last day: 3 finished, 1 started, 1 sent to review, 1 blocked."
        );
        assert_eq!(
            lines.next().unwrap(),
            "A: 2 finished, 1 started, 1 sent to review."
        );
        assert_eq!(lines.next().unwrap(), "B: 1 finished, 1 blocked.");
        assert!(out.contains("Finished: A-3 Third"));
        assert!(out.contains("Blocked: B-2 Stuck"));
        assert!(!out.contains("chatter") && !out.contains("15"));
    }

    #[tokio::test]
    async fn a_quiet_day_says_so() {
        let out = run_with(r#"{"kind":"log","message":"x"}"#, "today", None, "b2").await;
        assert_eq!(
            out,
            "Since today: no ticket finished, started, went to review, was blocked or was created."
        );
    }

    #[tokio::test]
    async fn one_ticket_gets_its_latest_note_spoken() {
        let i = Target::issue("A-1", "done", "x");
        let body = r#"{"kind":"log","key":"A-1","title":"","message":"[cliban-flow] Merged 3904a27 `fix`\n## Files\nhttps://x.dev/y"}
{"kind":"status","message":"in-review → done: squashed as fe9055f"}
{"kind":"log","message":"older"}"#;
        let out = run_with(body, "what changed", Some(&i), "b3").await;
        assert_eq!(
            out,
            "A-1.\nLatest note: Merged fix Files\nMoved from in review to done, squashed."
        );
        assert!(!out.contains('→'));
    }

    #[tokio::test]
    async fn a_ticket_leads_with_its_name_and_the_news_before_moves() {
        let i = Target::issue("PROJ-7", "done", "x");
        let body = r#"{"kind":"status","key":"PROJ-7","title":"Make it","message":"in-progress → done"}
{"kind":"log","key":"PROJ-7","title":"Make it","message":"Merged the thing"}
{"kind":"status","key":"PROJ-7","title":"Make it","message":"backlog → in-progress"}"#;
        let out = run_with(body, "what changed", Some(&i), "b4").await;
        assert_eq!(
            out,
            "PROJ-7 Make it.\nLatest note: Merged the thing\nMoved from in progress to done.\nMoved from backlog to in progress."
        );
    }

    #[tokio::test]
    async fn a_quiet_ticket_says_so() {
        let i = Target::issue("PROJ-7", "done", "x");
        let out = run_with("", "what changed", Some(&i), "b5").await;
        assert_eq!(out, "PROJ-7: nothing changed since the last day.");
    }

    #[test]
    fn notes_are_spoken() {
        assert_eq!(
            spoken_note("[cliban-flow] ## Files `a.rs` at 3904a27… see https://x.dev deadbeef"),
            "Files a.rs at see deadbeef"
        );
        assert_eq!(spoken_note(&"word ".repeat(60)).len(), 159);
        assert_eq!(spoken_note("cost 1500000 units"), "cost 1500000 units");
        assert_eq!(spoken_note("squashed as fe9055f"), "squashed");
    }
}
