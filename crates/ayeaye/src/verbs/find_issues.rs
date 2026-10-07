//! Finding tickets: lists board issues by status, priority, label, due date or
//! words, and lists projects or milestones when those are what was asked for.
//! Every filter comes from the transcript by word scanning, never from a model,
//! and maps onto `cliban issue ls` flags; cliban has no due filter, so due
//! dates are filtered here from its `--json`.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::route::{FIND_ISSUES, MILESTONE, Target, spoken};
use ayeaye_core::session::status::epoch;
use serde_json::Value;

use super::{
    Ctx, Verb, field, has, labels, milestone_rows, priority_said, rows, without_run, words,
};

pub const VERB: Verb = Verb {
    intent: FIND_ISSUES,
    run,
};

/// How many rows a list built here names before saying how many more there are.
const TOP: usize = 8;
/// Words after which the rest of what was said is the search, not a filter.
const ABOUT: [&str; 5] = ["about", "called", "named", "mentioning", "titled"];
/// Statuses as a question names them; unlike a command, "what's left to be
/// done" or "the progress on beta" names none.
const STATUSES: [(&str, &[&str]); 5] = [
    ("in-progress", &["in progress", "being worked on"]),
    (
        "in-review",
        &[
            "in review",
            "needs review",
            "need review",
            "to review",
            "for review",
        ],
    ),
    ("blocked", &["blocked", "stuck"]),
    ("backlog", &["backlog"]),
    (
        "done",
        &[
            "whats done",
            "is done",
            "are done",
            "got done",
            "done tickets",
            "done issues",
            "finished",
            "closed",
            "completed",
        ],
    ),
];
const READY: [&str; 6] = [
    "ready to",
    "pick up",
    "takeable",
    "whats next",
    "ready tickets",
    "ready issues",
];
const BLOCKERS: [&str; 2] = ["blocked by", "blockers"];
const RECENT: [&str; 4] = ["recent", "recently", "latest", "newest"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Due {
    Any,
    Overdue,
    Today,
    Week,
}

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(find(ctx, target))
}

async fn find(ctx: &Ctx, target: Option<&Target>) -> Result<String, String> {
    let said = words(&ctx.text);
    // The filters are read before the search words, so "the ticket about
    // closing the sync" filters on nothing and searches "closing the sync".
    let (filters, search) = match ABOUT
        .iter()
        .filter_map(|w| said.find(&format!(" {w} ")))
        .min()
    {
        Some(at) => {
            let rest = said[at + 1..].split_once(' ').map_or("", |(_, r)| r);
            let rest = rest.trim();
            let rest = rest
                .strip_prefix("the ")
                .or_else(|| rest.strip_prefix("a "))
                .unwrap_or(rest);
            (format!("{} ", &said[..at]), Some(rest.to_string()))
        }
        None => (said.clone(), None),
    };
    let search = search.filter(|s| !s.is_empty());
    let kind = target.map(|t| t.kind.as_str());
    let tail = target.map_or("", |t| t.tail());
    let (key, milestone) = match kind {
        Some("project") => (Some(tail), None),
        Some(MILESTONE) => {
            let (key, name) = tail.split_once('/').unwrap_or(("", tail));
            (Some(key), Some(name))
        }
        _ => (None, None),
    };

    if search.is_none() && has(&filters, &format!("{MILESTONE}s")) {
        return milestones(ctx, key).await;
    }

    // The milestone's own name is not a filter: "low hanging fruit" is not "low".
    // (`without_run` leaves a lone word, so a one-word name loses its last mention.)
    let filters = milestone.map_or(filters.clone(), |name| {
        let name = words(name);
        let kept = without_run(&filters, &name);
        match kept.rfind(&name) {
            Some(at) if name.trim().split(' ').count() == 1 => {
                format!("{} {}", &kept[..at], &kept[at + name.len()..])
            }
            _ => kept,
        }
    });
    let mut args: Vec<String> = ["issue", "ls", "-p", key.unwrap_or("*")]
        .map(String::from)
        .into();
    // What was asked for, said ahead of the list so an empty one is heard as
    // an answer to the question rather than as nothing at all.
    let mut asked: Vec<String> = Vec::new();
    if let Some(name) = milestone {
        args.extend(["-m".into(), name.into()]);
    }
    if BLOCKERS.iter().any(|w| has(&filters, w)) {
        args.push("--blocked".into());
        asked.push("with an open blocker".into());
    } else if let Some(status) = status_said(&filters) {
        args.extend(["-s".into(), status.into()]);
        asked.push(status.into());
    }
    if READY.iter().any(|w| has(&filters, w)) {
        args.push("--ready".into());
        asked.push("ready to pick up".into());
    }
    if let Some(priority) = priority_said(&filters) {
        args.extend(["--priority".into(), priority.to_string()]);
        asked.push(match priority {
            "none" => "no priority".into(),
            _ => format!("{priority} priority"),
        });
    }
    for label in labels(ctx, key).await {
        let named = ayeaye_core::confirm::words(&label);
        if !named.is_empty() && (has(&filters, &named) || has(&filters, &format!("{named}s"))) {
            asked.push(format!("labelled {label}"));
            args.extend(["--label".into(), label]);
        }
    }
    // Only a bare "what projects" lists projects, not "blocked across my projects".
    let due = due(&filters);
    if search.is_none()
        && key.is_none()
        && due.is_none()
        && asked.is_empty()
        && has(&filters, "projects")
    {
        return projects(ctx).await;
    }
    // A search keeps cliban's own best-match order.
    if RECENT.iter().any(|w| has(&filters, w)) {
        args.extend(["--sort".into(), "updated".into()]);
    } else if search.is_none() {
        args.extend(["--sort".into(), "priority".into()]);
    }
    if let Some(search) = &search {
        // cliban caps a search at 10 rows unless told otherwise.
        args.extend([
            "--search".into(),
            search.clone(),
            "--limit".into(),
            "0".into(),
        ]);
        asked.push(format!("matching \"{search}\""));
    }
    asked.push(match target {
        Some(t) if key.is_some() => format!("in {}", spoken(t)),
        _ => "in every project".into(),
    });
    // The rows, not cliban's brief: its brief names no backlog or done
    // issue, and it refuses a search. Only the full rows carry a due date.
    if due.is_some() {
        args.push("--full".into());
    }
    args.push("--json".into());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let json = ctx.cliban.run(&args).await?;
    let brief = match due {
        Some(due) => dated(&json, due, today()),
        None => listed(&json),
    };
    Ok(spoken_keys(
        &format!("Asked for issues {}.\n{brief}", asked.join(", ")),
        key,
    ))
}

/// The status named last in the transcript, if any is named at all.
fn status_said(words: &str) -> Option<&'static str> {
    STATUSES
        .iter()
        .flat_map(|(status, phrases)| phrases.iter().map(move |p| (*status, *p)))
        .filter_map(|(status, p)| words.rfind(&format!(" {p} ")).map(|at| (at, status)))
        .max()
        .map(|(_, status)| status)
}

/// The due filter said, if any.
fn due(words: &str) -> Option<Due> {
    if has(words, "overdue") || has(words, "past due") {
        Some(Due::Overdue)
    } else if has(words, "due today") {
        Some(Due::Today)
    } else if has(words, "due this week") || has(words, "due soon") {
        Some(Due::Week)
    } else if has(words, "due") {
        Some(Due::Any)
    } else {
        None
    }
}

/// Days since 1970-01-01 on the local calendar: due dates are the user's dates.
fn today() -> i64 {
    let now = crate::calendar::now();
    now.map_or(0, |n| local_day(n.epoch, n.gmtoff))
}

/// The calendar day of a UTC moment at `gmtoff` seconds east.
fn local_day(secs: i64, gmtoff: i64) -> i64 {
    (secs + gmtoff).div_euclid(86_400)
}

/// The issues of a `--json` list that match `due`, as count then top rows.
fn dated(json: &str, due: Due, today: i64) -> String {
    let all = rows(json).unwrap_or_default();
    let day = |row: &Value| {
        let date = row["due_date"].as_str()?;
        Some(epoch(&format!("{}T00:00:00Z", date.get(..10)?))? as i64 / 86_400)
    };
    let mut hit: Vec<(i64, &Value)> = all
        .iter()
        .filter_map(|row| Some((day(row)?, row)))
        .filter(|(d, _)| match due {
            Due::Any => true,
            Due::Overdue => *d < today,
            Due::Today => *d == today,
            Due::Week => (today..today + 7).contains(d),
        })
        .collect();
    hit.sort_by_key(|(d, _)| *d);
    let when = match due {
        Due::Any => "with a due date",
        Due::Overdue => "overdue",
        Due::Today => "due today",
        Due::Week => "due this week",
    };
    let lines = hit.iter().map(|(_, row)| {
        format!(
            "{} {}, {}, due {}.",
            field(row, "key"),
            field(row, "title"),
            field(row, "status"),
            field(row, "due_date")
        )
    });
    counted(hit.len(), when, lines)
}

/// `N issues <what>.` then the first [`TOP`] lines and how many more.
fn counted(n: usize, what: &str, lines: impl Iterator<Item = String>) -> String {
    let noun = if n == 1 { "issue" } else { "issues" };
    let mut out = vec![format!("{n} {noun} {what}.")];
    out.extend(lines.take(TOP));
    if n > TOP {
        out.push(format!("And {} more.", n - TOP));
    }
    out.join("\n")
}

/// A `--json` list as count, then key, title and status of the first few.
fn listed(json: &str) -> String {
    let all = rows(json).unwrap_or_default();
    let lines = all.iter().map(|row| {
        format!(
            "{} {}, {}.",
            field(row, "key"),
            field(row, "title"),
            field(row, "status")
        )
    });
    counted(all.len(), "found", lines)
}

/// Every project on the board, by name and key.
async fn projects(ctx: &Ctx) -> Result<String, String> {
    let listed = rows(&ctx.cliban.run(&["project", "ls", "--json"]).await?)
        .ok_or("the board's project list could not be read")?;
    let named: Vec<String> = listed
        .iter()
        .map(|r| format!("{} ({})", field(r, "name"), field(r, "key")))
        .collect();
    Ok(format!("{} projects: {}.", named.len(), named.join(", ")))
}

/// The open milestones of one project, or of every project, with progress.
async fn milestones(ctx: &Ctx, key: Option<&str>) -> Result<String, String> {
    let keys: Vec<String> = match key {
        Some(key) => vec![key.to_string()],
        None => rows(&ctx.cliban.run(&["project", "ls", "--json"]).await?)
            .ok_or("the board's project list could not be read")?
            .iter()
            .map(|r| field(r, "key"))
            .filter(|k| !k.is_empty())
            .collect(),
    };
    let mut lines = Vec::new();
    let mut unread = Vec::new();
    for key in &keys {
        let Some(found) = milestone_rows(ctx, key, true).await else {
            unread.push(format!("Could not read the milestones of {key}."));
            continue;
        };
        for row in found {
            lines.push(format!(
                "{} ({}): {} of {} done, last worked on {}.",
                field(&row, "name"),
                field(&row, "project"),
                row["done_count"].as_u64().unwrap_or(0),
                row["issue_count"].as_u64().unwrap_or(0),
                field(&row, "last_activity_human"),
            ));
        }
    }
    let n = lines.len();
    let plural = if n == 1 { "" } else { "s" };
    Ok(std::iter::once(format!("{n} open {MILESTONE}{plural}."))
        .chain(lines)
        .chain(unread)
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Issue keys as they are spoken: the number alone within the scoped project
/// ("153"), the project and number elsewhere ("PPU 205").
fn spoken_keys(brief: &str, scope: Option<&str>) -> String {
    let b = brief.as_bytes();
    let mut out = String::with_capacity(brief.len());
    let mut i = 0;
    while i < b.len() {
        let starts = b[i].is_ascii_uppercase() && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
        if starts {
            let end = i + b[i..]
                .iter()
                .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                .count();
            if (2..=10).contains(&(end - i))
                && b.get(end) == Some(&b'-')
                && b.get(end + 1).is_some_and(u8::is_ascii_digit)
            {
                let project = &brief[i..end];
                if scope != Some(project) {
                    out.push_str(project);
                    out.push(' ');
                }
                i = end + 1;
                continue;
            }
        }
        let c = brief[i..].chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::fakes;
    use super::*;

    /// A fake board with labels bug and feature, two projects and one open
    /// milestone each; issue lists print `list`.
    fn board(list: &str) -> String {
        format!(
            r#"case "$*" in
"label ls"*) printf '{{"name":"bug"}}\n{{"name":"Feature"}}\n';;
"project ls"*) printf '{{"key":"PROJ","name":"Proj"}}\n{{"key":"OTHER","name":"Other"}}\n';;
"milestone ls -p PROJ"*) echo '{{"name":"Beta","project":"PROJ","done_count":2,"issue_count":5,"last_activity_human":"3h ago"}}';;
"milestone ls -p OTHER"*) exit 1;;
"milestone ls"*) ;;
"issue ls"*) {list};;
*) exit 9;;
esac"#
        )
    }

    async fn ask(text: &str, target: Option<&Target>, list: &str) -> (String, String) {
        let (cliban, log) = fakes::cliban("find", &board(list));
        let mut ctx = fakes::ctx(cliban, None, text);
        ctx.targets = vec![Target::project("PROJ", "Proj")];
        let brief = (VERB.run)(&ctx, target).await.unwrap();
        let argv = std::fs::read_to_string(log).unwrap();
        let ls = argv
            .lines()
            .rev()
            .find(|l| l.starts_with("issue ls"))
            .unwrap_or_default()
            .to_string();
        (ls, brief)
    }

    async fn argv(text: &str, target: Option<&Target>) -> String {
        ask(text, target, "echo listed").await.0
    }

    #[tokio::test]
    async fn filters_come_from_the_words() {
        let p = Target::project("PROJ", "Proj");
        let m = Target::milestone("PROJ", "Beta", "Proj");
        let cases = [
            (
                "what's blocked right now",
                None,
                "issue ls -p * -s blocked --sort priority --json",
            ),
            (
                "what's in progress on proj",
                Some(&p),
                "issue ls -p PROJ -s in-progress --sort priority --json",
            ),
            (
                "what bugs are open",
                Some(&p),
                "issue ls -p PROJ --label bug --sort priority --json",
            ),
            (
                "any urgent features",
                None,
                "issue ls -p * --priority urgent --label Feature --sort priority --json",
            ),
            (
                "high priority tickets in beta",
                Some(&m),
                "issue ls -p PROJ -m Beta --priority high --sort priority --json",
            ),
            (
                "what can I pick up",
                None,
                "issue ls -p * --ready --sort priority --json",
            ),
            (
                "what's blocked by something",
                None,
                "issue ls -p * --blocked --sort priority --json",
            ),
            (
                "latest done tickets",
                None,
                "issue ls -p * -s done --sort updated --json",
            ),
            (
                "find the ticket about closing the sync button",
                None,
                "issue ls -p * --search closing the sync button --limit 0 --json",
            ),
        ];
        for (said, target, want) in cases {
            assert_eq!(argv(said, target).await.trim(), want, "{said}");
        }
    }

    #[tokio::test]
    async fn a_bare_priority_word_filters_as_it_does_for_an_edit() {
        let m = Target::milestone("PROJ", "Beta", "Proj");
        assert_eq!(
            argv("high tickets in beta", Some(&m)).await.trim(),
            "issue ls -p PROJ -m Beta --priority high --sort priority --json"
        );
    }

    #[tokio::test]
    async fn a_milestone_named_with_a_priority_word_is_not_a_priority_filter() {
        let m = Target::milestone("PROJ", "Low hanging fruit", "Proj");
        assert_eq!(
            argv("what's left in low hanging fruit", Some(&m))
                .await
                .trim(),
            "issue ls -p PROJ -m Low hanging fruit --sort priority --json"
        );
    }

    #[tokio::test]
    async fn a_one_word_milestone_named_with_a_priority_word_is_not_a_priority_filter() {
        let m = Target::milestone("PROJ", "Urgent", "Proj");
        assert_eq!(
            argv("what's left in urgent", Some(&m)).await.trim(),
            "issue ls -p PROJ -m Urgent --sort priority --json"
        );
        // Said again as a filter, the other occurrence still counts.
        assert_eq!(
            argv("urgent tickets in urgent", Some(&m)).await.trim(),
            "issue ls -p PROJ -m Urgent --priority urgent --sort priority --json"
        );
    }

    #[tokio::test]
    async fn the_brief_says_what_was_asked_then_count_then_rows() {
        let list = r#"echo '{"key":"PROJ-9","title":"Sync button","status":"backlog"}'"#;
        let p = Target::project("PROJ", "Proj");
        let (_, brief) = ask("find the ticket called sync button", Some(&p), list).await;
        assert_eq!(
            brief,
            "Asked for issues matching \"sync button\", in Proj.\n1 issue found.\n9 Sync button, backlog."
        );
    }

    #[test]
    fn keys_are_spoken_as_numbers() {
        let brief = "In progress: PROJ-153 Fix it, OTHER-2 and PROJ-7. X-1 NOT-A-KEY";
        assert_eq!(
            spoken_keys(brief, Some("PROJ")),
            "In progress: 153 Fix it, OTHER 2 and 7. X-1 NOT-A-KEY"
        );
        assert_eq!(spoken_keys("PPU-205 é", None), "PPU 205 é");
    }

    #[test]
    fn the_day_is_the_local_one() {
        let at = epoch("2026-10-07T02:00:00Z").unwrap() as i64;
        let day = epoch("2026-10-06T00:00:00Z").unwrap() as i64 / 86_400;
        assert_eq!(local_day(at, -18_000), day);
        assert_eq!(local_day(at, 0), day + 1);
    }

    #[test]
    fn due_dates_are_filtered_from_the_rows() {
        let day = |d: &str| epoch(&format!("{d}T00:00:00Z")).unwrap() as i64 / 86_400;
        let today = day("2026-10-06");
        let json = [
            r#"{"key":"P-1","title":"Late","status":"backlog","due_date":"2026-10-01"}"#,
            r#"{"key":"P-2","title":"Now","status":"in-progress","due_date":"2026-10-06"}"#,
            r#"{"key":"P-3","title":"Soon","status":"backlog","due_date":"2026-10-12"}"#,
            r#"{"key":"P-4","title":"Later","status":"backlog","due_date":"2026-10-13"}"#,
            r#"{"key":"P-5","title":"Never","status":"backlog"}"#,
        ]
        .join("\n");
        assert_eq!(
            dated(&json, Due::Overdue, today),
            "1 issue overdue.\nP-1 Late, backlog, due 2026-10-01."
        );
        assert_eq!(
            dated(&json, Due::Today, today),
            "1 issue due today.\nP-2 Now, in-progress, due 2026-10-06."
        );
        assert_eq!(
            dated(&json, Due::Week, today),
            "2 issues due this week.\nP-2 Now, in-progress, due 2026-10-06.\nP-3 Soon, backlog, due 2026-10-12."
        );
        assert!(dated(&json, Due::Any, today).starts_with("4 issues with a due date."));
        assert_eq!(due(&words("what's overdue")), Some(Due::Overdue));
        assert_eq!(due(&words("anything due this week")), Some(Due::Week));
        assert_eq!(due(&words("what's due today on proj")), Some(Due::Today));
        assert_eq!(due(&words("what's blocked")), None);
    }

    #[tokio::test]
    async fn a_due_question_reads_json_and_never_the_brief() {
        let (ls, brief) = ask("what's due today", None, "echo").await;
        assert_eq!(ls.trim(), "issue ls -p * --sort priority --full --json");
        assert_eq!(
            brief,
            "Asked for issues in every project.\n0 issues due today."
        );
    }

    #[tokio::test]
    async fn projects_and_milestones_are_listed() {
        let (_, brief) = ask("what projects do I have", None, "exit 9").await;
        assert_eq!(brief, "2 projects: Proj (PROJ), Other (OTHER).");
        let (_, brief) = ask("which milestones are open", None, "exit 9").await;
        assert_eq!(
            brief,
            "1 open milestone.\nBeta (PROJ): 2 of 5 done, last worked on 3h ago.\nCould not read the milestones of OTHER."
        );
    }

    #[tokio::test]
    async fn questions_are_not_commands() {
        for said in [
            "what's left to be done",
            "what do I need to finish",
            "anything close to complete",
            "what's the progress on beta",
        ] {
            assert!(!argv(said, None).await.contains(" -s "), "{said}");
        }
        for (said, want) in [
            ("what's in review", "in-review"),
            ("what's done", "done"),
            ("what got finished this week", "done"),
        ] {
            let ls = argv(said, None).await;
            assert!(ls.contains(&format!("-s {want} ")), "{said}: {ls}");
        }
    }

    #[tokio::test]
    async fn ready_for_review_is_a_status_not_the_ready_flag() {
        let ls = argv("what's ready for review", None).await;
        assert!(
            ls.contains("-s in-review ") && !ls.contains("--ready"),
            "{ls}"
        );
    }

    #[tokio::test]
    async fn waiting_on_review_is_not_blocked() {
        let ls = argv("what's waiting on review", None).await;
        assert!(!ls.contains("--blocked"), "{ls}");
    }

    #[tokio::test]
    async fn other_filters_beat_the_project_list() {
        let ls = argv("what's blocked across my projects", None).await;
        assert!(ls.contains("-s blocked"), "{ls}");
        let ls = argv("urgent bugs in all projects", None).await;
        assert!(ls.contains("--priority urgent --label bug"), "{ls}");
    }

    #[tokio::test]
    async fn an_issue_target_does_not_scope_the_header() {
        let issue = Target::issue("PROJ-9", "backlog", "Sync button");
        let (_, brief) = ask("what's blocked", Some(&issue), "echo").await;
        assert!(
            brief.starts_with("Asked for issues blocked, in every project."),
            "{brief}"
        );
    }
}
