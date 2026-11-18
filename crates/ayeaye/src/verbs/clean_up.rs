//! What git says can be cleaned up: branches already in main, and the
//! worktrees holding them.
//!
//! Everything here is conservative on purpose. A branch is removed only when
//! nothing in its worktree is unsaved, nothing is unpushed, and no TuiOS agent is
//! sitting in it, plus one of: git can prove its commits are in main (deleted
//! by `git branch -d`, never forced, and not archived: `-d` only deletes a tip
//! reachable from HEAD or its live upstream), or its ticket is done on the
//! board and its project owns the repo (one `git update-ref --stdin`
//! transaction that archives the tip under `refs/archive/butler/<branch>/<sha>`
//! and deletes the branch pinned to the surveyed sha, so a moved branch leaves
//! no archive; `git branch <name> <sha>` restores it, even after gc). The same
//! checks run again at removal time, because the answer to "yes, do it" can
//! come minutes after the survey. Worktrees go by `git worktree remove`.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant};

use ayeaye_core::chat::neutralise;
use ayeaye_core::confirm::{self, AGENT_ID, Idle, Prune, Write};
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::route::{CHECKOUT, CLEAN_UP, HOST, Target, normalise, spoken, unread};

use super::agents::{idle, normal, said};
use super::stop_agent::close;
use super::{App, Ctx, PANES_ON, Writer, field, rows, unread_hosts};
use crate::tuios::Tuios;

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

/// One branch to delete, and the worktree holding it, if any. Merged branches
/// go by `git branch -d`; finished-ticket ones are archived and deleted in one
/// `update-ref` transaction pinned to `sha`. Both pass the same
/// `unsafe_because` checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Removal {
    pub branch: String,
    /// The branch tip the survey saw; removal is refused if it has moved.
    pub sha: String,
    pub worktree: Option<PathBuf>,
    /// A squash-merged branch git cannot prove merged, whose ticket is done:
    /// deleted by its pinned sha rather than `git branch -d`.
    pub finished: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Survey {
    /// Merged branches git can prove, safe to remove now.
    pub removals: Vec<Removal>,
    /// Branches whose ticket is done on the board, safe by every check but
    /// possibly not provable as merged (a squash merge leaves copies); each
    /// with the worktree holding it, if any.
    pub finished: Vec<Removal>,
    /// The finished branches whose tip holds work main would not take (a merge
    /// into main changes its tree, or conflicts): said aloud, tips archived.
    pub unmerged: Vec<String>,
    /// Branches kept for safety, as spoken sentences: "Keeping <branch>: <why>."
    pub kept: Vec<String>,
    /// Merged branches git won't delete without forcing (their work reached
    /// main as copies) whose ticket is not done. Counted aloud, not named:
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
    git_with(dir, args, None).await
}

async fn git_with<S: AsRef<OsStr>>(
    dir: &Path,
    args: &[S],
    input: Option<&[u8]>,
) -> Result<String, String> {
    // Paths go through as raw OS strings, never converted, so git sees exactly
    // the directory we mean.
    let mut argv: Vec<&OsStr> = vec![OsStr::new("git"), OsStr::new("-C"), dir.as_os_str()];
    argv.extend(args.iter().map(AsRef::as_ref));
    let ran = match input {
        Some(input) => crate::command::run_with_input(&argv, input, GIT_LIMIT).await,
        None => crate::command::run(&argv, GIT_LIMIT).await,
    };
    match ran {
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
    let format =
        "%(refname:lstrip=2)%00%(upstream)%00%(upstream:track)%00%(objectname)%00%(symref)";
    let out = git(repo, &["for-each-ref", "refs/heads", "--format", format]).await?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut part = line.split('\0');
            let branch = Branch {
                name: part.next()?.to_string(),
                upstream: part.next()?.to_string(),
                track: part.next()?.to_string(),
                sha: part.next()?.to_string(),
            };
            // A symbolic ref is only another name for its target's branch.
            part.next().is_some_and(str::is_empty).then_some(branch)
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
/// directories of TuiOS agents that must not be pulled out from under (None =
/// could not tell, so every worktree is busy); `done` is the keys of the
/// tickets the board calls done.
pub(crate) async fn survey(
    repo: &Path,
    root: &Path,
    busy: Option<&[PathBuf]>,
    done: &BTreeSet<String>,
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
    // Branches another ref points at: deleting one would leave that dangling.
    let aliased = git(repo, &["for-each-ref", "refs/heads", "--format=%(symref)"]).await?;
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
            finished: false,
        };
        let holders = trees
            .iter()
            .filter(|tree| tree.branch.as_deref() == Some(&branch.name))
            .count();
        let finished = ticket_of(&branch.name).is_some_and(|key| done.contains(&key))
            && holders < 2
            && !aliased.lines().any(|target| target == tip);
        match why {
            Some(why) if merged => found.kept.push(format!("Keeping {}: {why}.", branch.name)),
            Some(_) => {}
            None if merged && deletable(repo, branch).await => found.removals.push(item),
            None if finished => {
                // Work main would not take: the merge changes its tree or conflicts.
                let tree = format!("{trunk}^{{tree}}");
                let same = match git(repo, &["merge-tree", "--write-tree", &trunk, &tip]).await {
                    Ok(out) => {
                        git(repo, &["rev-parse", &tree])
                            .await
                            .ok()
                            .map(|t| t.trim().to_string())
                            == out.lines().next().map(str::to_string)
                    }
                    Err(_) => false,
                };
                if !same {
                    found.unmerged.push(branch.name.clone());
                }
                found.finished.push(Removal {
                    finished: true,
                    ..item
                });
            }
            None if merged => found.forced.push(branch.name.clone()),
            None => {}
        }
    }
    Ok(found)
}

/// What `remove` did: sentences for what was kept or failed, and counts of
/// what went, so a yes over ninety branches is one sentence, not ninety.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Removed {
    pub kept: Vec<String>,
    pub worktree: bool,
    /// Whether the branch went: `Some(true)` for a finished one (archived).
    pub deleted: Option<bool>,
}

impl Removed {
    fn kept(why: String) -> Self {
        Self {
            kept: vec![why],
            ..Self::default()
        }
    }
}

/// Archive the tip of `name` under `refs/archive/butler/<name>/<sha>` and
/// delete the branch in one transaction, pinned to `sha`: git refuses all of
/// it if the branch has moved, so no archive is left behind. `no-deref` before
/// each command keeps a symbolic ref from being followed.
async fn archive_and_delete(repo: &Path, name: &str, sha: &str) -> Result<(), String> {
    let input = format!(
        "option no-deref\nupdate refs/archive/butler/{name}/{sha} {sha}\n\
         option no-deref\ndelete refs/heads/{name} {sha}\n"
    );
    git_with(repo, &["update-ref", "--stdin"], Some(input.as_bytes()))
        .await
        .map(|_| ())
}

/// Remove one item from `repo`: re-check it is still safe, then
/// `git worktree remove` if it has a worktree, then `git branch -d` (or, for a
/// finished branch, archive its tip and delete it in one `update-ref`
/// transaction guarded by the sha seen). If the worktree stays, the branch is
/// not tried.
pub(crate) async fn remove(
    repo: &Path,
    root: &Path,
    busy: Option<&[PathBuf]>,
    item: &Removal,
) -> Removed {
    let name = &item.branch;
    if !repo_inside(repo, root) {
        return Removed::kept(format!(
            "Kept {name}: {} is outside {}.",
            repo.display(),
            root.display()
        ));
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
        return Removed::kept(format!("Kept {name}: I couldn't find it any more."));
    };
    if branch.sha != item.sha {
        return Removed::kept(format!("Kept {name}: it has moved since I looked."));
    }
    if item.worktree.is_some() && tree.is_none() {
        return Removed::kept(format!(
            "Kept {name}: its worktree is gone from git's list."
        ));
    }
    if tree
        .as_ref()
        .is_some_and(|t| t.branch.as_deref() != Some(name))
    {
        return Removed::kept(format!(
            "Kept {name}: its worktree has something else checked out now."
        ));
    }
    if let Some(why) = unsafe_because(repo, root, busy, &branch, tree.as_ref()).await {
        return Removed::kept(format!("Kept {name}: {why}."));
    }
    if !item.finished && !deletable(repo, &branch).await {
        return Removed::kept(format!("Kept {name}: git won't delete it without forcing."));
    }
    let mut done = Removed::default();
    if let Some(path) = &item.worktree {
        let args = [
            OsStr::new("worktree"),
            OsStr::new("remove"),
            OsStr::new("--"),
            path.as_os_str(),
        ];
        match git(repo, &args).await {
            Ok(_) => done.worktree = true,
            Err(why) => {
                let dir = dir_name(path);
                done.kept
                    .push(format!("Git kept the worktree {dir}: {why}."));
                return done;
            }
        }
    }
    if item.finished {
        let held = trees(repo).await.map_or(true, |all| {
            all.iter().any(|t| t.branch.as_deref() == Some(name))
        });
        if held {
            done.kept
                .push(format!("Kept {name}: a worktree still holds it."));
            return done;
        }
        match archive_and_delete(repo, name, &item.sha).await {
            Ok(()) => done.deleted = Some(true),
            Err(why) => done.kept.push(format!("Git kept {name}: {why}.")),
        }
        return done;
    }
    match git(repo, &["branch", "-d", "--", name]).await {
        Ok(_) => done.deleted = Some(false),
        Err(why) => done.kept.push(format!("Git kept {name}: {why}.")),
    }
    done
}

/// The working directory of every local TuiOS agent, except the windows whose
/// ids are in `closing`; None when TuiOS could not be asked.
pub(crate) async fn busy_paths(
    tuios: &crate::tuios::Tuios,
    closing: &[String],
) -> Option<Vec<PathBuf>> {
    let agents = tuios.agents().await.ok()?;
    Some(
        agents
            .into_iter()
            .filter(|agent| !closing.contains(&agent.window))
            .map(|agent| PathBuf::from(agent.cwd))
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

/// The keys of the tickets the board calls done; None when it can't be read.
async fn done_tickets(ctx: &Ctx) -> Option<BTreeSet<String>> {
    let listed = ctx
        .cliban
        .run(&["issue", "ls", "-p", "*", "--all", "--json"])
        .await
        .ok()?;
    Some(
        rows(&listed)?
            .iter()
            .filter(|row| field(row, "status") == "done")
            .map(|row| field(row, "key"))
            .collect(),
    )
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

/// Whether the repository in `dir` belongs to the project of ticket `key`: the
/// first dash-separated word of its name is the project's key or spoken name.
fn belongs(dir: &str, key: &str, targets: &[Target]) -> bool {
    let project = key.rsplit_once('-').map_or(key, |(project, _)| project);
    let head = normal(dir.split('-').next().unwrap_or_default());
    head == normal(project)
        || targets
            .iter()
            .any(|t| t.kind == "project" && t.tail() == project && normal(&spoken(t)) == head)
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

/// The unread-host sentences, each followed by a space, to put in front.
fn lead(unread: &[String]) -> String {
    unread.iter().map(|s| format!("{s} ")).collect()
}

const SYSTEM: &str = r#"The user is speaking to a voice assistant that cleans up a developer's machine. Decide what they asked to clean up.
agents: close idle coding-agent panes.
branches: delete merged or finished git branches (their worktrees go with them).
worktrees: remove git worktrees.
everything: more than one of these, or only a place (a repo, project or machine), or nothing in particular named."#;

const ASK_KIND: &str = "Should I clean up the agents, the branches, the worktrees, or everything?";

/// What the request names to clean: "agents", "branches", "worktrees" or
/// "everything".
async fn kind(ctx: &Ctx) -> String {
    let Some(phraser) = &ctx.phraser else {
        return String::new();
    };
    let allowed: Vec<String> = ["agents", "branches", "worktrees", "everything"]
        .map(String::from)
        .into();
    let user = format!(
        "The user says: \"{}\"\nAllowed answers: {}",
        ctx.text,
        allowed.join(", ")
    );
    let left = ctx.deadline.saturating_duration_since(Instant::now());
    // ponytail: a mixed ask like "agents and worktrees" reads as everything, and the readback still needs a yes.
    phraser
        .pick(SYSTEM, &user, &allowed, left)
        .await
        .unwrap_or_default()
}

async fn plan(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
    let kind = kind(ctx).await;
    let (look_at_agents, look_at_branches) = match kind.as_str() {
        "agents" => (true, false),
        "branches" | "worktrees" => (false, true),
        "everything" => (true, true),
        // No pick (phraser down, off-grammar, deadline spent): ask, never guess everything.
        _ => return Err(ASK_KIND.into()),
    };
    let scope = target.filter(|t| t.kind != "none");
    let place = match scope {
        None => "everywhere".to_string(),
        Some(t) if t.kind == CHECKOUT => t.tail().to_string(),
        Some(t) if t.kind == HOST => t.label.clone(),
        Some(t) => spoken(t),
    };
    let mut notes: Vec<String> = Vec::new();
    // Said first, so they are lifted out in front of the readback.
    let mut unread_first: Vec<String> = Vec::new();
    // Read even when agents weren't asked about: it says which host this is.
    let overview = match &ctx.app {
        Some(app) => match app.get(OVERVIEW_PATH).await {
            Ok(overview) => Some(overview),
            Err(_) => {
                if look_at_agents {
                    notes.push("I couldn't read the agents, so I didn't look at them.".to_string());
                }
                None
            }
        },
        None => {
            if look_at_agents {
                notes.push("I couldn't reach the app, so I didn't look at agents.".to_string());
            }
            None
        }
    };
    let here = overview.as_ref().and_then(|o| o["host"].as_str());
    let mut agents: Vec<Idle> = Vec::new();
    if let Some(overview) = overview.as_ref().filter(|_| look_at_agents) {
        unread_first.extend(unread_hosts(overview).iter().map(|h| unread(h)));
        // Never under twice the yes window: an agent that worked inside it would look idle.
        let at_least = older_than(&ctx.text).max(2 * confirm::TTL_MS / 1000);
        for agent in idle(overview, scope, at_least) {
            match agent.id.split_once('/') {
                Some((host, _)) if Some(host) == here => {
                    let to = agent.label.strip_prefix("the ").unwrap_or(&agent.label);
                    agents.push(Idle {
                        pane: agent.id.clone(),
                        to: to.to_string(),
                        state: agent.state,
                        age: agent.age,
                        agent: agent.card[AGENT_ID].as_str().map(str::to_string),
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
    if !look_at_branches {
        // Branches weren't asked about.
    } else if elsewhere {
        notes.push(format!("Branches on {place} can't be cleaned from here."));
    } else if let Some(checkouts) = &ctx.checkouts {
        root = checkouts.display().to_string();
        let closing: Vec<String> = agents
            .iter()
            .filter_map(|a| a.pane.split_once('/').map(|(_, pane)| pane.to_string()))
            .collect();
        let busy = busy_paths(&ctx.devices.tuios, &closing).await;
        let mut kept = Vec::new();
        let done = match done_tickets(ctx).await {
            Some(done) => done,
            None => {
                notes.push(
                    "I couldn't read the board, so I kept the finished-ticket branches."
                        .to_string(),
                );
                BTreeSet::new()
            }
        };
        for repo in repos(checkouts, scope).await {
            let name = dir_name(&repo);
            let ours: BTreeSet<String> = done
                .iter()
                .filter(|key| belongs(&name, key, &ctx.targets))
                .cloned()
                .collect();
            let mut found = match survey(&repo, checkouts, busy.as_deref(), &ours).await {
                Ok(found) => found,
                Err(why) => {
                    kept.push(format!("Couldn't check {name}: {why}."));
                    continue;
                }
            };
            kept.extend(found.kept);
            if kind == "worktrees" {
                found.removals.retain(|r| r.worktree.is_some());
                found.finished.retain(|r| r.worktree.is_some());
                let left = &found.finished;
                found
                    .unmerged
                    .retain(|b| left.iter().any(|r| &r.branch == b));
            }
            if kind != "worktrees" && !found.forced.is_empty() {
                kept.push(format!(
                    "Keeping {} in {name} that git won't delete without forcing, though the work is in main.",
                    count(found.forced.len(), "branch", "branches")
                ));
            }
            if kind != "worktrees" && !found.never_started.is_empty() {
                let n = found.never_started.len();
                kept.push(format!(
                    "Leaving {} in {name} that {} never started: {}.",
                    count(n, "branch", "branches"),
                    if n == 1 { "was" } else { "were" },
                    found.never_started.join(", ")
                ));
            }
            let (items, finished) = (found.removals, found.finished);
            if items.is_empty() && finished.is_empty() {
                continue;
            }
            let trees: Vec<String> = finished
                .iter()
                .filter_map(|r| r.worktree.as_deref().map(dir_name))
                .collect();
            let merged_trees = items.iter().filter(|r| r.worktree.is_some()).count();
            let fin = count(
                finished.len(),
                "finished-ticket branch",
                "finished-ticket branches",
            );
            let mut line = String::from("Remove ");
            if merged_trees > 0 {
                line += &format!("{} and ", count(merged_trees, "worktree", "worktrees"));
            }
            if items.is_empty() {
                line += &fin;
            } else {
                line += &count(items.len(), "merged branch", "merged branches");
            }
            // Finished branches name their own worktrees, so none counts twice.
            let own = match trees.len() {
                0 => String::new(),
                1 => format!(" with its worktree {}", trees[0]),
                n => format!(", {n} with their worktrees: {}", trees.join(", ")),
            };
            line += &format!(" in {name}");
            if items.is_empty() {
                line += &own;
            } else {
                let list: Vec<String> = items
                    .iter()
                    .map(|r| match r.worktree {
                        Some(_) => format!("{} with its worktree", r.branch),
                        None => r.branch.clone(),
                    })
                    .collect();
                line += &format!(": {}", list.join(", "));
                if !finished.is_empty() {
                    line += &format!("; and {fin}{own}");
                }
            }
            let work = found.unmerged.len();
            let suffix = match (work, finished.len()) {
                (0, _) => String::new(),
                (1, 1) => ", with work that isn't in main — its tip is archived".to_string(),
                (1, _) => ", 1 with work that isn't in main — its tip is archived".to_string(),
                _ => format!(", {work} with work that isn't in main — their tips are archived"),
            };
            sections.push(format!("{line}{suffix}."));
            for r in items.into_iter().chain(finished) {
                prunes.push(Prune {
                    repo: repo.display().to_string(),
                    branch: r.branch,
                    sha: r.sha,
                    worktree: r.worktree.map(|w| w.display().to_string()),
                    finished: r.finished,
                });
            }
        }
        notes.extend(kept);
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
        let mut why = format!("{}There's nothing to clean up {at}.", lead(&unread_first));
        if !notes.is_empty() {
            why += &format!(" {}", notes.join(" "));
        }
        return Err(neutralise(&why));
    }
    sections.splice(0..0, unread_first);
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
    tuios: &Tuios,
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
                    agent,
                } in agents
                {
                    let card = now.iter().find(|a| {
                        &a.id == pane && a.label.strip_prefix("the ").unwrap_or(&a.label) == to
                    });
                    let host = pane.split_once('/').map_or("", |(host, _)| host);
                    let unread = unread_hosts(&overview).contains(&format!("{PANES_ON}{host}"));
                    out.push(match card {
                        None if unread => {
                            format!("Kept the {to}: I couldn't re-read the agents on {host}.")
                        }
                        None => format!("Kept the {to}: I can't find it any more."),
                        Some(a) if a.card[AGENT_ID].as_str() != agent.as_deref() => {
                            format!("Kept the {to}: another agent is in that pane now.")
                        }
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
        let busy = busy_paths(tuios, &[]).await;
        // Counted per repo: (worktrees, merged branches, finished branches).
        let mut counts: std::collections::BTreeMap<&str, [usize; 3]> = Default::default();
        for prune in prunes {
            let item = Removal {
                branch: prune.branch.clone(),
                sha: prune.sha.clone(),
                worktree: prune.worktree.as_ref().map(PathBuf::from),
                finished: prune.finished,
            };
            let repo = Path::new(&prune.repo);
            let done = remove(repo, Path::new(root), busy.as_deref(), &item).await;
            out.extend(done.kept);
            let n = counts.entry(&prune.repo).or_default();
            n[0] += usize::from(done.worktree);
            match done.deleted {
                Some(false) => n[1] += 1,
                Some(true) => n[2] += 1,
                None => {}
            }
        }
        for (repo, [trees, merged, finished]) in counts {
            let name = dir_name(Path::new(repo));
            if trees > 0 {
                out.push(format!(
                    "Removed {} in {name}.",
                    count(trees, "worktree", "worktrees")
                ));
            }
            if merged > 0 {
                out.push(format!(
                    "Deleted {} in {name}.",
                    count(merged, "merged branch", "merged branches")
                ));
            }
            if finished > 0 {
                let (what, tips) = match finished {
                    1 => ("1 finished-ticket branch".to_string(), "its tip is"),
                    n => (format!("{n} finished-ticket branches"), "their tips are"),
                };
                out.push(format!(
                    "Deleted {what} in {name}; {tips} kept under refs/archive/butler (git branch <name> <sha> brings one back)."
                ));
            }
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

    /// What a clean removal reports: the worktree if it had one, and the branch.
    fn gone(worktree: bool, finished: bool) -> Removed {
        Removed {
            kept: vec![],
            worktree,
            deleted: Some(finished),
        }
    }

    fn removal(branch: &str, worktree: Option<PathBuf>) -> Removal {
        Removal {
            branch: branch.into(),
            sha: String::new(),
            worktree,
            finished: false,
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
    async fn survey_sorts_branches_into_removable_forced_and_kept() {
        let f = fixture();
        let busy = [f.wt("busy").join("sub")];
        let got = survey(&f.repo(), &f.root, Some(&busy), &BTreeSet::new())
            .await
            .unwrap();
        let names = |items: &[Removal]| items.iter().map(|r| r.branch.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(&got.removals),
            ["clean-wt", "gone", "merged", "pushed"]
        );
        assert_eq!(got.removals[0].worktree, Some(f.wt("clean-wt")));
        assert_eq!(got.removals[1].worktree, None);
        assert!(got.finished.is_empty());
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
        let got = survey(&f.repo(), &f.root, None, &BTreeSet::new())
            .await
            .unwrap();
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
        let why = survey(&f.repo(), &elsewhere, Some(&[]), &BTreeSet::new())
            .await
            .unwrap_err();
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
        assert_eq!(said, gone(true, false));
        assert!(!f.wt("clean-wt").exists());
        assert!(!f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn remove_never_forces_a_branch_git_would_not_delete() {
        let f = fixture();
        let item = at_tip(&f, "squashed", None);
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(
            said.kept,
            ["Kept squashed: git won't delete it without forcing."]
        );
        assert!(f.has_branch("squashed"));
    }

    #[tokio::test]
    async fn a_cherry_merged_branch_with_a_live_upstream_containing_it_is_deleted() {
        let f = fixture();
        let item = at_tip(&f, "pushed", None);
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said, gone(false, false));
        assert!(!f.has_branch("pushed"));
    }

    #[tokio::test]
    async fn a_branch_that_moved_since_the_survey_is_kept() {
        let f = fixture();
        let seen = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        let item = seen.removals.iter().find(|r| r.branch == "pushed").unwrap();
        f.git(&["checkout", "pushed"]);
        commit(&f.repo(), "later");
        f.git(&["push", "origin", "pushed"]);
        f.git(&["checkout", "main"]);
        let said = remove(&f.repo(), &f.root, Some(&[]), item).await;
        assert_eq!(said.kept, ["Kept pushed: it has moved since I looked."]);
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
        assert_eq!(said.kept, ["Kept clean-wt: it has .env."]);
        assert!(f.wt("clean-wt").exists());
        std::fs::remove_file(f.wt("clean-wt").join(".env")).unwrap();
        std::fs::create_dir(f.wt("clean-wt").join("target")).unwrap();
        std::fs::write(f.wt("clean-wt").join("target/out"), "x").unwrap();
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said, gone(true, false));
    }

    #[tokio::test]
    async fn remove_keeps_a_worktree_a_pane_is_inside() {
        let f = fixture();
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let busy = [f.wt("clean-wt").join("sub")];
        let said = remove(&f.repo(), &f.root, Some(&busy), &item).await;
        assert_eq!(said.kept, ["Kept clean-wt: a pane is working in it."]);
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
            said.kept,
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
            said.kept,
            ["Kept clean-wt: its worktree has uncommitted changes."]
        );
        assert!(f.wt("clean-wt").exists());
        assert!(f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn a_locked_worktree_is_kept() {
        let f = fixture();
        f.git(&["worktree", "lock", f.wt("clean-wt").to_str().unwrap()]);
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        assert!(
            got.kept
                .contains(&"Keeping clean-wt: its worktree is locked.".to_string())
        );
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said.kept, ["Kept clean-wt: its worktree is locked."]);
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
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        assert!(
            got.kept
                .contains(&"Keeping clean-wt: another worktree is inside it.".to_string())
        );
        assert!(got.removals.iter().all(|r| r.branch != "clean-wt"));
        let item = at_tip(&f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said.kept, ["Kept clean-wt: another worktree is inside it."]);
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
            said.kept,
            ["Kept clean-wt: it holds another repository in vendor."]
        );
        assert!(nested.join("work").exists());
    }

    #[tokio::test]
    async fn busy_paths_skips_the_agents_being_closed() {
        let tuios = Tuios::spelled(
            &[
                "sh",
                "-c",
                r#"printf '{"success":true,"agents":[{"window_id":"w1","session":"s","cwd":"/a"},{"window_id":"w2","session":"s","cwd":"/b"}]}'"#,
                "--",
            ],
            Duration::from_secs(5),
        );
        let got = busy_paths(&tuios, &["w1".to_string()]).await;
        assert_eq!(got, Some(vec![PathBuf::from("/b")]));
        let broken = Tuios::spelled(&["false"], Duration::from_secs(5));
        assert_eq!(busy_paths(&broken, &[]).await, None);
    }

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","name":"x","cmd":"node","kind":"codex","state":"waiting","age":200000},
        {"id":"workmac/%7","session":"loom","name":"x","cmd":"node","kind":"claude","state":"waiting","age":200000},
        {"id":"archbtw/%5","session":"ayeaye","name":"x","cmd":"node","kind":"claude","state":"working","age":5}]}"#;

    fn codex() -> Idle {
        Idle {
            pane: "archbtw/%12".into(),
            to: "codex agent x in deadwood session".into(),
            state: Some(State::Waiting),
            age: Some(200_000),
            agent: None,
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
            "Kept the codex agent x in deadwood session: it has been active since I asked."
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
            "Kept the codex agent x in deadwood session: I can't find it any more."
        );
    }

    #[tokio::test]
    async fn another_agent_in_the_same_pane_is_kept() {
        let f = fixture();
        let overview = OVERVIEW.replace(
            r#""kind":"codex","#,
            r#""kind":"codex","agent_id":"newcomer","#,
        );
        let was = Idle {
            agent: Some("original".into()),
            ..codex()
        };
        let (said, closed) = at_the_yes(&f, overview, &[was]).await;
        assert!(!closed, "{said}");
        assert_eq!(
            said,
            "Kept the codex agent x in deadwood session: another agent is in that pane now."
        );
    }

    #[tokio::test]
    async fn an_agent_on_a_host_that_cannot_be_read_at_the_yes_is_kept_and_says_so() {
        let f = fixture();
        let overview = r#"{"host":"archbtw","error":"down","panes":[]}"#;
        let (said, closed) = at_the_yes(&f, overview.into(), &[codex()]).await;
        assert!(!closed, "{said}");
        assert_eq!(
            said,
            "Kept the codex agent x in deadwood session: I couldn't re-read the agents on archbtw."
        );
    }

    #[tokio::test]
    async fn an_agent_idle_for_less_than_twice_the_yes_window_is_not_proposed() {
        let f = fixture();
        for (age, proposed) in [(90, false), (120, true)] {
            let overview = OVERVIEW.replace(r#""age":200000"#, &format!(r#""age":{age}"#));
            let app = crate::verbs::fake_daemon(vec![("/api/overview", overview)]).await;
            let ctx = ctx_on(&f, "agents idle for 1 minute", Some(app), BOARD).await;
            let write = plan(&ctx, None).await;
            let found = matches!(&write, Ok(Write::CleanUp { agents, .. }) if !agents.is_empty());
            assert_eq!(found, proposed, "age {age}: {write:?}");
        }
    }

    #[tokio::test]
    async fn an_unchanged_idle_agent_is_closed() {
        let f = fixture();
        let (said, closed) = at_the_yes(&f, OVERVIEW.into(), &[codex()]).await;
        assert!(closed, "{said}");
    }

    fn no_panes() -> Tuios {
        Tuios::spelled(
            &["sh", "-c", r#"echo '{"success":true,"agents":[]}'"#, "--"],
            Duration::from_secs(5),
        )
    }

    const BOARD: &str = r#"case "$*" in "issue ls -p * --all --json") echo '{"key":"DEMO-7","status":"done"}'; echo '{"key":"DEMO-8","status":"todo"}';; *) exit 1;; esac"#;

    async fn ctx_over(f: &Fixture, text: &str) -> Ctx {
        let app = crate::verbs::fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        ctx_on(f, text, Some(app), BOARD).await
    }

    async fn ctx_on(f: &Fixture, text: &str, app: Option<App>, board: &str) -> Ctx {
        let (cliban, _) = crate::verbs::fakes::cliban("clean-up", board);
        let mut ctx = crate::verbs::fakes::ctx(cliban, app, text);
        ctx.checkouts = Some(f.root.clone());
        ctx.devices.tuios = no_panes();
        // The fixture repo `r` is the checkout of project DEMO.
        ctx.targets = vec![Target::project("DEMO", "R")];
        // Most tests clean everything; the ones that pick a kind swap this out.
        ctx.phraser = Some(crate::verbs::spawn::tests::phraser("everything").await.0);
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
    fn ticket_names_are_read_from_branches() {
        assert_eq!(ticket_of("demo-7-x").as_deref(), Some("DEMO-7"));
        assert_eq!(ticket_of("demo-7"), None);
        assert_eq!(ticket_of("feat-add-thing"), None);
    }

    #[tokio::test]
    async fn proposes_agents_merged_branches_worktrees_and_a_count_of_finished_ones() {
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
        assert_eq!(
            branches,
            ["busy", "clean-wt", "gone", "merged", "pushed", "demo-7-x"]
        );
        assert_eq!(
            prunes[1].worktree,
            Some(f.wt("clean-wt").display().to_string())
        );
        assert_eq!(prunes[2].worktree, None);
        assert_eq!(
            prunes.iter().filter(|p| p.finished).count(),
            1,
            "{prunes:?}"
        );
        assert_eq!(
            summary,
            "Close 1 agent: the codex agent x in deadwood session. \
             Remove 2 worktrees and 5 merged branches in r: busy with its worktree, clean-wt with its worktree, gone, merged, pushed; and 1 finished-ticket branch, with work that isn't in main — its tip is archived. \
             Can't close the claude agent x in loom session, on workmac from here. \
             Keeping dirty: its worktree has uncommitted changes. \
             Keeping unpushed: it has commits not pushed to origin/unpushed. \
             Keeping 1 branch in r that git won't delete without forcing, though the work is in main. \
             Leaving 1 branch in r that was never started: fresh."
        );
    }

    /// Plan "clean up the agents idle a day or longer" with a model that says
    /// `reply`; also the requests the model saw.
    async fn asked(
        f: &Fixture,
        reply: &str,
    ) -> (Write, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let (phraser, seen) = crate::verbs::spawn::tests::phraser(reply).await;
        let mut ctx = ctx_over(f, "clean up the agents idle a day or longer").await;
        ctx.phraser = Some(phraser);
        (plan(&ctx, None).await.unwrap(), seen)
    }

    #[tokio::test]
    async fn naming_agents_closes_only_agents() {
        let f = fixture();
        add_ticket_branch(&f);
        let (write, seen) = asked(&f, "agents").await;
        let Write::CleanUp {
            agents,
            prunes,
            summary,
            ..
        } = write
        else {
            panic!("not a clean-up")
        };
        assert_eq!(agents, [codex()]);
        assert!(prunes.is_empty(), "{prunes:?}");
        assert!(summary.starts_with("Close 1 agent"), "{summary}");
        for word in ["Remove", "Keeping", "Leaving"] {
            assert!(!summary.contains(word), "{summary}");
        }
        let body: serde_json::Value = serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
        assert_eq!(
            body["grammar"],
            r#"root ::= "agents" | "branches" | "worktrees" | "everything""#
        );
        let user = body["messages"][1]["content"].as_str().unwrap();
        assert!(
            user.contains("clean up the agents idle a day or longer"),
            "{user}"
        );
    }

    #[tokio::test]
    async fn naming_branches_leaves_agents_alone() {
        let f = fixture();
        add_ticket_branch(&f);
        let (write, _) = asked(&f, "branches").await;
        let Write::CleanUp {
            agents,
            prunes,
            summary,
            ..
        } = write
        else {
            panic!("not a clean-up")
        };
        assert!(agents.is_empty());
        let branches: Vec<_> = prunes.iter().map(|p| p.branch.as_str()).collect();
        assert_eq!(
            branches,
            ["busy", "clean-wt", "gone", "merged", "pushed", "demo-7-x"]
        );
        assert!(
            !summary.contains("Close") && !summary.contains("Can't close"),
            "{summary}"
        );
    }

    #[tokio::test]
    async fn naming_branches_on_this_host_still_knows_the_host() {
        let f = fixture();
        let (phraser, _) = crate::verbs::spawn::tests::phraser("branches").await;
        let mut ctx = ctx_over(&f, "clean up the branches on archbtw").await;
        ctx.phraser = Some(phraser);
        let host = Target {
            id: "host:archbtw".into(),
            kind: "host".into(),
            label: "archbtw".into(),
        };
        let Write::CleanUp {
            agents,
            prunes,
            summary,
            ..
        } = plan(&ctx, Some(&host)).await.unwrap()
        else {
            panic!("not a clean-up")
        };
        assert!(agents.is_empty());
        assert!(!prunes.is_empty(), "{summary}");
        assert!(!summary.contains("can't be cleaned"), "{summary}");
    }

    #[tokio::test]
    async fn naming_worktrees_keeps_only_prunes_with_a_worktree() {
        let f = fixture();
        add_ticket_branch(&f);
        let (write, _) = asked(&f, "worktrees").await;
        let Write::CleanUp {
            agents,
            prunes,
            summary,
            ..
        } = write
        else {
            panic!("not a clean-up")
        };
        assert!(agents.is_empty());
        assert!(!prunes.is_empty());
        assert!(prunes.iter().all(|p| p.worktree.is_some()), "{prunes:?}");
        // The unmerged finished branch has no worktree, so no tip is archived.
        assert!(!summary.contains("archived"), "{summary}");
        for word in ["without forcing", "never started"] {
            assert!(!summary.contains(word), "{summary}");
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_not_allowed_asks_what_to_clean() {
        let f = fixture();
        add_ticket_branch(&f);
        let (phraser, _) = crate::verbs::spawn::tests::phraser("nonsense").await;
        let mut ctx = ctx_over(&f, "clean up the agents idle a day or longer").await;
        ctx.phraser = Some(phraser);
        assert_eq!(plan(&ctx, None).await.unwrap_err(), ASK_KIND);
    }

    #[tokio::test]
    async fn a_phraser_that_cannot_be_reached_asks_what_to_clean() {
        let f = fixture();
        add_ticket_branch(&f);
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let swap = crate::swap::Swap::at(&format!("http://127.0.0.1:{port}")).unwrap();
        let mut ctx = ctx_over(&f, "clean up everywhere").await;
        ctx.phraser = Some(crate::phrase::Phraser::new(swap, "m".into()));
        assert_eq!(plan(&ctx, None).await.unwrap_err(), ASK_KIND);
    }

    /// Finished-ticket branches in a repo of their own, as a squash-merging
    /// repo has them: two commits that reached main as one.
    fn squash_repo(f: &Fixture, branches: &[&str]) {
        for name in branches {
            f.git(&["checkout", "-b", name]);
            commit(&f.repo(), &format!("{name}-a.txt"));
            commit(&f.repo(), &format!("{name}-b.txt"));
            f.git(&["checkout", "main"]);
            f.git(&["merge", "--squash", name]);
            f.git(&["commit", "-m", &format!("squash {name}")]);
        }
    }

    async fn survey_done(f: &Fixture, done: &[&str]) -> Survey {
        let done = done.iter().map(|k| k.to_string()).collect();
        survey(&f.repo(), &f.root, Some(&[]), &done).await.unwrap()
    }

    #[tokio::test]
    async fn a_squash_merged_branch_whose_ticket_is_done_is_deleted_and_its_sha_spoken() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        // The premise: git can neither prove it merged nor delete it.
        assert!(
            f.git(&["cherry", "main", "demo-7-x"]).contains('+'),
            "cherry should not match a squash"
        );
        let got = survey_done(&f, &["DEMO-7"]).await;
        assert_eq!(
            got.finished,
            [Removal {
                finished: true,
                ..at_tip(&f, "demo-7-x", None)
            }]
        );
        assert!(got.forced.iter().all(|b| b != "demo-7-x"));
        let sha = f.git(&["rev-parse", "demo-7-x"]).trim().to_string();
        let said = remove(&f.repo(), &f.root, Some(&[]), &got.finished[0]).await;
        assert_eq!(said, gone(false, true));
        assert!(!f.has_branch("demo-7-x"));
        // And the sha really does bring it back.
        f.git(&["branch", "demo-7-x", &sha]);
        assert!(f.has_branch("demo-7-x"));
    }

    fn archives(f: &Fixture) -> String {
        f.git(&["for-each-ref", "refs/archive/butler"])
    }

    /// Delete finished branch `name` through `remove`, let git forget everything
    /// unreachable, and restore the branch from its archive ref.
    async fn restored_after_gc(f: &Fixture, name: &str) {
        let got = survey_done(f, &["DEMO-7"]).await;
        let item = got.finished.iter().find(|r| r.branch == name).unwrap();
        let sha = item.sha.clone();
        assert_eq!(
            remove(&f.repo(), &f.root, Some(&[]), item).await,
            gone(false, true)
        );
        assert!(!f.has_branch(name));
        f.git(&["reflog", "expire", "--expire-unreachable=now", "--all"]);
        f.git(&["gc", "--prune=now"]);
        f.git(&[
            "rev-parse",
            "--verify",
            &format!("refs/archive/butler/{name}/{sha}"),
        ]);
        f.git(&["branch", name, &sha]);
        assert_eq!(f.git(&["rev-parse", name]).trim(), sha);
    }

    #[tokio::test]
    async fn a_finished_branch_with_a_commit_after_the_squash_survives_gc() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        f.git(&["checkout", "demo-7-x"]);
        commit(&f.repo(), "after-squash.txt");
        f.git(&["checkout", "main"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        assert_eq!(got.unmerged, ["demo-7-x"]);
        restored_after_gc(&f, "demo-7-x").await;
    }

    #[tokio::test]
    async fn a_finished_branch_that_was_never_merged_survives_gc() {
        let f = fixture();
        f.git(&["checkout", "-b", "demo-7-y"]);
        commit(&f.repo(), "lonely.txt");
        f.git(&["checkout", "main"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        assert_eq!(got.unmerged, ["demo-7-y"]);
        restored_after_gc(&f, "demo-7-y").await;
    }

    #[tokio::test]
    async fn a_branch_that_moved_leaves_no_archive_behind() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        let seen = got.finished[0].sha.clone();
        f.git(&["checkout", "demo-7-x"]);
        commit(&f.repo(), "later");
        f.git(&["checkout", "main"]);
        // Past remove's own check: git itself must refuse the pinned old value.
        assert!(
            archive_and_delete(&f.repo(), "demo-7-x", &seen)
                .await
                .is_err()
        );
        assert!(f.has_branch("demo-7-x"));
        assert_eq!(archives(&f), "");
        remove(&f.repo(), &f.root, Some(&[]), &got.finished[0]).await;
        assert_eq!(archives(&f), "");
    }

    #[tokio::test]
    async fn deleting_a_restored_branch_again_still_works() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        let item = &got.finished[0];
        assert_eq!(
            remove(&f.repo(), &f.root, Some(&[]), item).await,
            gone(false, true)
        );
        f.git(&["branch", "demo-7-x", &item.sha]);
        assert_eq!(
            remove(&f.repo(), &f.root, Some(&[]), item).await,
            gone(false, true)
        );
    }

    #[tokio::test]
    async fn a_finished_branch_an_alias_points_at_or_two_worktrees_hold_is_not_proposed() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x", "demo-7-y"]);
        f.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/demo-7-x"]);
        let two = f.wt("two");
        f.git(&["worktree", "add", f.wt("one").to_str().unwrap(), "demo-7-y"]);
        f.git(&[
            "worktree",
            "add",
            "--force",
            two.to_str().unwrap(),
            "demo-7-y",
        ]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        assert!(got.finished.is_empty(), "{:?}", got.finished);
    }

    #[tokio::test]
    async fn a_branch_whose_ticket_is_not_done_or_not_on_the_board_is_not_proposed() {
        let f = fixture();
        squash_repo(&f, &["demo-8-x", "demo-9-x", "plain"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        assert!(got.finished.is_empty(), "{:?}", got.finished);
        assert!(got.removals.iter().all(|r| !r.branch.starts_with("demo-")));
    }

    #[tokio::test]
    async fn a_never_started_branch_is_untouched_even_when_its_ticket_is_done() {
        let f = fixture();
        f.git(&["branch", "demo-7-x"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        assert!(got.finished.is_empty());
        assert!(got.never_started.contains(&"demo-7-x".to_string()));
    }

    #[tokio::test]
    async fn a_finished_branch_that_moved_after_the_proposal_is_kept() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        f.git(&["checkout", "demo-7-x"]);
        commit(&f.repo(), "later");
        f.git(&["checkout", "main"]);
        let said = remove(&f.repo(), &f.root, Some(&[]), &got.finished[0]).await;
        assert_eq!(said.kept, ["Kept demo-7-x: it has moved since I looked."]);
        assert!(f.has_branch("demo-7-x"));
    }

    #[tokio::test]
    async fn the_delete_hands_git_the_pinned_sha_as_the_old_value() {
        // A reference-transaction hook sees what git was asked to do to the
        // ref: the delete must name the sha read at the proposal, so a branch
        // that moves in the instant before it is refused by git itself.
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        let seen = f.root.join("seen");
        let hook = f.repo().join(".git/hooks/reference-transaction");
        let body = format!(
            "#!/bin/sh\n[ \"$1\" = prepared ] && cat >> '{}'\nexit 0\n",
            seen.display()
        );
        std::fs::write(&hook, body).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        remove(&f.repo(), &f.root, Some(&[]), &got.finished[0]).await;
        let seen = std::fs::read_to_string(seen).unwrap();
        let zero = "0".repeat(got.finished[0].sha.len());
        assert!(
            seen.contains(&format!(
                "{} {zero} refs/heads/demo-7-x",
                got.finished[0].sha
            )),
            "{seen}"
        );
        // The archive is part of the same transaction.
        let sha = &got.finished[0].sha;
        assert!(
            seen.contains(&format!("{zero} {sha} refs/archive/butler/demo-7-x/{sha}")),
            "{seen}"
        );
    }

    #[tokio::test]
    async fn a_symbolic_ref_to_another_branch_is_never_a_finished_branch() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        f.git(&["checkout", "-b", "other-1-work"]);
        commit(&f.repo(), "unmerged");
        f.git(&["checkout", "main"]);
        f.git(&[
            "worktree",
            "add",
            f.wt("other-1-work").to_str().unwrap(),
            "other-1-work",
        ]);
        std::fs::write(f.wt("other-1-work").join("notes.txt"), "mine").unwrap();
        f.git(&[
            "symbolic-ref",
            "refs/heads/demo-7-alias",
            "refs/heads/other-1-work",
        ]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        let names: Vec<_> = got.finished.iter().map(|r| r.branch.as_str()).collect();
        assert_eq!(names, ["demo-7-x"]);
        // Even handed the alias at the pinned sha, removal leaves the target.
        let sha = f.git(&["rev-parse", "other-1-work"]).trim().to_string();
        let alias = Removal {
            branch: "demo-7-alias".into(),
            sha,
            worktree: None,
            finished: true,
        };
        remove(&f.repo(), &f.root, Some(&[]), &alias).await;
        assert!(f.has_branch("other-1-work"));
        assert!(f.wt("other-1-work").join("notes.txt").exists());
    }

    #[tokio::test]
    async fn a_finished_branch_with_work_in_its_worktree_is_not_proposed() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x", "demo-8-x", "demo-9-x"]);
        for name in ["demo-7-x", "demo-8-x", "demo-9-x"] {
            f.git(&["worktree", "add", f.wt(name).to_str().unwrap(), name]);
        }
        std::fs::write(f.wt("demo-7-x").join("notes.md"), "mine").unwrap(); // untracked
        std::fs::write(f.repo().join(".git/info/exclude"), "ignored.txt\ntarget/\n").unwrap();
        std::fs::write(f.wt("demo-8-x").join("ignored.txt"), "mine").unwrap();
        std::fs::create_dir(f.wt("demo-9-x").join("target")).unwrap(); // build output
        std::fs::write(f.wt("demo-9-x").join("target/o"), "x").unwrap();
        let got = survey_done(&f, &["DEMO-7", "DEMO-8", "DEMO-9"]).await;
        let names: Vec<_> = got.finished.iter().map(|r| r.branch.as_str()).collect();
        assert_eq!(names, ["demo-9-x"]);
    }

    #[tokio::test]
    async fn a_finished_branch_with_a_clean_worktree_loses_the_worktree_then_the_branch() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        f.git(&[
            "worktree",
            "add",
            f.wt("demo-7-x").to_str().unwrap(),
            "demo-7-x",
        ]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        assert_eq!(got.finished[0].worktree, Some(f.wt("demo-7-x")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &got.finished[0]).await;
        assert_eq!(said, gone(true, true));
        assert!(!f.wt("demo-7-x").exists());
        assert!(!f.has_branch("demo-7-x"));
    }

    #[tokio::test]
    async fn the_readback_counts_finished_branches_and_names_their_worktrees() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        f.git(&[
            "worktree",
            "add",
            f.wt("demo-7-x").to_str().unwrap(),
            "demo-7-x",
        ]);
        let ctx = ctx_over(&f, "clean up everywhere").await;
        let summary = plan(&ctx, None).await.unwrap().body().to_string();
        assert!(
            summary.contains(
                "Remove 2 worktrees and 5 merged branches in r: busy with its worktree, clean-wt with its worktree, gone, merged, pushed; and 1 finished-ticket branch with its worktree wt-demo-7-x."
            ),
            "{summary}"
        );
        // Only finished branches: no merged list.
        let only = fixture_only_finished();
        let ctx = ctx_on(&only, "clean up everywhere", None, BOARD).await;
        let summary = plan(&ctx, None).await.unwrap().body().to_string();
        assert!(
            summary.contains("Remove 1 finished-ticket branch in r."),
            "{summary}"
        );
    }

    fn fixture_only_finished() -> Fixture {
        only_finished_in("r", &["demo-7-x"])
    }

    /// A lone repo directory `dir` holding squash-merged `branches`.
    fn only_finished_in(dir: &str, branches: &[&str]) -> Fixture {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("ayeaye-clean-up-only-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let f = Fixture {
            root: root.canonicalize().unwrap(),
        };
        run_git(&f.root, &["init", "r"]);
        commit(&f.repo(), "c0");
        squash_repo(&f, branches);
        if dir != "r" {
            std::fs::rename(f.repo(), f.root.join(dir)).unwrap();
        }
        f
    }

    const BOARD_MANY: &str = r#"case "$*" in "issue ls -p * --all --json") for k in DEMO-7 V2-3 X86-64 KIT-158; do echo "{\"key\":\"$k\",\"status\":\"done\"}"; done;; *) exit 1;; esac"#;

    const KEYED: [&str; 5] = [
        "demo-7-unrelated",
        "DEMO-7-upper",
        "v2-3-hotfix",
        "x86-64-port",
        "kit-158-x",
    ];

    async fn proposed_in(dir: &str) -> Vec<String> {
        let f = only_finished_in(dir, &KEYED);
        let mut ctx = ctx_on(&f, "clean up everywhere", None, BOARD_MANY).await;
        ctx.targets = vec![Target::project("DEMO", "Demo kit")];
        match plan(&ctx, None).await {
            Ok(Write::CleanUp { prunes, .. }) => prunes.into_iter().map(|p| p.branch).collect(),
            _ => vec![],
        }
    }

    #[tokio::test]
    async fn a_finished_branch_is_proposed_only_in_a_repo_of_its_project() {
        assert_eq!(proposed_in("other").await, Vec::<String>::new());
        // Its project key names the repo, as does the project's spoken name.
        assert_eq!(
            proposed_in("demo").await,
            ["DEMO-7-upper", "demo-7-unrelated"]
        );
        assert_eq!(
            proposed_in("demo-kit").await,
            ["DEMO-7-upper", "demo-7-unrelated"]
        );
    }

    #[tokio::test]
    async fn the_readback_counts_finished_branches_with_work_not_in_main() {
        let f = only_finished_in("r", &["demo-7-x", "demo-7-y"]);
        f.git(&["checkout", "demo-7-y"]);
        commit(&f.repo(), "after.txt");
        f.git(&["checkout", "main"]);
        let ctx = ctx_on(&f, "clean up everywhere", None, BOARD).await;
        let said = plan(&ctx, None).await.unwrap().body().to_string();
        assert!(
            said.starts_with("Remove 2 finished-ticket branches in r, 1 with work that isn't in main \u{2014} its tip is archived."),
            "{said}"
        );
        let f = only_finished_in("r", &["demo-7-y"]);
        f.git(&["checkout", "demo-7-y"]);
        commit(&f.repo(), "after.txt");
        f.git(&["checkout", "main"]);
        let ctx = ctx_on(&f, "clean up everywhere", None, BOARD).await;
        let said = plan(&ctx, None).await.unwrap().body().to_string();
        assert!(
            said.starts_with("Remove 1 finished-ticket branch in r, with work that isn't in main \u{2014} its tip is archived."),
            "{said}"
        );
    }

    #[tokio::test]
    async fn a_yes_over_finished_branches_is_a_count_and_failures_stay_individual() {
        let f = only_finished_in("r", &["demo-7-x", "demo-7-y", "demo-7-z"]);
        f.git(&["worktree", "add", f.wt("y").to_str().unwrap(), "demo-7-y"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        let prunes: Vec<Prune> = got
            .finished
            .iter()
            .map(|item| Prune {
                repo: f.repo().display().to_string(),
                branch: item.branch.clone(),
                sha: if item.branch == "demo-7-z" {
                    "0".repeat(40)
                } else {
                    item.sha.clone()
                },
                worktree: item.worktree.as_ref().map(|w| w.display().to_string()),
                finished: true,
            })
            .collect();
        let said = execute(
            &f.root.display().to_string(),
            &[],
            &prunes,
            None,
            &no_panes(),
        )
        .await;
        assert_eq!(
            said,
            "Kept demo-7-z: it has moved since I looked. Removed 1 worktree in r. \
             Deleted 2 finished-ticket branches in r; their tips are kept under refs/archive/butler (git branch <name> <sha> brings one back)."
        );
    }

    #[tokio::test]
    async fn an_unreadable_board_keeps_the_finished_branches_and_says_so() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        let app = crate::verbs::fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        let ctx = ctx_on(&f, "clean up everywhere", Some(app), "exit 1").await;
        let Write::CleanUp {
            prunes, summary, ..
        } = plan(&ctx, None).await.unwrap()
        else {
            panic!("not a clean-up")
        };
        assert!(prunes.iter().all(|p| p.branch != "demo-7-x"));
        assert!(
            summary.contains("I couldn't read the board, so I kept the finished-ticket branches."),
            "{summary}"
        );
    }

    #[tokio::test]
    async fn execute_deletes_a_finished_branch_and_speaks_its_sha() {
        let f = fixture();
        squash_repo(&f, &["demo-7-x"]);
        let got = survey_done(&f, &["DEMO-7"]).await;
        let item = &got.finished[0];
        let prune = Prune {
            repo: f.repo().display().to_string(),
            branch: item.branch.clone(),
            sha: item.sha.clone(),
            worktree: None,
            finished: true,
        };
        let said = execute(
            &f.root.display().to_string(),
            &[],
            &[prune],
            None,
            &no_panes(),
        )
        .await;
        assert_eq!(
            said,
            "Deleted 1 finished-ticket branch in r; its tip is kept under refs/archive/butler (git branch <name> <sha> brings one back)."
        );
        assert!(!f.has_branch("demo-7-x"));
    }

    #[tokio::test]
    async fn what_could_not_be_looked_at_is_said_not_skipped() {
        let f = fixture();
        // The app is down: git still gets cleaned, and the gap is said.
        let down = crate::verbs::fake_daemon(vec![]).await;
        let ctx = ctx_on(&f, "clean up everywhere", Some(down), BOARD).await;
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
        let ctx = ctx_on(&f, "clean up everywhere", Some(app), BOARD).await;
        let write = plan(&ctx, None).await.unwrap();
        assert!(write.body().contains("Couldn't read panes on workmac."));

        let mut ctx = ctx_on(&f, "clean up everywhere", None, BOARD).await;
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
            let mut ctx = ctx_on(&f, "clean up everywhere", Some(app), BOARD).await;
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
        let mut ctx = ctx_on(&f, "clean up everywhere", None, BOARD).await;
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
        assert!(
            why.contains("Can't close the claude agent x in loom session, on workmac from here.")
        );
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
            finished: false,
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
            "Closed the codex agent x in deadwood session. Removed 1 worktree in r. Deleted 1 merged branch in r."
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
                to: "claude agent x in ayeaye session".into(),
                state: Some(State::Waiting),
                age: Some(5),
                agent: None,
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
            "Kept the codex agent x in deadwood session: it is working now. Closed the claude agent x in ayeaye session."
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
            said.kept,
            ["Kept clean-wt: its worktree has something else checked out now."]
        );
        assert!(f.has_branch("clean-wt"));
    }

    #[tokio::test]
    async fn a_tag_named_like_a_branch_does_not_change_the_answer() {
        let f = fixture();
        // `open` is unmerged; a tag of the same name on main must not make it look merged.
        f.git(&["tag", "open", "main"]);
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        assert!(got.removals.iter().all(|r| r.branch != "open"));
        assert!(got.finished.is_empty());
    }

    fn exclude(f: &Fixture, patterns: &str) {
        std::fs::write(f.repo().join(".git/info/exclude"), patterns).unwrap();
    }

    /// Asserts `clean-wt` is kept by both survey and remove, naming `why`, and
    /// that `precious` is still on disk afterwards.
    async fn assert_kept(f: &Fixture, why: &str, precious: &Path) {
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        assert!(
            got.kept.contains(&format!("Keeping clean-wt: {why}.")),
            "{:?}",
            got.kept
        );
        assert!(got.removals.iter().all(|r| r.branch != "clean-wt"));
        let item = at_tip(f, "clean-wt", Some(f.wt("clean-wt")));
        let said = remove(&f.repo(), &f.root, Some(&[]), &item).await;
        assert_eq!(said.kept, [format!("Kept clean-wt: {why}.")]);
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
        assert_eq!(said, gone(true, false));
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
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        assert!(got.removals.iter().all(|r| r.branch != "rb"));
        let why = "Keeping rb: a rebase of it is in progress.".to_string();
        assert!(got.kept.contains(&why), "{:?}", got.kept);
        let said = remove(&f.repo(), &f.root, Some(&[]), &at_tip(&f, "rb", None)).await;
        assert_eq!(said.kept, ["Kept rb: a rebase of it is in progress."]);
        assert!(f.has_branch("rb"));
    }

    #[tokio::test]
    async fn a_branch_never_started_is_not_called_merged() {
        let f = fixture();
        f.git(&["branch", "idle", "main~2"]);
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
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
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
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
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        assert!(got.removals.iter().all(|r| r.branch != "clean-wt"));
        let why = "a bisect started from it is in progress";
        assert!(
            got.kept.contains(&format!("Keeping clean-wt: {why}.")),
            "{:?}",
            got.kept
        );
        let said = remove(&f.repo(), &f.root, Some(&[]), &at_tip(&f, "clean-wt", None)).await;
        assert_eq!(said.kept, [format!("Kept clean-wt: {why}.")]);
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
        let got = survey(&f.repo(), &f.root, Some(&[]), &BTreeSet::new())
            .await
            .unwrap();
        let item = got
            .removals
            .iter()
            .find(|r| r.branch == "-x-merged")
            .unwrap();
        let said = remove(&f.repo(), &f.root, Some(&[]), item).await;
        assert_eq!(said, gone(false, false));
        assert!(!f.has_branch("-x-merged"));
    }
}
