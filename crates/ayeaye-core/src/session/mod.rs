//! Which agent session a pane is running: what is decided rather than read.

pub mod claude;
pub mod codex;
pub mod status;

use crate::json;

/// How much of a session id is ever shown.
///
/// The daemon reports eight characters and the panel renders them; the whole id
/// is what a file is found by, and it is not what a card is labelled with.
pub const SHORT: usize = 8;

/// The agents this app can read a session out of.
///
/// A closed set on purpose, and the same one the spawn endpoint matches
/// against: a pane running something else resolves to nothing rather than to a
/// guess, and the name never comes from the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Anthropic's `claude`.
    Claude,
    /// OpenAI's `codex`.
    Codex,
}

impl Kind {
    /// The agent a name says, or `None`: [`Kind::as_str`] read back, which is
    /// how a relayed card's `kind` becomes a `Kind` again.
    pub fn of(name: &str) -> Option<Kind> {
        match name {
            "claude" => Some(Kind::Claude),
            "codex" => Some(Kind::Codex),
            _ => None,
        }
    }

    /// The name it goes by, in a response and on the command line alike.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
        }
    }
}

/// The agent session behind one pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Which agent it is, which decides how its transcript is read.
    pub kind: Kind,
    /// The short id, as the panel shows it.
    pub id: String,
    /// Codex UUIDv7 prefixes can repeat across consecutive threads in one pane.
    thread_id: Option<String>,
    /// The transcript on disk: a claude `.jsonl` under its projects directory,
    /// or a codex rollout.
    pub path: String,
}

impl Session {
    /// One session, with its id shortened the way the daemon shortens it.
    ///
    /// By characters rather than bytes. Every id either agent writes is hex and
    /// dashes, so the two agree — and slicing a string by a byte count that
    /// might land inside a character is a panic in a request handler, which is
    /// too high a price for an assumption about somebody else's file format.
    pub fn new(kind: Kind, id: &str, path: &str) -> Session {
        Session {
            kind,
            id: id.chars().take(SHORT).collect(),
            thread_id: (kind == Kind::Codex).then(|| id.to_string()),
            path: path.to_string(),
        }
    }

    /// Shared by the session lookup, stream and history page.
    pub fn id_fields(&self) -> String {
        let mut fields = format!(r#""id":{}"#, json::string(&self.id));
        if let Some(thread) = &self.thread_id {
            fields.push_str(&format!(r#","thread_id":{}"#, json::string(thread)));
        }
        fields
    }
}

/// The body `/api/session` answers with.
///
/// The daemon's shape: `kind` is always present and is `null` when the pane is
/// not an agent, so the panel can tell "not an agent" from "could not look"
/// without a status code. `id` is there only when there is a session.
pub fn session_body(session: Option<&Session>) -> String {
    match session {
        None => "{\"kind\":null}".to_string(),
        Some(session) => format!(
            "{{\"kind\":{},{}}}",
            json::string(session.kind.as_str()),
            session.id_fields(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Session, session_body};

    // AYEAYE-45 — a closed set: a command that is not an agent resolves to
    // nothing rather than to a guess, and `sh` is what a pane whose agent has
    // exited is running.
    #[test]
    fn only_the_two_agents_are_agents() {
        assert_eq!(Kind::of("claude"), Some(Kind::Claude));
        assert_eq!(Kind::of("codex"), Some(Kind::Codex));
        for other in ["sh", "bash", "vim", "Claude", "claude-code", "", "node"] {
            assert_eq!(Kind::of(other), None, "{other} is not an agent");
        }
    }

    // AYEAYE-45 — the panel shows eight characters and finds a file by the
    // whole id. Shortening by bytes would be a panic in a request handler the
    // first time an agent wrote an id this app did not expect.
    #[test]
    fn a_session_is_labelled_with_the_first_eight_characters() {
        let session = Session::new(
            Kind::Claude,
            "0123abcd-dead-beef-0000-111122223333",
            "/home/someone/.claude/projects/x/0123abcd.jsonl",
        );
        assert_eq!(session.id, "0123abcd");
        assert_eq!(
            session.path,
            "/home/someone/.claude/projects/x/0123abcd.jsonl"
        );

        assert_eq!(Session::new(Kind::Codex, "abc", "/p").id, "abc");
        assert_eq!(Session::new(Kind::Codex, "", "/p").id, "");
        // Not an id any agent writes, and not a panic either.
        assert_eq!(Session::new(Kind::Codex, "ααααααααα", "/p").id, "αααααααα");
    }

    // AYEAYE-45 — `kind` is always present so the panel can tell "this pane is
    // not an agent" from "something went wrong" without reading a status code.
    #[test]
    fn a_pane_that_is_not_an_agent_still_answers() {
        assert_eq!(session_body(None), r#"{"kind":null}"#);
        assert_eq!(
            session_body(Some(&Session::new(Kind::Codex, "0123abcd-dead", "/p"))),
            r#"{"kind":"codex","id":"0123abcd","thread_id":"0123abcd-dead"}"#
        );
    }
}
