//! What an agent's worktree changed, as `git diff` prints it.
//!
//! `GET /api/diff?pane=&scope=branch|uncommitted|turn[&since=]` answers
//! `{"pane","scope","base","diff","truncated","untracked"}`. The diff is the
//! working tree against a commit, so one answer carries what the agent
//! committed and what it has not yet. Everything here only reads: no index
//! writes, git by argv, every path after `--`.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::json;

use crate::command;
use crate::config::Settings;

/// How long any one git call gets.
const LIMIT: Duration = Duration::from_secs(10);
/// The most diff text one answer carries.
pub const MAX_DIFF_BYTES: usize = 512 * 1024;
/// The most untracked names one answer lists.
const MAX_UNTRACKED: usize = 200;

/// The answer to one `/api/diff` request: a status and its JSON body.
pub async fn answer(
    settings: &Settings,
    pane: &str,
    scope: Option<&str>,
    since: Option<&str>,
) -> (StatusCode, String) {
    let refuse = |status, error: &str| (status, json!({ "error": error }).to_string());
    let scope = scope.unwrap_or("branch");
    if !matches!(scope, "branch" | "uncommitted" | "turn") {
        return refuse(StatusCode::BAD_REQUEST, &format!("unknown scope: {scope}"));
    }
    let since = match since.map(str::parse::<u64>) {
        None => None,
        Some(Ok(seconds)) => Some(seconds),
        Some(Err(_)) => return refuse(StatusCode::BAD_REQUEST, "bad since"),
    };
    if scope == "turn" && since.is_none() {
        return refuse(StatusCode::BAD_REQUEST, "turn needs since");
    }
    let cwd = match crate::tuios::resolve(settings, pane).await {
        crate::tuios::Named::Window(Ok(Some(agent))) => agent.cwd,
        _ => return refuse(StatusCode::NOT_FOUND, "no such pane"),
    };
    match changes(&cwd, scope, since).await {
        Ok(found) => (
            StatusCode::OK,
            json!({
                "pane": pane,
                "scope": scope,
                "base": found.base,
                "diff": found.diff,
                "truncated": found.truncated,
                "untracked": found.untracked,
            })
            .to_string(),
        ),
        Err(Refused::NotGit) => refuse(StatusCode::UNPROCESSABLE_ENTITY, "not a git repository"),
        Err(Refused::Git(why)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, &why),
    }
}

/// A worktree's changes against one commit.
#[derive(Debug)]
pub struct Changes {
    /// What was diffed against: a ref name or a short sha.
    pub base: String,
    /// Unified diff text, at most [`MAX_DIFF_BYTES`].
    pub diff: String,
    /// Whether `diff` was cut short.
    pub truncated: bool,
    /// Files git does not track yet, by name only.
    pub untracked: Vec<String>,
}

/// Why there are no changes to show.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The directory is not inside a git repository.
    NotGit,
    /// Git ran and failed, or could not run; what it said.
    Git(String),
}

/// The changes in `cwd` for one scope (`branch`, `uncommitted`, or `turn` with
/// `since` in epoch seconds).
pub async fn changes(cwd: &str, scope: &str, since: Option<u64>) -> Result<Changes, Refused> {
    if cwd.is_empty() || git(cwd, &["rev-parse", "--git-dir"]).await.is_err() {
        return Err(Refused::NotGit);
    }
    let (base, against) = match (scope, since) {
        ("uncommitted", _) => ("HEAD".to_string(), "HEAD".to_string()),
        ("turn", Some(since)) => {
            // shortcut: commit time stands in for the turn's start; a commit
            // dated before it (rebase, amend) shifts the base. Upgrade if turns
            // ever get recorded as commits or refs.
            let before = format!("--before={since}");
            match git(
                cwd,
                &["rev-list", "-1", &before, "--end-of-options", "HEAD", "--"],
            )
            .await
            {
                Ok(sha) if !sha.trim().is_empty() => {
                    let sha = sha.trim().to_string();
                    let short =
                        git(cwd, &["rev-parse", "--short", "--end-of-options", &sha]).await?;
                    (short.trim().to_string(), sha)
                }
                _ => branch_base(cwd).await?,
            }
        }
        _ => branch_base(cwd).await?,
    };
    let options = unfiltered(cwd).await?;
    let mut argv: Vec<&str> = options.iter().map(String::as_str).collect();
    argv.extend([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        // A submodule's inline diff reads its own gitdir's attributes and
        // config, which none of the parent's switches reach.
        "--submodule=short",
        "--ignore-submodules=dirty",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--no-relative",
        "--end-of-options",
        &against,
        "--",
    ]);
    let raw = git(cwd, &argv).await?;
    let (diff, truncated) = bounded(&raw, MAX_DIFF_BYTES);
    // shortcut: untracked files are named, not diffed (that would need
    // `add -N`, an index write); upgrade if Alex wants their contents inline.
    let untracked = git(
        cwd,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
            "--",
            ":/",
        ],
    )
    .await?
    .split('\0')
    .filter(|name| !name.is_empty())
    .take(MAX_UNTRACKED)
    .map(str::to_owned)
    .collect();
    Ok(Changes {
        base: base.to_string(),
        diff: diff.to_string(),
        truncated,
        untracked,
    })
}

/// Global options that keep any attributes file from selecting a filter
/// command: the agent writes `.gitattributes`, `.git/info/attributes` and the
/// config naming `core.attributesFile`, and a selected filter's clean or
/// process command runs on every working-tree file the diff reads.
async fn unfiltered(cwd: &str) -> Result<Vec<String>, Refused> {
    // shortcut: attributes come from the empty tree, so eol/text normalization
    // (and LFS) is off and a CRLF-normalized repo may show whole-file changes;
    // upgrade by reading attributes from HEAD's tree if that shows up.
    let empty = git(cwd, &["hash-object", "-t", "tree", "--stdin"]).await?;
    let mut options = vec![
        format!("--attr-source={}", empty.trim()),
        "-c".to_string(),
        "core.attributesFile=/dev/null".to_string(),
    ];
    // info/attributes has no off switch, so blank every driver the config
    // names. shortcut: a driver configured between this read and the diff
    // still runs; upgrade if git grows a switch for info/attributes.
    let names = match git(
        cwd,
        &[
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^filter\.",
        ],
    )
    .await
    {
        Ok(names) => names,
        // No match exits 1 with nothing on stderr; any other failure refuses
        // rather than blanking nothing.
        Err(Refused::Git(why)) if why.is_empty() => String::new(),
        Err(refused) => return Err(refused),
    };
    for name in names.split('\0').filter(|name| !name.is_empty()) {
        if name.contains('=') || name.contains('\u{FFFD}') {
            // `-c` would split at `=`, and a name that was not UTF-8 came
            // back lossily: either way the real driver would stay set.
            return Err(Refused::Git(format!(
                "filter name git cannot unset: {name}"
            )));
        }
        options.extend(["-c".to_string(), format!("{name}=")]);
    }
    Ok(options)
}

/// The branch's base: its name and the merge-base commit with the ref it
/// started from. With no start ref found, the branch's own HEAD.
async fn branch_base(cwd: &str) -> Result<(String, String), Refused> {
    let mut starts = Vec::new();
    if let Ok(branch) = git(cwd, &["symbolic-ref", "--short", "-q", "HEAD"]).await {
        let reference = format!("refs/heads/{}", branch.trim());
        if let Ok(log) = git(
            cwd,
            &[
                "reflog",
                "show",
                "--format=%gs",
                "--end-of-options",
                &reference,
                "--",
            ],
        )
        .await
            && let Some(from) = created_from(&log)
        {
            starts.push(from.to_string());
        }
    }
    starts.extend(["origin/HEAD", "main", "master"].map(str::to_owned));
    for start in starts {
        let commit = format!("{start}^{{commit}}");
        if git(
            cwd,
            &["rev-parse", "--verify", "-q", "--end-of-options", &commit],
        )
        .await
        .is_err()
        {
            continue;
        }
        if let Ok(sha) = git(cwd, &["merge-base", "--end-of-options", "HEAD", &start]).await {
            return Ok((start, sha.trim().to_string()));
        }
    }
    Ok(("HEAD".to_string(), "HEAD".to_string()))
}

/// The ref a branch was created from, read from its reflog (newest first):
/// the oldest entry's `branch: Created from <ref>`. `None` when the reflog no
/// longer reaches back that far, or the branch was made from `HEAD` itself.
pub fn created_from(reflog: &str) -> Option<&str> {
    let oldest = reflog.lines().rfind(|line| !line.trim().is_empty())?;
    let from = oldest.strip_prefix("branch: Created from ")?.trim();
    (!from.is_empty() && from != "HEAD").then_some(from)
}

/// `text` cut to at most `cap` bytes at a line boundary, and whether it was cut.
pub fn bounded(text: &str, cap: usize) -> (&str, bool) {
    if text.len() <= cap {
        return (text, false);
    }
    let end = text.as_bytes()[..cap]
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |newline| newline + 1);
    (&text[..end], true)
}

/// Run `git -C cwd <args>`: its stdout when it succeeds. The repo's config is
/// the agent's to write, so no call may run a command it names (fsmonitor;
/// the diff adds [`unfiltered`]) or take an optional lock a concurrent agent
/// git would trip on.
async fn git(cwd: &str, args: &[&str]) -> Result<String, Refused> {
    let mut argv = vec![
        "git",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=",
        "-c",
        "core.untrackedCache=false",
        "-C",
        cwd,
    ];
    argv.extend_from_slice(args);
    match command::run(&argv, LIMIT).await {
        Ok(ran) if ran.ok => Ok(ran.stdout),
        Ok(ran) => Err(Refused::Git(ran.stderr.trim().to_string())),
        Err(why) => Err(Refused::Git(why.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::{bounded, created_from};

    #[test]
    fn the_start_is_the_oldest_reflog_entry() {
        let log = "commit: more\ncommit: work\nbranch: Created from main\n";
        assert_eq!(created_from(log), Some("main"));
        assert_eq!(created_from("branch: Created from HEAD\n"), None);
        assert_eq!(created_from("commit: work\n"), None);
        assert_eq!(created_from(""), None);
    }

    #[test]
    fn a_long_diff_is_cut_at_a_line() {
        assert_eq!(bounded("one\ntwo\n", 8), ("one\ntwo\n", false));
        assert_eq!(bounded("one\ntwo\n", 6), ("one\n", true));
        assert_eq!(bounded("onetwo\n", 3), ("", true));
    }
}
