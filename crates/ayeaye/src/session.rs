//! Which agent session is running in a pane — the half that touches the world.
//!
//! Everything here opens a file or walks a directory. What any of it *means*
//! is in `ayeaye_core::session`, where a test needs no machine.
//!
//! A fixed-depth walk with a prefix-and-suffix test at the bottom, rather than a
//! pattern match: a glob crate would be a dependency for a question that is one
//! `starts_with` and one `ends_with`.
//!
//! `None` is always "could not find out", never an error: this answers inside a
//! request handler, and a pane whose session cannot be identified is an
//! ordinary state of the world.

use std::fs;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;

use ayeaye_core::session::{Kind, Session, claude, session_body};
use ayeaye_core::tuios::{self, Agent};

use crate::config::Settings;

/// The endpoint this module answers.
const SESSION: &str = "/api/session";

/// How deep claude files its transcripts: `projects/<project>`.
const TRANSCRIPT_DEPTH: usize = 1;

/// Where the two agents keep what they leave behind.
///
/// The directories are fields rather than constants so a test can point them
/// elsewhere: otherwise it either reads whatever the person running it happens
/// to have in their home directory, or does not test this at all.
#[derive(Debug, Clone)]
pub struct Agents {
    /// `~/.claude/projects`: a directory per project, transcripts inside.
    claude_projects: PathBuf,
    /// `~/.codex/sessions`: rollouts, filed by date.
    codex_sessions: PathBuf,
}

impl Agents {
    /// The directories in this user's home.
    ///
    /// A home that cannot be read leaves the paths relative, which finds
    /// nothing rather than finding somebody else's: every pane resolves to no
    /// session, which is an answer the panel can render.
    pub fn here() -> Agents {
        Agents::under(std::env::var("HOME").unwrap_or_default())
    }

    /// The same directories under a home of the caller's choosing.
    pub fn under(home: impl AsRef<Path>) -> Agents {
        let home = home.as_ref();
        Agents {
            claude_projects: home.join(".claude").join("projects"),
            codex_sessions: home.join(".codex").join("sessions"),
        }
    }

    pub fn crew_root(&self, kind: Kind) -> &Path {
        match kind {
            Kind::Claude => &self.claude_projects,
            Kind::Codex => &self.codex_sessions,
        }
    }

    /// Resolve only the thread TuiOS identified, even when several share a cwd.
    pub(crate) async fn session(&self, agent: &Agent) -> Option<Session> {
        let kind = tuios::kind(agent)?;
        let id = agent.agent_session_id.clone()?;
        let agents = self.clone();
        tokio::task::spawn_blocking(move || {
            let path = match kind {
                Kind::Claude => agents.transcript(&id)?,
                Kind::Codex => agents.rollout(&id)?,
            };
            Some(Session::new(kind, &id, &path))
        })
        .await
        .ok()?
    }

    /// Codex files rollouts under YYYY/MM/DD by start date, even after resume.
    fn rollout(&self, id: &str) -> Option<String> {
        if !tuios::is_window_id(id) {
            return None;
        }
        let root = self.codex_sessions.canonicalize().ok()?;
        let suffix = format!("-{id}.jsonl");
        let path = walk(&root, 3, &|name| {
            name.starts_with("rollout-") && name.ends_with(&suffix)
        })
        .into_iter()
        .min()?
        .canonicalize()
        .ok()?;
        (path.starts_with(root) && path.is_file()).then(|| path.to_string_lossy().into_owned())
    }

    /// The transcript file for one claude session id.
    ///
    /// Found by id rather than built from the working directory: how a project
    /// path becomes a directory name under `~/.claude/projects` is claude's
    /// business, and neither route into this has ever had to know it.
    ///
    /// The **first by name** where the daemon takes whichever entry its `glob`
    /// happened to return, so a session with more than one matching file
    /// resolves to the same one twice running.
    pub(crate) fn transcript(&self, id: &str) -> Option<String> {
        let mut found = walk(&self.claude_projects, TRANSCRIPT_DEPTH, &|name| {
            claude::transcript_name(name, id)
        });
        found.sort();
        Some(found.first()?.to_string_lossy().into_owned())
    }
}

/// Answer `/api/session`, or `None` if this is not it.
///
/// There is no route table here: everything under `/api/` reaches this through
/// the server's one handler, which has already applied the Host gate, the CSRF
/// gate and the token gate. An endpoint mounted on the router with `.route(…)`
/// would skip all three and nothing would say so.
pub async fn answer(
    settings: &Settings,
    path: &str,
    query: Option<&str>,
) -> Option<(StatusCode, String)> {
    (path == SESSION).then_some(())?;
    Some(session(settings, query).await)
}

/// Which session is in the pane the caller named.
///
/// A pane nobody offered is answered as "not an agent" rather than refused, and
/// that is the daemon's answer too: the panel asks this about whatever is
/// selected, and a pane that has just closed is an ordinary race rather than a
/// caller doing something wrong.
///
/// **The pane list is what makes the id safe**, and it is membership rather
/// than syntax that does it: the id is looked up in the panes this process just
/// read, and the [`Pane`] found is what goes to TuiOS. A pattern over the id
/// would not be a substitute — and neither would a check that the id is
/// *shaped* like a pane, since the list deliberately excludes real, resolvable
/// panes: a dead one, and one in a scratch session.
///
/// Only this machine's panes are consulted, so a pane on a peer answers as
/// though it were not an agent. That is the daemon's answer too, and it is the
/// thing a qualified [`PaneId`](ayeaye_core::peer::PaneId) exists to let a
/// later ticket tell apart.
async fn session(settings: &Settings, query: Option<&str>) -> (StatusCode, String) {
    let Some(asked) = first(query, "pane") else {
        // Nothing named, nothing to look up. The daemon short-circuits here
        // too, and the cost of not doing so is a TuiOS listing per request that
        // was never going to match anything.
        return (StatusCode::OK, session_body(None));
    };
    let found = resolve(settings, &asked).await;
    (StatusCode::OK, session_body(found.as_ref()))
}

/// The session behind one qualified pane id, or `None`.
///
/// The membership check and the resolution in one place, because three
/// endpoints make exactly this move: `/api/session` to name the session,
/// `/api/message` to open its transcript at a line, and `/api/stream` to tail
/// it. One spelling means one rule about what a client-supplied id may reach.
pub async fn resolve(settings: &Settings, qualified: &str) -> Option<Session> {
    let crate::tuios::Named::Window(found) = crate::tuios::resolve(settings, qualified).await
    else {
        return None;
    };
    settings.agents.session(&found.ok()??).await
}

/// The first non-empty value of a query parameter.
fn first(query: Option<&str>, name: &str) -> Option<String> {
    form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .find(|(key, value)| key == name && !value.is_empty())
        .map(|(_, value)| value.into_owned())
}

/// Every file exactly `depth` directories below `root` whose name passes
/// `wanted`.
///
/// A fixed-depth walk rather than a pattern match, which is the decision on the
/// ticket: the daemon's `projects/*/<id>*.jsonl` and `sessions/*/*/*/rollout-*`
/// are each one `starts_with` and one `ends_with` once the wildcards are gone,
/// and a glob crate would be a dependency and a wider surface for that.
///
/// A directory that will not read costs itself, which is what keeps one
/// unreadable project from emptying the answer for every pane.
///
/// A symlinked directory **is** followed, because the daemon's `glob` follows
/// one and a project directory that is a link to somewhere else is an ordinary
/// thing to have. That is safe here for the reason the whole scan is: nothing
/// below is opened by a name the caller chose, only by a name that was already
/// in the directory.
fn walk(root: &Path, depth: usize, wanted: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut here = vec![root.to_path_buf()];
    for _ in 0..depth {
        let mut next = Vec::new();
        for directory in here {
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            next.extend(entries.flatten().filter_map(|entry| {
                let path = entry.path();
                // `path.is_dir()` follows a link where `entry.file_type()` does
                // not, which is the difference between finding a symlinked
                // project and silently skipping it.
                path.is_dir().then_some(path)
            }));
        }
        here = next;
    }
    let mut found = Vec::new();
    for directory in here {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_str().is_some_and(wanted) {
                found.push(entry.path());
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::Agents;
    use std::fs;

    const ID: &str = "abcd1234-0000-0000-0000-000000000000";

    fn home(what: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ayeaye-agents-{}-{what}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a temporary home");
        dir
    }

    fn transcript(home: &std::path::Path, project: &str, name: &str) -> std::path::PathBuf {
        let dir = home.join(".claude").join("projects").join(project);
        fs::create_dir_all(&dir).expect("a project directory");
        let path = dir.join(name);
        fs::write(&path, "{}\n").expect("a transcript");
        path
    }

    // A session with more than one matching file resolves to the same one
    // every time: the first by path.
    #[test]
    fn a_session_with_two_matching_files_resolves_the_same_way_twice() {
        let home = home("two-files");
        transcript(&home, "-dev-thing", &format!("{ID}.jsonl"));
        let first = transcript(&home, "-dev-other", &format!("{ID}-1.jsonl"));
        for _ in 0..5 {
            let session = Agents::under(&home).transcript(ID);
            assert_eq!(session.expect("a session"), first.to_string_lossy());
        }
        let _ = fs::remove_dir_all(&home);
    }

    // The walk is fixed-depth: a transcript loose at the top of the projects
    // directory is not the session's.
    #[test]
    fn the_walk_stops_at_the_depth_the_agents_file_at() {
        let home = home("depth");
        let projects = home.join(".claude").join("projects");
        fs::create_dir_all(&projects).expect("a projects directory");
        fs::write(projects.join(format!("{ID}.jsonl")), "{}\n").expect("a loose transcript");
        assert_eq!(Agents::under(&home).transcript(ID), None);
        let _ = fs::remove_dir_all(&home);
    }

    // A home that is not there answers nothing, without an error.
    #[test]
    fn a_home_with_nothing_in_it_answers_rather_than_fails() {
        assert_eq!(Agents::under("/nonexistent/home").transcript(ID), None);
    }
}
