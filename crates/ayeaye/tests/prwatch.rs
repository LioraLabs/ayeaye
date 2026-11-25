//! The PR watcher, driven by stub `tea`, `gh` and `tuios` scripts whose
//! answers the test rewrites between wakes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ayeaye::prwatch::{Pr, Watch};
use ayeaye::tuios::Tuios;

const PULL: &str = r#"{"number":3,"head":{"sha":"abc1234def"}}"#;
const GREEN: &str = r#"{"state":"success"}"#;
const RED: &str = r#"{"state":"failure"}"#;
const REVIEW: &str = r#"[{"id":7,"user":{"login":"alex"},"state":"REQUEST_CHANGES","body":"Rename this.","html_url":"https://git/o/r/pulls/3#r7"}]"#;
const MINE: &str = r#"[{"id":31,"user":{"login":"agents"},"body":"Fixed.","html_url":"u"}]"#;

struct Forge {
    root: PathBuf,
    tea: String,
    gh: String,
    log: PathBuf,
    tuios: Tuios,
    broken: Tuios,
}

fn write_executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

impl Forge {
    fn new(name: &str) -> Forge {
        let root =
            std::env::temp_dir().join(format!("ayeaye-prwatch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let at = |file: &str| root.join(file).display().to_string();
        write_executable(
            &root.join("tea"),
            &format!(
                "#!/bin/sh\ncase \"$4\" in\n  */status) cat '{}' ;;\n  */reviews) cat '{}' ;;\n  */comments) cat '{}' ;;\n  */pulls/3) cat '{}' ;;\n  *) exit 1 ;;\nesac\n",
                at("status"),
                at("reviews"),
                at("comments"),
                at("pull")
            ),
        );
        write_executable(
            &root.join("gh"),
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n  pr) cat '{}' ;;\n  *) echo \"$*\" >> '{}'; exit 1 ;;\nesac\n",
                at("view"),
                at("gh-unexpected")
            ),
        );
        let log = root.join("queued");
        write_executable(
            &root.join("tuios"),
            &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display()),
        );
        write_executable(&root.join("broken"), "#!/bin/sh\nexit 1\n");
        let spelled = |file: &str| Tuios::spelled(&[&at(file)], Duration::from_secs(5));
        let forge = Forge {
            tea: at("tea"),
            gh: at("gh"),
            tuios: spelled("tuios"),
            broken: spelled("broken"),
            log,
            root,
        };
        forge.set("pull", PULL);
        forge.set("status", GREEN);
        forge.set("reviews", "[]");
        forge.set("comments", "[]");
        forge
    }

    fn set(&self, file: &str, text: &str) {
        std::fs::write(self.root.join(file), text).unwrap();
    }

    fn watch(&self) -> Watch {
        self.watch_as(None)
    }

    fn watch_as(&self, github_me: Option<&str>) -> Watch {
        Watch::load(
            Some(self.root.join("seen.json")),
            self.tea.clone(),
            self.gh.clone(),
            github_me.map(str::to_string),
        )
    }

    fn queued(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn agent() -> ayeaye_core::tuios::Agent {
    ayeaye_core::tuios::Agent {
        window: "w-1".into(),
        session: "s".into(),
        name: "fixer".into(),
        state: "working".into(),
        last_state: String::new(),
        blocked_by: String::new(),
        needs_you: false,
        ready: false,
        message: String::new(),
        cwd: "/nonexistent".into(),
        harness: "claude".into(),
        agent_session_id: None,
        parent: None,
        root: None,
        meta: vec![],
        focused: false,
        toolbound: false,
    }
}

fn gitea_pr() -> Pr {
    Pr {
        github: false,
        repo: "o/r".into(),
        number: 3,
        url: "https://git/o/r/pulls/3".into(),
    }
}

#[tokio::test]
async fn ci_turning_red_queues_one_message_with_the_link() {
    let forge = Forge::new("red");
    let watch = forge.watch();
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    assert_eq!(forge.queued(), Vec::<String>::new());
    forge.set("status", RED);
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    let queued = forge.queued();
    assert_eq!(queued.len(), 1);
    assert!(queued[0].starts_with("queue --session=s --window=w-1 --json -- CI failed"));
    assert!(queued[0].contains("https://git/o/r/pulls/3"));
}

#[tokio::test]
async fn a_new_review_queues_once_even_across_a_restart() {
    let forge = Forge::new("review");
    let watch = forge.watch();
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    forge.set("reviews", REVIEW);
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    assert_eq!(forge.queued().len(), 1);
    assert!(forge.queued()[0].contains("alex reviewed your PR (REQUEST_CHANGES)"));
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    assert_eq!(forge.queued().len(), 1);
    forge
        .watch()
        .wake(&forge.tuios, &[agent()], &gitea_pr())
        .await;
    assert_eq!(forge.queued().len(), 1);
}

#[tokio::test]
async fn the_agents_own_comment_does_not_wake_it() {
    let forge = Forge::new("mine");
    let watch = forge.watch();
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    forge.set("comments", MINE);
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    assert_eq!(forge.queued(), Vec::<String>::new());
}

/// Two wakes of a GitHub PR: green with comment IC_1, then red with IC_2,
/// both by `bot`, the account `gh` is logged in as. What the second queued.
async fn github_wakes(name: &str, github_me: Option<&str>) -> Vec<String> {
    let forge = Forge::new(name);
    let view = |rollup: &str| {
        format!(
            r#"{{"headRefOid":"fff000","statusCheckRollup":[{rollup}],"reviews":[],"comments":[{{"id":"IC_1","author":{{"login":"bot"}},"body":"mine"}}]}}"#
        )
    };
    forge.set(
        "view",
        &view(r#"{"__typename":"CheckRun","conclusion":"SUCCESS"}"#),
    );
    let pr = Pr {
        github: true,
        repo: "o/r".into(),
        number: 3,
        url: "https://github.com/o/r/pull/3".into(),
    };
    let watch = forge.watch_as(github_me);
    watch.wake(&forge.tuios, &[agent()], &pr).await;
    forge.set(
        "view",
        &view(r#"{"__typename":"CheckRun","conclusion":"FAILURE"}"#).replace("IC_1", "IC_2"),
    );
    watch.wake(&forge.tuios, &[agent()], &pr).await;
    assert!(
        !forge.root.join("gh-unexpected").exists(),
        "gh was asked something other than pr view"
    );
    forge.queued()
}

#[tokio::test]
async fn github_comment_by_the_gh_user_wakes_the_agent_when_no_self_is_named() {
    let queued = github_wakes("github-anyone", None).await;
    assert_eq!(queued.len(), 2);
    assert!(queued[0].contains("CI failed on your PR https://github.com/o/r/pull/3"));
    assert!(queued[1].contains("bot commented"));
}

#[tokio::test]
async fn github_comment_by_the_named_self_does_not_wake_the_agent() {
    let queued = github_wakes("github-me", Some("bot")).await;
    assert_eq!(queued.len(), 1);
    assert!(queued[0].contains("CI failed on your PR https://github.com/o/r/pull/3"));
}

#[tokio::test]
async fn a_failed_queue_is_delivered_on_the_next_wake() {
    let forge = Forge::new("retry");
    let watch = forge.watch();
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    forge.set("status", RED);
    watch.wake(&forge.broken, &[agent()], &gitea_pr()).await;
    assert_eq!(forge.queued(), Vec::<String>::new());
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    assert_eq!(forge.queued().len(), 1);
}

#[tokio::test]
async fn a_forge_that_fails_leaves_the_store_untouched() {
    let forge = Forge::new("down");
    let watch = forge.watch();
    forge.set("pull", "<html>");
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    assert!(!forge.root.join("seen.json").exists());
    // Still the first sight once the forge answers: a red CI already there is history.
    forge.set("pull", PULL);
    forge.set("status", RED);
    watch.wake(&forge.tuios, &[agent()], &gitea_pr()).await;
    assert_eq!(forge.queued(), Vec::<String>::new());
}
