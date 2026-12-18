//! The diff endpoint, observed over a socket against a fake tuios whose one
//! agent works in a real git repository of the test's own.
//!
//! Every test skips cleanly on a machine with no git.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use ayeaye::config::Settings;
use ayeaye_core::http::hosts::AllowedHosts;
use ayeaye_core::peer::{HostName, Peer, Registry};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The token every test logs in with.
const TOKEN: &str = "test-token-not-a-real-secret";

/// The one TuiOS window the fake lists.
const WINDOW: &str = "5d1f0a2e-7c43-4b9e-9a10-3f6e2b8c4d71";

/// A response, split into what a test asserts on.
struct Answer {
    status: u16,
    body: Vec<u8>,
}

impl Answer {
    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A running server on a port the kernel picked.
struct Server {
    port: u16,
}

impl Server {
    async fn start(settings: Settings) -> Server {
        let listener = ayeaye::server::listen(&settings)
            .await
            .expect("the settings should describe a bindable address");
        let port = listener.local_addr().expect("a bound address").port();
        let settings = Arc::new(settings);
        tokio::spawn(async move {
            let _ = ayeaye::server::serve(listener, settings).await;
        });
        Server { port }
    }

    /// A gated GET, carrying the token unless the test says otherwise.
    async fn get(&self, path: &str, token: Option<&str>) -> Answer {
        let mut headers: Vec<(&str, &[u8])> = Vec::new();
        if let Some(token) = token {
            headers.push(("X-Voice-Token", token.as_bytes()));
        }
        self.exchange("GET", path, &headers, b"").await
    }

    async fn exchange(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &[u8])],
        body: &[u8],
    ) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))
            .await
            .expect("the server should be listening");
        let mut request = format!("{method} {path} HTTP/1.1\r\n").into_bytes();
        request.extend_from_slice(format!("Host: 127.0.0.1:{}\r\n", self.port).as_bytes());
        for (name, value) in headers {
            request.extend_from_slice(name.as_bytes());
            request.extend_from_slice(b": ");
            request.extend_from_slice(value);
            request.extend_from_slice(b"\r\n");
        }
        request.extend_from_slice(b"Connection: close\r\n\r\n");
        request.extend_from_slice(body);
        stream
            .write_all(&request)
            .await
            .expect("the request should be writable");
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .expect("the response should be readable");
        parse(&raw)
    }
}

/// Split a raw HTTP/1.1 response into its parts.
fn parse(raw: &[u8]) -> Answer {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("a header/body boundary");
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .expect("a status line")
        .split_whitespace()
        .nth(1)
        .expect("a status code")
        .parse()
        .expect("a numeric status");
    Answer {
        status,
        body: raw[split + 4..].to_vec(),
    }
}

fn have_git() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}

/// The harness's own git, asserted to work.
fn git(repo: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("the harness git should run");
    assert!(
        ran.status.success(),
        "git {args:?} refused: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
}

/// A fresh directory under the target tmpdir.
fn fresh(what: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("diff-{what}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a directory");
    dir
}

/// A repository on `main` with one commit, and a branch `work` made from it.
fn repository(what: &str) -> PathBuf {
    let repo = fresh(what);
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("base.txt"), "one\ntwo\n").expect("a file");
    git(&repo, &["add", "base.txt"]);
    git(&repo, &["commit", "-qm", "base"]);
    git(&repo, &["switch", "-qc", "work", "main"]);
    repo
}

/// A server whose fake tuios lists one agent working in `cwd`, and its pane id.
async fn harness(what: &str, cwd: &Path) -> (Server, String) {
    use std::os::unix::fs::PermissionsExt;
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tuios/list-agents.json");
    let mut listed: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture).expect("the fixture")).expect("json");
    listed["agents"] = serde_json::json!([listed["agents"][0].clone()]);
    listed["agents"][0]["cwd"] = cwd.to_str().expect("a UTF-8 path").into();
    listed["agents"][0]["window_id"] = WINDOW.into();
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let list = base.join(format!("diff-{what}-list.json"));
    std::fs::write(&list, listed.to_string()).expect("a listing");
    let script = base.join(format!("diff-{what}-tuios"));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  list-agents) cat '{}' ;;\n  list-attention) echo '{{\"items\":[]}}' ;;\nesac\n",
            list.display()
        ),
    )
    .expect("a fake tuios");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let mut settings = settings_on_port(0);
    settings.tuios = ayeaye::tuios::Tuios::spelled(
        &[script.to_str().expect("a path")],
        std::time::Duration::from_secs(5),
    );
    (Server::start(settings).await, format!("desktop/{WINDOW}"))
}

fn settings_on_port(port: u16) -> Settings {
    Settings {
        bind: "127.0.0.1".to_string(),
        port,
        allowed_hosts: AllowedHosts::new("127.0.0.1", port, ""),
        token: TOKEN.to_string(),
        peers: Registry::new(vec![Peer::here(
            HostName::new("desktop").expect("a host name"),
        )])
        .expect("one peer, and it is this machine"),
        tuios: ayeaye::tuios::Tuios::spelled(
            &["/nonexistent/tuios"],
            std::time::Duration::from_secs(1),
        ),
        agents: ayeaye::session::Agents::under("/nonexistent/home"),
        cliban: ayeaye::cliban::Cliban::new("/nonexistent/cliban".to_string()),
        voice: Arc::new(ayeaye::dictate::Voice::new(
            ayeaye_core::model::settings::ModelSettings::resolve(|_| None, "")
                .expect("the defaults resolve"),
            ayeaye_core::cleanup::Policy::default(),
            "ayeaye-52-no-such-converter".to_string(),
            ayeaye::swap::Swap::at("127.0.0.1:1").expect("an address nothing listens on"),
        )),
        // No path, as in serve.rs: a test must never write into the pick
        // history of whoever is running the suite.
        store: None,
        push: None,
        ramble: Default::default(),
        drops: Default::default(),
        drops_dir: None,
        summaries: Arc::new(Mutex::new(ayeaye::overview::SummaryCache::new())),
        notify_states: ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
        pr_watch: None,
        satellite: false,
    }
}

fn encoded(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// GET /api/diff for a pane, with extra query text; the status and the JSON.
async fn diff(server: &Server, pane: &str, extra: &str) -> (u16, serde_json::Value) {
    let answer = server
        .get(
            &format!("/api/diff?pane={}{extra}", encoded(pane)),
            Some(TOKEN),
        )
        .await;
    let body = serde_json::from_slice(&answer.body).unwrap_or_else(|_| {
        panic!(
            "{} answered non-JSON: {}",
            answer.status,
            answer.body_text()
        )
    });
    (answer.status, body)
}

#[tokio::test]
async fn a_branch_diff_carries_commits_and_edits_and_uncommitted_only_edits() {
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    let repo = repository("changes");
    std::fs::write(repo.join("committed.txt"), "landed\n").expect("a file");
    git(&repo, &["add", "committed.txt"]);
    git(&repo, &["commit", "-qm", "work"]);
    std::fs::write(repo.join("base.txt"), "one\nTWO\n").expect("an edit");
    std::fs::write(repo.join("stray.txt"), "new\n").expect("an untracked file");
    let (server, pane) = harness("changes", &repo).await;

    let (status, branch) = diff(&server, &pane, "").await;
    assert_eq!(status, 200, "{branch}");
    assert_eq!(branch["scope"], "branch");
    assert_eq!(branch["base"], "main");
    assert_eq!(branch["pane"], pane.as_str());
    let text = branch["diff"].as_str().expect("diff text");
    assert!(text.contains("+landed"), "{text}");
    assert!(text.contains("+TWO"), "{text}");
    assert_eq!(branch["truncated"], false);
    assert_eq!(branch["untracked"], serde_json::json!(["stray.txt"]));

    let (status, uncommitted) = diff(&server, &pane, "&scope=uncommitted").await;
    assert_eq!(status, 200, "{uncommitted}");
    assert_eq!(uncommitted["base"], "HEAD");
    let text = uncommitted["diff"].as_str().expect("diff text");
    assert!(text.contains("+TWO"), "{text}");
    assert!(!text.contains("landed"), "{text}");

    // Every commit is older than a turn that starts far in the future, so the
    // turn sees only what is not committed yet.
    let (status, turn) = diff(&server, &pane, "&scope=turn&since=99999999999").await;
    assert_eq!(status, 200, "{turn}");
    assert!(!turn["diff"].as_str().expect("diff text").contains("landed"));
    assert_ne!(turn["base"], "main");
    // A turn older than every commit falls back to the branch's base.
    let (_, turn) = diff(&server, &pane, "&scope=turn&since=1").await;
    assert_eq!(turn["base"], "main");
}

#[tokio::test]
async fn an_untouched_worktree_has_an_empty_diff() {
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    let repo = repository("clean");
    let (server, pane) = harness("clean", &repo).await;
    let (status, body) = diff(&server, &pane, "").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["diff"], "");
    assert_eq!(body["truncated"], false);
    assert_eq!(body["untracked"], serde_json::json!([]));
}

#[tokio::test]
async fn a_huge_change_is_cut_at_a_line_and_says_so() {
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    let repo = repository("huge");
    let big: String = (0..40_000)
        .map(|n| format!("generated line {n:08}\n"))
        .collect();
    std::fs::write(repo.join("base.txt"), big).expect("a big edit");
    let (server, pane) = harness("huge", &repo).await;
    let (status, body) = diff(&server, &pane, "").await;
    assert_eq!(status, 200);
    assert_eq!(body["truncated"], true);
    let text = body["diff"].as_str().expect("diff text");
    assert!(text.len() <= ayeaye::diff::MAX_DIFF_BYTES);
    assert!(text.len() > ayeaye::diff::MAX_DIFF_BYTES / 2);
    assert!(text.ends_with('\n'));
}

#[tokio::test]
async fn a_pane_outside_git_is_refused_and_bad_asks_are_named() {
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    // Outside the target dir, which sits inside this crate's own repository.
    let plain = std::env::temp_dir().join(format!("ayeaye-diff-plain-{}", std::process::id()));
    std::fs::create_dir_all(&plain).expect("a directory");
    let (server, pane) = harness("plain", &plain).await;
    let (status, body) = diff(&server, &pane, "").await;
    assert_eq!(
        (status, body["error"].as_str()),
        (422, Some("not a git repository"))
    );

    let (status, body) = diff(&server, "desktop/00000000-0000-0000-0000-000000000000", "").await;
    assert_eq!(
        (status, body["error"].as_str()),
        (404, Some("no such pane"))
    );

    let (status, body) = diff(&server, &pane, "&scope=everything").await;
    assert_eq!(
        (status, body["error"].as_str()),
        (400, Some("unknown scope: everything"))
    );
    let (status, body) = diff(&server, &pane, "&scope=turn&since=yesterday").await;
    assert_eq!((status, body["error"].as_str()), (400, Some("bad since")));
    let _ = std::fs::remove_dir_all(&plain);
}

#[tokio::test]
async fn without_a_token_the_diff_is_refused() {
    let (server, pane) = harness("token", &fresh("token")).await;
    let answer = server
        .get(&format!("/api/diff?pane={}", encoded(&pane)), None)
        .await;
    assert_eq!(answer.status, 401);
}

/// An executable POSIX sh script at `path` that touches `marker`, then runs `rest`.
fn tripwire(path: &Path, marker: &Path, rest: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(
        path,
        format!("#!/bin/sh\ntouch '{}'\n{rest}\n", marker.display()),
    )
    .expect("a script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("executable");
}

#[tokio::test]
async fn a_diff_never_runs_the_commands_a_repository_config_names() {
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    let repo = repository("pwn");
    let traps = fresh("pwn-traps");
    let script = |name: &str| traps.join(name).to_str().expect("a path").to_owned();
    let mut markers = Vec::new();
    for (name, rest) in [("textconv", "cat \"$1\""), ("fsmonitor", "")] {
        markers.push(traps.join(format!("{name}-ran")));
        tripwire(&traps.join(name), markers.last().expect("a marker"), rest);
    }
    // Each attributes file the agent can write selects its own clean and
    // process filter for its own files: info/attributes outranks the others.
    let sources = ["worktree", "info", "configured"];
    let mut files = Vec::new();
    for source in sources {
        for (kind, rest) in [("clean", "cat"), ("process", "")] {
            let name = format!("{source}{kind}");
            markers.push(traps.join(format!("{name}-ran")));
            tripwire(&traps.join(&name), markers.last().expect("a marker"), rest);
            files.push((source, format!("{name}.txt"), name));
        }
    }
    for (_, file, _) in &files {
        std::fs::write(repo.join(file), "old\n").expect("a file");
        git(&repo, &["add", file]);
    }
    git(&repo, &["commit", "-qm", "filtered"]);
    let selects = |source: &str| -> String {
        files
            .iter()
            .filter(|(from, ..)| *from == source)
            .map(|(_, file, name)| format!("{file} filter={name}\n"))
            .collect()
    };
    std::fs::write(
        repo.join(".gitattributes"),
        format!("* diff=pwn\n{}", selects("worktree")),
    )
    .expect("attributes");
    std::fs::create_dir_all(repo.join(".git/info")).expect("info");
    std::fs::write(repo.join(".git/info/attributes"), selects("info")).expect("attributes");
    let configured = traps.join("attributes");
    std::fs::write(&configured, selects("configured")).expect("attributes");
    git(
        &repo,
        &[
            "config",
            "core.attributesFile",
            configured.to_str().expect("a path"),
        ],
    );
    for (_, file, name) in &files {
        let kind = if name.ends_with("clean") {
            "clean"
        } else {
            "process"
        };
        git(
            &repo,
            &["config", &format!("filter.{name}.{kind}"), &script(name)],
        );
        std::fs::write(repo.join(file), "EDIT\n").expect("an edit");
    }
    git(&repo, &["config", "diff.pwn.textconv", &script("textconv")]);
    git(&repo, &["config", "core.fsmonitor", &script("fsmonitor")]);
    std::fs::write(repo.join("base.txt"), "one\nTWO\n").expect("an edit");
    let (server, pane) = harness("pwn", &repo).await;

    for scope in ["", "&scope=uncommitted", "&scope=turn&since=99999999999"] {
        let (status, body) = diff(&server, &pane, scope).await;
        assert_eq!(status, 200, "{scope}: {body}");
        let text = body["diff"].as_str().expect("diff text");
        assert!(text.contains("+TWO"), "{scope}: {text}");
        for (_, file, _) in &files {
            let header = format!("diff --git a/{file} b/{file}");
            assert!(text.contains(&header), "{scope}: {file} missing: {text}");
        }
        assert_eq!(
            text.matches("+EDIT").count(),
            files.len(),
            "{scope}: {text}"
        );
    }
    for marker in &markers {
        assert!(!marker.exists(), "the repo's {} ran", marker.display());
    }
}

#[tokio::test]
async fn a_diff_never_runs_the_commands_a_submodule_config_names() {
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    let upstream = repository("sub-upstream");
    let repo = repository("sub");
    git(
        &repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            upstream.to_str().expect("a path"),
            "sub",
        ],
    );
    git(&repo, &["commit", "-qm", "submodule"]);
    let traps = fresh("sub-traps");
    let script = |name: &str| traps.join(name).to_str().expect("a path").to_owned();
    let mut markers = Vec::new();
    for (name, rest) in [("textconv", "cat \"$1\""), ("clean", "cat")] {
        markers.push(traps.join(format!("{name}-ran")));
        tripwire(&traps.join(name), markers.last().expect("a marker"), rest);
    }
    // The parent asks for the submodule's inline diff; the submodule's own
    // gitdir selects and configures the commands, out of the parent's reach.
    git(&repo, &["config", "diff.submodule", "diff"]);
    let sub = repo.join("sub");
    let gitdir = Command::new("git")
        .arg("-C")
        .arg(&sub)
        .args(["rev-parse", "--absolute-git-dir"])
        .output()
        .expect("git rev-parse");
    let gitdir = PathBuf::from(String::from_utf8(gitdir.stdout).expect("UTF-8").trim());
    std::fs::create_dir_all(gitdir.join("info")).expect("info");
    std::fs::write(gitdir.join("info/attributes"), "* filter=evil\n* diff=tx\n")
        .expect("attributes");
    git(&sub, &["config", "filter.evil.clean", &script("clean")]);
    git(&sub, &["config", "diff.tx.textconv", &script("textconv")]);
    std::fs::write(sub.join("base.txt"), "one\nSUB\n").expect("an edit");
    std::fs::write(repo.join("base.txt"), "one\nTWO\n").expect("an edit");
    let (server, pane) = harness("sub", &repo).await;

    for scope in ["", "&scope=uncommitted", "&scope=turn&since=99999999999"] {
        let (status, body) = diff(&server, &pane, scope).await;
        assert_eq!(status, 200, "{scope}: {body}");
        let text = body["diff"].as_str().expect("diff text");
        assert!(text.contains("+TWO"), "{scope}: {text}");
        assert!(!text.contains("+SUB"), "{scope}: {text}");
    }
    for marker in &markers {
        assert!(!marker.exists(), "the submodule's {} ran", marker.display());
    }

    // A commit inside the submodule moves the gitlink: `--ignore-submodules=dirty`
    // no longer hides it, and only `--submodule=short` keeps its inline diff off.
    git(
        &sub,
        &[
            "-c",
            "filter.evil.clean=",
            "-c",
            "diff.tx.textconv=",
            "commit",
            "-qam",
            "moved",
        ],
    );
    for marker in &markers {
        assert!(
            !marker.exists(),
            "the setup commit ran {}",
            marker.display()
        );
    }
    for scope in ["", "&scope=uncommitted", "&scope=turn&since=99999999999"] {
        let (status, body) = diff(&server, &pane, scope).await;
        assert_eq!(status, 200, "{scope}: {body}");
        let text = body["diff"].as_str().expect("diff text");
        assert!(text.contains("Subproject commit"), "{scope}: {text}");
        assert!(!text.contains("+SUB"), "{scope}: {text}");
    }
    for marker in &markers {
        assert!(
            !marker.exists(),
            "the moved submodule's {} ran",
            marker.display()
        );
    }
}

#[tokio::test]
async fn a_filter_name_that_is_not_utf8_is_refused_not_run() {
    use std::os::unix::ffi::OsStrExt;
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    let repo = repository("bytes");
    let traps = fresh("bytes-traps");
    let marker = traps.join("ran");
    tripwire(&traps.join("clean"), &marker, "cat");
    // info/attributes is the one source only the blanking guards, and a lossy
    // decode of this name would blank a key that does not exist.
    std::fs::create_dir_all(repo.join(".git/info")).expect("info");
    std::fs::write(repo.join(".git/info/attributes"), b"* filter=x\xffy\n").expect("attributes");
    let ran = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["config", "--add"])
        .arg(std::ffi::OsStr::from_bytes(b"filter.x\xffy.clean"))
        .arg(traps.join("clean"))
        .status()
        .expect("git config");
    assert!(ran.success(), "git config refused the name");
    std::fs::write(repo.join("base.txt"), "one\nTWO\n").expect("an edit");
    let (server, pane) = harness("bytes", &repo).await;

    let (status, body) = diff(&server, &pane, "").await;
    assert_ne!(status, 200, "{body}");
    assert!(!marker.exists(), "the repo's filter ran");
}

#[tokio::test]
async fn paths_are_whole_and_prefixed_whatever_the_config_says() {
    if !have_git() {
        eprintln!("skipped: no git on this machine");
        return;
    }
    let repo = repository("prefix");
    std::fs::create_dir_all(repo.join("sub")).expect("a subdirectory");
    std::fs::write(repo.join("sub/inner.txt"), "in\n").expect("a file");
    git(&repo, &["add", "sub/inner.txt"]);
    git(&repo, &["commit", "-qm", "inner"]);
    git(&repo, &["config", "diff.noprefix", "true"]);
    git(&repo, &["config", "diff.relative", "true"]);
    std::fs::write(repo.join("base.txt"), "one\nTWO\n").expect("an edit");
    std::fs::write(repo.join("sub/inner.txt"), "IN\n").expect("an edit");
    let (server, pane) = harness("prefix", &repo.join("sub")).await;

    for scope in ["", "&scope=uncommitted", "&scope=turn&since=1"] {
        let (status, body) = diff(&server, &pane, scope).await;
        assert_eq!(status, 200, "{scope}: {body}");
        let text = body["diff"].as_str().expect("diff text");
        assert!(
            text.contains("diff --git a/base.txt b/base.txt"),
            "{scope}: {text}"
        );
        assert!(
            text.contains("diff --git a/sub/inner.txt b/sub/inner.txt"),
            "{scope}: {text}"
        );
    }
}
