//! What Butler holds while it waits on the user: one pending thing, never more.
//!
//! A write is proposed as data ([`Write`]), read back, and held in the
//! [`Slot`] until the user answers. Only [`Slot::confirm`] turns it into a
//! [`Confirmed`], and whatever performs a write takes a `Confirmed`, so no
//! write runs without a matching confirmation that has not expired.
//!
//! The answer is a closed grammar ([`reply`]): a pending confirmation is
//! settled by these words alone and never by the router.
//!
//! Times are milliseconds since the UNIX epoch, handed in by the caller; this
//! crate reads no clock.

use crate::route::{self, Target};
use crate::session::status::State;

/// How long a confirmation waits before it lapses.
pub const TTL_MS: u64 = 60_000;

/// A spoken answer to a pending confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
    /// "Start a new one", answering a hand-off's choice of agent.
    NewAgent,
}

// The "go" family ("go", "go ahead") is left out on purpose: a misheard "no"
// comes back as "go".
const YES: &[&str] = &[
    "yes",
    "yeah",
    "yep",
    "yup",
    "sure",
    "confirm",
    "send it",
    "do it",
    "yes please",
    "yes send it",
];
const NO: &[&str] = &[
    "no",
    "nope",
    "cancel",
    "stop",
    "dont",
    "do not",
    "never mind",
    "nevermind",
    "forget it",
    "abort",
    "no thanks",
    "dont send it",
];

// Bare "new" is left out on purpose: a misheard "no" comes back as "new".
const NEW_AGENT: &[&str] = &[
    "new one",
    "a new one",
    "new agent",
    "a new agent",
    "start a new one",
    "start a new agent",
    "start one",
    "fresh one",
    "a fresh one",
];

/// `text` as lowercase words joined by single spaces: apostrophes dropped,
/// every other non-alphanumeric a break. The one normaliser for spoken text.
pub fn words(text: &str) -> String {
    let lower = text.to_lowercase().replace(['\'', '\u{2019}'], "");
    let spaced: String = lower
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The whole utterance as a yes, a no or a "new one" (a hand-off's start of a
/// new agent), or `None` when it is anything else.
pub fn reply(text: &str) -> Option<Reply> {
    let said = words(text);
    if YES.contains(&said.as_str()) {
        Some(Reply::Yes)
    } else if NO.contains(&said.as_str()) {
        Some(Reply::No)
    } else if NEW_AGENT.contains(&said.as_str()) {
        Some(Reply::NewAgent)
    } else {
        None
    }
}

/// One branch a clean-up deletes: the main checkout of its repository, the branch, the tip it was seen at, and the worktree holding it, if any. `finished` marks a squash-merged branch git cannot prove merged: its ticket is done, and it is deleted by pinned sha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prune {
    pub repo: String,
    pub branch: String,
    pub sha: String,
    pub worktree: Option<String>,
    pub finished: bool,
}

/// One agent a clean-up closes, as it stood when proposed: its qualified pane id, how it reads aloud, its state, seconds since anything happened in it and the session in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idle {
    pub pane: String,
    pub to: String,
    pub state: Option<State>,
    pub age: Option<u64>,
    /// The card's `agent_id` (the session in the pane) when proposed: a different one at the yes is another agent.
    pub agent: Option<String>,
}

/// The overview card field naming the session in a pane: what `Idle::agent` holds.
pub const AGENT_ID: &str = "agent_id";

/// A write Butler may perform once confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Write {
    /// Type `text` into the pane `pane` (a qualified pane id) and submit it.
    /// `to` is how the pane reads aloud; `relay` when the user named a
    /// file-only helper and this goes to its parent instead. `state` is the
    /// pane's when it was proposed, for the readback.
    Tell {
        pane: String,
        to: String,
        text: String,
        relay: bool,
        state: Option<State>,
    },
    /// Start `agent` in the checkout `dir` with `prompt` as its opening message.
    /// `place` is how the directory reads aloud; `summary` is what is spoken of the prompt.
    Spawn {
        dir: String,
        agent: String,
        place: String,
        prompt: String,
        summary: String,
    },
    /// Anything Butler cannot do itself, handed to an agent: `pane` is the
    /// running agent's (qualified pane id, how it reads aloud) when there is
    /// one, else only a new `agent` in `dir` is offered. The user picks which.
    Handoff {
        pane: Option<(String, String)>,
        dir: String,
        agent: String,
        place: String,
        prompt: String,
        summary: String,
    },
    /// Append `idea` as a dated line to the blog ideas file `file`.
    BlogIdea { file: String, idea: String },
    /// Post `text` to the ntfy topic at `url`; `full` when it is read back
    /// whole (it was Butler's own earlier reply, not clipped user words).
    Notify {
        url: String,
        text: String,
        full: bool,
    },
    /// Upload `text` as a note to the paste server `paste` and push its link
    /// to the ntfy `topic`; the `_token` fields are the token files.
    Push {
        text: String,
        full: bool,
        paste: String,
        paste_token: String,
        topic: String,
        ntfy_token: String,
    },
    /// Move the issue `key` (titled `title`, now at status `from`) to status
    /// `to`, recording `note` on the move.
    Move {
        key: String,
        title: String,
        from: String,
        to: String,
        note: String,
    },
    /// Make a backlog ticket titled `title` in project `project` (named
    /// `project_name` aloud), labelled `label`, with `spec` as its body, at `priority`, in `milestone` if any.
    Capture {
        project: String,
        project_name: String,
        title: String,
        label: String,
        spec: String,
        priority: String,
        milestone: Option<String>,
    },
    /// Change one thing on issue `key` (titled `title`) by running cliban with
    /// `args`; `change` is how the change reads aloud, old value to new.
    Edit {
        key: String,
        title: String,
        change: String,
        args: Vec<String>,
        /// The words asked for more than one kind of change; only this one is
        /// proposed, and the readback says so.
        one_at_a_time: bool,
    },
    /// Close the agent pane `pane` (a qualified pane id, read aloud as `to`),
    /// which was last `state` and last said `last`.
    StopAgent {
        pane: String,
        to: String,
        state: String,
        last: String,
    },
    /// Close the idle agent panes `agents` (as they stood when proposed) and delete `prunes`, nothing outside `root`; `place` is the scope aloud and `summary` the whole list as read back.
    CleanUp {
        place: String,
        root: String,
        agents: Vec<Idle>,
        prunes: Vec<Prune>,
        summary: String,
    },
    /// Press `key` (an `/api/answer` key name) in the pane `pane` (a qualified
    /// pane id); `to` is how the pane reads aloud and `said` how the answer
    /// does. `question` is the prompt it answers, `None` for a bare key press;
    /// `prompt` is that prompt's TuiOS id, `None` for bare keys.
    Answer {
        pane: String,
        to: String,
        key: String,
        said: String,
        question: Option<String>,
        prompt: Option<String>,
    },
}

pub fn agent_label(agent: &str) -> &str {
    match agent {
        "codex" => "Codex",
        "claude" => "Claude",
        _ => agent,
    }
}

impl Write {
    /// The confirmation card's heading.
    pub fn title(&self) -> String {
        match self {
            Write::Tell { to, .. } => format!("Send to the {to}"),
            Write::Spawn { agent, place, .. } => format!("Start {} in {place}", agent_label(agent)),
            Write::Handoff {
                pane: Some((_, to)),
                ..
            } => format!("Hand off to the {to}"),
            Write::Handoff { agent, place, .. } => format!("Start a {agent} in {place}"),
            Write::BlogIdea { .. } => "Save a blog idea".to_string(),
            Write::Notify { .. } | Write::Push { .. } => "Push to your phone".to_string(),
            Write::Move { key, to, .. } => format!("Move {key} to {to}"),
            Write::Capture { project_name, .. } => format!("New ticket in {project_name}"),
            Write::Edit { key, .. } => format!("Change {key}"),
            Write::StopAgent { to, .. } => format!("Close the {to}"),
            Write::CleanUp { place, .. } => format!("Clean up {place}"),
            Write::Answer { to, .. } => format!("Answer the {to}"),
        }
    }

    /// Exactly what will be written.
    pub fn body(&self) -> &str {
        match self {
            Write::Tell { text, .. } => text,
            Write::Spawn { prompt, .. } | Write::Handoff { prompt, .. } => prompt,
            Write::BlogIdea { idea, .. } => idea,
            Write::Notify { text, .. } | Write::Push { text, .. } => text,
            Write::Move { title, .. } | Write::Capture { title, .. } => title,
            Write::Edit { change, .. } => change,
            Write::StopAgent { last, .. } => last,
            Write::CleanUp { summary, .. } => summary,
            Write::Answer { said, .. } => said,
        }
    }
}

/// What Butler is waiting on.
///
/// A new variant needs one match arm wherever `Pending` is destructured (the
/// compiler lists them). [`Slot`]'s hold, clear, current and every
/// cancellation are variant-agnostic; [`Slot::confirm`] only ever yields a
/// `Confirm`, and a `Clarify` is answered by [`route::choose`], never by
/// [`reply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    Confirm { id: String, write: Write },
    Clarify(Clarification),
}

/// The question Butler asked, and the request it will finish once answered:
/// `intent` and the user's original `text`. `options` are the two targets
/// offered, best first (empty for an open folder question); `heard` is the misheard name, when there was one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clarification {
    pub intent: String,
    pub text: String,
    pub options: Vec<Target>,
    pub heard: Option<String>,
}

impl Clarification {
    /// "Did you mean A, or B?", prefixed with what was heard when it was a name.
    /// Two options that sound alike are told apart by their kinds.
    pub fn question(&self) -> String {
        if self.intent == route::SPAWN_AGENT && self.options.is_empty() {
            return "I still need the folder name or path. Which one should I use?".into();
        }
        let mut said = self.options.iter().map(route::spoken).collect::<Vec<_>>();
        if let [a, b] = &said[..]
            && route::normalise(a) == route::normalise(b)
        {
            said = self
                .options
                .iter()
                .zip(&said)
                .map(|(o, name)| format!("the {name} {}", o.kind))
                .collect();
        }
        let ask = format!("Did you mean {}?", said.join(", or "));
        match &self.heard {
            Some(h) => format!("I heard \"{h}\". {ask}"),
            None => ask,
        }
    }
}

/// A write the user said yes to, and how they said it. Only [`Slot::confirm`]
/// makes one.
#[derive(Debug)]
pub struct Confirmed(Write, Reply);

impl Confirmed {
    pub fn write(&self) -> &Write {
        &self.0
    }

    /// The user's pick: a plain yes, or a new agent over the running one.
    pub fn reply(&self) -> Reply {
        self.1
    }
}

/// The one pending thing, and when it lapses.
#[derive(Debug, Default)]
pub struct Slot {
    held: Option<(Pending, u64)>,
}

impl Slot {
    /// Hold `pending` until `expires_at`, replacing whatever was held.
    pub fn hold(&mut self, pending: Pending, expires_at: u64) {
        self.held = Some((pending, expires_at));
    }

    /// Drop whatever is held; whether anything was.
    pub fn clear(&mut self) -> bool {
        self.held.take().is_some()
    }

    /// What is held and when it lapses, dropping it first if it already has.
    pub fn current(&mut self, now: u64) -> Option<(&Pending, u64)> {
        if self.held.as_ref().is_some_and(|(_, at)| *at <= now) {
            self.held = None;
        }
        self.held.as_ref().map(|(p, at)| (p, *at))
    }

    /// The held write, if it is the confirmation called `id` and has not
    /// lapsed, carrying the user's `reply`. Taken either way it matches: a
    /// confirmation runs once.
    pub fn confirm(&mut self, id: &str, now: u64, reply: Reply) -> Option<Confirmed> {
        match self.current(now) {
            Some((Pending::Confirm { id: held, .. }, _)) if held == id => {}
            _ => return None,
        }
        match self.held.take()? {
            (Pending::Confirm { write, .. }, _) => Some(Confirmed(write, reply)),
            (Pending::Clarify(_), _) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tell() -> Pending {
        Pending::Confirm {
            id: "c1".into(),
            write: Write::Tell {
                pane: "desk/%1".into(),
                to: "codex agent".into(),
                text: "run the tests".into(),
                relay: false,
                state: None,
            },
        }
    }

    #[test]
    fn the_grammar_is_closed() {
        for yes in ["yes", "Yes.", "yes, send it!", "YEP", "do it"] {
            assert_eq!(reply(yes), Some(Reply::Yes), "{yes}");
        }
        for no in [
            "no",
            "No!",
            "cancel",
            "don't",
            "Don\u{2019}t send it",
            "never mind",
        ] {
            assert_eq!(reply(no), Some(Reply::No), "{no}");
        }
        for new in [
            "new one",
            "A new one.",
            "new agent",
            "a new agent",
            "start a new one",
            "start a new agent",
            "start one",
            "fresh one",
            "a fresh one",
        ] {
            assert_eq!(reply(new), Some(Reply::NewAgent), "{new}");
        }
        for other in [
            "go",
            "go ahead",
            "new",
            "",
            "  ",
            "yes and also tell it to stop",
            "no the other agent",
            "how's sdf kit going",
        ] {
            assert_eq!(reply(other), None, "{other}");
        }
    }

    #[test]
    fn only_the_matching_unexpired_confirmation_confirms_and_only_once() {
        let mut slot = Slot::default();
        slot.hold(tell(), 1_000);
        assert!(slot.confirm("c2", 10, Reply::Yes).is_none());
        let done = slot
            .confirm("c1", 999, Reply::Yes)
            .expect("matching and in time");
        assert_eq!(done.write().body(), "run the tests");
        assert!(slot.confirm("c1", 999, Reply::Yes).is_none());
        assert!(slot.current(0).is_none());
    }

    #[test]
    fn the_confirmation_carries_the_users_pick() {
        let mut slot = Slot::default();
        slot.hold(tell(), 1_000);
        let done = slot.confirm("c1", 5, Reply::NewAgent).expect("in time");
        assert_eq!(done.reply(), Reply::NewAgent);
    }

    #[test]
    fn a_lapsed_or_cleared_confirmation_confirms_nothing() {
        let mut slot = Slot::default();
        slot.hold(tell(), 1_000);
        assert!(slot.confirm("c1", 1_000, Reply::Yes).is_none());
        assert!(slot.current(0).is_none(), "lapsed is dropped");

        slot.hold(tell(), 1_000);
        assert_eq!(slot.current(5).map(|(_, at)| at), Some(1_000));
        assert!(slot.current(1_000).is_none());

        slot.hold(tell(), 1_000);
        assert!(slot.clear());
        assert!(!slot.clear());
        assert!(slot.confirm("c1", 5, Reply::Yes).is_none());
    }

    #[test]
    fn the_card_shows_the_recipient_and_the_exact_text() {
        let Pending::Confirm { write, .. } = tell() else {
            unreachable!()
        };
        assert_eq!(write.title(), "Send to the codex agent");
        assert_eq!(write.body(), "run the tests");
    }

    #[test]
    fn a_spawn_card_shows_where_and_the_full_prompt() {
        let write = Write::Spawn {
            dir: "/home/a/dev/gyroid".into(),
            agent: "codex".into(),
            place: "gyroid".into(),
            prompt: "Add a gyroid primitive. Keep it small.".into(),
            summary: "Add a gyroid primitive.".into(),
        };
        assert_eq!(write.title(), "Start Codex in gyroid");
        assert_eq!(write.body(), "Add a gyroid primitive. Keep it small.");
    }

    fn clarify(heard: Option<&str>) -> Clarification {
        Clarification {
            intent: "status".into(),
            text: "how's sdf kid".into(),
            options: vec![
                Target::project("SDFKIT", "SDF Kit"),
                Target::service("immich"),
            ],
            heard: heard.map(Into::into),
        }
    }

    #[test]
    fn the_question_offers_both_and_says_what_was_heard() {
        assert_eq!(clarify(None).question(), "Did you mean SDF Kit, or immich?");
        assert_eq!(
            clarify(Some("sdf kid")).question(),
            "I heard \"sdf kid\". Did you mean SDF Kit, or immich?"
        );
    }

    #[test]
    fn two_options_that_sound_alike_are_told_apart_by_kind() {
        let mut c = clarify(None);
        c.options = vec![
            Target::service("deadwood"),
            Target::project("DEAD", "Deadwood"),
        ];
        assert_eq!(
            c.question(),
            "Did you mean the deadwood service, or the Deadwood project?"
        );
    }

    #[test]
    fn a_clarification_is_never_confirmed_and_lapses() {
        let mut slot = Slot::default();
        slot.hold(Pending::Clarify(clarify(None)), 1_000);
        assert!(slot.confirm("c1", 5, Reply::Yes).is_none());
        assert!(matches!(
            slot.current(5),
            Some((Pending::Clarify(_), 1_000))
        ));
        assert!(slot.current(1_000).is_none());
    }
}
