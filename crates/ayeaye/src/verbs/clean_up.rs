//! What git says can be cleaned up: branches already in main, and the
//! worktrees holding them.
//!
//! Everything here is conservative on purpose. A branch is removed only when
//! git can prove its commits are in main, nothing in its worktree is unsaved,
//! nothing is unpushed, and no tmux pane is sitting in it. The same checks run
//! again at removal time, because the answer to "yes, do it" can come minutes
//! after the survey. Deletion is `git worktree remove` and `git branch -d`,
//! never forced, so git's own refusal is a last line of defence.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use ayeaye_core::chat::neutralise;
use ayeaye_core::confirm::{Idle, Prune, Write};
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::route::{CHECKOUT, CLEAN_UP, HOST, MILESTONE, Target, normalise, spoken, unread};
use serde_json::Value;

use super::agents::{idle, normal, said};
use super::stop_agent::close;
use super::{App, Ctx, Writer, field, has, rows, unread_hosts, words};
use crate::tmux::Tmux;

pub const WRITER: Writer = Writer {
    intent: CLEAN_UP,
    propose,
};

const DAY: u64 = 86_400;

/// How deep under an ignored directory to look for another repository.
const NESTING: usize = 4;

/// Ignored names `git worktree remove` may delete unread: output a build
/// regenerates, never work.
const DISPOSABLE: &str = "target node_modules dist build __pycache__ .pytest_cache \
    .mypy_cache .ruff_cache .venv venv .next .turbo coverage storybook-static";

/// Reflog entry kinds that show a branch took commits of its own.
const STARTED: &str = "commit merge cherry-pick rebase pull am revert";

const GIT_LIMIT: Duration = Duration::from_secs(10);

/// One merged branch to delete, and the worktree holding it, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Removal {
    pub branch: String,
    /// The branch tip the survey saw; removal is refused if it has moved.
    pub sha: String,
    pub worktree: Option<PathBuf>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Survey {
    /// Merged branches git can prove, safe to remove now.
    pub removals: Vec<Removal>,
    /// Branches git cannot prove merged (the board may still call them done);
    /// each with the worktree holding it, if any. Only ones that pass every
    /// safety check except "merged" are here.
    pub unprovable: Vec<Removal>,
    /// Branches kept for safety, as spoken sentences: "Keeping <branch>: <why>."
    pub kept: Vec<String>,
    /// Merged branches git won't delete without forcing (their work reached
    /// main as copies, as a squash merge leaves it). Counted aloud, not named:
    /// a squash-merging repo has dozens.
    pub forced: Vec<String>,
    /// Branches with no commits of their own, level with or behind main: not
    /// merged, so never proposed.
    pub never_started: Vec<String>,
}

/// A local branch as `for-each-ref` reports it.
struct Branch {
    name: String,
    upstream: String,
    track: String,
    sha: String,
}

/// A linked or main worktree from `git worktree list --porcelain`.
struct Tree {
    path: PathBuf,
    branch: Option<String>,
    locked: bool,
}

async fn git<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<String, String> {
    // Paths go through as raw OS strings, never converted, so git sees exactly
    // the directory we mean.
    let mut argv: Vec<&OsStr> = vec![OsStr::new("git"), OsStr::new("-C"), dir.as_os_str()];
    argv.extend(args.iter().map(AsRef::as_ref));
    match crate::command::run(&argv, GIT_LIMIT).await {
        Ok(ran) if ran.ok => Ok(ran.stdout),
        Ok(ran) => Err(ran
            .stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| {
                let line = line.strip_prefix("error: ").unwrap_or(line);
                line.strip_prefix("fatal: ").unwrap_or(line).to_string()
            })
            .unwrap_or_else(|| "git failed".to_string())),
        Err(_) => Err("git failed".to_string()),
    }
}

/// The main checkout of the repository `dir` is in (or a worktree of); None
/// when `dir` is not in a repository.
pub(crate) async fn main_checkout(dir: &Path) -> Option<PathBuf> {
    trees(dir).await.ok()?.into_iter().next().map(|t| t.path)
}

async fn trees(repo: &Path) -> Result<Vec<Tree>, String> {
    let out = git(repo, &["worktree", "list", "--porcelain"]).await?;
    Ok(out
        .split("\n\n")
        .filter_map(|block| {
            let mut tree = Tree {
                path: PathBuf::new(),
                branch: None,
                locked: false,
            };
            for line in block.lines() {
                if let Some(path) = line.strip_prefix("worktree ") {
                    tree.path = PathBuf::from(path);
                } else if let Some(name) = line.strip_prefix("branch refs/heads/") {
                    tree.branch = Some(name.to_string());
                } else if line == "locked" || line.starts_with("locked ") {
                    tree.locked = true;
                }
            }
            (!tree.path.as_os_str().is_empty()).then_some(tree)
        })
        .collect())
}

async fn branches(repo: &Path) -> Result<Vec<Branch>, String> {
    let format = "%(refname:lstrip=2)%00%(upstream)%00%(upstream:track)%00%(objectname)";
    let out = git(repo, &["for-each-ref", "refs/heads", "--format", format]).await?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut part = line.split('\0');
            Some(Branch {
                name: part.next()?.to_string(),
                upstream: part.next()?.to_string(),
                track: part.next()?.to_string(),
                sha: part.next()?.to_string(),
            })
        })
        .collect())
}

/// Whether `git branch -d` will delete this branch: it only does so for a
/// branch merged into the repo's HEAD or into its live upstream.
async fn deletable(repo: &Path, branch: &Branch) -> bool {
    let name = &format!("refs/heads/{}", branch.name);
    if git(repo, &["merge-base", "--is-ancestor", name, "HEAD"])
        .await
        .is_ok()
    {
        return true;
    }
    let upstream = &branch.upstream;
    !upstream.is_empty()
        && !branch.track.contains("gone")
        && git(repo, &["merge-base", "--is-ancestor", name, upstream])
            .await
            .is_ok()
}

/// The last part of a path, as spoken: "wt-clean-wt".
fn dir_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into())
}

/// Whether anything within `depth` levels under `dir` is named `.git`: a
/// repository (or a linked worktree) git's status does not look inside.
fn holds_repo(dir: &Path, depth: usize) -> bool {
    let Ok(read) = std::fs::read_dir(dir) else {
        return false;
    };
    read.filter_map(Result::ok).any(|e| {
        e.file_name() == ".git"
            || (depth > 0
                && e.file_type().is_ok_and(|t| t.is_dir())
                && holds_repo(&e.path(), depth - 1))
    })
}

/// Whether an ignored entry (as `git status` prints it) is safe to delete.
fn disposable(entry: &str) -> bool {
    let last = entry.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    // A file named like build output may hold notes: only directories count.
    (entry.ends_with('/') && DISPOSABLE.split_whitespace().any(|name| name == last))
        || last == ".DS_Store"
        || (!entry.ends_with('/') && last.ends_with(".pyc"))
}

/// What git has under way on `name` in any worktree of `repo`, as spoken: a
/// rebase (git detaches HEAD meanwhile, so the branch looks unchecked-out), a
/// `git am` (HEAD stays on the branch), or a bisect started from it.
async fn in_progress(repo: &Path, name: &str) -> Result<Option<&'static str>, String> {
    let want = format!("refs/heads/{name}");
    for tree in trees(repo).await? {
        let Ok(dir) = git(&tree.path, &["rev-parse", "--git-dir"]).await else {
            continue;
        };
        let dir = tree.path.join(dir.trim_end_matches('\n'));
        for sub in ["rebase-merge", "rebase-apply"] {
            let head = std::fs::read_to_string(dir.join(sub).join("head-name"));
            if head.is_ok_and(|head| head.trim() == want) {
                return Ok(Some("a rebase of it is in progress"));
            }
        }
        if tree.branch.as_deref() == Some(name) && dir.join("rebase-apply/applying").exists() {
            return Ok(Some("a patch series is being applied in it"));
        }
        let start = std::fs::read_to_string(dir.join("BISECT_START"));
        if start.is_ok_and(|start| start.trim() == name) {
            return Ok(Some("a bisect started from it is in progress"));
        }
    }
    Ok(None)
}

/// Whether `repo` sits under `root`; nothing outside root may be touched.
fn repo_inside(repo: &Path, root: &Path) -> bool {
    matches!((repo.canonicalize(), root.canonicalize()),
        (Ok(repo), Ok(root)) if repo.starts_with(&root))
}

/// Why this branch must be left alone, or None when it is safe to remove. One
/// function for the survey and for removal, so they cannot disagree.
async fn unsafe_because(
    repo: &Path,
    root: &Path,
    busy: Option<&[PathBuf]>,
    branch: &Branch,
    worktree: Option<&Tree>,
) -> Option<String> {
    if !branch.upstream.is_empty() && !branch.track.contains("gone") {
        let range = format!("{}..refs/heads/{}", branch.upstream, branch.name);
        let short = branch.upstream.trim_start_matches("refs/remotes/");
        match git(repo, &["rev-list", "--count", &range]).await {
            Ok(count) if count.trim() == "0" => {}
            Ok(_) => return Some(format!("it has commits not pushed to {short}")),
            Err(_) => return Some(format!("I couldn't check it against {short}")),
        }
    }
    match in_progress(repo, &branch.name).await {
        Ok(None) => {}
        Ok(Some(why)) => return Some(why.to_string()),
        Err(_) => return Some("I couldn't read git's worktree list".to_string()),
    }
    let tree = worktree?;
    let Ok(canon) = tree.path.canonicalize() else {
        return Some("its worktree directory is gone".to_string());
    };
    let Ok(canon_root) = root.canonicalize() else {
        return Some(format!("I couldn't read {}", root.display()));
    };
    if !canon.starts_with(&canon_root) {
        return Some(format!("its worktree is outside {}", root.display()));
    }
    if tree.locked {
        return Some("its worktree is locked".to_string());
    }
    // `git worktree remove` deletes ignored files unread, so they count as work
    // unless they are build output. The flags make the answer independent of the
    // repository's own status settings.
    let flags = [
        "status",
        "--porcelain",
        "--ignored=matching",
        "--untracked-files=all",
    ];
    let Ok(status) = git(&tree.path, &flags).await else {
        return Some("I couldn't read its worktree".to_string());
    };
    if status.lines().any(|line| !line.starts_with("!! ")) {
        return Some("its worktree has uncommitted changes".to_string());
    }
    // Files told not to be watched can hold edits status never shows.
    let Ok(listed) = git(&tree.path, &["ls-files", "-v"]).await else {
        return Some("I couldn't read its worktree".to_string());
    };
    if listed
        .lines()
        .any(|line| line.starts_with(|c: char| c == 'S' || c.is_ascii_lowercase()))
    {
        return Some("it has files git was told not to watch".to_string());
    }
    // `git worktree remove` deletes everything under a clean worktree,
    // including other worktrees or repositories parked in an ignored directory.
    let Ok(all) = trees(repo).await else {
        return Some("I couldn't read git's worktree list".to_string());
    };
    if all.iter().any(|other| {
        let other = other.path.canonicalize().unwrap_or(other.path.clone());
        other != canon && other.starts_with(&canon)
    }) {
        return Some("another worktree is inside it".to_string());
    }
    if let Some(nested) = status
        .lines()
        .filter_map(|line| line.strip_prefix("!! ")?.strip_suffix('/'))
        .find(|dir| holds_repo(&canon.join(dir), NESTING))
    {
        return Some(format!("it holds another repository in {nested}"));
    }
    if let Some(entry) = status
        .lines()
        .filter_map(|line| line.strip_prefix("!! "))
        .find(|entry| !disposable(entry))
    {
        return Some(format!("it has {entry}"));
    }
    let Some(busy) = busy else {
        return Some("I couldn't tell whether a pane is working in it".to_string());
    };
    busy.iter()
        .any(|pane| {
            pane.canonicalize()
                .unwrap_or(pane.clone())
                .starts_with(&canon)
        })
        .then(|| "a pane is working in it".to_string())
}

/// What git says about `repo` (the path of its main checkout): `root` is the
/// checkouts directory nothing outside of may be touched; `busy` is the working
/// directories of tmux panes that must not be pulled out from under (None =
/// could not tell, so every worktree is busy).
pub(crate) async fn survey(
    repo: &Path,
    root: &Path,
    busy: Option<&[PathBuf]>,
) -> Result<Survey, String> {
    if !repo_inside(repo, root) {
        return Err(format!("{} is outside {}", repo.display(), root.display()));
    }
    let mut trunk = None;
    for name in ["main", "master"] {
        let full = format!("refs/heads/{name}");
        if let Ok(sha) = git(repo, &["rev-parse", "--verify", "--quiet", &full]).await {
            trunk = Some((name, sha));
            break;
        }
    }
    let Some((trunk, _)) = trunk else {
        return Ok(Survey::default());
    };
    let trees = trees(repo).await?;
    let protected = trees.first().and_then(|tree| tree.branch.clone());
    let mut found = Survey::default();
    let mut all = branches(repo).await?;
    all.sort_by(|a, b| a.name.cmp(&b.name));
    for branch in &all {
        if branch.name == "main"
            || branch.name == "master"
            || Some(&branch.name) == protected.as_ref()
        {
            continue;
        }
        let (trunk, tip) = (
            format!("refs/heads/{trunk}"),
            format!("refs/heads/{}", branch.name),
        );
        let log = git(repo, &["reflog", "show", "--format=%gs", &tip, "--"])
            .await
            .unwrap_or_default();
        let ancestor = git(repo, &["merge-base", "--is-ancestor", &tip, &trunk])
            .await
            .is_ok();
        // Evidence of its own commits, not absence of a creation entry: an
        // empty, expired or placeholder reflog is unknown, and unknown is
        // "never started". A branch exactly at trunk's tip is one too.
        let started = log.lines().any(|line| {
            let kind = line.split([':', ' ']).next().unwrap_or("");
            STARTED.split_whitespace().any(|k| k == kind)
        });
        if ancestor && !started {
            found.never_started.push(branch.name.clone());
            continue;
        }
        let merged = ancestor
            || git(repo, &["cherry", &trunk, &tip])
                .await
                .is_ok_and(|out| !out.lines().any(|line| line.starts_with('+')));
        let worktree = trees
            .iter()
            .skip(1)
            .find(|tree| tree.branch.as_deref() == Some(&branch.name));
        let why = unsafe_because(repo, root, busy, branch, worktree).await;
        let item = Removal {
            branch: branch.name.clone(),
            sha: branch.sha.clone(),
            worktree: worktree.map(|tree| tree.path.clone()),
        };
        let cannot_delete = why.is_none() && !deletable(repo, branch).await;
        match (merged, why) {
            (true, None) if cannot_delete => found.forced.push(branch.name.clone()),
            (true, None) => found.removals.push(item),
            (true, Some(why)) => found.kept.push(format!("Keeping {}: {why}.", branch.name)),
            (false, None) if !cannot_delete => found.unprovable.push(item),
            (false, _) => {}
        }
    }
    Ok(found)
}

/// Remove one item from `repo`: re-check it is still safe, then
/// `git worktree remove` if it has a worktree, then `git branch -d`. Returns
/// one sentence per action. If the worktree stays, the branch is not tried.
pub(crate) async fn remove(
    repo: &Path,
    root: &Path,
    busy: Option<&[PathBuf]>,
    item: &Removal,
) -> Vec<String> {
    let name = &item.branch;
    if !repo_inside(repo, root) {
        return vec![format!(
            "Kept {name}: {} is outside {}.",
            repo.display(),
            root.display()
        )];
    }
    let branch = match branches(repo).await {
        Ok(all) => all.into_iter().find(|branch| &branch.name == name),
        Err(_) => None,
    };
    let tree = match (&item.worktree, trees(repo).await) {
        (Some(path), Ok(all)) => all.into_iter().find(|tree| &tree.path == path),
        _ => None,
    };
    let Some(branch) = branch else {
        return vec![format!("Kept {name}: I couldn't find it any more.")];
    };
    if branch.sha != item.sha {
        return vec![format!("Kept {name}: it has moved since I looked.")];
    }
    if item.worktree.is_some() && tree.is_none() {
        return vec![format!(
            "Kept {name}: its worktree is gone from git's list."
        )];
    }
    if tree
        .as_ref()
        .is_some_and(|t| t.branch.as_deref() != Some(name))
    {
        return vec![format!(
            "Kept {name}: its worktree has something else checked out now."
        )];
    }
    if let Some(why) = unsafe_because(repo, root, busy, &branch, tree.as_ref()).await {
        return vec![format!("Kept {name}: {why}.")];
    }
    if !deletable(repo, &branch).await {
        return vec![format!("Kept {name}: git won't delete it without forcing.")];
    }
    let mut said = Vec::new();
    if let Some(path) = &item.worktree {
        let dir = dir_name(path);
        let args = [
            OsStr::new("worktree"),
            OsStr::new("remove"),
            OsStr::new("--"),
            path.as_os_str(),
        ];
        match git(repo, &args).await {
            Ok(_) => said.push(format!("Removed the worktree {dir}.")),
            Err(why) => {
                said.push(format!("Git kept the worktree {dir}: {why}."));
                return said;
            }
        }
    }
    said.push(match git(repo, &["branch", "-d", "--", name]).await {
        Ok(_) => format!("Deleted {name}."),
        Err(why) => format!("Git kept {name}: {why}."),
    });
    said
}

/// The working directory of every local tmux pane, except the panes whose ids
/// (tmux `%N`) are in `closing`; None when tmux could not be asked.
pub(crate) async fn busy_paths(
    tmux: &crate::tmux::Tmux,
    closing: &[String],
) -> Option<Vec<PathBuf>> {
    let out = tmux
        .ask(&["list-panes", "-a", "-F", "#{pane_id}\t#{pane_current_path}"])
        .await
        .ok()?;
    Some(
        out.lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(id, _)| !closing.iter().any(|c| c == id))
            .map(|(_, path)| PathBuf::from(path))
            .collect(),
    )
}

/// How long an agent must have been idle: the first "<n> minutes/hours/days/
/// weeks" said ("an hour" is one), or a day.
fn older_than(text: &str) -> u64 {
    let toks = normalise(text);
    for (i, tok) in toks.iter().enumerate() {
        let unit = match tok.trim_end_matches('s') {
            "minute" => 60,
            "hour" => 3600,
            "day" => DAY,
            "week" => 7 * DAY,
            _ => continue,
        };
        let n = i.checked_sub(1).and_then(|j| toks[j].parse::<u64>().ok());
        return n.unwrap_or(1).saturating_mul(unit);
    }
    DAY
}

/// "DEMO-7" from a branch named `demo-7-something`.
fn ticket_of(branch: &str) -> Option<String> {
    let mut part = branch.splitn(3, '-');
    let (proj, n, _) = (part.next()?, part.next()?, part.next()?);
    let proj_ok = (2..=10).contains(&proj.len()) && proj.chars().all(|c| c.is_ascii_alphanumeric());
    let n_ok = !n.is_empty() && n.chars().all(|c| c.is_ascii_digit());
    (proj_ok && n_ok).then(|| format!("{}-{n}", proj.to_uppercase()))
}

/// "Butler Answers!" as it appears in a `milestone/<slug>` branch.
fn slug(name: &str) -> String {
    name.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Whether the board says the work on `branch` is done (its ticket is done, or
/// its milestone completed), though git cannot prove it is in main.
async fn probably_merged(ctx: &Ctx, repo: &Path, branch: &str) -> bool {
    if let Some(wanted) = branch.strip_prefix("milestone/") {
        let dir = dir_name(repo);
        let head = normal(dir.split('-').next().unwrap_or_default());
        let Ok(projects) = ctx.cliban.run(&["project", "ls", "--json"]).await else {
            return false;
        };
        let key = rows(&projects).unwrap_or_default().iter().find_map(|row| {
            let (key, name) = (field(row, "key"), field(row, "name"));
            (normal(&key) == head || normal(&name) == head).then_some(key)
        });
        let Some(key) = key else { return false };
        let done = [MILESTONE, "ls", "-p", &key, "-s", "completed", "--json"];
        let Ok(done) = ctx.cliban.run(&done).await else {
            return false;
        };
        return rows(&done)
            .unwrap_or_default()
            .iter()
            .any(|row| slug(&field(row, "name")) == wanted);
    }
    let Some(key) = ticket_of(branch) else {
        return false;
    };
    let Ok(shown) = ctx.cliban.run(&["issue", "show", &key, "--json"]).await else {
        return false;
    };
    serde_json::from_str::<Value>(shown.trim()).is_ok_and(|issue| issue["status"] == "done")
}

/// The main checkouts of the repositories under `root` that `scope` covers.
async fn repos(root: &Path, scope: Option<&Target>) -> Vec<PathBuf> {
    let dirs: Vec<PathBuf> = match scope {
        Some(t) if t.kind == CHECKOUT => vec![root.join(t.tail())],
        _ => {
            let project = scope
                .filter(|t| t.kind == "project")
                .map(|t| [normal(t.tail()), normal(&spoken(t))]);
            let Ok(read) = std::fs::read_dir(root) else {
                return vec![];
            };
            read.filter_map(Result::ok)
                .filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.'))
                .filter(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let head = normal(name.split('-').next().unwrap_or_default());
                    project.as_ref().is_none_or(|want| want.contains(&head))
                })
                .map(|e| e.path())
                .collect()
        }
    };
    let mut found = BTreeSet::new();
    for dir in dirs {
        found.extend(main_checkout(&dir).await);
    }
    found.into_iter().collect()
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn propose<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(plan(ctx, target))
}

async fn plan(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
    let scope = target.filter(|t| t.kind != "none");
    let place = match scope {
        None => "everywhere".to_string(),
        Some(t) if t.kind == CHECKOUT => t.tail().to_string(),
        Some(t) if t.kind == HOST => t.label.clone(),
        Some(t) => spoken(t),
    };
    // A follow-up can't say it: a reply that is not a yes or no starts over, so
    // the whole request has to carry it. Speech hears "too" as "two".
    let said = words(&ctx.text);
    let those_too = ["those too", "those two", "them too", "them two"]
        .iter()
        .any(|phrase| has(&said, phrase));

    let mut notes: Vec<String> = Vec::new();
    let overview = match &ctx.app {
        Some(app) => match app.get(OVERVIEW_PATH).await {
            Ok(overview) => Some(overview),
            Err(_) => {
                notes.push("I couldn't read the agents, so I didn't look at them.".to_string());
                None
            }
        },
        None => {
            notes.push("I couldn't reach the app, so I didn't look at agents.".to_string());
            None
        }
    };
    let here = overview.as_ref().and_then(|o| o["host"].as_str());
    let mut agents: Vec<Idle> = Vec::new();
    if let Some(overview) = &overview {
        notes.extend(unread_hosts(overview).iter().map(|h| unread(h)));
        for agent in idle(overview, scope, older_than(&ctx.text)) {
            match agent.id.split_once('/') {
                Some((host, _)) if Some(host) == here => {
                    let to = agent.label.strip_prefix("the ").unwrap_or(&agent.label);
                    agents.push(Idle {
                        pane: agent.id.clone(),
                        to: to.to_string(),
                        state: agent.state,
                        age: agent.age,
                    });
                }
                _ => notes.push(format!("Can't close {} from here.", agent.label)),
            }
        }
    }

    let mut prunes: Vec<Prune> = Vec::new();
    let mut sections: Vec<String> = Vec::new();
    let mut root = String::new();
    let elsewhere = scope.is_some_and(|t| t.kind == HOST && Some(t.tail()) != here);
    if elsewhere {
        notes.push(format!("Branches on {place} can't be cleaned from here."));
    } else if let Some(checkouts) = &ctx.checkouts {
        root = checkouts.display().to_string();
        let closing: Vec<String> = agents
            .iter()
            .filter_map(|a| a.pane.split_once('/').map(|(_, pane)| pane.to_string()))
            .collect();
        let busy = busy_paths(&ctx.devices.tmux, &closing).await;
        let (mut kept, mut probable_notes) = (Vec::new(), Vec::new());
        for repo in repos(checkouts, scope).await {
            let name = dir_name(&repo);
            let found = match survey(&repo, checkouts, busy.as_deref()).await {
                Ok(found) => found,
                Err(why) => {
                    kept.push(format!("Couldn't check {name}: {why}."));
                    continue;
                }
            };
            kept.extend(found.kept);
            if !found.forced.is_empty() {
                kept.push(format!(
                    "Keeping {} in {name} that git won't delete without forcing, though the work is in main.",
                    count(found.forced.len(), "branch", "branches")
                ));
            }
            if !found.never_started.is_empty() {
                let n = found.never_started.len();
                kept.push(format!(
                    "Leaving {} in {name} that {} never started: {}.",
                    count(n, "branch", "branches"),
                    if n == 1 { "was" } else { "were" },
                    found.never_started.join(", ")
                ));
            }
            let mut items: Vec<(Removal, bool)> =
                found.removals.into_iter().map(|r| (r, false)).collect();
            let mut probable = Vec::new();
            for item in found.unprovable {
                if probably_merged(ctx, &repo, &item.branch).await {
                    probable.push(item);
                }
            }
            if those_too {
                items.extend(probable.into_iter().map(|r| (r, true)));
            } else if !probable.is_empty() {
                let branches: Vec<_> = probable.iter().map(|r| r.branch.as_str()).collect();
                probable_notes.push(format!(
                    "Keeping {} probably merged in {name}, done on the board but not provably in main: {}. Say clean up {place} with those too to include them.",
                    count(probable.len(), "branch", "branches"),
                    branches.join(", ")
                ));
            }
            if items.is_empty() {
                continue;
            }
            let trees = items.iter().filter(|(r, _)| r.worktree.is_some()).count();
            let mut head = String::from("Remove ");
            if trees > 0 {
                head += &format!("{} and ", count(trees, "worktree", "worktrees"));
            }
            head += &count(items.len(), "merged branch", "merged branches");
            let list: Vec<String> = items
                .iter()
                .map(|(r, maybe)| {
                    let with = if r.worktree.is_some() {
                        " with its worktree"
                    } else {
                        ""
                    };
                    let maybe = if *maybe { " (probably merged)" } else { "" };
                    format!("{}{with}{maybe}", r.branch)
                })
                .collect();
            sections.push(format!("{head} in {name}: {}.", list.join(", ")));
            for (r, _) in items {
                prunes.push(Prune {
                    repo: repo.display().to_string(),
                    branch: r.branch,
                    sha: r.sha,
                    worktree: r.worktree.map(|w| w.display().to_string()),
                });
            }
        }
        notes.extend(kept);
        notes.extend(probable_notes);
    } else {
        notes.push(
            "I don't know where your checkouts are, so I didn't look at branches.".to_string(),
        );
    }

    if !agents.is_empty() {
        let labels: Vec<String> = agents.iter().map(|a| format!("the {}", a.to)).collect();
        let first = format!(
            "Close {}: {}.",
            count(agents.len(), "agent", "agents"),
            labels.join("; ")
        );
        sections.insert(0, first);
    }
    if agents.is_empty() && prunes.is_empty() {
        let at = if scope.is_none() {
            "anywhere".to_string()
        } else {
            format!("in {place}")
        };
        let mut why = format!("There's nothing to clean up {at}.");
        if !notes.is_empty() {
            why += &format!(" {}", notes.join(" "));
        }
        return Err(neutralise(&why));
    }
    sections.extend(notes);
    Ok(Write::CleanUp {
        place,
        root,
        agents,
        prunes,
        summary: neutralise(&sections.join(" ")),
    })
}

/// Close each agent that is still idle, then remove each branch (and worktree)
/// that is still safe to, saying what happened to every one.
pub(crate) async fn execute(
    root: &str,
    agents: &[Idle],
    prunes: &[Prune],
    app: Option<&App>,
    tmux: &Tmux,
) -> String {
    let mut out = Vec::new();
    if !agents.is_empty() {
        // The yes can come long after the survey; an agent may have started again.
        let overview = match app {
            Some(app) => app.get(OVERVIEW_PATH).await.ok(),
            None => None,
        };
        match overview {
            Some(overview) => {
                let now = super::agents::agents(&overview, None);
                for Idle {
                    pane,
                    to,
                    state,
                    age,
                } in agents
                {
                    let card = now.iter().find(|a| {
                        &a.id == pane && a.label.strip_prefix("the ").unwrap_or(&a.label) == to
                    });
                    out.push(match card {
                        None => format!("Kept the {to}: I can't find it any more."),
                        Some(a) if a.state != *state => {
                            format!("Kept the {to}: it {} now.", said(a.state))
                        }
                        // Activity since the proposal resets the age, even if it went idle again.
                        Some(a) if age.is_some_and(|then| a.age.is_none_or(|now| now < then)) => {
                            format!("Kept the {to}: it has been active since I asked.")
                        }
                        Some(_) => close(pane, to, app).await,
                    });
                }
            }
            None => out.push("I couldn't re-read the agents, so I closed none of them.".into()),
        }
    }
    if !prunes.is_empty() {
        // After the closes, so the panes just closed no longer count as busy.
        let busy = busy_paths(tmux, &[]).await;
        for prune in prunes {
            let item = Removal {
                branch: prune.branch.clone(),
                sha: prune.sha.clone(),
                worktree: prune.worktree.as_ref().map(PathBuf::from),
            };
            let repo = Path::new(&prune.repo);
            out.extend(remove(repo, Path::new(root), busy.as_deref(), &item).await);
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ayeaye_core::session::status::State;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// A throwaway checkouts directory holding repo `r`, a bare `remote.git`
    /// and worktrees; removed on drop.
    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn repo(&self) -> PathBuf {
            self.root.join("r")
        }
        fn wt(&self, name: &str) -> PathBuf {
            self.root.join(format!("wt-{name}"))
        }
        fn git(&self, args: &[&str]) -> String {
            run_git(&self.repo(), args)
        }
        fn has_branch(&self, name: &str) -> bool {
            Command::new("git")
                .arg("-C")
                .arg(self.repo())
                .args([
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{name}"),
                ])
                .output()
                .unwrap()
                .status
                .success()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn commit(repo: &Path, file: &str) {
        std::fs::write(repo.join(file), file).unwrap();
        run_git(repo, &["add", file]);
        run_git(repo, &["commit", "-m", file]);
    }

    fn fixture() -> Fixture {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("ayeaye-clean-up-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let f = Fixture { root };
        run_git(&f.root, &["init", "--bare", "remote.git"]);
        run_git(&f.root, &["init", "r"]);
        let remote = f.root.join("remote.git");
        f.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        commit(&f.repo(), "c0");
        f.git(&[
            "push",
            "origin",
            "HEAD:refs/heads/unpushed",
            "HEAD:refs/heads/gone",
        ]);
        commit(&f.repo(), "c1");
        let own = ["merged", "dirty", "busy", "clean-wt", "unpushed", "gone"];
        for name in own {
            f.git(&["checkout", "-b", name]);
            commit(&f.repo(), &format!("{name}.txt"));
            f.git(&["checkout", "main"]);
        }
        f.git(&[
            "merge",
            "--no-edit",
            "merged",
            "dirty",
            "busy",
            "clean-wt",
            "unpushed",
            "gone",
        ]);
        f.git(&["fetch", "origin"]);
        f.git(&["branch", "--set-upstream-to=origin/unpushed", "unpushed"]);
        f.git(&["branch", "--set-upstream-to=origin/gone", "gone"]);
        f.git(&["push", "origin", ":gone"]);
        f.git(&["fetch", "--prune", "origin"]);
        for name in ["squashed", "open", "pushed"] {
            f.git(&["checkout", "-b", name]);
            commit(&f.repo(), &format!("{name}.txt"));
            f.git(&["checkout", "main"]);
        }
        commit(&f.repo(), "c2");
        f.git(&["cherry-pick", "squashed"]);
        f.git(&["cherry-pick", "pushed"]);
        f.git(&["push", "-u", "origin", "pushed", "open"]);
        f.git(&["branch", "fresh"]);
        for name in ["dirty", "busy", "clean-wt"] {
            f.git(&["worktree", "add", f.wt(name).to_str().unwrap(), name]);
        }
        std::fs::write(f.wt("dirty").join("scratch"), "x").unwrap();
        f
    }

    fn removal(branch: &str, worktree: Option<PathBuf>) -> Removal {
        Removal {
            branch: branch.into(),
            sha: String::new(),
            worktree,
        }
    }

    /// A removal carrying the branch's current tip, as a fresh survey would.
    fn at_tip(f: &Fixture, branch: &str, worktree: Option<PathBuf>) -> Removal {
        Removal {
            sha: f.git(&["rev-parse", branch]).trim().to_string(),
            ..removal(branch, worktree)
        }
    }

    #[tokio::test]
    async fn survey_sorts_branches_into_removable_unprovable_and_kept() {
        let f = fixture();
        let busy = [f.wt("busy").join("sub")];
        let got = survey(&f.repo(), &f.root, Some(&busy)).await.unwrap();
        let names = |items: &[Removal]| items.iter().map(|r| r.branch.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(&got.removals),
            ["clean-wt", "gone", "merged", "pushed"]
        );
        assert_eq!(got.removals[0].worktree, Some(f.wt("clean-wt")));
        assert_eq!(got.removals[1].worktree, None);
        assert_eq!(got.unprovable, [at_tip(&f, "open", None)]);
        assert_eq!(got.forced, ["squashed"]);
        assert_eq!(
            got.kept,
            [
                "Keeping busy: a pane is working in it.",
                "Keeping dirty: its worktree has uncommitted changes.",
                "Keeping unpushed: it has commits not pushed to origin/unpushed.",
            ]
        );
    }

    #[tokio::test]
    async fn not_knowing_where_panes_are_keeps_every_worktree() {
        let f = fixture();
        let got = survey(&f.repo(), &f.root, None).await.unwrap();
        let names: Vec<_> = got.removals.iter().map(|r| r.branch.as_str()).collect();
        assert_eq!(names, ["gone", "merged", "pushed"]);
        assert!(got.kept.contains(
            &"Keeping clean-wt: I couldn't tell whether a pane is working in it.".to_string()
        ));
        assert!(got.kept.contains(
            &"Keeping busy: I couldn't tell whether a pane is working in it.".to_string()
        ));
    }

    #[tokio::test]
    async fn a_repo_outside_the_checkouts_directory_is_refused() {
        let f = fixture();
        let elsewhere = f.root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let why = survey(&f.repo(), &elsewhere, Some(&[])).await.unwrap_err();
        assert!(
            why.ends_with(&format!("is outside {}", elsewhere.display())),
            "{why}"
        );
    }

    #[tokio::test]
    async fn remove_deletes_the_worktree_then_the_branch() {
        let f = fixture();
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said,
            ["Removed the worktree wt-clean-wt.", "Deleted clean-wt."]
        );
        assert!(!f.wt("clean-wt").exists());
        assert!(!f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn remove_never_forces_a_branch_git_would_not_delete() {
        let f = fixture();
        let item = at_tip(&f, "squashed", None);
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said,
            ["Kept squashed: git won't delete it without forcing."]
        );
        assert!(f.has_branch("squashed"));
    }

    #[tokio::test]
    async fn a_cherry_merged_branch_with_a_live_upstream_containing_it_is_deleted() {
        let f = fixture();
        let item = at_tip(&f, "pushed", None);
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said, ["Deleted pushed."]);
        assert!(!f.has_branch("pushed"));
    }

    #[tokio::test]
    async fn a_branch_that_moved_since_the_survey_is_kept() {
        let f = fixture();
        let seen = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        let item = seen.removals.iter().find(|r| r.branch == "pushed").unwrap();
        f.git(&["checkout", "pushed"]);
        commit(&f.repo(), "later");
        f.git(&["push", "origin", "pushed"]);
        f.git(&["checkout", "main"]);
        let said = remove(&f.repo(), &f.root, Some(&[]), item).await;
        assert_eq!(said, ["Kept pushed: it has moved since I looked."]);
        assert!(f.has_branch("pushed"));
    }

    #[tokio::test]
    async fn remove_keeps_a_worktree_with_ignored_files_but_not_build_output() {
        let f = fixture();
        let exclude = f.repo().join(".git/info/exclude");
        std::fs::write(exclude, ".env\ntarget/\n").unwrap();
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        std::fs::write(f.wt("clean-wt").join(".env"), "secret").unwrap();
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said, ["Kept clean-wt: it has .env."]);
        assert!(f.wt("clean-wt").exists());
        std::fs::remove_file(f.wt("clean-wt").join(".env")).unwrap();
        std::fs::create_dir(f.wt("clean-wt").join("target")).unwrap();
        std::fs::write(f.wt("clean-wt").join("target/out"), "x").unwrap();
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said,
            ["Removed the worktree wt-clean-wt.", "Deleted clean-wt."]
        );
    }

    #[tokio::test]
    async fn remove_keeps_a_worktree_a_pane_is_inside() {
        let f = fixture();
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let busy = [f.wt("clean-wt").join("sub")];
        let said = remove(&f.repo(), &f.root, Some(&busy), &item).await;
        assert_eq!(said, ["Kept clean-wt: a pane is working in it."]);
        assert!(f.wt("clean-wt").exists());
    }

    #[tokio::test]
    async fn remove_refuses_a_repo_outside_the_checkouts_directory() {
        let f = fixture();
        let elsewhere = f.root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let item = at_tip(&f, "merged", None);
        let said = remove(&f.repo(), &elsewhere, Some(&[]), &item).await;
        assert_eq!(
            said,
            [format!(
                "Kept merged: {} is outside {}.",
                f.repo().display(),
                elsewhere.display()
            )]
        );
        assert!(f.has_branch("merged"));
    }

    #[tokio::test]
    async fn remove_rechecks_the_worktree_after_the_survey() {
        let f = fixture();
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        std::fs::write(f.wt("clean-wt").join("late"), "x").unwrap();
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said,
            ["Kept clean-wt: its worktree has uncommitted changes."]
        );
        assert!(f.wt("clean-wt").exists());
        assert!(f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn a_locked_worktree_is_kept() {
        let f = fixture();
        f.git(&["worktree", "lock", f.wt("clean-wt").to_str().unwrap()]);
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        assert!(
            got.kept
                .contains(&"Keeping clean-wt: its worktree is locked.".to_string())
        );
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said, ["Kept clean-wt: its worktree is locked."]);
        assert!(f.wt("clean-wt").exists());
    }

    #[tokio::test]
    async fn a_worktree_with_another_worktree_inside_an_ignored_directory_is_kept() {
        let f = fixture();
        std::fs::write(f.repo().join(".git/info/exclude"), ".worktrees/\n").unwrap();
        let inner = f.wt("clean-wt").join(".worktrees/inner");
        f.git(&[
            "worktree",
            "add",
            "-b",
            "inner",
            inner.to_str().unwrap(),
            "main",
        ]);
        std::fs::write(inner.join("precious"), "x").unwrap();
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        assert!(
            got.kept
                .contains(&"Keeping clean-wt: another worktree is inside it.".to_string())
        );
        assert!(got.removals.iter().all(|r| r.branch != "clean-wt"));
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said, ["Kept clean-wt: another worktree is inside it."]);
        assert!(inner.join("precious").exists());
    }

    #[tokio::test]
    async fn a_worktree_holding_another_repository_in_an_ignored_directory_is_kept() {
        let f = fixture();
        std::fs::write(f.repo().join(".git/info/exclude"), "vendor/\n").unwrap();
        let nested = f.wt("clean-wt").join("vendor/deep/lib");
        std::fs::create_dir_all(&nested).unwrap();
        run_git(&nested, &["init"]);
        std::fs::write(nested.join("work"), "x").unwrap();
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said,
            ["Kept clean-wt: it holds another repository in vendor."]
        );
        assert!(nested.join("work").exists());
    }

    #[tokio::test]
    async fn busy_paths_skips_the_panes_being_closed() {
        let tmux = crate::tmux::Tmux::spelled(
            &["sh", "-c", "printf '%%1\\t/a\\n%%2\\t/b\\n'", "--"],
            Duration::from_secs(5),
        );
        let got = busy_paths(&tmux, &["%1".to_string()]).await;
        assert_eq!(got, Some(vec![PathBuf::from("/b")]));
        let broken = crate::tmux::Tmux::spelled(&["false"], Duration::from_secs(5));
        assert_eq!(busy_paths(&broken, &[]).await, None);
    }

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","window":"4","name":"x","cmd":"node","kind":"codex","state":"waiting","age":200000},
        {"id":"workmac/%7","session":"loom","window":"2","name":"x","cmd":"node","kind":"claude","state":"waiting","age":200000},
        {"id":"archbtw/%5","session":"ayeaye","window":"1","name":"x","cmd":"node","kind":"claude","state":"working","age":5}]}"#;

    fn codex() -> Idle {
        Idle {
            pane: "archbtw/%12".into(),
            to: "codex in deadwood, window 4".into(),
            state: Some(State::Waiting),
            age: Some(200_000),
        }
    }

    /// What `execute` says and whether it closed anything, over `overview` at the yes.
    async fn at_the_yes(f: &Fixture, overview: String, agents: &[Idle]) -> (String, bool) {
        let app = crate::verbs::fake_daemon(vec![
            ("/api/overview", overview),
            (ayeaye_core::http::route::KILL, r#"{"ok":true}"#.into()),
        ])
        .await;
        let said = execute(
            &f.root.display().to_string(),
            agents,
            &[],
            Some(&app),
            &no_panes(),
        )
        .await;
        (said.clone(), said.contains("Closed"))
    }

    #[tokio::test]
    async fn an_agent_that_worked_and_went_idle_again_is_kept() {
        let f = fixture();
        let overview = OVERVIEW.replace(r#""age":200000"#, r#""age":30"#);
        let (said, closed) = at_the_yes(&f, overview, &[codex()]).await;
        assert!(!closed, "{said}");
        assert_eq!(
            said,
            "Kept the codex in deadwood, window 4: it has been active since I asked."
        );
    }

    #[tokio::test]
    async fn a_pane_id_reused_by_another_agent_is_kept() {
        let f = fixture();
        let overview = OVERVIEW.replace("deadwood", "elsewhere");
        let (said, closed) = at_the_yes(&f, overview, &[codex()]).await;
        assert!(!closed, "{said}");
        assert_eq!(
            said,
            "Kept the codex in deadwood, window 4: I can't find it any more."
        );
    }

    #[tokio::test]
    async fn an_unchanged_idle_agent_is_closed() {
        let f = fixture();
        let (said, closed) = at_the_yes(&f, OVERVIEW.into(), &[codex()]).await;
        assert!(closed, "{said}");
    }

    fn no_panes() -> Tmux {
        Tmux::spelled(&["sh", "-c", "true", "--"], Duration::from_secs(5))
    }

    const BOARD: &str =
        r#"case "$*" in "issue show DEMO-7 --json") echo '{"status":"done"}';; *) exit 1;; esac"#;

    async fn ctx_over(f: &Fixture, text: &str) -> Ctx {
        let app = crate::verbs::fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        ctx_on(f, text, Some(app), BOARD)
    }

    fn ctx_on(f: &Fixture, text: &str, app: Option<App>, board: &str) -> Ctx {
        let (cliban, _) = crate::verbs::fakes::cliban("clean-up", board);
        let mut ctx = crate::verbs::fakes::ctx(cliban, app, text);
        ctx.checkouts = Some(f.root.clone());
        ctx.devices.tmux = no_panes();
        ctx
    }

    fn add_ticket_branch(f: &Fixture) {
        f.git(&["checkout", "-b", "demo-7-x"]);
        commit(&f.repo(), "demo.txt");
        f.git(&["push", "-u", "origin", "demo-7-x"]);
        f.git(&["checkout", "main"]);
    }

    #[test]
    fn older_than_reads_the_time_said_and_defaults_to_a_day() {
        assert_eq!(older_than("clean up everywhere"), DAY);
        assert_eq!(older_than("agents idle for 3 hours"), 3 * 3600);
        assert_eq!(older_than("idle longer than an hour"), 3600);
        assert_eq!(older_than("untouched in two days"), 2 * DAY);
        assert_eq!(older_than("for a week"), 7 * DAY);
    }

    #[test]
    fn ticket_and_milestone_names_are_read_from_branches() {
        assert_eq!(ticket_of("demo-7-x").as_deref(), Some("DEMO-7"));
        assert_eq!(ticket_of("demo-7"), None);
        assert_eq!(ticket_of("feat-add-thing"), None);
        assert_eq!(
            slug("Butler: Answers  worth hearing!"),
            "butler-answers-worth-hearing"
        );
    }

    #[tokio::test]
    async fn proposes_agents_merged_branches_and_worktrees_keeping_the_probable_ones() {
        let f = fixture();
        add_ticket_branch(&f);
        let ctx = ctx_over(&f, "clean up everywhere").await;
        let Write::CleanUp {
            place,
            root,
            agents,
            prunes,
            summary,
        } = plan(&ctx, None).await.unwrap()
        else {
            panic!("not a clean-up")
        };
        assert_eq!(place, "everywhere");
        assert_eq!(root, f.root.display().to_string());
        assert_eq!(agents, [codex()]);
        let branches: Vec<_> = prunes.iter().map(|p| p.branch.as_str()).collect();
        assert_eq!(branches, ["busy", "clean-wt", "gone", "merged", "pushed"]);
        assert_eq!(
            prunes[1].worktree,
            Some(f.wt("clean-wt").display().to_string())
        );
        assert_eq!(prunes[2].worktree, None);
        assert_eq!(
            summary,
            "Close 1 agent: the codex in deadwood, window 4. \
             Remove 2 worktrees and 5 merged branches in r: busy with its worktree, clean-wt with its worktree, gone, merged, pushed. \
             Can't close the claude in loom, window 2, on workmac from here. \
             Keeping dirty: its worktree has uncommitted changes. \
             Keeping unpushed: it has commits not pushed to origin/unpushed. \
             Keeping 1 branch in r that git won't delete without forcing, though the work is in main. \
             Leaving 1 branch in r that was never started: fresh. \
             Keeping 1 branch probably merged in r, done on the board but not provably in main: demo-7-x. Say clean up everywhere with those too to include them."
        );

        for text in [
            "clean up everywhere, those too",
            "clean up everywhere with those two",
            "clean up everywhere, them too",
            "clean up everywhere, them two",
        ] {
            let ctx = ctx_over(&f, text).await;
            let Write::CleanUp {
                prunes, summary, ..
            } = (WRITER.propose)(&ctx, None).await.unwrap()
            else {
                panic!("not a clean-up")
            };
            assert!(prunes.iter().any(|p| p.branch == "demo-7-x"), "{text}");
            assert!(
                summary.contains("pushed, demo-7-x (probably merged)."),
                "{summary}"
            );
            assert!(!summary.contains("Keeping 1 probably"), "{summary}");
        }
        let ctx = ctx_over(&f, "clean up everywhere, not the probably merged ones").await;
        assert!(
            plan(&ctx, None)
                .await
                .is_ok_and(|w| w.body().contains("Keeping 1 branch probably"))
        );
    }

    #[tokio::test]
    async fn a_milestone_the_board_completed_is_read_out_as_probably_merged() {
        let f = fixture();
        f.git(&["checkout", "-b", "milestone/butler-answers"]);
        commit(&f.repo(), "m.txt");
        f.git(&["push", "-u", "origin", "milestone/butler-answers"]);
        f.git(&["checkout", "main"]);
        let board = r#"case "$*" in
            "project ls --json") echo '{"key":"R","name":"r"}';;
            "milestone ls -p R -s completed --json") echo '{"name":"Butler Answers!"}';;
            *) exit 1;; esac"#;
        let app = crate::verbs::fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        let ctx = ctx_on(&f, "clean up everywhere", Some(app), board);
        let Write::CleanUp { summary, .. } = (WRITER.propose)(&ctx, None).await.unwrap() else {
            panic!("not a clean-up")
        };
        assert!(
            summary.contains("Keeping 1 branch probably merged in r, done on the board but not provably in main: milestone/butler-answers."),
            "{summary}"
        );
    }

    #[tokio::test]
    async fn what_could_not_be_looked_at_is_said_not_skipped() {
        let f = fixture();
        // The app is down: git still gets cleaned, and the gap is said.
        let down = crate::verbs::fake_daemon(vec![]).await;
        let ctx = ctx_on(&f, "clean up everywhere", Some(down), BOARD);
        let Write::CleanUp {
            agents, summary, ..
        } = plan(&ctx, None).await.unwrap()
        else {
            panic!("not a clean-up")
        };
        assert!(agents.is_empty());
        assert!(summary.starts_with("Remove 2 worktrees and 5 merged branches in r"));
        assert!(summary.contains("I couldn't read the agents, so I didn't look at them."));

        let unread = r#"{"host":"archbtw","panes":[],"hosts":[{"host":"workmac","error":"down"}]}"#;
        let app = crate::verbs::fake_daemon(vec![("/api/overview", unread.into())]).await;
        let ctx = ctx_on(&f, "clean up everywhere", Some(app), BOARD);
        let write = plan(&ctx, None).await.unwrap();
        assert!(write.body().contains("Couldn't read panes on workmac."));

        let mut ctx = ctx_on(&f, "clean up everywhere", None, BOARD);
        ctx.checkouts = None;
        assert_eq!(
            plan(&ctx, None).await.unwrap_err(),
            "There's nothing to clean up anywhere. I couldn't reach the app, so I didn't look at agents. I don't know where your checkouts are, so I didn't look at branches."
        );
    }

    #[tokio::test]
    async fn an_unread_host_is_said_once_before_the_readback_not_inside_it() {
        use crate::verbs::{Answer, Pipeline, Trace};
        let f = fixture();
        let unread = r#"{"host":"archbtw","panes":[],"hosts":[{"host":"workmac","error":"down"}]}"#;
        let settings = crate::butler::Settings::resolve(|_| None, "");
        let (cliban, _) = crate::verbs::fakes::script("unread-act", "cliban", BOARD);
        let pipeline = Pipeline::from_settings(&settings, cliban.display().to_string()).unwrap();
        for lone in [false, true] {
            let app = crate::verbs::fake_daemon(vec![("/api/overview", unread.into())]).await;
            let mut ctx = ctx_on(&f, "clean up everywhere", Some(app), BOARD);
            // Without checkouts there is nothing to clean: the Err sentence.
            ctx.checkouts = (!lone).then(|| f.root.clone());
            let mut out = Answer {
                reply: String::new(),
                trace: Trace::default(),
                proposal: None,
                clarify: None,
                material: None,
            };
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let said = pipeline
                .act(CLEAN_UP, None, &ctx, &[], deadline, &mut out)
                .await;
            assert_eq!(said.matches("I can't reach workmac.").count(), 1, "{said}");
            assert!(!said.contains("Couldn't read panes on workmac"), "{said}");
            if !lone {
                assert!(
                    said.trim_start().starts_with("I can't reach workmac."),
                    "{said}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_repo_that_cannot_be_surveyed_is_named() {
        let f = fixture();
        // Reached through a link, the repo is outside the checkouts directory.
        let sub = f.root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::os::unix::fs::symlink(f.repo(), sub.join("r")).unwrap();
        let mut ctx = ctx_on(&f, "clean up everywhere", None, BOARD);
        ctx.checkouts = Some(sub.clone());
        let why = plan(&ctx, None).await.unwrap_err();
        assert!(
            why.contains(&format!(
                "Couldn't check r: {} is outside {}.",
                f.repo().display(),
                sub.display()
            )),
            "{why}"
        );
    }

    #[tokio::test]
    async fn a_project_scope_only_looks_in_its_own_checkouts() {
        let f = fixture();
        let ctx = ctx_over(&f, "clean up demo kit").await;
        let project = Target {
            id: "project:DEMO".into(),
            kind: "project".into(),
            label: "Demo kit (project DEMO)".into(),
        };
        let why = plan(&ctx, Some(&project)).await.unwrap_err();
        assert!(
            why.starts_with("There's nothing to clean up in Demo kit."),
            "{why}"
        );
    }

    #[tokio::test]
    async fn another_host_cannot_be_cleaned_from_here() {
        let f = fixture();
        let ctx = ctx_over(&f, "clean up workmac").await;
        let host = Target {
            id: "host:workmac".into(),
            kind: "host".into(),
            label: "workmac".into(),
        };
        let why = plan(&ctx, Some(&host)).await.unwrap_err();
        assert!(
            why.contains("There's nothing to clean up in workmac."),
            "{why}"
        );
        assert!(why.contains("Can't close the claude in loom, window 2, on workmac from here."));
        assert!(why.contains("Branches on workmac can't be cleaned from here."));
    }

    #[tokio::test]
    async fn execute_closes_the_agents_then_removes_the_branches() {
        let f = fixture();
        let app = crate::verbs::fake_daemon(vec![
            ("/api/overview", OVERVIEW.into()),
            (ayeaye_core::http::route::KILL, r#"{"ok":true}"#.into()),
        ])
        .await;
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let prune = Prune {
            repo: f.repo().display().to_string(),
            branch: item.branch,
            sha: item.sha,
            worktree: Some(f.wt("clean-wt").display().to_string()),
        };
        let agents = [codex()];
        let said = execute(
            &f.root.display().to_string(),
            &agents,
            &[prune],
            Some(&app),
            &no_panes(),
        )
        .await;
        assert_eq!(
            said,
            "Closed the codex in deadwood, window 4. Removed the worktree wt-clean-wt. Deleted clean-wt."
        );
        assert!(!f.wt("clean-wt").exists());
        assert!(!f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn an_agent_that_started_again_is_kept_and_the_idle_one_closed() {
        let f = fixture();
        let overview = OVERVIEW.replace(
            r#""kind":"codex","state":"waiting""#,
            r#""kind":"codex","state":"working""#,
        );
        let app = crate::verbs::fake_daemon(vec![
            (
                "/api/overview",
                overview.replace("archbtw/%5", "archbtw/%6").replace(
                    r#""kind":"claude","state":"working""#,
                    r#""kind":"claude","state":"waiting""#,
                ),
            ),
            (ayeaye_core::http::route::KILL, r#"{"ok":true}"#.into()),
        ])
        .await;
        let agents = [
            codex(),
            Idle {
                pane: "archbtw/%6".into(),
                to: "claude in ayeaye, window 1".into(),
                state: Some(State::Waiting),
                age: Some(5),
            },
        ];
        let said = execute(
            &f.root.display().to_string(),
            &agents,
            &[],
            Some(&app),
            &no_panes(),
        )
        .await;
        assert_eq!(
            said,
            "Kept the codex in deadwood, window 4: it is working now. Closed the claude in ayeaye, window 1."
        );
        let down = crate::verbs::fake_daemon(vec![]).await;
        let said = execute(
            &f.root.display().to_string(),
            &agents,
            &[],
            Some(&down),
            &no_panes(),
        )
        .await;
        assert_eq!(
            said,
            "I couldn't re-read the agents, so I closed none of them."
        );
    }

    #[tokio::test]
    async fn remove_keeps_a_worktree_that_now_holds_another_branch() {
        let f = fixture();
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        f.git(&[
            "-C",
            f.wt("clean-wt").to_str().unwrap(),
            "checkout",
            "--detach",
        ]);
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said,
            ["Kept clean-wt: its worktree has something else checked out now."]
        );
        assert!(f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn a_tag_named_like_a_branch_does_not_change_the_answer() {
        let f = fixture();
        // `open` is unmerged; a tag of the same name on main must not make it look merged.
        f.git(&["tag", "open", "main"]);
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        assert!(got.removals.iter().all(|r| r.branch != "open"));
        assert!(got.unprovable.iter().any(|r| r.branch == "open"));
    }

    fn exclude(f: &Fixture, patterns: &str) {
        std::fs::write(f.repo().join(".git/info/exclude"), patterns).unwrap();
    }

    /// Asserts `clean-wt` is kept by both survey and remove, naming `why`, and
    /// that `precious` is still on disk afterwards.
    async fn assert_kept(f: &Fixture, why: &str, precious: &Path) {
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        assert!(
            got.kept.contains(&format!("Keeping clean-wt: {why}.")),
            "{:?}",
            got.kept
        );
        assert!(got.removals.iter().all(|r| r.branch != "clean-wt"));
        let item = at_tip(f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said, [format!("Kept clean-wt: {why}.")]);
        assert!(precious.exists());
        assert!(f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn ignored_directories_that_are_not_build_output_keep_the_worktree() {
        for (dir, file) in [
            ("data", "precious.db"),
            (".shots", "a.png"),
            (".claude", "settings.local.json"),
            ("out", "result"),
        ] {
            let f = fixture();
            exclude(&f, &format!("{dir}/\n"));
            let precious = f.wt("clean-wt").join(dir).join(file);
            std::fs::create_dir_all(precious.parent().unwrap()).unwrap();
            std::fs::write(&precious, "x").unwrap();
            assert_kept(&f, &format!("it has {dir}/"), &precious).await;
        }
    }

    #[tokio::test]
    async fn build_output_alone_still_lets_the_worktree_go() {
        let f = fixture();
        exclude(&f, "target/\nnode_modules/\n*.pyc\n");
        let wt = f.wt("clean-wt");
        for dir in ["target", "node_modules"] {
            std::fs::create_dir(wt.join(dir)).unwrap();
            std::fs::write(wt.join(dir).join("x"), "x").unwrap();
        }
        std::fs::write(wt.join("foo.pyc"), "x").unwrap();
        let item = at_tip(&f, "clean-wt", Some(wt.clone()));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said,
            ["Removed the worktree wt-clean-wt.", "Deleted clean-wt."]
        );
        assert!(!wt.exists());
    }

    #[tokio::test]
    async fn a_repo_that_hides_untracked_files_cannot_hide_them_from_the_check() {
        let f = fixture();
        f.git(&["config", "status.showUntrackedFiles", "no"]);
        let precious = f.wt("clean-wt").join("notes.txt");
        std::fs::write(&precious, "x").unwrap();
        assert_kept(&f, "its worktree has uncommitted changes", &precious).await;
    }

    #[tokio::test]
    async fn files_git_was_told_not_to_watch_keep_the_worktree() {
        for flag in ["--skip-worktree", "--assume-unchanged"] {
            let f = fixture();
            let wt = f.wt("clean-wt");
            run_git(&wt, &["update-index", flag, "c0"]);
            std::fs::write(wt.join("c0"), "edited").unwrap();
            assert_kept(&f, "it has files git was told not to watch", &wt.join("c0")).await;
        }
    }

    #[tokio::test]
    async fn repositories_deep_or_bare_inside_an_ignored_directory_keep_the_worktree() {
        let f = fixture();
        exclude(&f, "vendor/\n");
        let deep = f.wt("clean-wt").join("vendor/a/b/c/d/e/lib");
        std::fs::create_dir_all(&deep).unwrap();
        run_git(&deep, &["init"]);
        std::fs::write(deep.join("work"), "x").unwrap();
        assert_kept(&f, "it has vendor/", &deep.join("work")).await;

        let f = fixture();
        exclude(&f, "vendor/\n");
        let bare = f.wt("clean-wt").join("vendor/b.git");
        std::fs::create_dir_all(&bare).unwrap();
        run_git(&bare, &["init", "--bare"]);
        assert_kept(&f, "it has vendor/", &bare.join("HEAD")).await;
    }

    #[tokio::test]
    async fn a_branch_being_rebased_is_kept() {
        let f = fixture();
        f.git(&["checkout", "-b", "rb"]);
        commit(&f.repo(), "clash");
        f.git(&["checkout", "main"]);
        f.git(&["merge", "--ff-only", "rb"]);
        f.git(&["checkout", "-b", "other", "main~1"]);
        std::fs::write(f.repo().join("clash"), "different").unwrap();
        f.git(&["add", "clash"]);
        f.git(&["commit", "-m", "other"]);
        f.git(&["checkout", "main"]);
        let wt = f.wt("rb");
        f.git(&["worktree", "add", wt.to_str().unwrap(), "rb"]);
        let started = Command::new("git")
            .arg("-C")
            .arg(&wt)
            .args(["rebase", "other"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        assert!(!started.status.success(), "the rebase should conflict");
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        assert!(got.removals.iter().all(|r| r.branch != "rb"));
        let why = "Keeping rb: a rebase of it is in progress.".to_string();
        assert!(got.kept.contains(&why), "{:?}", got.kept);
        let said = remove(&f.repo(), &f.root, Some(&[]), &at_tip(&f, "rb", None)).await;
        assert_eq!(said, ["Kept rb: a rebase of it is in progress."]);
        assert!(f.has_branch("rb"));
    }

    #[tokio::test]
    async fn a_branch_never_started_is_not_called_merged() {
        let f = fixture();
        f.git(&["branch", "idle", "main~2"]);
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        assert_eq!(got.never_started, ["fresh", "idle"]);
        assert!(got.removals.iter().all(|r| r.branch != "idle"));
        let ctx = ctx_over(&f, "clean up everywhere").await;
        let said = plan(&ctx, None).await.unwrap().body().to_string();
        assert!(
            said.contains("Leaving 2 branches in r that were never started: fresh, idle."),
            "{said}"
        );
        assert!(
            !said.contains("idle with") && !said.contains(", idle,"),
            "{said}"
        );
    }

    #[tokio::test]
    async fn a_branch_with_no_evidence_of_commits_is_never_started_not_merged() {
        let f = fixture();
        let sha = f.git(&["rev-parse", "main~1"]);
        f.git(&["update-ref", "refs/heads/placeholder", sha.trim()]);
        f.git(&["branch", "expired", "main~2"]);
        f.git(&["reflog", "expire", "--expire=now", "refs/heads/expired"]);
        f.git(&["branch", "at-tip"]);
        f.git(&["reflog", "expire", "--expire=now", "refs/heads/at-tip"]);
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        for name in ["placeholder", "expired", "at-tip"] {
            assert!(got.never_started.iter().any(|b| b == name), "{name}");
            assert!(got.removals.iter().all(|r| r.branch != name), "{name}");
        }
    }

    #[tokio::test]
    async fn a_file_named_like_build_output_keeps_the_worktree() {
        let f = fixture();
        exclude(&f, "build\ndist\n");
        let wt = f.wt("clean-wt");
        std::fs::write(wt.join("build"), "notes").unwrap();
        std::fs::write(wt.join("dist"), "notes").unwrap();
        assert_kept(&f, "it has build", &wt.join("build")).await;
    }

    fn stall(f: &Fixture, tree: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(tree)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_EDITOR", "true")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            f.repo().exists(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn a_branch_with_a_patch_series_being_applied_is_kept() {
        let f = fixture();
        let wt = f.wt("clean-wt");
        std::fs::write(f.root.join("p.patch"), "From 0000000000000000000000000000000000000000 Mon Sep 17 00:00:00 2001\nFrom: t <t@t>\nSubject: x\n\n---\n zz | 1 +\n 1 file changed, 1 insertion(+)\n\ndiff --git a/zz b/zz\n--- a/zz\n+++ b/zz\n@@ -1 +1,2 @@\n nope\n+more\n").unwrap();
        stall(&f, &wt, &["am", f.root.join("p.patch").to_str().unwrap()]);
        assert!(
            f.repo()
                .join(".git/worktrees/wt-clean-wt/rebase-apply/applying")
                .exists()
        );
        assert_kept(&f, "a patch series is being applied in it", &wt).await;
    }

    #[tokio::test]
    async fn a_branch_a_bisect_started_from_is_kept() {
        let f = fixture();
        let wt = f.wt("clean-wt");
        stall(&f, &wt, &["bisect", "start", "HEAD", "HEAD~1"]);
        assert!(
            f.repo()
                .join(".git/worktrees/wt-clean-wt/BISECT_START")
                .exists()
        );
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        assert!(got.removals.iter().all(|r| r.branch != "clean-wt"));
        let why = "a bisect started from it is in progress";
        assert!(
            got.kept.contains(&format!("Keeping clean-wt: {why}.")),
            "{:?}",
            got.kept
        );
        let said = remove(&f.repo(), &f.root, Some(&[]), &at_tip(&f, "clean-wt", None)).await;
        assert_eq!(said, [format!("Kept clean-wt: {why}.")]);
        assert!(f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn a_branch_named_like_an_option_is_removed_correctly() {
        let f = fixture();
        let sha = f.git(&["rev-parse", "main~1"]);
        f.git(&[
            "update-ref",
            "-m",
            "commit: x",
            "refs/heads/-x-merged",
            sha.trim(),
        ]);
        let got = survey(&f.repo(), &f.root, Some(&[])).await.unwrap();
        let item = got
            .removals
            .iter()
            .find(|r| r.branch == "-x-merged")
            .unwrap();
        let said = remove(&f.repo(), &f.root, Some(&[]), item).await;
        assert_eq!(said, ["Deleted -x-merged."]);
        assert!(!f.has_branch("-x-merged"));
    }
}
