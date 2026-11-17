//! TuiOS's own answers, read: `--version`, `list-agents --json`,
//! `list-attention --json`, and what they add up to on the overview.
//!
//! Text in, structs out. The shell runs `tuios`; this only reads what it said.

use crate::json::{self, Value};
use crate::overview::Card;
use crate::peer::{HostName, PaneId};
use crate::session::Kind;
use crate::session::status::State;
use crate::tmux::Pane;

/// The TuiOS release this build was written against.
pub const PINNED: &str = "0.13.3";

/// The version out of `tuios --version` output
/// ("tuios version 0.13.3 [pure-Go backend]\n..."), or `None` if the first line
/// does not say one.
pub fn version(text: &str) -> Option<&str> {
    let rest = text.lines().next()?.trim().strip_prefix("tuios version ")?;
    rest.split_whitespace().next()
}

/// A link to another agent pane: parent or root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub session: String,
    pub window: String,
}

/// One agent pane, as `tuios list-agents` reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    /// The window id, a full uuid.
    pub window: String,
    pub session: String,
    pub name: String,
    /// TuiOS's word: none|working|needs_input|idle|done|errored|unknown|limit_reached.
    pub state: String,
    pub last_state: String,
    /// ""|approval|question|auth.
    pub blocked_by: String,
    pub needs_you: bool,
    pub ready: bool,
    pub message: String,
    pub cwd: String,
    /// `harness_id`.
    pub harness: String,
    /// `None` when TuiOS has no session id for it yet.
    pub agent_session_id: Option<String>,
    pub parent: Option<Link>,
    pub root: Option<Link>,
    /// Ordered (key, text) pairs; members whose value is not a string are left out.
    pub meta: Vec<(String, String)>,
    pub focused: bool,
}

/// One item of `tuios list-attention`.
#[derive(Debug, Clone, PartialEq)]
pub struct Attention {
    pub id: String,
    pub kind: String,
    pub window: String,
    pub session: String,
    pub name: String,
    pub harness: String,
    pub summary: String,
    pub parent: Option<Link>,
    pub root: Option<Link>,
}

fn text(v: &Value, name: &str) -> String {
    v.get(name).and_then(Value::text).unwrap_or("").to_string()
}

fn flag(v: &Value, name: &str) -> bool {
    v.get(name).is_some_and(Value::truthy)
}

fn link(v: &Value, name: &str) -> Option<Link> {
    let l = v.get(name)?;
    let (session, window) = (text(l, "session"), text(l, "window"));
    (!session.is_empty() && !window.is_empty()).then_some(Link { session, window })
}

/// The envelope check shared by both lists: JSON, `success` not false, and the
/// array under `key`.
pub(crate) fn list<'a>(
    text: &str,
    key: &str,
    parsed: &'a mut Option<Value>,
) -> Result<&'a [Value], String> {
    let value = json::parse(text).map_err(|e| format!("tuios output is not JSON: {e:?}"))?;
    if value.get("success").is_some_and(|s| !s.truthy()) {
        let said = value
            .get("message")
            .and_then(Value::text)
            .unwrap_or("no message");
        return Err(format!("tuios said it failed: {said}"));
    }
    match parsed.insert(value).get(key) {
        Some(Value::List(items)) => Ok(items),
        _ => Err(format!("tuios output has no `{key}` array")),
    }
}

/// Read `tuios list-agents --json`. An agent object missing `window_id` or
/// `session` is skipped, not guessed; unknown fields are ignored.
pub fn agents(text: &str) -> Result<Vec<Agent>, String> {
    let mut slot = None;
    Ok(list(text, "agents", &mut slot)?
        .iter()
        .filter_map(|a| {
            let (window, session) = (self::text(a, "window_id"), self::text(a, "session"));
            if window.is_empty() || session.is_empty() {
                return None;
            }
            let meta = match a.get("meta") {
                Some(Value::Map(members)) => members
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.text()?.to_string())))
                    .collect(),
                _ => Vec::new(),
            };
            Some(Agent {
                window,
                session,
                name: self::text(a, "name"),
                state: self::text(a, "state"),
                last_state: self::text(a, "last_state"),
                blocked_by: self::text(a, "blocked_by"),
                needs_you: flag(a, "needs_you"),
                ready: flag(a, "ready"),
                message: self::text(a, "message"),
                cwd: self::text(a, "cwd"),
                harness: self::text(a, "harness_id"),
                agent_session_id: Some(self::text(a, "agent_session_id")).filter(|s| !s.is_empty()),
                parent: link(a, "parent"),
                root: link(a, "root"),
                meta,
                focused: flag(a, "focused"),
            })
        })
        .collect())
}

/// Read `tuios list-attention --json`. An item missing `window` is skipped.
pub fn attention(text: &str) -> Result<Vec<Attention>, String> {
    let mut slot = None;
    Ok(list(text, "items", &mut slot)?
        .iter()
        .filter_map(|a| {
            let window = self::text(a, "window");
            if window.is_empty() {
                return None;
            }
            Some(Attention {
                id: self::text(a, "id"),
                kind: self::text(a, "kind"),
                window,
                session: self::text(a, "session"),
                name: self::text(a, "name"),
                harness: self::text(a, "harness"),
                summary: self::text(a, "summary"),
                parent: link(a, "parent"),
                root: link(a, "root"),
            })
        })
        .collect())
}

/// Whether a pane id (the part after "host/") is a TuiOS window id (a uuid,
/// 8-4-4-4-12 hex) rather than a tmux `%N`.
pub fn is_window_id(pane: &str) -> bool {
    let groups: Vec<&str> = pane.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// TuiOS's state word as the overview's state; `None` for "none" and anything
/// unrecognized.
fn word(state: &str) -> Option<State> {
    match state {
        "needs_input" | "errored" => Some(State::Blocked),
        "working" => Some(State::Working),
        "idle" | "done" | "limit_reached" => Some(State::Waiting),
        _ => None,
    }
}

/// TuiOS's state as the overview's: `unknown` falls back to `last_state`, and
/// to `Gone` if that says nothing either; `none` is no state at all.
pub fn state(agent: &Agent) -> Option<State> {
    match agent.state.as_str() {
        "none" => None,
        "unknown" => Some(word(&agent.last_state).unwrap_or(State::Gone)),
        s => Some(word(s).unwrap_or(State::Gone)),
    }
}

/// Whether the agent is blocked: asking, errored, or unknown-but-last-seen so.
pub fn needs_input(agent: &Agent) -> bool {
    state(agent) == Some(State::Blocked)
}

/// The claude session id behind this agent, when it is a claude-code agent
/// that TuiOS has an id for.
pub fn claude_session_id(agent: &Agent) -> Option<&str> {
    (agent.harness == "claude-code")
        .then_some(agent.agent_session_id.as_deref())
        .flatten()
        .filter(|id| !id.is_empty())
}

/// The pane for one TuiOS agent on this host, or `None` if its window id
/// cannot be a pane id.
pub fn pane(host: &HostName, agent: &Agent) -> Option<Pane> {
    Some(Pane {
        id: PaneId::new(host.clone(), &agent.window).ok()?,
        session: agent.session.clone(),
        window: String::new(),
        name: agent.name.clone(),
        cmd: agent.harness.clone(),
        active: agent.focused,
    })
}

/// The overview card for one TuiOS agent on this host, or `None` if its window
/// id cannot be a pane id.
pub fn card(host: &HostName, agent: &Agent) -> Option<Card> {
    let kind = match agent.harness.as_str() {
        "claude-code" => Some(Kind::Claude),
        "codex" => Some(Kind::Codex),
        _ => None,
    };
    Some(Card {
        pane: pane(host, agent)?,
        kind,
        agent_id: agent.agent_session_id.clone(),
        state: state(agent),
        age: None,
        last: agent.message.clone(),
        prompt: None,
        risk: None,
        summary: None,
        tree: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENTS: &str = include_str!("../../../tests/fixtures/tuios/list-agents.json");
    const ATTENTION: &str = include_str!("../../../tests/fixtures/tuios/list-attention.json");
    const PARENT: &str = "9cf206ec-841c-4920-a020-a4c7305d5bd0";

    fn agent(state: &str, last: &str) -> Agent {
        Agent {
            window: PARENT.into(),
            session: "s".into(),
            name: "n".into(),
            state: state.into(),
            last_state: last.into(),
            blocked_by: String::new(),
            needs_you: false,
            ready: false,
            message: String::new(),
            cwd: String::new(),
            harness: "codex".into(),
            agent_session_id: None,
            parent: None,
            root: None,
            meta: vec![],
            focused: false,
        }
    }

    #[test]
    fn reads_parent_and_child() {
        let all = agents(AGENTS).unwrap();
        assert_eq!(all.len(), 2);
        let (p, c) = (&all[0], &all[1]);
        assert_eq!((p.name.as_str(), p.window.as_str()), ("parent", PARENT));
        assert_eq!((p.parent.clone(), p.root.clone()), (None, None));
        assert_eq!(p.agent_session_id, None);
        assert_eq!(p.harness, "claude-code");
        assert!(p.ready && !p.needs_you);
        assert!(p.meta.is_empty());
        assert_eq!(c.name, "child");
        assert_eq!(c.parent.as_ref().unwrap().window, PARENT);
        assert_eq!(c.root.as_ref().unwrap().window, PARENT);
        assert_eq!(c.parent.as_ref().unwrap().session, "probe");
        assert_eq!(
            (c.state.as_str(), c.blocked_by.as_str()),
            ("needs_input", "question")
        );
        assert!(c.needs_you);
        assert!(c.message.starts_with("answer: Do you prefer"));
        assert_eq!(state(c), Some(State::Blocked));
    }

    #[test]
    fn reads_attention() {
        let items = attention(ATTENTION).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, "question");
        assert_eq!(items[0].window, "e9eea3f1-77e6-4d38-b8ba-b7e6b31c42c9");
        assert_eq!(items[0].parent.as_ref().unwrap().window, PARENT);
        assert_eq!(items[0].root.as_ref().unwrap().window, PARENT);
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        assert!(agents("not json").unwrap_err().contains("not JSON"));
        let e = agents(r#"{"success":false,"message":"x"}"#).unwrap_err();
        assert!(e.contains("failed") && e.contains('x'));
        assert!(
            agents(r#"{"success":true}"#)
                .unwrap_err()
                .contains("agents")
        );
        assert!(attention("[").is_err());
        assert!(
            attention(r#"{"success":true}"#)
                .unwrap_err()
                .contains("items")
        );
        // An agent with no window id is skipped, not guessed.
        assert!(
            agents(r#"{"agents":[{"session":"s"}]}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn meta_keeps_order_and_text_only() {
        let a = agents(
            r#"{"agents":[{"window_id":"w","session":"s","meta":{"b":"1","a":"2","n":3}}]}"#,
        )
        .unwrap();
        assert_eq!(
            a[0].meta,
            vec![("b".into(), "1".into()), ("a".into(), "2".into())]
        );
    }

    #[test]
    fn state_table() {
        for (s, last, want) in [
            ("needs_input", "", Some(State::Blocked)),
            ("errored", "", Some(State::Blocked)),
            ("working", "", Some(State::Working)),
            ("idle", "", Some(State::Waiting)),
            ("done", "", Some(State::Waiting)),
            ("limit_reached", "", Some(State::Waiting)),
            ("unknown", "working", Some(State::Working)),
            ("unknown", "needs_input", Some(State::Blocked)),
            ("unknown", "unknown", Some(State::Gone)),
            ("unknown", "none", Some(State::Gone)),
            ("unknown", "", Some(State::Gone)),
            ("none", "idle", None),
            ("mystery", "", Some(State::Gone)),
        ] {
            assert_eq!(state(&agent(s, last)), want, "{s}/{last}");
        }
    }

    #[test]
    fn blocked_agents_need_input() {
        for (s, last, want) in [
            ("needs_input", "", true),
            ("errored", "", true),
            ("unknown", "needs_input", true),
            ("working", "", false),
            ("unknown", "idle", false),
        ] {
            assert_eq!(needs_input(&agent(s, last)), want, "{s}/{last}");
        }
    }

    #[test]
    fn window_ids() {
        assert!(is_window_id(PARENT));
        assert!(!is_window_id("%7"));
        assert!(!is_window_id(""));
        assert!(!is_window_id("9cf206ec-841c-4920-a020-a4c7305d5bd")); // one short
        assert!(!is_window_id("9cf206ec-841c-4920-a020-a4c7305d5bdg")); // not hex
    }

    #[test]
    fn version_of_real_output() {
        let out = "tuios version 0.13.3 [pure-Go backend]\ncommit abc\n";
        assert_eq!(version(out), Some(PINNED));
        assert_eq!(version("hello"), None);
        assert_eq!(version(""), None);
    }

    #[test]
    fn card_id_is_host_slash_uuid() {
        let host = HostName::new("box").unwrap();
        let all = agents(AGENTS).unwrap();
        let card = card(&host, &all[1]).unwrap();
        assert_eq!(card.pane.id.qualified(), format!("box/{PARENT_CHILD}"));
        assert_eq!(card.kind, Some(Kind::Claude));
        assert_eq!(card.state, Some(State::Blocked));
        assert_eq!(card.pane.name, "child");
    }

    const PARENT_CHILD: &str = "e9eea3f1-77e6-4d38-b8ba-b7e6b31c42c9";
}
