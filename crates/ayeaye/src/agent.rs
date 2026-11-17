//! Starting an agent, and stopping one: the parts that touch the machine.
//!
//! Every decision here comes from `ayeaye_core::agent` — which agents exist,
//! what the session is called, what tuios is asked, and what
//! each refusal says. What is left is the effects: reading a request body,
//! looking at a directory, running tmux, and turning the answer into a status
//! and a body.
//!
//! Both endpoints are POSTs, which matters more than it looks: the CSRF gate in
//! `server.rs` exempts GET and HEAD, so it is only safe while every write is a
//! POST. These two are the first writes this binary has, and they keep that
//! true.

use ayeaye_core::agent::{self, refused};
use ayeaye_core::http::refused as bad_request;
use ayeaye_core::json;
use ayeaye_core::peer::{HostName, Peer};

use crate::config::Settings;
use crate::tmux::Trouble;
use crate::tuios::{self, Named};

/// A status code and the body that goes with it.
///
/// The shape the daemon answers in: `400 {"error": ...}` for anything refused,
/// `200` for anything done. Not an axum `Response`, so the whole of both
/// endpoints can be driven by a test that never opens a socket — and so this
/// file names no HTTP type at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// The HTTP status.
    pub status: u16,
    /// The JSON body.
    pub body: String,
}

impl Answered {
    /// Refused, with the reason the panel will show.
    fn refused(said: impl AsRef<str>) -> Answered {
        Answered {
            status: 400,
            body: json::error(said.as_ref()),
        }
    }

    /// Done.
    fn done(body: impl Into<String>) -> Answered {
        Answered {
            status: 200,
            body: body.into(),
        }
    }
}

/// Start an agent in TuiOS, and say which pane it is.
///
/// `{"dir": …, "agent": …, "prompt": …, "host": …, "parent": …}`, the last three
/// optional. With a `parent` (a listed TuiOS agent's qualified id) the new agent is
/// delegated under it.
pub async fn spawn(settings: &Settings, body: &[u8]) -> Answered {
    let Some(request) = Request::read(body) else {
        return Answered::refused(bad_request::BAD_JSON);
    };

    let here = match this_machine(settings, request.field("host")) {
        Ok(here) => here,
        Err(refusal) => return refusal,
    };
    let Some(agent) = agent::agent(request.field("agent").unwrap_or_default()) else {
        return Answered::refused(refused::UNKNOWN_AGENT);
    };
    let dir = request.field("dir").unwrap_or_default();
    if dir.is_empty() || !is_dir(dir).await {
        return Answered::refused(refused::NO_SUCH_DIRECTORY);
    }

    // Before TuiOS is asked for anything: a refusal after the pane exists would
    // leave an empty pane behind for a request that failed.
    let prompt = match agent::prompt(request.field("prompt").unwrap_or_default()) {
        Ok(prompt) => prompt,
        Err(said) => return Answered::refused(said),
    };
    let parent = request.field("parent").filter(|parent| !parent.is_empty());
    if parent.is_some() && prompt.is_empty() {
        return Answered::refused(refused::EMPTY_TASK);
    }

    let session = agent::session_name(dir, tmux_yaml(dir).await.as_deref());
    let started = match parent {
        None => {
            settings
                .tuios
                .start_agent(agent, &session, dir, None, &prompt)
                .await
        }
        Some(named) => match tuios::resolve(settings, named).await {
            Named::Window(Ok(Some(parent))) => {
                settings.tuios.delegate(&parent, agent, dir, &prompt).await
            }
            Named::Window(Err(trouble)) => return Answered::refused(trouble.to_string()),
            Named::Elsewhere(host) => {
                return Answered::refused(refused::not_reachable_yet(&host));
            }
            Named::Window(Ok(None)) | Named::NotWindow(..) | Named::Unroutable => {
                return Answered::refused(refused::NO_SUCH_PANE);
            }
        },
    };
    let started = match started {
        Ok(started) => started,
        Err(trouble) => return Answered::refused(trouble.to_string()),
    };
    // The pane exists, ready or blocked, so the answer names it either way.
    let Ok(pane) = ayeaye_core::peer::PaneId::new(here.clone(), &started.window) else {
        return Answered::refused(format!(
            "tuios made an unusable window id {:?}",
            started.window
        ));
    };

    // Starting an agent somewhere is the strongest possible signal that this
    // is one of your projects, so it is what teaches the picker — the daemon's
    // own placement, after the start and before the body. The directory goes
    // exactly as the request spelled it; `store::key_for` is the one place
    // that decides what the row is called.
    note_pick(settings, dir).await;

    // The session tuios reports, which for a delegation is the parent's.
    Answered::done(agent::started_body(
        &pane,
        &started.session,
        started.created_session,
        agent,
        started.waits.as_deref(),
    ))
}

/// Start work on one ticket: claim its open TuiOS task card with a new agent,
/// or else make a worktree for it. One call, one TuiOS action.
///
/// `{"key": "PROJ-12", "dir": "/abs/repo"}`.
pub async fn start(settings: &Settings, body: &[u8]) -> Answered {
    let Some(request) = Request::read(body) else {
        return Answered::refused(bad_request::BAD_JSON);
    };
    let key = request.field("key").unwrap_or_default();
    if !ayeaye_core::board::is_issue_key(key) {
        return Answered::refused(refused::not_a_ticket(key));
    }
    let dir = request.field("dir").unwrap_or_default();
    if dir.is_empty() || !is_dir(dir).await {
        return Answered::refused(refused::NO_SUCH_DIRECTORY);
    }
    let prompt = match agent::prompt(&format!("complete-issue {key}")) {
        Ok(prompt) => prompt,
        Err(said) => return Answered::refused(said),
    };
    let claude = agent::agent("claude").expect("claude is an allowed agent");
    let here = settings.peers.here().name();
    // A card list that cannot be read is not "no card": starting a worktree
    // beside an open card would split the ticket's work.
    let cards = match settings
        .tuios
        .ask(&["task", "ls", "--all-sessions", "--json"])
        .await
        .map_err(|trouble| trouble.to_string())
        .and_then(|said| ayeaye_core::hierarchy::task_cards(&said))
    {
        Ok(cards) => cards,
        Err(said) => return Answered::refused(said),
    };
    if let Some(card) = ayeaye_core::hierarchy::card_to_start(&cards, key) {
        let started = settings
            .tuios
            .start_agent(claude, &card.session, dir, Some(&card.id), &prompt)
            .await;
        return match started {
            Ok(started) => {
                let pane = ayeaye_core::peer::PaneId::new(here.clone(), &started.window)
                    .map(|pane| json::string(&pane.qualified()));
                Answered::done(format!(
                    "{{\"via\":\"task\",\"session\":{},\"pane\":{}}}",
                    json::string(&started.session),
                    pane.unwrap_or_else(|_| "null".to_string())
                ))
            }
            Err(trouble) => Answered::refused(trouble.to_string()),
        };
    }
    match settings
        .tuios
        .worktree_new(&key.to_lowercase(), dir, claude, &prompt)
        .await
    {
        Ok(said) => {
            let (session, window) = ayeaye_core::tuios::worktree_started(&said);
            let pane = window
                .and_then(|id| ayeaye_core::peer::PaneId::new(here.clone(), &id).ok())
                .map(|pane| json::string(&pane.qualified()));
            Answered::done(format!(
                "{{\"via\":\"worktree\",\"session\":{},\"pane\":{}}}",
                session.as_deref().map_or("null".to_string(), json::string),
                pane.unwrap_or_else(|| "null".to_string())
            ))
        }
        Err(trouble) => Answered::refused(trouble.to_string()),
    }
}

/// Kill one pane, if it is a pane this server just listed.
///
/// `{"pane": "desktop/%7"}`.
pub async fn kill(settings: &Settings, body: &[u8]) -> Answered {
    let Some(request) = Request::read(body) else {
        return Answered::refused(bad_request::BAD_JSON);
    };
    let Some(named) = request.field("pane").filter(|pane| !pane.is_empty()) else {
        return Answered::refused(bad_request::NO_PANE);
    };

    // The machine is read out of the id the client handed back, rather than out
    // of a second field beside it that could disagree with it.
    let (host, id) = match tuios::resolve(settings, named).await {
        Named::Unroutable => return Answered::refused(refused::NO_SUCH_PANE),
        Named::Elsewhere(host) => return Answered::refused(refused::not_reachable_yet(&host)),
        // Membership again: only a window tuios just listed is closed.
        Named::Window(found) => {
            return match found {
                Err(trouble) => Answered::refused(trouble.to_string()),
                Ok(None) => Answered::refused(refused::NO_SUCH_PANE),
                Ok(Some(found)) => match settings.tuios.close(&found).await {
                    Ok(()) => Answered::done(agent::killed_body()),
                    Err(trouble) => {
                        Answered::refused(refused::could_not_kill(&trouble.to_string()))
                    }
                },
            };
        }
        Named::NotWindow(host, id) => (host, id),
    };

    // **Membership, not syntax.** `%1` is a well-formed pane id on every
    // machine there is, so a check that the target merely *looks* like one
    // leaves this endpoint a remote off-switch for every tmux the user runs —
    // including the floating `_`-prefixed scratch panes the pane list
    // deliberately hides, which are exactly what a caller would name to reach
    // something the panel never offered. The defence is that the pane has to be
    // one this server just listed, and it is the same defence `bin/ayeaye`'s
    // `kill_pane` makes at `:1933`.
    //
    // A pane list that could not be read is **not** an empty pane list. The
    // daemon cannot tell those apart and answers "no such pane" to both; here a
    // tmux that could not be asked says so, because "there is no such pane" and
    // "I could not look" are opposite answers — and only one of them means the
    // pane is safe.
    let listed = match settings.tmux.panes(&host).await {
        Ok(listed) => listed,
        Err(trouble) => return Answered::refused(trouble.to_string()),
    };
    // Compared on the pane half. The host half has already been answered, and
    // answered better: `route` folds case the way DNS does, so `DESKTOP/%1` and
    // `desktop/%1` reach the same peer — while these listed ids all carry that
    // peer's name as the registry spells it. Comparing whole ids would refuse
    // the shouted one as "no such pane" and make this layer disagree with the
    // routing layer about how many machines there are.
    if !listed.iter().any(|pane| pane.id.pane() == id.pane()) {
        return Answered::refused(refused::NO_SUCH_PANE);
    }

    // The bare id, because that is what tmux understands — and it is the pane
    // half of an id that was just found in tmux's own output, not a string the
    // request supplied.
    //
    // tmux handles the cascade from here: the window dies with its last pane,
    // and the session with its last window.
    match settings.tmux.ask(&["kill-pane", "-t", id.pane()]).await {
        Ok(_) => Answered::done(agent::killed_body()),
        Err(Trouble::Refused(said)) => Answered::refused(refused::could_not_kill(&said)),
        Err(trouble) => Answered::refused(refused::could_not_kill(&trouble.to_string())),
    }
}

/// The machine a request names, which must be this one for now.
///
/// The field is optional and defaults to this machine, so the body the panel
/// sends today needs nothing added to it. A body that *does* name a machine is
/// resolved through the registry rather than compared against a string: that is
/// the whole point of the field being here before federation is, and it means
/// the day a peer is reachable this reads the peer instead of refusing it.
fn this_machine<'s>(settings: &'s Settings, named: Option<&str>) -> Result<&'s HostName, Answered> {
    let here: &Peer = settings.peers.here();
    let Some(named) = named.filter(|name| !name.trim().is_empty()) else {
        return Ok(here.name());
    };
    match settings.peers.get(named) {
        Some(peer) if peer.is_here() => Ok(peer.name()),
        Some(peer) => Err(Answered::refused(refused::not_reachable_yet(
            peer.name().as_str(),
        ))),
        None => Err(Answered::refused(refused::no_such_machine(named))),
    }
}

/// Record the pick in the store the picker ranks by.
///
/// Best effort in every direction, as `store::note_pick` itself is: a settings
/// with no store path, a write that fails, even a panic on the blocking thread
/// all cost ranking quality and nothing else — no failure here may reach the
/// spawn response. On a blocking thread because it is file I/O on the request
/// path, and **awaited** because the daemon writes before it answers: the row
/// is on disk by the time the caller sees the pane, which is also the only
/// ordering a test can assert against.
async fn note_pick(settings: &Settings, dir: &str) {
    let Some(store) = settings.store.clone() else {
        return;
    };
    let dir = dir.to_string();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs_f64())
        .unwrap_or(0.0);
    let _ = tokio::task::spawn_blocking(move || {
        crate::projects::store::note_pick(&store, &dir, now);
    })
    .await;
}

/// Whether this is a directory an agent could be started in.
async fn is_dir(path: &str) -> bool {
    tokio::fs::metadata(path)
        .await
        .map(|found| found.is_dir())
        .unwrap_or(false)
}

/// A project's `.tmux.yaml`, if it has one and we may read it.
///
/// Anything wrong with the file is no file: a project that does not name itself
/// is named after its directory, which is also what happens when the name
/// cannot be read. There is nothing here worth failing a spawn over.
pub(crate) async fn tmux_yaml(dir: &str) -> Option<String> {
    let path = std::path::Path::new(dir).join(".tmux.yaml");
    tokio::fs::read_to_string(path).await.ok()
}

/// One request body, read as an object of strings.
///
/// Only the fields these endpoints ask for, and only as text. A number or a
/// list where a string was expected reads as absent rather than as its own
/// spelling: `{"agent": 7}` is a request that named no agent, which is exactly
/// what it is.
struct Request(serde_json::Value);

impl Request {
    /// Read a body, or `None` if it is not a JSON object.
    ///
    /// An empty body is `{}` — the daemon's `json.loads(self._body() or b"{}")`
    /// — so a POST with nothing in it is a request that supplied no fields
    /// rather than a parse failure.
    fn read(body: &[u8]) -> Option<Request> {
        if body.is_empty() {
            return Some(Request(serde_json::Value::Object(Default::default())));
        }
        let value: serde_json::Value = serde_json::from_slice(body).ok()?;
        value.is_object().then_some(Request(value))
    }

    fn field(&self, name: &str) -> Option<&str> {
        self.0.get(name)?.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::Request;

    // AYEAYE-51 — a request body arrives from the network. The fields these
    // endpoints read are text, and anything else is a field that was not sent:
    // `{"agent": 7}` named no agent, and reading it as `"7"` would be inventing
    // a request nobody made.
    #[test]
    fn a_body_reads_only_the_strings_it_was_sent() {
        let request = Request::read(br#"{"dir":"/tmp","agent":7,"prompt":null}"#)
            .expect("an object is a request");
        assert_eq!(request.field("dir"), Some("/tmp"));
        assert_eq!(request.field("agent"), None);
        assert_eq!(request.field("prompt"), None);
        assert_eq!(request.field("host"), None);
    }

    // AYEAYE-51 — an empty body is a request with no fields, which is what the
    // daemon's `json.loads(self._body() or b"{}")` makes it. Anything that is
    // not an object is not a request at all — including valid JSON that is a
    // list or a string, which the daemon reaches an exception on.
    #[test]
    fn an_empty_body_is_a_request_and_a_list_is_not() {
        let empty = Request::read(b"").expect("an empty body is an empty request");
        assert_eq!(empty.field("dir"), None);
        assert!(Request::read(b"{}").is_some());

        assert!(Request::read(b"[1,2,3]").is_none());
        assert!(Request::read(br#""hello""#).is_none());
        assert!(Request::read(b"{not json").is_none());
        assert!(Request::read(b"null").is_none());
    }
}
