//! Handing off what Butler cannot do itself: a composed prompt, and an offer to
//! type it into the agent already running in the related tmux session or to
//! start a new one there. The prompt comes from the user's words and the named
//! issue's spec alone (the same vetting as a spawn), and an existing agent is
//! only ever reached through the agent-only rule `tell` uses.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use ayeaye_core::confirm::Write;
use ayeaye_core::http::route::OVERVIEW;
use ayeaye_core::route::{
    self, CHECKOUT, HOMELAB_ACTION, HOST, SERVICE, Target, shortlist, spoken,
};

use super::{Ctx, Verb, Writer, fleet, has, panes, spawn, tell, words};

pub const OUT_OF_SCOPE: Writer = Writer {
    intent: route::OUT_OF_SCOPE,
    propose: out_of_scope,
};

pub const HOMELAB: Writer = Writer {
    intent: HOMELAB_ACTION,
    propose: homelab,
};

/// Logs and status are read without an agent; the same homelab intent also
/// carries restarts and runbooks, which stay hand-offs.
pub const READ: Verb = Verb {
    intent: HOMELAB_ACTION,
    run: read_run,
};

const LOOK: &[&str] = &["log", "logs", "status"];
// ponytail: a fixed word list; a write it lacks reads as a read of logs, which
// is harmless. Ceiling: ask the router for read versus write.
const WRITES: &[&str] = &[
    "restart", "bounce", "start", "stop", "kill", "deploy", "run", "update", "upgrade", "install",
    "fix", "enable", "disable", "reload", "rebuild", "restore", "backup", "prune", "delete",
    "remove", "clear", "bring", "take", "rotate", "reset",
];
const LOG_LINES: usize = 20;
const LOG_TIMEOUT: Duration = Duration::from_secs(15);

/// Whether the words ask only to look at logs or status.
pub fn reads(text: &str) -> bool {
    let said = words(text);
    LOOK.iter().any(|w| has(&said, w)) && !WRITES.iter().any(|w| has(&said, w))
}

fn read_run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(read(ctx, target, "cook"))
}

async fn read(ctx: &Ctx, target: Option<&Target>, cook: &str) -> Result<String, String> {
    let Some(root) = &ctx.homelab else {
        return Ok("There is no homelab checkout on this machine.".into());
    };
    let known = crate::butler::services(root);
    let said = words(&ctx.text);
    let service = match target.filter(|t| t.kind == SERVICE) {
        Some(t) => Some(t.tail().to_string()),
        None => fleet::known_in(&known, &said).cloned(),
    };
    let logs = ["log", "logs"].iter().any(|w| has(&said, w));
    let Some(service) = service else {
        if !logs {
            return fleet::health(ctx, None, cook).await;
        }
        return Ok(format!(
            "No service was named. Services with logs: {}.",
            known.join(", ")
        ));
    };
    if !fleet::valid_service(&service) {
        return Err(format!("{service:?} is not a service name I will run"));
    }
    if !logs {
        return fleet::health(ctx, Some(&Target::service(&service)), cook).await;
    }
    let (text, code) = fleet::capture(cook, &[&service, "logs"], Some(root), LOG_TIMEOUT).await?;
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.trim().chars().take(fleet::CLIP).collect::<String>())
        .filter(|l| !l.is_empty())
        .collect();
    let tail = &lines[lines.len().saturating_sub(LOG_LINES)..];
    let mut out = vec![format!(
        "The last {} lines of the {service} logs, newest last:",
        tail.len()
    )];
    out.extend(tail.iter().cloned());
    if let Some(code) = code {
        out.push(format!("cook exited {code}."));
    }
    Ok(ayeaye_core::chat::neutralise(&out.join("\n")))
}

const NO_PLACE: &str = "That's not something I can do directly, and I couldn't tell which project to hand it to. Say it again with the project's name and I'll offer it to an agent there.";

const CHAT: &str = "I don't do general chat; I can check your agents, your board and the homelab.";

/// Words that make a request chat rather than work for an agent.
// ponytail: a fixed word list; widen it when a chat request is offered a handoff.
// "poetry" and "sonnet" are left out on purpose: a Python tool and a model.
const CHAT_WORDS: &[&str] = &["haiku", "poem", "limerick", "joke", "riddle"];

fn out_of_scope<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(async move {
        let said = words(&ctx.text);
        if CHAT_WORDS.iter().any(|w| has(&said, w)) {
            return Err(CHAT.into());
        }
        const KINDS: [&str; 5] = [CHECKOUT, "project", "issue", SERVICE, HOST];
        let named = target.filter(|t| KINDS.contains(&t.kind.as_str()));
        // ponytail: fixed threshold measured on the eval rows; a router target
        // for out_of_scope if it misfires.
        let guessed = || {
            let best = shortlist(&ctx.text, &ctx.turns, &ctx.targets, Some(&KINDS), 1);
            let (id, score) = best.into_iter().next()?;
            ctx.targets.iter().find(|t| t.id == id && score >= 0.9)
        };
        let Some(target) = named.or_else(guessed) else {
            return Err(NO_PLACE.into());
        };
        hand_off(ctx, spawn::place(ctx, Some(target))?, Some(target)).await
    })
}

fn homelab<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    // Whatever the target, the work happens in the homelab checkout; the
    // target only says what it is about.
    Box::pin(async move { hand_off(ctx, spawn::homelab(ctx)?, target).await })
}

/// The offer for work at `at` (directory, how it reads aloud); `target` is what
/// the request is about, and its spec, for an issue, is what the prompt may use.
async fn hand_off(
    ctx: &Ctx,
    (dir, place): (String, String),
    target: Option<&Target>,
) -> Result<Write, String> {
    // A pi (or anything else not startable) must not block the offer: the new
    // agent is named in the readback, and it is claude.
    let agent = spawn::agent_of(&ctx.text).unwrap_or("claude");
    let (prompt, summary) = spawn::compose(ctx, target).await?;
    let pane = related_agent(ctx, &dir).await;
    Ok(Write::Handoff {
        pane,
        dir,
        agent: agent.to_string(),
        place,
        prompt,
        summary,
    })
}

/// The agent running in `dir`'s session on this host: its qualified pane id and
/// how it reads aloud. The active one is preferred; a shell is never offered.
async fn related_agent(ctx: &Ctx, dir: &str) -> Option<(String, String)> {
    let overview = ctx.app.as_ref()?.get(OVERVIEW).await.ok()?;
    let session =
        ayeaye_core::agent::session_name(dir, crate::agent::tmux_yaml(dir).await.as_deref());
    let here = overview["host"].as_str()?;
    let mut found: Vec<_> = panes(&overview)
        .into_iter()
        .filter(|(_, card)| card["session"] == session.as_str())
        .filter(|(_, card)| {
            card["id"]
                .as_str()
                .and_then(|id| id.split_once('/'))
                .is_some_and(|(host, _)| host == here)
        })
        .filter_map(|(t, card)| Some((t, tell::agent_id(card).ok()?.to_string(), card)))
        .collect();
    found.sort_by_key(|(_, _, card)| card["active"] != true);
    let (target, id, _) = found.into_iter().next()?;
    Some((id, spoken(&target)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verbs::spawn::tests::phraser;
    use crate::verbs::{fake_daemon, fakes, readback};

    #[test]
    fn logs_and_status_are_reads_and_anything_that_writes_is_not() {
        for said in [
            "show me the caddy logs",
            "tail the caddy logs for me",
            "whats the status of immich",
        ] {
            assert!(reads(said), "{said}");
        }
        for said in [
            "restart immich",
            "run the backup runbook",
            "restart the work service and check the logs",
        ] {
            assert!(!reads(said), "{said}");
        }
    }

    fn homelab(name: &str, services: &[&str]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("ayeaye-hr-{name}-{}", std::process::id()));
        for s in services {
            let d = root.join("services").join(s);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("ctl.sh"), "").unwrap();
        }
        root
    }

    async fn reading(name: &str, said: &str) -> (Ctx, String, std::path::PathBuf) {
        let body = "i=1; while [ $i -le 30 ]; do echo \"line $i\"; i=$((i+1)); done";
        let (program, log) = fakes::script(name, "cook", body);
        let app = fake_daemon(vec![(
            "/api/overview",
            r#"{"host":"archbtw","hosts":[]}"#.into(),
        )])
        .await;
        let (cliban, _) = fakes::cliban(name, "");
        let mut c = fakes::ctx(cliban, Some(app), said);
        c.homelab = Some(homelab(name, &["caddy", "immich"]));
        (c, program.display().to_string(), log)
    }

    #[tokio::test]
    async fn logs_run_cook_logs_for_the_routed_or_the_spoken_service() {
        let (c, cook, log) = reading("hr-target", "show me the caddy logs").await;
        let out = read(&c, Some(&Target::service("caddy")), &cook)
            .await
            .unwrap();
        assert!(
            out.starts_with("The last 20 lines of the caddy logs, newest last:"),
            "{out}"
        );
        assert!(
            out.contains("line 30") && !out.contains("line 10\n"),
            "{out}"
        );
        assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "caddy logs");
        let (c, cook, log) = reading("hr-said", "show me the caddy logs").await;
        let out = read(&c, None, &cook).await.unwrap();
        assert!(out.contains("caddy logs"), "{out}");
        assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "caddy logs");
    }

    #[tokio::test]
    async fn status_asks_cook_status_and_logs_without_a_service_run_nothing() {
        let (c, cook, log) = reading("hr-status", "status of immich").await;
        read(&c, None, &cook).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().trim(),
            "immich status"
        );
        let (c, cook, log) = reading("hr-none", "show me the logs").await;
        let out = read(&c, None, &cook).await.unwrap();
        assert_eq!(
            out,
            "No service was named. Services with logs: caddy, immich."
        );
        assert!(!log.exists());
    }

    #[tokio::test]
    async fn a_routed_service_with_a_bad_name_is_refused_without_running_cook() {
        let (c, cook, log) = reading("hr-bad", "show me the logs").await;
        assert!(
            read(&c, Some(&Target::service("Bad Name")), &cook)
                .await
                .is_err()
        );
        assert!(!log.exists());
    }

    const SAID: &str = "restart the work service and check the logs";
    const PROMPT: &str = "Restart the work service and check the logs.";

    const AGENT: &str = r#"{"id":"archbtw/%3","session":"work","window":"1","name":"x","cmd":"node","active":true,"kind":"claude","state":null}"#;
    const SHELL: &str = r#"{"id":"archbtw/%4","session":"work","window":"2","name":"x","cmd":"fish","active":true,"kind":null,"state":null}"#;
    const ELSEWHERE: &str = r#"{"id":"archbtw/%5","session":"other","window":"1","name":"x","cmd":"node","active":true,"kind":"codex","state":null}"#;
    const REMOTE: &str = r#"{"id":"mini/%6","session":"work","window":"1","name":"x","cmd":"node","active":true,"kind":"codex","state":null}"#;

    async fn ctx(cards: &[&str]) -> Ctx {
        let overview = format!(r#"{{"host":"archbtw","panes":[{}]}}"#, cards.join(","));
        let app = fake_daemon(vec![("/api/overview", overview)]).await;
        let mut c = fakes::ctx(
            crate::cliban::Cliban::new("/nonexistent/cliban".into()),
            Some(app),
            SAID,
        );
        c.checkouts = Some("/dev/root".into());
        c.homelab = Some("/dev/root/nas-management".into());
        c.targets = vec![Target::checkout("work")];
        c.phraser = Some(phraser(PROMPT).await.0);
        c
    }

    fn pane_of(write: Write) -> Option<(String, String)> {
        match write {
            Write::Handoff { pane, .. } => pane,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn an_agent_in_the_directorys_session_is_offered() {
        let c = ctx(&[SHELL, AGENT]).await;
        let t = Target::checkout("work");
        let write = (OUT_OF_SCOPE.propose)(&c, Some(&t)).await.unwrap();
        let (pane, to) = pane_of(write.clone()).expect("an agent to offer");
        assert_eq!(pane, "archbtw/%3");
        assert!(to.starts_with("claude agent"), "{to}");
        assert_eq!(
            readback(&write),
            format!(
                "I can't do that myself. Hand it to the {to}, or start a new claude in work? The task: {PROMPT} Say yes for the {to}, new one for a new claude, or no to cancel."
            )
        );
        assert_eq!(write.title(), format!("Hand off to the {to}"));
        assert_eq!(write.body(), PROMPT);
    }

    #[tokio::test]
    async fn a_shell_or_another_sessions_or_hosts_pane_is_not_offered() {
        let c = ctx(&[SHELL, ELSEWHERE, REMOTE]).await;
        let t = Target::checkout("work");
        let write = (OUT_OF_SCOPE.propose)(&c, Some(&t)).await.unwrap();
        assert_eq!(pane_of(write.clone()), None);
        assert_eq!(
            readback(&write),
            format!(
                "I can't do that myself. Start a claude in work with this task: {PROMPT} Say yes to start it, or no to cancel."
            )
        );
        assert_eq!(write.title(), "Start a claude in work");
        let mut none = ctx(&[AGENT]).await;
        none.app = None;
        let write = (OUT_OF_SCOPE.propose)(&none, Some(&t)).await.unwrap();
        assert_eq!(pane_of(write), None);
    }

    #[tokio::test]
    async fn out_of_scope_with_no_place_says_so() {
        let mut c = ctx(&[AGENT]).await;
        c.text = "install ripgrep on this machine".into();
        assert_eq!(
            (OUT_OF_SCOPE.propose)(&c, None).await,
            Err(NO_PLACE.to_string())
        );
    }

    #[tokio::test]
    async fn chat_is_never_handed_off() {
        let mut c = ctx(&[AGENT]).await;
        let t = Target::checkout("work");
        c.text = "write me a haiku about tmux".into();
        assert_eq!(
            (OUT_OF_SCOPE.propose)(&c, Some(&t)).await,
            Err(CHAT.to_string())
        );
    }

    #[tokio::test]
    async fn a_homelab_action_goes_to_the_homelab_checkout() {
        let c = ctx(&[AGENT]).await;
        let write = (HOMELAB.propose)(&c, None).await.unwrap();
        let Write::Handoff {
            dir, place, pane, ..
        } = write
        else {
            panic!()
        };
        assert_eq!(
            (dir.as_str(), place.as_str()),
            ("/dev/root/nas-management", "nas-management")
        );
        assert_eq!(pane, None);
        let host = Target {
            id: "host:mini".into(),
            kind: "host".into(),
            label: "host mini".into(),
        };
        assert!((HOMELAB.propose)(&c, Some(&host)).await.is_ok());
    }

    #[tokio::test]
    async fn a_pi_or_a_pi_named_service_does_not_block_the_offer() {
        let mut c = ctx(&[]).await;
        let t = Target::checkout("work");
        c.text = "ask a pi to frobnicate the work files".into();
        let write = (OUT_OF_SCOPE.propose)(&c, Some(&t)).await.unwrap();
        assert!(matches!(&write, Write::Handoff { agent, .. } if agent == "claude"));
        assert!(readback(&write).contains("Start a claude in work"));
        c.text = "restart pi-hole".into();
        assert!((HOMELAB.propose)(&c, None).await.is_ok());
    }

    #[tokio::test]
    async fn the_homelab_target_reaches_the_composer() {
        let mut c = ctx(&[]).await;
        let (p, seen) = phraser(PROMPT).await;
        c.phraser = Some(p);
        c.turns = vec!["user: what's up with immich?".into()];
        let t = Target {
            id: "service:immich".into(),
            kind: SERVICE.into(),
            label: "immich service".into(),
        };
        (HOMELAB.propose)(&c, Some(&t)).await.unwrap();
        let sent = seen.lock().unwrap().join("");
        assert!(sent.contains("Target: immich"), "{sent}");
    }

    /// What the proposal came to, for the eval rows.
    #[derive(Debug, PartialEq)]
    enum Outcome {
        Propose(&'static str),
        Ask,
        Refuse,
        NoPlace,
        Chat,
    }
    use Outcome::*;

    /// Written from the rules, not from the code's output: a checkout the
    /// user named that has `-` siblings asks which one unless its own name was
    /// said and no sibling's whole name was, a project or issue means
    /// its main checkout, homelab work (and a service or host) goes to the
    /// homelab checkout, pi is refused for a spawn, out of scope names a
    /// place only when an utterance carries a project, service or host's exact
    /// name, and chat is never handed off.
    const EXPECTED: &[(&str, Outcome)] = &[
        ("uc9-01", Propose("deadwood")),
        ("uc9-02", Propose("sdfkit")),
        ("uc9-03", Refuse),
        ("uc9-04", Propose("deadwood-m4-combat-core")),
        ("uc9-05", Propose("cook")),
        ("uc9-06", Propose("git-canvas")),
        ("uc17-06", Propose("ayeaye")),
        ("uc15-01", Propose("nas-management")),
        ("uc15-02", NoPlace),
        ("uc15-03", Propose("nas-management")),
        ("uc15-04", Propose("nas-management")),
        ("uc15-05", Propose("nas-management")),
        ("uc15-06", Propose("nas-management")),
        ("uc16-04", Propose("nas-management")),
        ("uc18-06", Propose("nas-management")),
        ("uc19-01", Propose("nas-management")),
        ("uc19-02", Propose("nas-management")),
        ("uc19-03", NoPlace),
        ("uc19-04", Propose("ayeaye")),
        ("uc19-05", Chat),
        ("uc19-06", Propose("ayeaye")),
        ("uc19-07", NoPlace),
    ];

    #[tokio::test]
    async fn the_spawn_and_hand_off_eval_rows_route_as_labelled() {
        let rows = include_str!("../../../../tests/butler-eval/utterances.jsonl");
        let cands: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tests/butler-eval/candidates.json"
        ))
        .unwrap();
        let targets: Vec<Target> = cands["targets"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, t)| t["kind"] != "none")
            .map(|(id, t)| Target {
                id: id.clone(),
                kind: t["kind"].as_str().unwrap().into(),
                label: t["label"].as_str().unwrap().into(),
            })
            .collect();
        let (said, _) = phraser("Please do what the user asked.").await;
        let (cliban, _) = fakes::cliban("handoff-eval", "echo 'The issue spec.'");
        let mut seen = 0;
        for line in rows.lines() {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let writer = match row["intent"].as_str().unwrap() {
                ayeaye_core::route::SPAWN_AGENT => &super::spawn::WRITER,
                ayeaye_core::route::OUT_OF_SCOPE => &OUT_OF_SCOPE,
                HOMELAB_ACTION => &HOMELAB,
                _ => continue,
            };
            let id = row["id"].as_str().unwrap();
            let mut c = fakes::ctx(cliban.clone(), None, row["text"].as_str().unwrap());
            c.checkouts = Some("/nowhere/dev".into());
            c.homelab = Some("/nowhere/nas-management".into());
            c.targets = targets.clone();
            c.turns = row["context"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| t.as_str().unwrap().to_string())
                .collect();
            c.phraser = Some(said.clone());
            let target = row["target"]
                .as_str()
                .and_then(|t| c.targets.iter().find(|x| x.id == t));
            let (_, want) = EXPECTED.iter().find(|(i, _)| *i == id).expect(id);
            let got = match (writer.propose)(&c, target).await {
                Ok(Write::Spawn { dir, .. } | Write::Handoff { dir, .. }) => {
                    let name = dir.rsplit('/').next().unwrap();
                    match want {
                        Propose(n) if *n == name => Propose(n),
                        _ => panic!("{id}: proposed {name}"),
                    }
                }
                Ok(other) => panic!("{id}: {other:?}"),
                Err(why) if why.starts_with(crate::verbs::WHICH) => Ask,
                Err(why) if why.contains("not pi") => Refuse,
                Err(why) if why == NO_PLACE => NoPlace,
                Err(why) if why == CHAT => Chat,
                Err(why) => panic!("{id}: {why}"),
            };
            assert_eq!(&got, want, "{id}");
            seen += 1;
        }
        assert_eq!(seen, EXPECTED.len());
    }
}
