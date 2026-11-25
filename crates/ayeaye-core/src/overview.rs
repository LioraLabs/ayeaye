//! The main panel view: every pane with its state, ordered so the ones
//! needing you come first.
//!
//! Nothing here runs TuiOS, reads a transcript, or captures a screen. The
//! shell gathers those three answers per pane and hands them over; this
//! decides what they add up to — which state wins, which pane sorts first,
//! and what the body says — so the merge the daemon does inside `overview()`
//! is a set of facts a test can hold without a machine.

use std::collections::BTreeSet;

use crate::json;
use crate::pane::Pane;
use crate::peer::HostName;
use crate::peer::PaneId;
use crate::prompt::{self, Choice, Prompt};
use crate::session::Kind;
use crate::session::status::State;

/// One pane's card: the pane itself and everything known about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub pane: Pane,
    /// The agent behind it, or `None` for a plain shell.
    pub kind: Option<Kind>,
    /// The session's short id. `agent_id`, not `id`: `id` is the pane id the
    /// UI selects with, and overwriting it with the session id makes every
    /// card unselectable — the daemon learned that the hard way.
    pub agent_id: Option<String>,
    /// What the transcript said, with the prompt's override already applied.
    pub state: Option<State>,
    /// Seconds since the last thing that actually happened.
    pub age: Option<u64>,
    /// The most recent thing either of you said.
    pub last: String,
    /// The question the pane is stopped on, if it is stopped on one.
    pub prompt: Option<Prompt>,
    /// A spoke's published risk verdict. Local cards leave this unset and
    /// classify from their prompt; relayed cards keep the spoke's decision.
    pub risk: Option<String>,
    /// One sentence this pane can be announced with, for a pane in a state
    /// `crate::summary::announceable` says is worth speaking. The shell
    /// computes it after the card is built, once, only for the panes worth
    /// the cost, and mutates it in.
    pub summary: Option<String>,
    /// The backend-neutral prompt object, already written (TuiOS cards): when
    /// set, [`body`] writes it as `"prompt"` in place of [`prompt::object`].
    pub neutral: Option<String>,
    /// Where a TuiOS agent sits (tree, card, board); `None` for every other
    /// pane and for relayed cards, whose spoke already wrote it.
    pub tree: Option<crate::hierarchy::Place>,
}

/// One remote host's last complete overview snapshot.
///
/// The hub keeps the cards as JSON because a spoke already made the exact
/// overview object.  Re-reading it into a second card type would give the two
/// ends of the peer contract two serializers to keep in lockstep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub panes: Vec<String>,
    pub error: Option<String>,
}

/// The key a card's prompt holds its question under.
pub const QUESTION: &str = "question";

impl Card {
    /// Read the exact card object [`body`] writes for a hub consumer.
    pub fn from_object(text: &str) -> Option<Card> {
        let value = json::parse(text).ok()?;
        let string = |name| value.get(name)?.text().map(str::to_owned);
        let (prompt, risk) = match value.get("prompt")? {
            json::Value::Null => (None, None),
            prompt => {
                let risk = prompt.get("risk")?.text()?;
                if !matches!(risk, "voice" | "confirm" | "desk") {
                    return None;
                }
                (
                    Some(Prompt {
                        question: prompt.get(QUESTION)?.text()?.to_owned(),
                        options: match prompt.get("options")? {
                            json::Value::List(options) => options
                                .iter()
                                .map(|choice| {
                                    Some(Choice {
                                        key: choice.get("key")?.text()?.to_owned(),
                                        label: choice.get("label")?.text()?.to_owned(),
                                    })
                                })
                                .collect::<Option<Vec<_>>>()?,
                            _ => return None,
                        },
                    }),
                    Some(risk.to_owned()),
                )
            }
        };
        Some(Card {
            pane: Pane {
                id: PaneId::parse(&string("id")?).ok()?,
                session: string("session")?,
                name: string("name")?,
                cmd: string("cmd")?,
                active: match value.get("active")? {
                    json::Value::Bool(active) => *active,
                    _ => return None,
                },
            },
            kind: value
                .get("kind")
                .and_then(json::Value::text)
                .and_then(Kind::of),
            agent_id: value
                .get("agent_id")
                .and_then(json::Value::text)
                .map(str::to_owned),
            state: value
                .get("state")
                .and_then(json::Value::text)
                .and_then(State::of),
            age: match json::member(text, "age")? {
                "null" => None,
                age => Some(age.parse().ok()?),
            },
            last: string("last")?,
            prompt,
            risk,
            summary: value
                .get("summary")
                .and_then(json::Value::text)
                .map(str::to_owned),
            neutral: None,
            // Only the parent, which the notification watcher reads to stay quiet about children.
            tree: value
                .get("tree")
                .and_then(|tree| tree.get("parent"))
                .and_then(|parent| {
                    Some(crate::hierarchy::Kin {
                        id: parent.get("id")?.text()?.to_owned(),
                        session: parent.get("session")?.text()?.to_owned(),
                        window: parent.get("window")?.text()?.to_owned(),
                        gone: matches!(parent.get("gone")?, json::Value::Bool(true)),
                    })
                })
                .map(|parent| crate::hierarchy::Place {
                    parent: Some(parent),
                    ..Default::default()
                }),
        })
    }
}

/// The age a card with no age sorts as: after every card that has one.
///
/// The daemon's `1 << 30` — a session whose age cannot be read must not float
/// to the top as though it just spoke.
const AGELESS: u64 = 1 << 30;

/// Blocked first, then agents by recency, plain shells last.
///
/// A stable sort, so ties keep the pane list's own order — which is TuiOS's,
/// and the same twice running.
/// A done or toolbound agent whose child (in the TuiOS tree) is still
/// working, blocked, toolbound or itself delegating is [`State::Delegating`]: an orchestrator waiting on its
/// delegates has not handed you the turn. Repeated so a busy grandchild lifts
/// its whole chain; [`crate::hierarchy::DEPTH`] bounds it.
pub fn delegating(cards: &mut [Card]) {
    for _ in 0..crate::hierarchy::DEPTH {
        let busy: BTreeSet<String> = cards
            .iter()
            .filter(|c| {
                matches!(
                    c.state,
                    Some(State::Working | State::Blocked | State::Delegating | State::Toolbound)
                )
            })
            .filter_map(|c| c.tree.as_ref()?.parent.as_ref().map(|p| p.id.clone()))
            .collect();
        let mut changed = false;
        for card in cards.iter_mut() {
            if matches!(card.state, Some(State::Done | State::Toolbound))
                && busy.contains(&card.pane.id.qualified())
            {
                card.state = Some(State::Delegating);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

pub fn order(cards: &mut [Card]) {
    cards.sort_by_key(|card| {
        (
            card.state != Some(State::Blocked),
            card.kind.is_none(),
            card.age.unwrap_or(AGELESS),
        )
    });
}

/// The body `/api/overview` answers with.
///
/// The daemon's `{"host": …, "panes": [...], "voice": …, "notify": [...]}`,
/// one card per pane in the order [`order`] put them in. `notify` is the
/// states a fresh sweep of the notification watcher would fire on — car mode
/// announces on the same transitions the push notifications do, and the
/// client has no other way to learn what `NOTIFY_STATES` was configured to.
/// `failed` is `/api/panes`'s could-not-look field carried over rather than
/// reinvented: the panel polls this and has to keep rendering, and what it
/// must never do is show an empty list that means "nothing needs you" when
/// the truth is "I could not look".
pub fn body(
    host: &HostName,
    cards: &[Card],
    voice: bool,
    notify: &BTreeSet<State>,
    failed: Option<&str>,
) -> String {
    let mut body = format!("{{\"host\":{},\"panes\":[", json::string(host.as_str()));
    for (index, card) in cards.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        body.push_str(&card_object(card));
    }
    body.push_str(&format!(
        "],\"voice\":{voice},\"notify\":{}",
        notify_array(notify)
    ));
    if let Some(failed) = failed {
        body.push_str(&format!(",\"error\":{}", json::string(failed)));
    }
    body.push('}');
    body
}

/// `notify`'s state names, alphabetically rather than in `State`'s own
/// declaration order — the same re-sort `ayeaye::notify::Config::describe`
/// does on the same set, so the startup journal line and this field never
/// name the same states in two different orders.
fn notify_array(notify: &BTreeSet<State>) -> String {
    let mut names: Vec<&str> = notify.iter().map(|state| state.as_str()).collect();
    names.sort_unstable();
    let mut out = String::from("[");
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&json::string(name));
    }
    out.push(']');
    out
}

/// Add the hub's remote snapshots to an overview body.
///
/// With no remotes this returns the local body byte-for-byte: satellites keep
/// the payload their existing clients know.  With remotes, both this and
/// [`panes`] consume the same [`Host`] snapshots, so an overview id cannot be
/// absent from `/api/panes`.
pub fn merge(body: &str, hosts: &[Host]) -> String {
    merge_with(body, hosts, Some("voice"))
}

/// Add the hub's remote snapshots to a `/api/panes` body.
pub fn panes(body: &str, hosts: &[Host]) -> String {
    merge_with(body, hosts, None)
}

fn merge_with(body: &str, hosts: &[Host], voice: Option<&str>) -> String {
    if hosts.is_empty() {
        return body.to_string();
    }
    let host = json::member(body, "host").unwrap_or("null");
    let local = json::member(body, "panes").unwrap_or("[]");
    let local_error = json::member(body, "error");
    let mut out = format!("{{\"host\":{host},\"panes\":[{}", list_contents(local));
    for remote in hosts {
        for pane in &remote.panes {
            if !out.ends_with('[') {
                out.push(',');
            }
            out.push_str(pane);
        }
    }
    out.push(']');
    if let Some(voice) = voice.and_then(|name| json::member(body, name)) {
        out.push_str(&format!(",\"voice\":{voice}"));
    }
    if voice.is_some()
        && let Some(notify) = json::member(body, "notify")
    {
        out.push_str(&format!(",\"notify\":{notify}"));
    }
    if let Some(error) = local_error {
        out.push_str(&format!(",\"error\":{error}"));
    }
    out.push_str(",\"hosts\":[{");
    out.push_str(&format!("\"host\":{host}"));
    if let Some(error) = local_error {
        out.push_str(&format!(",\"error\":{error}"));
    }
    out.push('}');
    for remote in hosts {
        out.push_str(&format!(",{{\"host\":{}", json::string(&remote.name)));
        if let Some(error) = &remote.error {
            out.push_str(&format!(",\"error\":{}", json::string(error)));
        }
        out.push('}');
    }
    out.push_str("]}");
    out
}

fn list_contents(list: &str) -> &str {
    list.strip_prefix('[')
        .and_then(|list| list.strip_suffix(']'))
        .unwrap_or("")
}

/// Frame the opening overview snapshot.
pub fn snapshot_event(body: &str) -> String {
    format!("event: snapshot\ndata: {body}\n\n")
}

/// Frame the next overview result, retaining a changed snapshot for later
/// comparisons and keeping an unchanged stream alive with a heartbeat.
pub fn next_event(previous: &mut String, next: String) -> String {
    if next == *previous {
        crate::transcript::PING.to_string()
    } else {
        *previous = next;
        snapshot_event(previous)
    }
}

/// One card, in the daemon's field order: the pane's own fields first, then
/// what is known about it, `null` where nothing is.
pub(crate) fn card_object(card: &Card) -> String {
    let pane = &card.pane;
    format!(
        concat!(
            "{{\"id\":{},\"session\":{},\"name\":{},\"cmd\":{},\"active\":{},",
            "\"kind\":{},\"agent_id\":{},\"state\":{},\"age\":{},\"last\":{},\"prompt\":{},",
            "\"summary\":{},\"tree\":{}}}"
        ),
        json::string(&pane.id.qualified()),
        json::string(&pane.session),
        json::string(&pane.name),
        json::string(&pane.cmd),
        pane.active,
        named(card.kind.map(Kind::as_str)),
        named(card.agent_id.as_deref()),
        named(card.state.map(State::as_str)),
        match card.age {
            Some(age) => age.to_string(),
            None => "null".to_string(),
        },
        json::string(&card.last),
        match (&card.neutral, &card.prompt) {
            (Some(neutral), _) => neutral.clone(),
            (None, Some(prompt)) => card.risk.as_deref().map_or_else(
                || prompt::object(prompt),
                |risk| prompt::object_with_risk(prompt, risk)
            ),
            (None, None) => "null".to_string(),
        },
        named(card.summary.as_deref()),
        card.tree
            .as_ref()
            .map_or_else(|| "null".to_string(), crate::hierarchy::object),
    )
}

/// A string field that may be absent: quoted, or `null`.
fn named(value: Option<&str>) -> String {
    match value {
        Some(value) => json::string(value),
        None => "null".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Card, Host, body, merge, next_event, order, panes, snapshot_event};
    use crate::pane::Pane;
    use crate::peer::{HostName, PaneId};
    use crate::prompt::{Choice, Prompt};
    use crate::session::Kind;
    use crate::session::status::State;

    /// The default `NOTIFY_STATES`, as most tests here have no reason to vary.
    fn notify() -> BTreeSet<State> {
        BTreeSet::from([State::Blocked, State::Waiting])
    }

    fn host() -> HostName {
        HostName::new("desktop").expect("a host name")
    }

    fn pane(id: &str, cmd: &str) -> Pane {
        Pane {
            id: PaneId::new(host(), id).expect("a pane id"),
            session: "work".to_string(),
            name: "editor".to_string(),
            cmd: cmd.to_string(),
            active: false,
        }
    }

    /// A card the way `tuios::card` builds one.
    fn card(
        id: &str,
        cmd: &str,
        state: Option<State>,
        age: Option<u64>,
        prompt: Option<Prompt>,
    ) -> Card {
        let kind = (cmd == "claude").then_some(Kind::Claude);
        Card {
            pane: pane(id, cmd),
            kind,
            agent_id: kind.map(|_| "abcd1234".to_string()),
            state,
            age,
            last: String::new(),
            prompt,
            risk: None,
            summary: None,
            neutral: None,
            tree: None,
        }
    }

    fn agent(id: &str, state: State, age: u64) -> Card {
        card(id, "claude", Some(state), Some(age), None)
    }

    /// A plain shell.
    fn shell(id: &str) -> Card {
        card(id, "sh", None, None, None)
    }

    /// A pane stopped on a question, as the inbox makes it blocked.
    fn asking(id: &str, cmd: &str, prompt: Prompt) -> Card {
        let agent = cmd == "claude";
        card(
            id,
            cmd,
            Some(State::Blocked),
            agent.then_some(3_600),
            Some(prompt),
        )
    }

    fn question() -> Prompt {
        Prompt {
            question: "Hook range?".to_string(),
            options: vec![Choice {
                key: "1".to_string(),
                label: "Yes".to_string(),
            }],
        }
    }

    fn ids(cards: &[Card]) -> Vec<String> {
        cards.iter().map(|card| card.pane.id.qualified()).collect()
    }

    #[test]
    fn a_done_orchestrator_with_a_busy_descendant_is_delegating() {
        let child_of = |id: &str, state: State, parent: &Card| {
            let mut c = agent(id, state, 0);
            c.tree = Some(crate::hierarchy::Place {
                parent: Some(crate::hierarchy::Kin {
                    id: parent.pane.id.qualified(),
                    session: String::new(),
                    window: String::new(),
                    gone: false,
                }),
                ..Default::default()
            });
            c
        };
        let root = agent("11111111-0000-0000-0000-000000000001", State::Done, 0);
        let mid = child_of("11111111-0000-0000-0000-000000000002", State::Done, &root);
        let leaf = child_of("11111111-0000-0000-0000-000000000003", State::Working, &mid);
        let idle = agent("11111111-0000-0000-0000-000000000004", State::Done, 0);
        let quiet = child_of("11111111-0000-0000-0000-000000000005", State::Done, &idle);
        // Child panes outrank its own background tool calls; a toolbound child is busy.
        let shell = agent("11111111-0000-0000-0000-000000000006", State::Toolbound, 0);
        let bg = child_of(
            "11111111-0000-0000-0000-000000000007",
            State::Toolbound,
            &shell,
        );
        let alone = agent("11111111-0000-0000-0000-000000000008", State::Toolbound, 0);
        // Leaf first: the walk must not depend on card order.
        let mut cards = vec![leaf, quiet, mid, idle, root, bg, shell, alone];
        super::delegating(&mut cards);
        let states: Vec<_> = cards.iter().map(|c| c.state.unwrap()).collect();
        assert_eq!(
            states,
            [
                State::Working,
                State::Done,
                State::Delegating,
                State::Done,
                State::Delegating,
                State::Toolbound,
                State::Delegating,
                State::Toolbound
            ]
        );
    }

    #[test]
    fn the_overview_contract_reads_its_own_complete_card() {
        let mut full = asking("11111111-2222-3333-4444-555555555555", "claude", question());
        full.state = Some(State::Waiting);
        full.age = Some(7);
        full.risk = Some("confirm".into());
        assert_eq!(Card::from_object(&super::card_object(&full)), Some(full));
    }

    // AYEAYE-49 — the ordering: blocked first, then agents by recency, plain
    // shells last. Transcribed from the daemon's sort key rather than derived
    // from this module's.
    #[test]
    fn blocked_first_then_agents_by_recency_then_shells() {
        let mut cards = vec![
            shell("%0"),
            agent("%1", State::Waiting, 900),
            agent("%2", State::Working, 5),
            asking("%3", "claude", question()),
        ];
        order(&mut cards);
        assert_eq!(
            ids(&cards),
            ["desktop/%3", "desktop/%2", "desktop/%1", "desktop/%0"]
        );
    }

    // AYEAYE-49 — a blocked shell outranks the freshest agent: the first key
    // is the state, and only then whether it is an agent at all.
    #[test]
    fn a_blocked_shell_outranks_a_fresh_agent() {
        let mut cards = vec![
            agent("%1", State::Working, 0),
            asking("%2", "sh", question()),
        ];
        order(&mut cards);
        assert_eq!(ids(&cards), ["desktop/%2", "desktop/%1"]);
    }

    // AYEAYE-49 — a gone session has no age, and sorts after every agent
    // that has one rather than floating to the top: could-not-read must not
    // read as just-spoke.
    #[test]
    fn an_ageless_agent_sorts_after_the_aged_and_before_the_shells() {
        let gone = card("%1", "claude", Some(State::Gone), None, None);
        let mut cards = vec![shell("%0"), gone, agent("%2", State::Waiting, 90_000)];
        order(&mut cards);
        assert_eq!(ids(&cards), ["desktop/%2", "desktop/%1", "desktop/%0"]);
    }

    // AYEAYE-49 — ties keep the pane list's own order, so the board does not
    // reshuffle between two polls that changed nothing.
    #[test]
    fn ties_keep_the_pane_lists_order() {
        let mut cards = vec![
            shell("%5"),
            shell("%2"),
            agent("%3", State::Waiting, 60),
            agent("%4", State::Waiting, 60),
        ];
        order(&mut cards);
        assert_eq!(
            ids(&cards),
            ["desktop/%3", "desktop/%4", "desktop/%5", "desktop/%2"]
        );
    }

    // AYEAYE-49 — the body, field by field: the pane's own fields, then what
    // is known, null where nothing is, and the voice verdict the page greys
    // the talk button by. `"prompt":null` carries no `risk` at all — there is
    // no prompt to classify.
    #[test]
    fn the_body_carries_every_field_the_daemon_sends() {
        let mut with_prompt = agent("%1", State::Waiting, 42);
        with_prompt.last = "done — two bugs".to_string();
        let cards = vec![with_prompt, shell("%0")];
        assert_eq!(
            body(&host(), &cards, true, &notify(), None),
            concat!(
                r#"{"host":"desktop","panes":["#,
                r#"{"id":"desktop/%1","session":"work","name":"editor","cmd":"claude","active":false,"#,
                r#""kind":"claude","agent_id":"abcd1234","state":"waiting","age":42,"last":"done — two bugs","prompt":null,"summary":null,"tree":null},"#,
                r#"{"id":"desktop/%0","session":"work","name":"editor","cmd":"sh","active":false,"#,
                r#""kind":null,"agent_id":null,"state":null,"age":null,"last":"","prompt":null,"summary":null,"tree":null}"#,
                r#"],"voice":true,"notify":["blocked","waiting"]}"#
            )
        );
    }

    // AYEAYE-49 — a blocked card carries its question, in the shape
    // `share/app.html` reads off `/api/prompt`. "Hook range?" names no
    // recognized action, so `risk` lands `desk` by the refusal bias's last
    // rule — a real classifier test lives in `risk`, this one only proves
    // the field rides along on the card.
    #[test]
    fn a_blocked_card_carries_its_question() {
        let cards = vec![asking("%1", "sh", question())];
        let text = body(&host(), &cards, false, &notify(), None);
        assert!(
            text.contains(
                r#""state":"blocked","age":null,"last":"","prompt":{"question":"Hook range?","options":[{"key":"1","label":"Yes"}],"risk":"desk"},"summary":null"#
            ),
            "{text}"
        );
        assert!(
            text.ends_with(r#""voice":false,"notify":["blocked","waiting"]}"#),
            "{text}"
        );
    }

    // And a card whose prompt is recognized as safe: `risk` reads `voice`,
    // proving the field is not pinned to `desk` by accident.
    #[test]
    fn a_blocked_cards_risk_reflects_a_recognized_safe_prompt() {
        let voice_prompt = Prompt {
            question: "Bash command ls -la Do you want to proceed?".to_string(),
            options: vec![Choice {
                key: "1".to_string(),
                label: "Yes".to_string(),
            }],
        };
        let cards = vec![asking("%1", "sh", voice_prompt)];
        let text = body(&host(), &cards, false, &notify(), None);
        assert!(text.contains(r#""risk":"voice""#), "{text}");
    }

    // AYEAYE-49 — a TuiOS that could not be asked is an empty list carrying
    // the reason, never an empty list that reads as "nothing needs you".
    #[test]
    fn a_failed_look_says_so_rather_than_reading_as_nothing_needs_you() {
        assert_eq!(
            body(&host(), &[], false, &notify(), Some("no tuios on PATH")),
            r#"{"host":"desktop","panes":[],"voice":false,"notify":["blocked","waiting"],"error":"no tuios on PATH"}"#
        );
    }

    // The field renders whatever states were passed in, sorted alphabetically
    // rather than in `State`'s declaration order: `Working` sorts before
    // `Blocked` there, but the body must not disagree with
    // `Config::describe`'s startup line about which order the states read in.
    #[test]
    fn the_notify_field_renders_the_passed_states_sorted_alphabetically() {
        let text = body(
            &host(),
            &[],
            false,
            &BTreeSet::from([State::Working, State::Blocked]),
            None,
        );
        assert!(
            text.ends_with(r#""notify":["blocked","working"]}"#),
            "{text}"
        );

        let one = body(&host(), &[], false, &BTreeSet::from([State::Gone]), None);
        assert!(one.ends_with(r#""notify":["gone"]}"#), "{one}");
    }

    #[test]
    fn overview_events_snapshot_changes_and_heartbeat_when_quiet() {
        let mut previous = r#"{"host":"desktop","panes":[],"voice":false}"#.to_string();
        assert_eq!(
            snapshot_event(&previous),
            "event: snapshot\ndata: {\"host\":\"desktop\",\"panes\":[],\"voice\":false}\n\n"
        );
        assert_eq!(
            next_event(
                &mut previous,
                r#"{"host":"desktop","panes":[{"id":"desktop/%1"}],"voice":false}"#.to_string()
            ),
            "event: snapshot\ndata: {\"host\":\"desktop\",\"panes\":[{\"id\":\"desktop/%1\"}],\"voice\":false}\n\n"
        );
        let unchanged = previous.clone();
        assert_eq!(
            next_event(&mut previous, unchanged),
            crate::transcript::PING
        );
    }

    #[test]
    fn merged_overview_and_panes_share_remote_card_ids() {
        let remote = Host {
            name: "laptop".into(),
            panes: vec![r#"{"id":"laptop/%2","session":"work"}"#.into()],
            error: None,
        };
        let overview = merge(
            r#"{"host":"desktop","panes":[{"id":"desktop/%1"}],"voice":true,"notify":["blocked"]}"#,
            std::slice::from_ref(&remote),
        );
        let pane_list = panes(
            r#"{"host":"desktop","panes":[{"id":"desktop/%1"}]}"#,
            &[remote],
        );
        for id in ["desktop/%1", "laptop/%2"] {
            assert!(overview.contains(id), "overview missing {id}: {overview}");
            assert!(pane_list.contains(id), "panes missing {id}: {pane_list}");
        }
        assert!(overview.contains(r#""hosts":[{"host":"desktop"},{"host":"laptop"}]"#));
        assert!(overview.contains(r#""notify":["blocked"]"#));
    }

    #[test]
    fn peer_merge_keeps_remote_risk_and_local_notify_policy() {
        let mut remote = asking("11111111-2222-3333-4444-555555555555", "sh", question());
        remote.risk = Some("confirm".into());
        let remote = Card::from_object(&super::card_object(&remote)).expect("a relayed card");
        let overview = merge(
            r#"{"host":"desktop","panes":[],"voice":true,"notify":["working"]}"#,
            &[Host {
                name: "laptop".into(),
                panes: vec![super::card_object(&remote)],
                error: None,
            }],
        );

        assert!(overview.contains(r#""risk":"confirm""#), "{overview}");
        assert!(overview.contains(r#""notify":["working"]"#), "{overview}");
    }
}
