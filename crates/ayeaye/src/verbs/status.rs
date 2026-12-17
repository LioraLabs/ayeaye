//! Status of a project, milestone, issue or checkout: the board, the agents
//! working there, what waits on the user, and what changed in the last day.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::chat::neutralise;
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::route::{CHECKOUT, MILESTONE, Target, shortlist, spoken, unread};
use ayeaye_core::session::status::State;
use serde_json::Value;

use super::agents::{lineage, reported_agents};
use super::changes::spoken_note;
use super::needs_me::{attention, in_review_lines};
use super::recap::known_ticket;
use super::{Ctx, Verb, ago, unread_hosts};
use crate::cliban::Cliban;

pub const VERB: Verb = Verb {
    intent: "status",
    run,
};

/// How well a checkout's name must match a project's to stand for it.
const MATCH: f64 = 0.8;

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(status(ctx, target))
}

/// Agents named; the rest are counted.
const NAMED: usize = 8;
/// What each agent said last, cut to this.
const LAST: usize = 120;
/// Issues in review, agents waiting, and changes in the last day, named.
const LISTED: usize = 5;
/// Board detail lines (in progress, blocked) kept, so what changed survives
/// the cap on a busy project.
const DETAIL: usize = 6;

async fn status(ctx: &Ctx, target: Option<&Target>) -> Result<String, String> {
    let target = target.ok_or("no project, milestone, issue or checkout was named")?;
    let tail = target.tail();
    match target.kind.as_str() {
        "project" => project(ctx, target).await,
        MILESTONE => milestone(ctx, tail).await,
        "issue" => issue(ctx, tail).await,
        CHECKOUT => {
            let best = shortlist(tail, &[], &ctx.targets, Some(&["project"]), 1);
            match best.first() {
                Some((id, score)) if *score >= MATCH => {
                    let found = ctx.targets.iter().find(|t| &t.id == id);
                    project(ctx, found.ok_or("the project vanished")?).await
                }
                _ => {
                    let overview = overview(ctx).await;
                    if let Err(why) = &overview {
                        return Err(format!("couldn't read the {tail} checkout's panes: {why}"));
                    }
                    let scope = Scope {
                        target,
                        key: None,
                        narrow: None,
                        label: tail,
                    };
                    let found = agent_lines(ctx, &overview, &scope);
                    if found.count == 0 {
                        return Err(format!("no board project matches the {tail} checkout"));
                    }
                    Ok(neutralise(
                        &[found.lines, found.notes, found.waiting]
                            .concat()
                            .join("\n"),
                    ))
                }
            }
        }
        other => Err(format!("no status for a {other}")),
    }
}

/// The routed project `key`: the one the router knows, else a bare one.
fn project_target(ctx: &Ctx, key: &str) -> Target {
    let id = Target::project(key, key).id;
    ctx.targets
        .iter()
        .find(|t| t.id == id)
        .cloned()
        .unwrap_or_else(|| Target::project(key, key))
}

/// Where an agent works, and what to call it aloud.
struct Scope<'a> {
    /// The project or checkout whose agents these are.
    target: &'a Target,
    /// The project key an agent's ticket must carry; a checkout has none.
    key: Option<&'a str>,
    /// A milestone's ticket keys and slug: an agent must name one.
    narrow: Option<(Vec<String>, String)>,
    label: &'a str,
}

/// Lowercase, every run of non-alphanumerics a single `-`. Unlike the agents
/// verb's matcher, which strips them to compare a session's first word, this
/// keeps the dashes so a milestone's slug can be found inside a session name.
fn norm(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// `KEY-N` tokens in some text.
fn tickets(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|t| {
            t.split_once('-').is_some_and(|(k, n)| {
                k.starts_with(|c: char| c.is_ascii_uppercase())
                    && k.chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                    && !n.is_empty()
                    && n.chars().all(|c| c.is_ascii_digit())
            })
        })
}

async fn overview(ctx: &Ctx) -> Result<Value, String> {
    ctx.app
        .as_ref()
        .ok_or("no ayeaye to read panes from")?
        .get(OVERVIEW_PATH)
        .await
}

/// What the panes in a scope say.
struct Agents {
    /// How many agents matched.
    count: usize,
    /// The count by kind, then one line each.
    lines: Vec<String>,
    /// Blocked, then waiting most recent first.
    waiting: Vec<String>,
    /// What could not be read.
    notes: Vec<String>,
}

fn agent_lines(ctx: &Ctx, overview: &Result<Value, String>, scope: &Scope) -> Agents {
    let Ok(overview) = overview else {
        return Agents {
            count: 0,
            lines: vec![],
            waiting: vec![],
            notes: vec!["Couldn't read the agent panes.".into()],
        };
    };
    let mut kinds: Vec<(String, usize)> = vec![];
    let mut lines = vec![];
    let mut waiting: Vec<(bool, u64, String)> = vec![];
    for agent in reported_agents(overview, Some(scope.target)) {
        let card = agent.card;
        let Some(kind) = card["kind"].as_str() else {
            continue;
        };
        let session = norm(card["session"].as_str().unwrap_or_default());
        let last = card["last"].as_str().unwrap_or_default().trim();
        let named = scope.narrow.as_ref().is_none_or(|(keys, slug)| {
            tickets(last).any(|t| keys.iter().any(|k| k == t)) || session.contains(slug.as_str())
        });
        if !named {
            continue;
        }
        let ticket = known_ticket(ctx, last)
            .and_then(|t| t.id.strip_prefix("issue:"))
            .filter(|t| {
                scope
                    .key
                    .and_then(|k| t.strip_prefix(k))
                    .is_some_and(|r| r.starts_with('-'))
            });
        match kinds.iter_mut().find(|k| k.0 == kind) {
            Some(k) => k.1 += 1,
            None => kinds.push((kind.to_string(), 1)),
        }
        let state = agent.state.map_or("unknown", State::as_str);
        let label = agent.label.clone() + &lineage(overview, card);
        let mut line = label.clone() + ", " + state;
        if let Some(when) = agent.age.map(ago) {
            line += &format!(", {when}");
        }
        if let Some(t) = ticket {
            line += &format!(", on {t}");
        }
        if !last.is_empty() {
            line += &format!(
                ", last said: {}",
                last.chars().take(LAST).collect::<String>()
            );
        }
        lines.push(line);
        if let Some(said) = attention(&label, &agent) {
            let blocked = agent.state == Some(State::Blocked);
            waiting.push((!blocked, agent.age.unwrap_or(u64::MAX), said));
        }
    }
    waiting.sort_by_key(|w| (w.0, w.1));
    let mut waiting: Vec<String> = waiting.into_iter().map(|w| w.2).collect();
    if waiting.len() > LISTED {
        let more = waiting.len() - LISTED;
        waiting.truncate(LISTED);
        waiting.push(format!("plus {more} more waiting."));
    }
    let notes = unread_hosts(overview).iter().map(|h| unread(h)).collect();
    let count = lines.len();
    if count == 0 {
        let lines = vec![format!("No agents working in {}.", scope.label)];
        return Agents {
            count,
            lines,
            waiting,
            notes,
        };
    }
    let by_kind: Vec<String> = kinds.iter().map(|(k, n)| format!("{n} {k}")).collect();
    let plural = if count == 1 { "" } else { "s" };
    let mut out = vec![format!("{count} agent{plural}: {}.", by_kind.join(", "))];
    out.extend(lines.into_iter().take(NAMED));
    if count > NAMED {
        out.push(format!("plus {} more.", count - NAMED));
    }
    Agents {
        count,
        lines: out,
        waiting,
        notes,
    }
}

/// The most recently updated open milestone's counts, as one line.
async fn current_milestone(ctx: &Ctx, key: &str) -> Option<String> {
    let rows = ctx
        .cliban
        .run(&[MILESTONE, "ls", "-p", key, "--json"])
        .await
        .ok()?;
    let rows: Vec<Value> = rows
        .lines()
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect();
    let row = rows
        .iter()
        .filter(|r| r["status"] == "open" && r["issue_count"].as_u64() > Some(0))
        .max_by_key(|r| r["updated_at"].as_str().unwrap_or_default())?;
    let name = row["name"].as_str()?;
    let brief = show(&ctx.cliban, &[MILESTONE, "show", name, "-p", key])
        .await
        .ok()?;
    let counts = brief.lines().nth(1)?;
    Some(format!("Current milestone {name}: {counts}"))
}

/// What changed in the last day in a project (or one of its milestones):
/// moves and completions, newest first.
async fn recent(ctx: &Ctx, key: &str, milestone: Option<&str>) -> Vec<String> {
    let mut args = vec!["activity", "-p", key];
    args.extend(milestone.into_iter().flat_map(|m| ["-m", m]));
    args.extend(["--since", "1d", "--limit", "0", "--brief"]);
    match ctx.cliban.run(&args).await {
        Ok(text) => text
            .lines()
            .filter(|l| l.contains(" → ") || l.contains(" was completed: "))
            .take(LISTED)
            .map(|l| l.trim().to_string())
            .collect(),
        Err(_) => vec!["Couldn't read what changed.".into()],
    }
}

/// A milestone's full ticket keys, read from `issue ls --json`; the keys named
/// in its `brief` when that cannot be read.
async fn milestone_keys(ctx: &Ctx, key: &str, name: &str, brief: &str) -> Vec<String> {
    let rows = ctx
        .cliban
        .run(&["issue", "ls", "-p", key, "-m", name, "--json"])
        .await;
    match rows {
        Ok(rows) => rows
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
            .filter_map(|r| r["key"].as_str().map(String::from))
            .collect(),
        Err(_) => tickets(brief).map(String::from).collect(),
    }
}

/// The board's lines, then what could not be read, in the order they are
/// spoken: headline, agents, what waits on the user, board detail (capped, so
/// what changed survives), the newest change, what changed in the day.
struct Board<'a> {
    brief: &'a str,
    /// Lines to speak straight after the headline, e.g. the current milestone.
    lead: Option<String>,
    agents: Agents,
    /// Issues in review, listed apart from the board detail.
    review: Option<Vec<String>>,
    recent: Vec<String>,
}

impl Board<'_> {
    fn said(self) -> String {
        let (newest, rest): (Vec<&str>, Vec<&str>) = self
            .brief
            .lines()
            .skip(2)
            .partition(|l| l.starts_with("Newest change"));
        // Listed once: in the waiting block when there is one.
        let rest: Vec<&str> = rest
            .into_iter()
            .filter(|l| self.review.is_none() || !l.starts_with("In review:"))
            .collect();
        let mut out: Vec<String> = self.brief.lines().take(2).map(String::from).collect();
        out.extend(self.lead);
        out.extend(self.agents.lines);
        out.extend(self.agents.notes);
        out.extend(self.review.into_iter().flatten());
        out.extend(self.agents.waiting);
        out.extend(rest.iter().take(DETAIL).map(|l| l.to_string()));
        if rest.len() > DETAIL {
            out.push(format!("plus {} more on the board.", rest.len() - DETAIL));
        }
        out.extend(newest.into_iter().map(String::from));
        out.extend(self.recent);
        neutralise(&out.join("\n"))
    }
}

/// A project's status, with the agents working in its sessions.
async fn project(ctx: &Ctx, target: &Target) -> Result<String, String> {
    let (key, label) = (target.tail(), spoken(target));
    let args = ["project", "show", key];
    let (board, lead, recent, review, overview) = tokio::join!(
        show(&ctx.cliban, &args),
        current_milestone(ctx, key),
        recent(ctx, key, None),
        in_review_lines(&ctx.cliban, key),
        overview(ctx),
    );
    let board = board?;
    let scope = Scope {
        target,
        key: Some(key),
        narrow: None,
        label: &label,
    };
    Ok(Board {
        brief: &board,
        lead,
        agents: agent_lines(ctx, &overview, &scope),
        review: Some(review.unwrap_or_else(|_| vec!["Couldn't read what is in review.".into()])),
        recent,
    }
    .said())
}

/// One ticket's brief with its agents named and its notes said aloud, then
/// the agents working on it.
async fn issue(ctx: &Ctx, key: &str) -> Result<String, String> {
    let project_key = key.rsplit_once('-').map_or(key, |(p, _)| p);
    let args = ["issue", "show", key];
    let (brief, overview) = tokio::join!(show(&ctx.cliban, &args), overview(ctx));
    let target = project_target(ctx, project_key);
    let scope = Scope {
        target: &target,
        key: Some(project_key),
        narrow: Some((vec![key.to_string()], norm(key))),
        label: key,
    };
    let agents = agent_lines(ctx, &overview, &scope);
    let mut out: Vec<String> = brief?
        .lines()
        .map(|l| match l.strip_prefix("Claimed by ") {
            Some(who) if who.starts_with("session:") || who.starts_with("agent:") => {
                "Claimed by an agent.".to_string()
            }
            _ => match l
                .strip_prefix("Latest log ")
                .and_then(|r| r.split_once(": "))
            {
                Some((when, msg)) => format!("Latest note {when}: {}", spoken_note(msg)),
                None => l.to_string(),
            },
        })
        .collect();
    out.extend(agents.lines);
    out.extend(agents.notes);
    out.extend(agents.waiting);
    Ok(neutralise(&out.join("\n")))
}

/// A milestone's brief, then the agents on its tickets and what waits on you.
async fn milestone(ctx: &Ctx, tail: &str) -> Result<String, String> {
    let (key, name) = tail.split_once('/').unwrap_or(("", tail));
    let args = [MILESTONE, "show", name, "-p", key];
    let (brief, overview, recent) = tokio::join!(
        show(&ctx.cliban, &args),
        overview(ctx),
        recent(ctx, key, Some(name)),
    );
    let brief = brief?;
    let keys = milestone_keys(ctx, key, name, &brief).await;
    let owner = project_target(ctx, key);
    let scope = Scope {
        target: &owner,
        key: Some(key).filter(|k| !k.is_empty()),
        narrow: Some((keys, norm(name))),
        label: name,
    };
    Ok(Board {
        brief: &brief,
        lead: None,
        agents: agent_lines(ctx, &overview, &scope),
        review: None,
        recent,
    }
    .said())
}

/// `cliban <args> --brief`, falling back to `--json` for a cliban too old to
/// know the flag.
pub(super) async fn show(cliban: &Cliban, args: &[&str]) -> Result<String, String> {
    show_with(cliban, args, flatten).await
}

/// [`show`], with `flat` turning the `--json` fallback into lines.
pub(super) async fn show_with(
    cliban: &Cliban,
    args: &[&str],
    flat: fn(&str) -> String,
) -> Result<String, String> {
    let mut brief: Vec<&str> = args.to_vec();
    brief.push("--brief");
    match cliban.run(&brief).await {
        Err(why) if why.contains("--brief") => {
            let mut json: Vec<&str> = args.to_vec();
            json.push("--json");
            Ok(flat(&cliban.run(&json).await?))
        }
        other => other,
    }
}

/// `key: value` lines of the top-level scalar fields, description left out.
fn flatten(json: &str) -> String {
    let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(json.trim()) else {
        return json.to_string();
    };
    fields
        .iter()
        .filter(|(k, _)| *k != ayeaye_core::board::DESCRIPTION)
        .filter_map(|(k, v)| match v {
            Value::String(s) => Some(format!("{k}: {s}")),
            Value::Number(_) | Value::Bool(_) => Some(format!("{k}: {v}")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::super::{App, fake_daemon, fakes};
    use super::*;

    const BOARD: &str = r#"case "$*" in
"project show KITE --brief") printf '%s\n' 'Project KITE, kite.' '94 issues: 1 in progress.' \
 'In progress: KITE-82 Docs, updated 2m ago.' 'Newest change 2m ago: KITE-82 Docs, now in-progress.';;
"project show TOY --brief") printf '%s\n' 'Project TOY, toy.box.' '3 issues: 3 done.';;
"milestone ls -p KITE --json") echo '{"issue_count":8,"name":"Old","status":"open","updated_at":"2026-01-01"}'
 echo '{"issue_count":8,"name":"Public","status":"open","updated_at":"2026-10-05"}'
 echo '{"issue_count":9,"name":"Shipped","status":"completed","updated_at":"2026-10-06"}';;
"milestone ls -p TOY --json") ;;
"milestone show Public -p KITE --brief") printf '%s\n' 'Milestone Public in KITE, status open.' '8 issues: 1 in progress, 7 backlog.' 'In progress: KITE-82 Docs, updated 2m ago.' 'In review: KITE-5 Write the guide';;
"issue ls -p KITE -s in-review --json") echo '{"key":"KITE-5","title":"Write the guide"}';;
"issue ls -p KITE -m Public --json") echo '{"key":"KITE-82","title":"Docs"}'; echo '{"key":"KITE-90","title":"Not in the brief"}';;
"activity -p KITE -m Public --since 1d --limit 0 --brief") printf '%s\n' '1 change since 1d.' '9m ago, KITE-82 was completed: Docs only';;
"activity -p KITE --since 1d --limit 0 --brief") printf '%s\n' '3 changes since 1d.' '6m ago, KITE-86: in-review → done: squashed.' '## Plan written.' '6m ago, KITE-86 was completed: Core depth';;
"issue show KITE-82 --brief") printf '%s\n' 'KITE-82 Docs, in progress.' 'Latest log just now: [cliban-flow] integrated as 3d3210a3b2947318f0cdd9981ce8e5d9a487aab8 on main.' 'Claimed by session:6dbab6eb.';;
"issue show KITE-83 --brief") printf '%s\n' 'KITE-83 Docs two, in progress.' 'Claimed by alex.';;
*) exit 0;; esac"#;

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%1","session":"kite","cmd":"node","kind":"claude","state":"working","age":30,"last":"Editing KITE-82 and OTHER-3 docs"},
        {"id":"archbtw/%2","session":"kite-extras","cmd":"node","kind":"claude","state":"waiting","age":120},
        {"id":"archbtw/%3","session":"KITE","cmd":"node","kind":"codex","state":"blocked","age":60,"prompt":{"question":"Run it?"}},
        {"id":"archbtw/%4","session":"kite","cmd":"fish","kind":null,"state":null},
        {"id":"archbtw/%5","session":"kitesurf","cmd":"node","kind":"claude","state":"working","age":5},
        {"id":"archbtw/%6","session":"toy-box","cmd":"node","kind":"codex","state":"working","age":5},
        {"id":"archbtw/%7","session":"dev","cmd":"node","kind":"claude","state":"working","age":5}],
        "hosts":[{"host":"archbtw"},{"host":"mini","error":"timed out"}]}"#;

    async fn ctx(name: &str, overview: Option<&str>) -> Ctx {
        let (cliban, _) = fakes::cliban(name, BOARD);
        let app = match overview {
            Some(o) => Some(fake_daemon(vec![("/api/overview", o.into())]).await),
            None => None,
        };
        let mut ctx = fakes::ctx(cliban, app, "how is it going");
        ctx.targets = vec![
            Target::project("KITE", "kite"),
            Target::project("TOY", "toy.box"),
            Target::checkout("kite"),
            Target::issue("KITE-82", "in-progress", "Docs"),
        ];
        ctx
    }

    #[tokio::test]
    async fn a_project_leads_with_the_board_then_agents_then_waiting_then_change() {
        let ctx = ctx("st-project", Some(OVERVIEW)).await;
        let out = (VERB.run)(&ctx, Some(&ctx.targets[0])).await.unwrap();
        let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("{s}\n{out}"));
        assert!(
            at("94 issues") < at("Current milestone Public: 8 issues: 1 in progress, 7 backlog.")
        );
        assert!(at("Current milestone") < at("3 agents: 2 claude, 1 codex."));
        assert!(at("3 agents") < at("Couldn't read panes on mini."));
        assert!(at("Couldn't read panes on mini.") < at("In review: KITE-5"));
        assert!(at("In review") < at("Blocked:"));
        assert!(
            at("Blocked: the codex in KITE session, 1m ago, asking: Run it?")
                < at("Waiting for you")
        );
        assert!(at("Waiting for you") < at("In progress: KITE-82"));
        assert!(at("In progress:") < at("Newest change"));
        assert!(at("Newest change") < at("6m ago, KITE-86: in-review → done"));
        assert!(at("KITE-86: in-review") < at("KITE-86 was completed"));
        assert!(
            !out.contains("Plan written") && !out.contains("Old:"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn agents_name_their_ticket_and_exclude_other_projects_and_shells() {
        let ctx = ctx("st-agents", Some(OVERVIEW)).await;
        let out = (VERB.run)(&ctx, Some(&ctx.targets[0])).await.unwrap();
        assert!(out.contains("the claude in kite session, working, just now, on KITE-82, last said: Editing KITE-82 and OTHER-3 docs"), "{out}");
        assert!(
            !out.contains("kitesurf") && !out.contains("toy-box") && !out.contains("in dev"),
            "{out}"
        );
        assert!(!out.contains("shell"), "{out}");
    }

    #[tokio::test]
    async fn a_dotted_project_name_matches_its_dashed_session() {
        let ctx = ctx("st-toy", Some(OVERVIEW)).await;
        let out = (VERB.run)(&ctx, Some(&ctx.targets[1])).await.unwrap();
        assert!(
            out.contains("1 agent: 1 codex.") && out.contains("the codex in toy-box"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_project_without_agents_says_so() {
        let ctx = ctx("st-none", Some(r#"{"host":"archbtw","panes":[]}"#)).await;
        let out = (VERB.run)(&ctx, Some(&ctx.targets[1])).await.unwrap();
        assert!(out.contains("No agents working in toy.box."), "{out}");
    }

    #[tokio::test]
    async fn an_issue_names_its_agent_and_unread_hosts_and_says_its_note_aloud() {
        let ctx = ctx("st-host", Some(OVERVIEW)).await;
        let out = (VERB.run)(&ctx, Some(&ctx.targets[0])).await.unwrap();
        assert!(out.contains("Couldn't read panes on mini."), "{out}");
        let issue = Target::issue("KITE-82", "in-progress", "Docs");
        let out = (VERB.run)(&ctx, Some(&issue)).await.unwrap();
        assert!(out.starts_with("KITE-82 Docs, in progress.\n"), "{out}");
        assert!(out.contains("Couldn't read panes on mini."), "{out}");
        assert!(out.contains("the claude in kite session"), "{out}");
        assert!(
            !out.contains("session:") && !out.contains("kite-extras"),
            "{out}"
        );
        assert!(out.contains("Claimed by an agent."), "{out}");
        assert!(out.contains("Latest note just now: integrated"), "{out}");
        assert!(
            !out.contains("[cliban-flow]") && !out.contains("3d3210a3"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_person_claiming_an_issue_is_kept() {
        let ctx = ctx("st-person", Some(OVERVIEW)).await;
        let issue = Target::issue("KITE-83", "in-progress", "Docs two");
        let out = (VERB.run)(&ctx, Some(&issue)).await.unwrap();
        assert!(out.contains("Claimed by alex."), "{out}");
    }

    #[tokio::test]
    async fn an_unreachable_daemon_still_answers_the_board_half() {
        let mut ctx = ctx("st-down", None).await;
        ctx.app = Some(App::new("http://127.0.0.1:1".into(), Some("t".into())));
        let out = (VERB.run)(&ctx, Some(&ctx.targets[0])).await.unwrap();
        assert!(
            out.contains("94 issues") && out.contains("Couldn't read the agent panes."),
            "{out}"
        );
        assert!(!out.contains("No agents"), "{out}");
    }

    #[tokio::test]
    async fn a_milestone_narrows_to_the_agents_on_its_tickets() {
        let ctx = ctx("st-milestone", Some(OVERVIEW)).await;
        let m = Target::milestone("KITE", "Public", "kite");
        let out = (VERB.run)(&ctx, Some(&m)).await.unwrap();
        assert!(out.starts_with("Milestone Public in KITE"), "{out}");
        assert!(
            out.contains("1 agent: 1 claude.") && out.contains("on KITE-82"),
            "{out}"
        );
        assert!(!out.contains("kite-extras, waiting"), "{out}");
        assert!(out.contains("In review: KITE-5"), "{out}");
        assert!(
            out.contains("9m ago, KITE-82 was completed: Docs only"),
            "{out}"
        );
    }

    async fn only(name: &str, overview: &str) -> (Ctx, Target) {
        let mut c = ctx(name, Some(overview)).await;
        c.targets
            .push(Target::issue("OTHER-1", "in-progress", "Elsewhere"));
        let m = Target::milestone("KITE", "Public", "kite");
        (c, m)
    }

    #[tokio::test]
    async fn a_milestone_takes_its_tickets_from_the_issue_list_not_just_the_brief() {
        let (ctx, m) = only(
            "st-keys",
            r#"{"host":"h","panes":[
            {"id":"h/%1","session":"kite-more","cmd":"node","kind":"claude","state":"working","age":5,"last":"Fixing KITE-90"},
            {"id":"h/%2","session":"kite-more","cmd":"node","kind":"claude","state":"working","age":5,"last":"Fixing KITE-91"}]}"#,
        )
        .await;
        let out = (VERB.run)(&ctx, Some(&m)).await.unwrap();
        assert!(
            out.contains("1 agent: 1 claude.") && out.contains("Fixing KITE-90"),
            "{out}"
        );
        assert!(!out.contains("KITE-91"), "{out}");
    }

    #[tokio::test]
    async fn an_agent_on_another_projects_ticket_names_no_ticket_and_no_state_is_unknown() {
        let (ctx, _) = only(
            "st-ticket",
            r#"{"host":"h","panes":[
            {"id":"h/%1","session":"kite","cmd":"node","kind":"claude","state":null,"last":"Doing OTHER-1"}]}"#,
        )
        .await;
        let out = (VERB.run)(&ctx, Some(&ctx.targets[0])).await.unwrap();
        assert!(
            out.contains("kite session, unknown, last said: Doing OTHER-1"),
            "{out}"
        );
        assert!(!out.contains(", on "), "{out}");
    }

    #[tokio::test]
    async fn agents_waiting_on_you_come_blocked_first_then_most_recent_and_are_capped() {
        let card = |i: u32, state: &str, age: u32| {
            let prompt = if state == "blocked" {
                r#"{"question":"Q8?"}"#
            } else {
                "null"
            };
            format!(
                r#"{{"id":"h/%{i}","session":"kite","name":"w{i}","cmd":"node","kind":"claude","state":"{state}","age":{age},"prompt":{prompt}}}"#
            )
        };
        let mut cards: Vec<String> = (1..=7).map(|i| card(i, "waiting", 700 - i * 10)).collect();
        cards.push(card(8, "blocked", 9000));
        let overview = format!(r#"{{"host":"h","panes":[{}]}}"#, cards.join(","));
        let (ctx, _) = only("st-wait", &overview).await;
        let out = (VERB.run)(&ctx, Some(&ctx.targets[0])).await.unwrap();
        let waits: Vec<&str> = out
            .lines()
            .filter(|l| l.starts_with("Waiting for you:") || l.starts_with("Blocked:"))
            .collect();
        assert!(
            waits[0].starts_with("Blocked: the claude agent w8 in kite session")
                && waits[0].ends_with("asking: Q8?"),
            "{out}"
        );
        assert!(waits[1].contains("w7") && waits[2].contains("w6"), "{out}");
        assert_eq!(waits.len(), 5, "{out}");
        assert!(out.contains("plus 3 more waiting."), "{out}");
    }

    #[tokio::test]
    async fn a_busy_project_lists_review_once_and_keeps_what_changed_within_the_cap() {
        let (cliban, _) = fakes::cliban(
            "st-busy",
            r#"reviews() { for i in 1 2 3 4 5 6 7 8 9 10; do echo "In review: KITE-$i Thing $i"; done; }
case "$*" in
"project show KITE --brief") printf '%s\n' 'Project KITE, kite.' '90 issues.'; reviews
 for i in $(seq 1 60); do echo "Blocked: KITE-1$i Stuck $i"; done; echo 'Newest change 2m ago: KITE-1, now done.';;
"issue ls -p KITE -s in-review --json") for i in $(seq 1 10); do printf '{"key":"KITE-%s","title":"Thing %s"}\n' "$i" "$i"; done;;
"activity -p KITE --since 1d --limit 0 --brief") echo '6m ago, KITE-86 was completed: Core depth';;
*) exit 0;; esac"#,
        );
        let ctx = fakes::ctx(cliban, None, "how is kite");
        let out = (VERB.run)(&ctx, Some(&Target::project("KITE", "kite")))
            .await
            .unwrap();
        for i in 1..=10 {
            assert!(
                out.matches(&format!("In review: KITE-{i} ")).count() <= 1,
                "{out}"
            );
        }
        assert_eq!(out.matches("In review: KITE-1 ").count(), 1, "{out}");
        assert!(
            out.contains("plus 5 more in review.") && out.contains("plus 54 more on the board."),
            "{out}"
        );
        let top: String = out.lines().take(40).collect::<Vec<_>>().join("\n");
        assert!(
            top.contains("KITE-86 was completed") && top.contains("Newest change"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_checkout_lists_its_agents_and_its_projects_board() {
        let ctx = ctx("st-checkout", Some(OVERVIEW)).await;
        let c = Target::checkout("kite");
        let out = (VERB.run)(&ctx, Some(&c)).await.unwrap();
        assert!(out.starts_with("Project KITE, kite."), "{out}");
        assert!(out.contains("3 agents: 2 claude, 1 codex."), "{out}");
    }

    #[tokio::test]
    async fn tuios_agents_in_a_checkout_name_their_ancestors() {
        let mut ctx = ctx("st-tree", Some(fakes::TUIOS_TREE)).await;
        ctx.targets.clear();
        let out = (VERB.run)(&ctx, Some(&Target::checkout("probe")))
            .await
            .unwrap();
        let planner = "the claude agent planner in probe session";
        assert!(out.starts_with("5 agents: 5 claude."), "{out}");
        assert!(out.contains(&format!("the claude agent verifier in probe session, started by the claude agent implementer-a in probe session, under {planner}, working, just now")), "{out}");
        assert!(out.contains(&format!("Blocked: the claude agent implementer-b in probe session, started by {planner}, just now, asking: Run cargo test?")), "{out}");
        assert!(
            out.contains("the claude agent planner in probe session, working, just now"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_checkout_without_a_project_still_answers_with_its_agents() {
        let mut ctx = ctx("st-orphan", Some(OVERVIEW)).await;
        ctx.targets.clear();
        let c = Target::checkout("toy-box");
        let out = (VERB.run)(&ctx, Some(&c)).await.unwrap();
        assert!(out.starts_with("1 agent: 1 codex."), "{out}");
        let c = Target::checkout("nothing");
        let why = (VERB.run)(&ctx, Some(&c)).await.unwrap_err();
        assert!(why.contains("no board project matches"), "{why}");
    }

    #[tokio::test]
    async fn an_unreadable_overview_for_an_unmatched_checkout_says_the_panes_failed() {
        let mut ctx = ctx("st-orphan-down", None).await;
        ctx.targets.clear();
        let why = (VERB.run)(&ctx, Some(&Target::checkout("toy-box")))
            .await
            .unwrap_err();
        assert!(
            why.contains("couldn't read") && !why.contains("no board project"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn a_failing_board_is_an_error() {
        let (cliban, _) = fakes::cliban("st-fail", "echo boom >&2; exit 1");
        let ctx = fakes::ctx(cliban, None, "x");
        assert!(
            (VERB.run)(&ctx, Some(&Target::project("A", "a")))
                .await
                .is_err()
        );
    }
}
