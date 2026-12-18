//! Drops, as the ntfy topic announces them, and which agent each one came from.
//!
//! A drop carries its sender as ntfy tags (`host:`, `tuios:`, `claude:`).
//! Tags are free text from anyone who can post to the topic, so each one is
//! checked on its own and a tag that does not check out is ignored, not an
//! error: the drop still lands, under whatever identity survived.

use crate::json::{self, Value};
use crate::peer::{HostName, PaneId};

/// A URL a drops setting may name: plain `https://host/path`, with no query,
/// fragment, userinfo or whitespace, because tokens are sent to it and a
/// link is trusted by starting with it.
pub fn plain_https(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|rest| {
        !rest.split('/').next().unwrap_or_default().is_empty()
            && !rest.contains(['?', '#', '@', '\\'])
            && !rest.contains(char::is_whitespace)
    })
}

/// How many drops the store keeps.
pub const CAP: usize = 500;

/// The longest ntfy line read as a drop; a longer one is not a drop.
const MAX_LINE: usize = 16 * 1024;
/// The longest identity tag value kept.
const MAX_TAG: usize = 200;
/// The longest title, message or click link kept, in characters.
const MAX_TEXT: usize = 4000;

/// One drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drop {
    /// ntfy's message id, which is what a reconnect resumes from.
    pub id: String,
    /// When ntfy accepted it, in unix seconds.
    pub time: u64,
    pub title: String,
    pub message: String,
    pub click: Option<String>,
    pub host: Option<String>,
    pub tuios: Option<String>,
    pub claude: Option<String>,
}

/// Which drops a reader wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    All,
    /// Drops with neither an agent nor a Claude session.
    NoAgent,
    Agent(String),
    /// Drops from one Claude session id.
    Session(String),
}

impl Drop {
    /// The TuiOS agent this drop came from, `<host>/<window uuid>`, or nobody.
    pub fn agent(&self) -> Option<String> {
        let host = HostName::new(self.host.as_deref()?).ok()?;
        PaneId::new(host, self.tuios.as_deref()?)
            .ok()
            .map(|id| id.qualified())
    }

    /// The one-line form the store keeps and the API serves.
    pub fn to_json(&self) -> String {
        let optional =
            |value: &Option<String>| value.as_deref().map_or("null".to_string(), json::string);
        format!(
            r#"{{"id":{},"time":{},"title":{},"message":{},"click":{},"host":{},"tuios":{},"claude":{},"agent":{}}}"#,
            json::string(&self.id),
            self.time,
            json::string(&self.title),
            json::string(&self.message),
            optional(&self.click),
            optional(&self.host),
            optional(&self.tuios),
            optional(&self.claude),
            optional(&self.agent()),
        )
    }
}

/// A string member, cut to `MAX_TEXT` characters; anything else is absent.
fn text(value: &Value, name: &str) -> Option<String> {
    value
        .get(name)?
        .text()
        .map(|text| text.chars().take(MAX_TEXT).collect())
}

/// A tag value fit to be an identity: short, not blank, no control characters.
fn identity(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= MAX_TAG && !value.chars().any(char::is_control))
        .then(|| value.to_string())
}

fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// One line of ntfy's JSON stream. Only `message` events are drops; open and
/// keepalive lines, garbage, and messages without an id or time are `None`.
pub fn from_ntfy(line: &str) -> Option<Drop> {
    if line.len() > MAX_LINE {
        return None;
    }
    let value = json::parse(line).ok()?;
    if value.get("event")?.text()? != "message" {
        return None;
    }
    let id = value.get("id")?.text().filter(|id| id_ok(id))?.to_string();
    let time = number(value.get("time")?)?;
    let mut drop = Drop {
        id,
        time,
        title: text(&value, "title").unwrap_or_default(),
        message: text(&value, "message").unwrap_or_default(),
        // Only https links: the click is free text from anyone who can post.
        click: text(&value, "click").filter(|click| click.starts_with("https://")),
        host: None,
        tuios: None,
        claude: None,
    };
    if let Some(Value::List(tags)) = value.get("tags") {
        for tag in tags.iter().filter_map(Value::text) {
            let Some((kind, rest)) = tag.split_once(':') else {
                continue;
            };
            let slot = match kind {
                "host" => &mut drop.host,
                "tuios" => &mut drop.tuios,
                "claude" => &mut drop.claude,
                _ => continue,
            };
            // A host the peer rules refuse is no host, and must not shadow a later good one.
            let value = identity(rest).filter(|v| kind != "host" || HostName::new(v).is_ok());
            if slot.is_none() {
                *slot = value;
            }
        }
    }
    Some(drop)
}

fn number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) if *n >= 0.0 && n.fract() == 0.0 && *n < 1e15 => Some(*n as u64),
        _ => None,
    }
}

/// One stored line (the `to_json` form) read back; anything else is `None`.
pub fn from_record(line: &str) -> Option<Drop> {
    let value = json::parse(line).ok()?;
    let id = value.get("id")?.text().filter(|id| id_ok(id))?.to_string();
    Some(Drop {
        id,
        time: number(value.get("time")?)?,
        title: text(&value, "title")?,
        message: text(&value, "message")?,
        click: text(&value, "click"),
        host: text(&value, "host"),
        tuios: text(&value, "tuios"),
        claude: text(&value, "claude"),
    })
}

/// The newest `limit` drops matching `filter`, as `{"drops":[...]}`, newest
/// first. `lines` is the store, oldest first; malformed lines are skipped.
pub fn newest_first(lines: &str, filter: &Filter, limit: usize) -> String {
    let kept: Vec<String> = lines
        .lines()
        .rev()
        .filter_map(from_record)
        .filter(|drop| match filter {
            Filter::All => true,
            Filter::NoAgent => drop.agent().is_none() && drop.claude.is_none(),
            Filter::Agent(id) => drop.agent().as_deref() == Some(id),
            Filter::Session(id) => drop.claude.as_ref() == Some(id),
        })
        .take(limit)
        .map(|drop| drop.to_json())
        .collect();
    format!(r#"{{"drops":[{}]}}"#, kept.join(","))
}

/// The TuiOS window whose agent runs Claude session `session`, read off
/// `tuios list-agents --all-sessions --json` (`.agents[]` rows with `window_id` and
/// `agent_session_id`). Matches a drop that carried a session but no window.
pub fn window_for_session(list_agents: &str, session: &str) -> Option<String> {
    window_among(&crate::tuios::agents(list_agents).ok()?, session)
}

/// [`window_for_session`] over agents already parsed.
pub fn window_among(agents: &[crate::tuios::Agent], session: &str) -> Option<String> {
    agents
        .iter()
        .find(|agent| agent.agent_session_id.as_deref() == Some(session))
        .and_then(|agent| identity(&agent.window))
}

/// The store text to keep when it holds more than [`CAP`] lines: the newest
/// `CAP`. `None` when it is within the cap and needs no rewrite.
pub fn capped(lines: &str) -> Option<String> {
    let all: Vec<&str> = lines
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    (all.len() > CAP).then(|| {
        let mut kept = all[all.len() - CAP..].join("\n");
        kept.push('\n');
        kept
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"{"id":"abc123","time":1700000000,"event":"message","topic":"drops","title":"drop: note.md","message":"hi\nthere","click":"https://paste.example.com/x.md","tags":["host:desk","tuios:u-1","claude:s-9"]}"#;

    #[test]
    fn a_message_with_all_its_tags() {
        let drop = from_ntfy(FULL).unwrap();
        assert_eq!(drop.id, "abc123");
        assert_eq!(drop.time, 1_700_000_000);
        assert_eq!(drop.message, "hi\nthere");
        assert_eq!(drop.claude.as_deref(), Some("s-9"));
        assert_eq!(drop.agent().as_deref(), Some("desk/u-1"));
        assert_eq!(from_record(&drop.to_json()), Some(drop));
    }

    #[test]
    fn a_real_line_from_the_topic() {
        let line = r#"{"id":"zezu5k3TRLHV","time":1794951114,"expires":1795123914,"event":"message","topic":"drops","title":"drop: clip","message":"test, ignore","tags":["host:cachy-two","claude:789adf50-479a-4340-9bc3-b3cb229072ee"],"click":"https://paste.example.com/L4NNGZ8CYs.txt"}"#;
        let drop = from_ntfy(line).unwrap();
        // No TuiOS tag is no agent; the Claude session still files it.
        assert_eq!(drop.agent(), None);
        assert_eq!(
            drop.claude.as_deref(),
            Some("789adf50-479a-4340-9bc3-b3cb229072ee")
        );
    }

    #[test]
    fn a_message_with_no_tags_has_no_agent() {
        let drop = from_ntfy(r#"{"id":"a","time":5,"event":"message","message":"hi"}"#).unwrap();
        assert_eq!(drop.agent(), None);
        assert_eq!(drop.click, None);
        assert!(drop.to_json().contains(r#""agent":null"#));
        let script = r#"{"id":"b","time":5,"event":"message","click":"javascript:alert(1)"}"#;
        assert_eq!(from_ntfy(script).unwrap().click, None);
    }

    #[test]
    fn other_events_and_garbage_are_not_drops() {
        for line in [
            r#"{"id":"a","time":5,"event":"keepalive","topic":"drops"}"#,
            r#"{"id":"a","time":5,"event":"open","topic":"drops"}"#,
            "not json",
            "",
            r#"{"event":"message"}"#,
            r#"{"id":"bad id","time":5,"event":"message"}"#,
        ] {
            assert_eq!(from_ntfy(line), None, "{line}");
        }
        assert_eq!(from_ntfy(&" ".repeat(MAX_LINE + 1)), None);
    }

    #[test]
    fn garbage_tags_are_ignored_one_by_one() {
        let line = r#"{"id":"a","time":5,"event":"message","tags":[7,"loud","x:y","host:","host:a/b","tuios:u1","host:desk","host:other","tuios:\u0007"]}"#;
        let drop = from_ntfy(line).unwrap();
        assert_eq!(drop.host.as_deref(), Some("desk"));
        assert_eq!(drop.tuios.as_deref(), Some("u1"));
        assert_eq!(drop.agent().as_deref(), Some("desk/u1"));
    }

    #[test]
    fn a_legacy_tmux_tag_is_not_an_agent_and_no_host_means_no_agent() {
        // Drops sent before TuiOS carry a `tmux:` tag; it must stay inert.
        let tmux = r#"{"id":"a","time":5,"event":"message","tags":["host:h","tmux:%1"]}"#;
        assert_eq!(from_ntfy(tmux).unwrap().agent(), None);
        let no_host = r#"{"id":"a","time":5,"event":"message","tags":["tuios:u"]}"#;
        assert_eq!(from_ntfy(no_host).unwrap().agent(), None);
    }

    #[test]
    fn a_session_finds_its_tuios_window() {
        let list = r#"{"agents":[{"window_id":"w-1","session":"a","agent_session_id":"s-1"},{"window_id":"w-2","session":"a","agent_session_id":"s-2"},{"window_id":"w-3","session":"a"}],"success":true}"#;
        assert_eq!(window_for_session(list, "s-2").as_deref(), Some("w-2"));
        assert_eq!(window_for_session(list, "s-9"), None);
        assert_eq!(window_for_session("not json", "s-1"), None);
        assert_eq!(window_for_session(r#"{"agents":[]}"#, "s-1"), None);
    }

    fn store(drops: &[(&str, &[&str])]) -> String {
        drops
            .iter()
            .enumerate()
            .map(|(i, (id, tags))| {
                let tags: Vec<String> = tags.iter().map(|t| json::string(t)).collect();
                let line = format!(
                    r#"{{"id":"{id}","time":{i},"event":"message","tags":[{}]}}"#,
                    tags.join(",")
                );
                from_ntfy(&line).unwrap().to_json() + "\n"
            })
            .collect()
    }

    #[test]
    fn newest_first_filters_and_limits() {
        let lines = store(&[
            ("a", &["host:h", "tuios:w"]),
            ("b", &[]),
            ("c", &["host:h", "tuios:w"]),
            ("d", &["host:h", "claude:s"]),
        ]);
        let ids = |filter, limit| {
            let out = newest_first(&format!("junk\n{lines}"), &filter, limit);
            let value = json::parse(&out).unwrap();
            let Some(Value::List(list)) = value.get("drops") else {
                panic!()
            };
            list.iter()
                .map(|d| d.get("id").unwrap().text().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Filter::All, 10), ["d", "c", "b", "a"]);
        assert_eq!(ids(Filter::All, 2), ["d", "c"]);
        assert_eq!(ids(Filter::NoAgent, 10), ["b"]);
        assert_eq!(ids(Filter::Agent("h/w".into()), 10), ["c", "a"]);
        assert_eq!(ids(Filter::Session("s".into()), 10), ["d"]);
        assert_eq!(newest_first("", &Filter::All, 5), r#"{"drops":[]}"#);
    }

    #[test]
    fn the_cap_keeps_the_newest() {
        let within = "a\n".repeat(CAP);
        assert_eq!(capped(&within), None);
        let over: String = (0..CAP + 3).map(|i| format!("{i}\n")).collect();
        let kept = capped(&over).unwrap();
        assert_eq!(kept.lines().count(), CAP);
        assert_eq!(kept.lines().next(), Some("3"));
        assert_eq!(kept.lines().last(), Some(&*(CAP + 2).to_string()));
    }
}
