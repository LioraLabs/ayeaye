//! Watching one agent's pull request: ask the forge CLI what the PR shows,
//! let [`ayeaye_core::prwatch`] say what is news, and queue each piece of news
//! to the agent through tuios.
//!
//! The keys already seen per PR live in a JSON file, so a restarted daemon
//! never repeats itself. A key is taken back out only when nobody could be told.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use ayeaye_core::prwatch::{self, Facts};
use ayeaye_core::tuios::Agent;

use crate::tuios::Tuios;

/// The Gitea login agents push and comment as, and the `tea --login` to use.
pub(crate) const GITEA_ME: &str = "agents";
/// How long one forge CLI call may take.
const LIMIT: Duration = Duration::from_secs(10);

/// One pull request to watch.
#[derive(Debug, Clone, PartialEq)]
pub struct Pr {
    /// GitHub (`gh`) rather than Gitea (`tea`).
    pub github: bool,
    /// `owner/name`.
    pub repo: String,
    pub number: u64,
    pub url: String,
}

type Seen = BTreeMap<String, BTreeSet<String>>;

/// The keys seen on every watched PR, and the forge CLIs to ask.
#[derive(Debug)]
pub struct Watch {
    // shortcut: keys of merged/closed PRs are never pruned; prune by PR state if prwatch.json grows past a few hundred KB.
    seen: Mutex<Seen>,
    /// Where `seen` is kept; `None` keeps it in memory only.
    path: Option<PathBuf>,
    tea: String,
    gh: String,
    /// The GitHub login whose own words are not news; `None` is nobody,
    /// because `gh` is usually logged in as the person reviewing.
    github_me: Option<String>,
}

impl Watch {
    /// The watch kept at `path`. A missing file is nothing seen yet; one that
    /// cannot be read is logged and treated the same, so the daemon still runs.
    pub fn load(
        path: Option<PathBuf>,
        tea: String,
        gh: String,
        github_me: Option<String>,
    ) -> Watch {
        let seen = match path.as_deref().map(std::fs::read) {
            None => Seen::new(),
            Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Seen::new(),
            Some(read) => read
                .map_err(|e| e.to_string())
                .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
                .unwrap_or_else(|e| {
                    eprintln!("ayeaye: prwatch: starting empty, cannot read {path:?}: {e}");
                    Seen::new()
                }),
        };
        Watch {
            seen: Mutex::new(seen),
            path,
            tea,
            gh,
            github_me,
        }
    }

    /// Look at `pr` once and queue whatever is new on it to every agent in
    /// `agents`. A forge that cannot be read changes nothing.
    pub async fn wake(&self, tuios: &Tuios, agents: &[Agent], pr: &Pr) {
        let read = if pr.github {
            self.github(pr).await
        } else {
            self.gitea(pr).await
        };
        let (facts, me) = match read {
            Ok(read) => read,
            Err(e) => {
                eprintln!("ayeaye: prwatch: {}: {e}", pr.url);
                return;
            }
        };
        let events = {
            let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            let (events, keys) = prwatch::news(seen.get(&pr.url), &facts, &me);
            seen.insert(pr.url.clone(), keys);
            self.save(&seen);
            events
        };
        for event in events {
            let text = prwatch::message(&event, &pr.url);
            let mut told = false;
            for agent in agents {
                match tuios.queue(agent, &text).await {
                    Ok(()) => told = true,
                    Err(e) => eprintln!("ayeaye: prwatch: cannot queue to {}: {e:?}", agent.name),
                }
            }
            if !told {
                let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(keys) = seen.get_mut(&pr.url) {
                    keys.remove(&event.key());
                }
                self.save(&seen);
            }
        }
    }

    async fn gitea(&self, pr: &Pr) -> Result<(Facts, String), String> {
        let base = format!("repos/{}", pr.repo);
        let pull = self.tea(&format!("{base}/pulls/{}", pr.number)).await?;
        let head = prwatch::gitea_head(&pull)?;
        let status = self.tea(&format!("{base}/commits/{head}/status")).await?;
        let reviews = self
            .tea(&format!("{base}/pulls/{}/reviews", pr.number))
            .await?;
        let comments = self
            .tea(&format!("{base}/issues/{}/comments", pr.number))
            .await?;
        let facts = prwatch::gitea(&pull, &status, &reviews, &comments)?;
        Ok((facts, GITEA_ME.to_string()))
    }

    async fn github(&self, pr: &Pr) -> Result<(Facts, String), String> {
        let me = self.github_me.clone().unwrap_or_default();
        let view = run(&[
            &self.gh,
            "pr",
            "view",
            &pr.number.to_string(),
            "--repo",
            &pr.repo,
            "--json",
            "headRefOid,statusCheckRollup,reviews,comments",
        ])
        .await?;
        Ok((prwatch::github(&view)?, me))
    }

    async fn tea(&self, endpoint: &str) -> Result<String, String> {
        run(&[&self.tea, "api", "--login", GITEA_ME, endpoint]).await
    }

    fn save(&self, seen: &Seen) {
        let Some(path) = &self.path else { return };
        let written = (|| {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let temporary = path.with_extension(format!("tmp{}", std::process::id()));
            std::fs::write(
                &temporary,
                serde_json::to_vec(seen).map_err(std::io::Error::other)?,
            )?;
            std::fs::rename(temporary, path)
        })();
        if let Err(e) = written {
            eprintln!("ayeaye: prwatch: cannot save {path:?}: {e}");
        }
    }
}

/// What `argv` printed, when it ran and succeeded.
async fn run(argv: &[&str]) -> Result<String, String> {
    match crate::command::run(argv, LIMIT).await {
        Ok(ran) if ran.ok => Ok(ran.stdout),
        Ok(ran) => Err(format!("{} failed: {}", argv[1], ran.stderr.trim())),
        Err(e) => Err(format!("{} did not run: {e:?}", argv[0])),
    }
}
