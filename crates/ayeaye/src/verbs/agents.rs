//! Which agents there are, in what state, idle how long, on which host: the
//! overview's agent cards (never its shells), scoped to a pane, a host, a
//! project or checkout, or everything.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::chat::neutralise;
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::route::{CHECKOUT, HOST, PANE, Target, spoken, unread};
use ayeaye_core::session::status::State;
use serde_json::Value;

use super::{Ctx, Verb, ago, panes, recap::known_ticket, unread_hosts};

pub const VERB: Verb = Verb {
    intent: "agents",
    run,
};

/// The order states are read out in: the ones needing the user first.
const STATES: &[State] = &[
    State::Blocked,
    State::Waiting,
    State::Done,
    State::Working,
    State::Delegating,
    State::Toolbound,
    State::Gone,
];

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(agents_brief(ctx, target))
}

/// What a state means, as a phrase after the agent: "the codex ... finished
/// its turn and is waiting for you". Every answer that speaks a state says it
/// this way.
pub(crate) fn said(state: Option<State>) -> &'static str {
    match state {
        Some(State::Blocked) => "stopped on a question for you",
        Some(State::Waiting) => "finished its turn and is waiting for you",
        Some(State::Done) => "is done",
        Some(State::Working) => "is working",
        Some(State::Delegating) => "is waiting on agents of its own",
        Some(State::Toolbound) => "is waiting on its own background work",
        Some(State::Gone) => "is gone; its transcript can't be read",
        None => "is in a state I don't know",
    }
}

/// One agent pane off the overview.
pub(crate) struct Agent<'a> {
    /// The card's pane id, `host/<window uuid>`, as the daemon addresses it.
    pub id: String,
    /// How it is spoken: "the claude agent x in loom session, on workmac".
    pub label: String,
    /// The card's state; `None` when it has none Butler knows.
    pub state: Option<State>,
    /// Seconds since anything happened in it.
    pub age: Option<u64>,
    pub card: &'a Value,
}

/// Lowercase letters and digits only: how names are compared across spellings.
pub(super) fn normal(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether `card` falls in `scope`: that pane, that host, a project's or
/// checkout's session (its first dash-separated word names it), or anything.
fn in_scope(target: &Target, card: &Value, scope: Option<&Target>) -> bool {
    let Some(scope) = scope else { return true };
    let session = card["session"].as_str().unwrap_or_default();
    let head = normal(session.split('-').next().unwrap_or_default());
    let host = card["id"].as_str().and_then(|id| id.split_once('/'));
    match scope.kind.as_str() {
        PANE => target.id == scope.id,
        HOST => host.is_some_and(|(h, _)| h == scope.tail()),
        "project" => head == normal(scope.tail()) || head == normal(&spoken(scope)),
        CHECKOUT => head == normal(scope.tail().split('-').next().unwrap_or_default()),
        _ => true,
    }
}

/// "the claude agent x in loom session, on workmac", from the pane target's
/// label; a nameless agent reads "the claude in loom session".
fn named(target: &Target) -> String {
    format!("the {}", target.label.replacen(" agent in ", " in ", 1))
}

/// How one member of a card's `tree` is spoken: its own card's name while the
/// overview lists it, else "a closed agent in S session" (just "an agent" when it is
/// not marked gone, as when its host is unread).
pub(crate) fn kin_name(overview: &Value, kin: &Value) -> String {
    let id = kin["id"].as_str().unwrap_or_default();
    let live = panes(overview).into_iter().find(|(_, c)| c["id"] == id);
    match live {
        Some((target, _)) if kin["gone"] != true => named(&target),
        _ => {
            let what = if kin["gone"] == true {
                "a closed agent"
            } else {
                "an agent"
            };
            match kin["session"].as_str() {
                Some(s) if !s.is_empty() => format!("{what} in {s} session"),
                _ => what.into(),
            }
        }
    }
}

/// ", started by X, under Y": the ancestors a TuiOS card's `tree` carries,
/// nearest first; empty for a top-level agent and for cards without a tree.
pub(crate) fn lineage(overview: &Value, card: &Value) -> String {
    let ancestors = card["tree"]["ancestors"].as_array().into_iter().flatten();
    ancestors
        .enumerate()
        .map(|(i, kin)| {
            let how = if i == 0 { "started by" } else { "under" };
            format!(", {how} {}", kin_name(overview, kin))
        })
        .collect()
}

/// The overview's agent panes in `scope`, shells left out.
pub(crate) fn agents<'a>(overview: &'a Value, scope: Option<&Target>) -> Vec<Agent<'a>> {
    panes(overview)
        .into_iter()
        .filter(|(_, card)| !card["kind"].is_null())
        .filter(|(t, card)| in_scope(t, card, scope))
        .map(|(target, card)| Agent {
            id: card["id"].as_str().unwrap_or_default().to_string(),
            label: named(&target),
            state: card["state"].as_str().and_then(State::of),
            age: card["age"].as_u64(),
            card,
        })
        .collect()
}

/// Inbox rules for reports only. Cleanup uses the original pane states.
pub(super) fn reported_agents<'a>(overview: &'a Value, scope: Option<&Target>) -> Vec<Agent<'a>> {
    let failed = unread_hosts(overview);
    let mut found = agents(overview, scope);
    found.retain_mut(|agent| {
        let card = agent.card;
        if card["prompt"].is_object() || card["tree"]["task"]["blocked"] == true {
            agent.state = Some(State::Blocked);
        }
        let host = agent.id.split_once('/').map(|(host, _)| host);
        card["session"] != "ayeaye-butler" && !super::offline(&failed).any(|h| Some(h) == host)
    });
    found
}

/// Agent panes in `scope` that are idle: waiting on the user (their turn is
/// done) for at least `older_than` seconds, or gone. Blocked agents are left
/// out: they stopped on a question, which is not the same as finished.
pub(crate) fn idle<'a>(
    overview: &'a Value,
    scope: Option<&Target>,
    older_than: u64,
) -> Vec<Agent<'a>> {
    agents(overview, scope)
        .into_iter()
        .filter(|a| match a.state {
            Some(s) if s.turn_is_yours() => a.age.is_some_and(|age| age >= older_than),
            Some(State::Gone) => a.age.is_none_or(|age| age >= older_than),
            _ => false,
        })
        .collect()
}

async fn agents_brief(ctx: &Ctx, scope: Option<&Target>) -> Result<String, String> {
    let app = ctx.app.as_ref().ok_or("no ayeaye to read panes from")?;
    let overview = app.get(OVERVIEW_PATH).await?;
    let mut found = reported_agents(&overview, scope);
    let rank = |s: Option<State>| {
        s.and_then(|s| STATES.iter().position(|w| *w == s))
            .unwrap_or(STATES.len())
    };
    let word = |s: Option<State>| s.map_or("unknown", State::as_str);
    found.sort_by_key(|a| (rank(a.state), a.age.unwrap_or(u64::MAX)));

    let unread: Vec<String> = unread_hosts(&overview).iter().map(|h| unread(h)).collect();
    let mut out: Vec<String> = Vec::new();
    let place = match scope {
        Some(t) if t.kind != "none" => format!(" in {}", t.label),
        _ => String::new(),
    };
    if found.is_empty() {
        out.push(match scope {
            Some(t) if t.kind == PANE => format!("The {} is not an agent.", t.label),
            _ => format!("No agents{place}."),
        });
        out.extend(unread);
        return Ok(neutralise(&out.join("\n")));
    }
    let mut counts: Vec<String> = Vec::new();
    for state in STATES.iter().copied().map(Some).chain([None]) {
        let n = found
            .iter()
            .filter(|a| rank(a.state) == rank(state))
            .count();
        if n > 0 {
            counts.push(format!("{n} {}", word(state)));
        }
    }
    let total = found.len();
    out.push(format!(
        "{total} agent{}{place}: {}.",
        if total == 1 { "" } else { "s" },
        counts.join(", ")
    ));
    out.extend(unread);
    for agent in &found {
        let s = |name: &str| agent.card[name].as_str().unwrap_or_default();
        let mut first = agent.label.chars();
        let mut line: String = first
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect();
        line += &format!("{} {}", first.as_str(), said(agent.state));
        if let Some(age) = agent.age {
            line += &format!(", last active {}", ago(age));
        }
        line += &lineage(&overview, agent.card);
        let haystack = [s("session"), s("name"), s("last")].join("\n");
        if let Some(t) = known_ticket(ctx, &haystack) {
            line += &format!(", on {}", t.label);
        }
        out.push(line);
    }
    Ok(neutralise(&out.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::super::{fake_daemon, fakes};
    use super::*;

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","name":"x","cmd":"node","kind":"codex","state":"waiting","age":7300},
        {"id":"archbtw/%3","session":"ayeaye","name":"x","cmd":"fish","kind":null,"state":null,"age":null},
        {"id":"archbtw/%5","session":"ayeaye-build","name":"x","cmd":"node","kind":"claude","state":"working","age":5,"last":"Wiring PROJ-4 in"},
        {"id":"archbtw/%6","session":"ayeaye","name":"x","cmd":"node","kind":"claude","state":"gone","age":null},
        {"id":"workmac/%7","session":"loom","name":"x","cmd":"node","kind":"claude","state":"blocked","age":200}],
        "hosts":[{"host":"archbtw"},{"host":"workmac"},{"host":"mini","error":"timed out"}]}"#;

    async fn brief(scope: Option<Target>) -> String {
        let (cliban, _) = fakes::cliban("agents", "true");
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        let mut ctx = fakes::ctx(cliban, Some(app), "which agents are running");
        ctx.targets = vec![Target::issue("PROJ-4", "in-progress", "Ship the thing")];
        (VERB.run)(&ctx, scope.as_ref()).await.unwrap()
    }

    #[tokio::test]
    async fn a_tuios_agent_says_who_started_it_and_a_closed_parent_is_named_closed() {
        let (cliban, _) = fakes::cliban("agents-tree", "true");
        let app = fake_daemon(vec![("/api/overview", fakes::TUIOS_TREE.into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "which agents are running");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert!(out.contains("The claude agent implementer-a in probe session finished its turn and is waiting for you, last active 1m ago, started by the claude agent planner in probe session"), "{out}");
        assert!(out.contains("The claude agent orphan in probe session finished its turn and is waiting for you, last active 1m ago, started by a closed agent in probe session"), "{out}");
        assert!(!out.contains("planner in probe session is waiting on background agents of its own, last active just now, started"), "{out}");
        // Not marked gone, just absent from the overview (another host unread): not "closed".
        let kin = serde_json::json!({"id":"far/1","session":"probe","gone":false});
        assert_eq!(
            kin_name(&serde_json::json!({"panes":[]}), &kin),
            "an agent in probe session"
        );
    }

    #[tokio::test]
    async fn groups_every_agent_by_state_with_counts_and_skips_shells() {
        let out = brief(None).await;
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            lines,
            [
                "4 agents: 1 blocked, 1 waiting, 1 working, 1 gone.",
                "Couldn't read panes on mini.",
                "The claude agent x in loom session, on workmac stopped on a question for you, last active 3m ago",
                "The codex agent x in deadwood session finished its turn and is waiting for you, last active 2h ago",
                "The claude agent x in ayeaye-build session is working, last active just now, on PROJ-4 (in-progress): Ship the thing",
                "The claude agent x in ayeaye session is gone; its transcript can't be read",
            ],
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_completed_agent_is_done_and_butler_is_not_an_inbox_agent() {
        let (cliban, _) = fakes::cliban("agents-done", "true");
        let overview = r#"{"host":"desk","panes":[
            {"id":"desk/1","session":"app","name":"reviewer","kind":"claude","state":"done"},
            {"id":"desk/2","session":"ayeaye-butler","kind":"pi","state":"waiting"}]}"#;
        let app = fake_daemon(vec![("/api/overview", overview.into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "which agents are running");
        let out = (VERB.run)(&ctx, None).await.unwrap();
        assert_eq!(
            out,
            "1 agent: 1 done.\nThe claude agent reviewer in app session is done"
        );
    }

    #[tokio::test]
    async fn scopes_to_a_host_a_project_or_a_pane() {
        let host = brief(Some(Target::host("workmac"))).await;
        assert!(
            host.contains("1 agent in host workmac: 1 blocked."),
            "{host}"
        );
        assert_eq!(host.matches("\nThe ").count(), 1, "{host}");

        let project = brief(Some(Target::project("AYE", "Ayeaye"))).await;
        assert!(
            project.contains("2 agents in Ayeaye (project AYE): 1 working, 1 gone."),
            "{project}"
        );
        assert!(
            !project.contains("deadwood") && !project.contains("loom"),
            "{project}"
        );

        let pane = Target::pane(None, "deadwood", "x", "%12", "codex agent");
        let one = brief(Some(pane)).await;
        assert!(
            one.contains("1 agent in codex agent x in deadwood session: 1 waiting."),
            "{one}"
        );

        let shell = Target::pane(None, "ayeaye", "x", "%3", "fish shell");
        assert!(
            brief(Some(shell))
                .await
                .contains("The fish shell x in ayeaye session is not an agent.")
        );
        assert!(
            brief(Some(Target::host("nowhere")))
                .await
                .contains("No agents in host nowhere.")
        );
    }

    #[test]
    fn idle_finds_waiting_past_the_threshold_and_gone_agents_in_scope() {
        let overview: Value = serde_json::from_str(OVERVIEW).unwrap();
        let ids = |v: Vec<Agent>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(
            ids(idle(&overview, None, 3600)),
            ["archbtw/%12", "archbtw/%6"]
        );
        assert_eq!(ids(idle(&overview, None, 86_400)), ["archbtw/%6"]);
        let project = Target::project("AYE", "Ayeaye");
        assert_eq!(ids(idle(&overview, Some(&project), 0)), ["archbtw/%6"]);
        assert!(idle(&overview, Some(&Target::host("workmac")), 0).is_empty());
    }
}
