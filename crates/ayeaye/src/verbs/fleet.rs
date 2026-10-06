//! Whether the homelab and the machines are up. Read-only: `cook fleet` and
//! `cook <service> status` only look.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use ayeaye_core::chat::neutralise;
use ayeaye_core::http::route::OVERVIEW as OVERVIEW_PATH;
use ayeaye_core::route::{FLEET_HEALTH, HOST, SERVICE, Target};
use serde_json::Value;

use super::{Ctx, Verb, hosts};

pub const VERB: Verb = Verb {
    intent: FLEET_HEALTH,
    run,
};

const PROBLEMS: usize = 30;
const OKS: usize = 10;
pub(super) const CLIP: usize = 160;
const COOK_TIMEOUT: Duration = Duration::from_secs(60);

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(health(ctx, target, "cook"))
}

/// `^[a-z0-9_-]{1,32}$`: a verb never hands unvalidated text to a program.
pub(super) fn valid_service(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub(super) async fn health(
    ctx: &Ctx,
    target: Option<&Target>,
    cook: &str,
) -> Result<String, String> {
    let mut out = Vec::new();
    let mentioned = match target.filter(|t| t.kind == SERVICE || t.kind == HOST) {
        Some(_) => None,
        None => mention(ctx, &mut out),
    };
    match target
        .filter(|t| t.kind == SERVICE || t.kind == HOST)
        .or(mentioned.as_ref())
    {
        Some(t) if t.kind == SERVICE => {
            let name = t.tail();
            if !valid_service(name) {
                return Err(format!("{name:?} is not a service name I will run"));
            }
            out.extend(cook_lines(ctx, cook, &[name, "status"]).await);
        }
        Some(t) => out.extend(host_lines(ctx, t.tail(), cook).await),
        None => {
            out.extend(cook_lines(ctx, cook, &["fleet"]).await);
            out.extend(ayeaye_hosts(ctx).await);
        }
    }
    Ok(neutralise(&out.join("\n")))
}

/// Words that say nothing about which thing was asked after.
// ponytail: an unknown word is named only right before a status word or right
// after reach/ping, so "the plex is down" works but "is plex in trouble" stays
// silent. Ceiling: ask the router for the slot.
const STOP: &[&str] = &[
    "is",
    "are",
    "was",
    "the",
    "my",
    "our",
    "a",
    "an",
    "of",
    "it",
    "its",
    "up",
    "down",
    "alive",
    "running",
    "online",
    "offline",
    "ok",
    "okay",
    "working",
    "everything",
    "all",
    "green",
    "homelab",
    "fleet",
    "server",
    "servers",
    "service",
    "services",
    "machine",
    "machines",
    "host",
    "hosts",
    "how",
    "hows",
    "doing",
    "can",
    "you",
    "reach",
    "check",
    "on",
    "still",
    "what",
    "whats",
    "status",
    "health",
    "healthy",
    "today",
    "now",
    "right",
    "currently",
    "any",
    "anything",
    "good",
    "fine",
    "well",
    "to",
    "for",
    "in",
    "this",
    "that",
    "there",
    "i",
    "me",
    "do",
    "does",
    "tell",
    "show",
    "give",
    "please",
    "whether",
    "if",
    "so",
    "far",
    "wrong",
    "problems",
    "problem",
];

/// Words that follow the name of the thing asked after.
const STATUS: &[&str] = &[
    "up", "down", "alive", "running", "online", "offline", "ok", "okay", "working", "healthy",
    "dead", "broken", "status",
];

/// The first of `known` that `said` (already `words`) names.
pub(super) fn known_in<'a>(known: &'a [String], said: &str) -> Option<&'a String> {
    said.split_whitespace()
        .find_map(|w| known.iter().find(|s| *s == w))
}

/// The service or host the utterance names when the router did not; or, when
/// it names something unknown, say so first in `out`.
fn mention(ctx: &Ctx, out: &mut Vec<String>) -> Option<Target> {
    let said = super::words(&ctx.text);
    let known = ctx
        .homelab
        .as_deref()
        .map(crate::butler::services)
        .unwrap_or_default();
    if let Some(s) = known_in(&known, &said) {
        return Some(Target::service(s));
    }
    let ws: Vec<&str> = said.split_whitespace().collect();
    let mut unknown = None;
    for (i, &w) in ws.iter().enumerate() {
        if let Some(t) = ctx
            .targets
            .iter()
            .find(|t| (t.kind == SERVICE || t.kind == HOST) && t.tail() == w)
        {
            return Some(t.clone());
        }
        let named = ws.get(i + 1).is_some_and(|n| STATUS.contains(n))
            || i > 0 && ["reach", "ping"].contains(&ws[i - 1]);
        if unknown.is_none() && named && !STOP.contains(&w) {
            unknown = Some(w);
        }
    }
    if let Some(w) = unknown {
        out.push(format!("I don't have a service or host called {w}."));
    }
    None
}

/// One line per host ayeaye could not read, or that all of them answer.
async fn ayeaye_hosts(ctx: &Ctx) -> Vec<String> {
    let Some(app) = &ctx.app else {
        return vec!["Ayeaye hosts could not be checked: no ayeaye to ask.".into()];
    };
    match app.get(OVERVIEW_PATH).await {
        Err(why) => vec![format!("Ayeaye hosts could not be checked: {why}.")],
        Ok(overview) => {
            let down = down_hosts(&overview);
            if down.is_empty() {
                vec![format!(
                    "All {} ayeaye hosts answering.",
                    hosts(&overview).len().max(1)
                )]
            } else {
                down
            }
        }
    }
}

fn down_hosts(overview: &Value) -> Vec<String> {
    let here = overview["host"].as_str().unwrap_or_default();
    overview["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|h| h["host"].as_str().is_some_and(|n| n != here))
        .filter_map(|h| {
            Some(format!(
                "Can't reach {}: {}",
                h["host"].as_str()?,
                h["error"].as_str()?
            ))
        })
        .collect()
}

async fn host_lines(ctx: &Ctx, name: &str, cook: &str) -> Vec<String> {
    let mut out = Vec::new();
    let overview = match &ctx.app {
        Some(app) => app.get(OVERVIEW_PATH).await,
        None => Err("no ayeaye to ask".into()),
    };
    match overview {
        Err(why) => out.push(format!("Could not check {name}: {why}.")),
        Ok(o) if o["host"].as_str() == Some(name) => out.extend(machine_lines().await),
        Ok(o) => {
            let found = o["hosts"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|h| h["host"].as_str() == Some(name));
            out.push(match found {
                Some(h) => match h["error"].as_str() {
                    Some(why) => format!("Can't reach {name}: {why}"),
                    None => format!("{name} is answering."),
                },
                None => format!("{name} is not a host ayeaye knows."),
            });
        }
    }
    let is_service = ctx
        .homelab
        .as_deref()
        .is_some_and(|r| crate::butler::services(r).iter().any(|s| s == name));
    if is_service && valid_service(name) {
        out.extend(cook_lines(ctx, cook, &[name, "status"]).await);
    }
    out
}

async fn machine_lines() -> Vec<String> {
    let mut out = Vec::new();
    for cmd in [
        &["/usr/bin/uname", "-a"][..],
        &["/usr/bin/uptime"],
        &["/usr/bin/df", "-h", "/"],
    ] {
        match capture(cmd[0], &cmd[1..], None, COOK_TIMEOUT).await {
            Ok((text, _)) => out.extend(text.lines().map(|l| l.trim().to_string())),
            Err(why) => out.push(why),
        }
    }
    out.retain(|l| !l.is_empty());
    out
}

/// Run `program`, stdout and stderr together, with the cook timeout. A
/// non-zero exit still returns what it printed, with the code.
pub(super) async fn capture(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    limit: Duration,
) -> Result<(String, Option<i32>), String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let done = match tokio::time::timeout(limit, command.output()).await {
        Ok(Ok(done)) => done,
        Ok(Err(why)) => return Err(format!("{program} could not run: {why}.")),
        Err(_) => {
            return Err(format!(
                "{program} did not finish within {} seconds.",
                limit.as_secs()
            ));
        }
    };
    let mut text = String::from_utf8_lossy(&done.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&done.stderr));
    Ok((text, done.status.code().filter(|c| *c != 0)))
}

async fn cook_lines(ctx: &Ctx, cook: &str, args: &[&str]) -> Vec<String> {
    let Some(root) = &ctx.homelab else {
        return vec!["There is no homelab checkout on this machine.".into()];
    };
    match capture(cook, args, Some(root), COOK_TIMEOUT).await {
        Err(why) => vec![why],
        Ok((text, code)) => {
            let mut out = condense(&text);
            if let Some(code) = code {
                out.push(format!("cook exited {code}."));
            }
            out
        }
    }
}

/// Whole words that mark a line as a problem; matched as words so
/// `deadwood` or `markdown` never trip them.
const PROBLEM_WORDS: &[&str] = &[
    "error",
    "errors",
    "fail",
    "failed",
    "failing",
    "failure",
    "down",
    "exited",
    "unhealthy",
    "restarting",
    "dead",
    "inactive",
    "refused",
];
const PROBLEM_PHRASES: &[&str] = &["timed out", "not ok"];

fn is_problem(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| PROBLEM_WORDS.contains(&w))
        || PROBLEM_PHRASES.iter().any(|p| lower.contains(p))
}

fn is_ok(line: &str) -> bool {
    line.contains(": OK")
        || line.contains(" Up ")
        || line.contains("(healthy)")
        || line.contains("active (running)")
}

/// What to drop: cook's framing, section headers, table headers, and the
/// systemctl status block's detail.
fn noise(line: &str) -> bool {
    let t = line.trim();
    let first = t.split_whitespace().next().unwrap_or_default();
    t.is_empty()
        || t.contains('─')
        || t.contains("queued")
        || t.starts_with("cook done")
        || t.starts_with("Pass --all")
        || (t.starts_with("--") && t.ends_with("--"))
        || ["NAMES", "NAME", "SERVICE", "CONTAINER"].contains(&first) && t.contains("STATUS")
        || ["Loaded:", "Main", "Tasks:", "Memory:", "CPU:", "CGroup:"].contains(&first)
        || t.starts_with(['│', '├', '└'])
        || line.starts_with(' ') && first.bytes().all(|b| b.is_ascii_digit())
}

/// `backup-cachy` from a `-- last backup-cachy run --` header.
fn backup_run(header: &str) -> Option<&str> {
    let name = header
        .trim_matches(['-', ' '])
        .strip_prefix("last ")?
        .strip_suffix(" run")?;
    name.starts_with("backup-").then_some(name)
}

/// Whether the section holding the line at the head of `after` has a "Finished" line.
fn run_finished(after: &[&str], before: &[&str]) -> bool {
    let is_header = |l: &&&str| {
        let t = l.trim();
        t.starts_with("--") && t.ends_with("--")
    };
    after
        .iter()
        .take_while(|l| !is_header(l))
        .any(|l| l.contains("Finished"))
        || before
            .iter()
            .rev()
            .take_while(|l| !is_header(l))
            .any(|l| l.contains("Finished"))
}

/// A few lines out of a tool's long output: how many checks are fine, then
/// the ones that are not (or, when none, which ones were fine).
pub fn condense(text: &str) -> Vec<String> {
    let (mut oks, mut problems) = (Vec::new(), Vec::new());
    let mut skipped: Vec<(String, String, Vec<String>)> = Vec::new();
    let all: Vec<&str> = text.lines().collect();
    let mut section = "";
    for (i, raw) in all.iter().enumerate() {
        let t = raw.trim();
        if t.starts_with("--") && t.ends_with("--") {
            section = t;
        }
        // A backup run that finished and only could not open some files.
        if let Some(name) = backup_run(section)
            && let Some(rest) = t.split("error: open ").nth(1)
            && let Some((path, why)) = rest.rsplit_once(": ")
            && run_finished(&all[i..], &all[..i])
        {
            let path = path.rsplitn(4, '/').take(3).collect::<Vec<_>>();
            let path = path.iter().rev().copied().collect::<Vec<_>>().join("/");
            match skipped.iter_mut().find(|(n, _, _)| n == name) {
                Some((_, _, paths)) => {
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                None => skipped.push((name.into(), why.into(), vec![path])),
            }
            continue;
        }
        if noise(raw) {
            continue;
        }
        let line: String = raw.trim().chars().take(CLIP).collect();
        let lower = line.to_lowercase();
        if is_problem(&lower) {
            if !problems.contains(&line) {
                problems.push(line);
            }
        } else if is_ok(&line) {
            oks.push(line);
        }
    }
    for (name, why, paths) in skipped {
        let n = paths.len();
        let s = if n == 1 { "" } else { "s" };
        problems.push(format!(
            "The {name} run finished but skipped {n} file{s} ({why}): {}.",
            paths.join(", ")
        ));
    }
    let mut out = vec![format!(
        "{} checks OK, {} problems.",
        oks.len(),
        problems.len()
    )];
    if problems.is_empty() {
        let names: Vec<&str> = oks
            .iter()
            .take(OKS)
            .map(|l| l.split([':', ' ']).next().unwrap_or_default())
            .collect();
        if !names.is_empty() {
            out.push(format!("OK: {}.", names.join(", ")));
        }
    } else {
        let more = problems.len().saturating_sub(PROBLEMS);
        out.extend(problems.into_iter().take(PROBLEMS));
        if more > 0 {
            out.push(format!("...and {more} more problems."));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verbs::fake_daemon;
    use crate::verbs::fakes;

    const FLEET: &str = "  fleet   queued  (10 nodes)
─── fleet ───
NAMES           STATUS
immich_server   Up 2 weeks (healthy)
immich_ml       Up 2 weeks (healthy)
caddy           Up 3 days
old_job         Exited (1) 4 days ago

-- systemd --
● ayeaye.service - ayeaye
     Loaded: loaded (/etc/systemd/system/ayeaye.service; enabled)
     Active: active (running) since Mon
   Main PID: 1234 (ayeaye)
      Tasks: 12 (limit: 9999)
     Memory: 40.0M
        CPU: 1.2s
     CGroup: /system.slice/ayeaye.service
             └─1234 /usr/bin/ayeaye
-- probes --
  nas: OK (pong)
  sonarr: OK (200)
-- journal --
Oct 05 ayeaye[1]: error: open /srv/a: permission denied
Oct 05 ayeaye[1]: error: open /srv/b: permission denied
Oct 05 ayeaye[1]: error: open /srv/b: permission denied
─── fleet resumed (ok, 235ms) ───
cook done in 1.2s
";

    #[test]
    fn condense_keeps_counts_and_problems_and_drops_noise() {
        let out = condense(FLEET);
        assert_eq!(out[0], "6 checks OK, 3 problems.");
        assert_eq!(out.len(), 4, "{out:?}");
        assert!(out[1].starts_with("old_job") && out[1].contains("Exited"));
        assert!(out[2].contains("/srv/a") && out[3].contains("/srv/b"));
        let all = out.join("\n");
        for gone in ["CGroup", "Main PID", "queued", "───", "cook done", "NAMES"] {
            assert!(!all.contains(gone), "{gone}");
        }
    }

    #[test]
    fn problem_words_match_whole_words_only() {
        let out = condense(
            "  deadwood: OK (front door serving the build)\n  wiki: OK (markdown built)\n\
             Pass --all to see loaded but inactive timers, too.\n  dns: down\n",
        );
        assert_eq!(out[0], "2 checks OK, 1 problems.");
        assert_eq!(out[1..], ["dns: down"]);
    }

    #[test]
    fn condense_names_the_ok_ones_when_nothing_is_wrong() {
        let out =
            condense("NAMES STATUS\nimmich_server   Up 2 weeks (healthy)\n  nas: OK (pong)\n");
        assert_eq!(out, ["2 checks OK, 0 problems.", "OK: immich_server, nas."]);
    }

    #[test]
    fn condense_stays_short() {
        let many: String = (0..100).map(|i| format!("svc{i} is down\n")).collect();
        let out = condense(&many);
        assert_eq!(out.len(), PROBLEMS + 2);
    }

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[],
        "hosts":[{"host":"archbtw"},{"host":"workmac","error":"connection refused"}]}"#;

    fn homelab(name: &str, services: &[&str]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("ayeaye-hl-{name}-{}", std::process::id()));
        for s in services {
            let d = root.join("services").join(s);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("ctl.sh"), "").unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    async fn ctx(name: &str, body: &str, overview: &str) -> (Ctx, String, std::path::PathBuf) {
        let (program, log) = fakes::script(name, "cook", body);
        let app = fake_daemon(vec![("/api/overview", overview.to_string())]).await;
        let (cliban, _) = fakes::cliban(name, "");
        let mut c = fakes::ctx(cliban, Some(app), "how is the fleet");
        c.homelab = Some(homelab(name, &["immich", "nas"]));
        (c, program.display().to_string(), log)
    }

    #[tokio::test]
    async fn whole_fleet_condenses_cook_and_names_a_host_that_is_down() {
        let body = format!("cat <<'EOF'\n{FLEET}EOF");
        let (c, cook, _) = ctx("fleet-all", &body, OVERVIEW).await;
        let out = health(&c, None, &cook).await.unwrap();
        assert!(out.contains("6 checks OK, 3 problems."), "{out}");
        assert!(
            out.contains("Can't reach workmac: connection refused"),
            "{out}"
        );
        assert!(out.lines().count() <= super::super::BRIEF_LINES);
    }

    #[tokio::test]
    async fn all_hosts_answering_is_said_and_a_failing_cook_reports_its_code() {
        let ov = r#"{"host":"archbtw","hosts":[{"host":"archbtw"},{"host":"mini"}]}"#;
        let (c, cook, _) = ctx("fleet-ok", "echo '  a: OK (x)'; exit 3", ov).await;
        let out = health(&c, None, &cook).await.unwrap();
        assert!(out.contains("All 2 ayeaye hosts answering."), "{out}");
        assert!(out.contains("cook exited 3."), "{out}");
    }

    #[tokio::test]
    async fn a_service_target_runs_cook_status_for_it() {
        let (c, cook, log) = ctx("fleet-svc", "echo 'immich   Up 2 days'", OVERVIEW).await;
        let t = Target::service("immich");
        let out = health(&c, Some(&t), &cook).await.unwrap();
        assert!(out.contains("1 checks OK"), "{out}");
        assert_eq!(
            std::fs::read_to_string(log).unwrap().trim(),
            "immich status"
        );
    }

    #[tokio::test]
    async fn an_invalid_service_name_is_refused_without_running_cook() {
        let (c, cook, log) = ctx("fleet-bad", "echo hi", OVERVIEW).await;
        let t = Target::service("x; rm -rf ~");
        assert!(health(&c, Some(&t), &cook).await.is_err());
        assert!(!log.exists());
    }

    #[tokio::test]
    async fn this_machine_gets_its_status_and_a_satellite_its_reachability() {
        let (c, cook, log) = ctx("fleet-host", "echo hi", OVERVIEW).await;
        let out = health(&c, Some(&Target::host("archbtw")), &cook)
            .await
            .unwrap();
        assert!(out.contains("Linux"), "{out}");
        assert!(out.contains("load average"), "{out}");
        assert!(out.contains("Filesystem"), "{out}");
        let out = health(&c, Some(&Target::host("workmac")), &cook)
            .await
            .unwrap();
        assert!(
            out.contains("Can't reach workmac: connection refused"),
            "{out}"
        );
        assert!(!log.exists());
    }

    #[tokio::test]
    async fn a_host_that_is_also_a_service_gets_cook_status_too() {
        let (c, cook, log) = ctx("fleet-nas", "echo 'nas: OK (pong)'", OVERVIEW).await;
        let ov = r#"{"host":"archbtw","hosts":[{"host":"archbtw"},{"host":"nas"}]}"#;
        let (c2, _, _) = ctx("fleet-nas2", "", ov).await;
        let mut c = c;
        c.app = c2.app;
        let out = health(&c, Some(&Target::host("nas")), &cook).await.unwrap();
        assert!(out.contains("nas is answering."), "{out}");
        assert!(out.contains("1 checks OK"), "{out}");
        assert_eq!(std::fs::read_to_string(log).unwrap().trim(), "nas status");
    }

    const BACKUPS: &str = "-- last backup-cachy run --
Oct 06 02:39:53 cachy-two backup-cachy.sh[3]: error: open /home/alex/nvme2/srv/authentik/redis/dump.rdb: permission denied
Oct 06 02:39:55 cachy-two backup-cachy.sh[3]: error: open /home/alex/nvme2/srv/paperless/redisdata/dump.rdb: permission denied
Oct 06 02:40:22 cachy-two systemd[1280]: Finished nightly restic backup of cachy to the NAS.

-- last backup-offsite run --
Oct 06 04:10:16 cachy-two backup-offsite.sh[4]: error: open /home/alex/nvme2/srv/authentik/redis/dump.rdb: permission denied
Oct 06 04:10:19 cachy-two backup-offsite.sh[4]: error: open /home/alex/nvme2/srv/paperless/redisdata/dump.rdb: permission denied
Oct 06 04:12:40 cachy-two systemd[1280]: Finished nightly off-site restic backup (S3 off-site).
";

    #[test]
    fn a_finished_backup_that_skipped_files_is_one_line_each() {
        let out = condense(BACKUPS);
        assert_eq!(out.len(), 3, "{out:?}");
        assert_eq!(out[0], "0 checks OK, 2 problems.");
        assert_eq!(
            out[1],
            "The backup-cachy run finished but skipped 2 files (permission denied): authentik/redis/dump.rdb, paperless/redisdata/dump.rdb."
        );
        assert!(out[2].starts_with("The backup-offsite run finished"));
        let out = condense(&BACKUPS.replace("Finished", "Started"));
        assert!(out.join("\n").contains("error: open"), "{out:?}");
    }

    #[test]
    fn each_backup_run_is_judged_by_its_own_lines() {
        let (first, second) = BACKUPS.split_once("\n-- last backup-offsite").unwrap();
        let second = second.replace("Finished", "Started");
        let out = condense(&format!("{first}\n-- last backup-offsite{second}"));
        let all = out.join("\n");
        assert!(
            all.contains("The backup-cachy run finished but skipped 2 files"),
            "{out:?}"
        );
        assert!(!all.contains("backup-offsite run finished"), "{out:?}");
        assert!(
            all.contains("error: open") && all.contains("backup-offsite.sh"),
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn everyday_phrasings_name_no_unknown_thing_but_a_status_question_does() {
        let (mut c, cook, _) = ctx("fleet-everyday", "echo '  a: OK (x)'", OVERVIEW).await;
        c.homelab = Some(homelab("fleet-everyday", &["immich", "nas", "backup"]));
        for said in [
            "did the backup run",
            "is anything broken",
            "are there any errors",
            "how is the fleet looking",
            "was last nights backup ok",
        ] {
            c.text = said.into();
            let out = health(&c, None, &cook).await.unwrap();
            assert!(!out.contains("don't have"), "{said}: {out}");
        }
        c.text = "can you reach foo".into();
        let out = health(&c, None, &cook).await.unwrap();
        assert!(
            out.starts_with("I don't have a service or host called foo."),
            "{out}"
        );
    }

    #[tokio::test]
    async fn an_unknown_name_is_said_first_and_generic_asks_get_no_such_line() {
        let (mut c, cook, _) = ctx("fleet-unk", "echo '  a: OK (x)'", OVERVIEW).await;
        c.text = "is ollama down".into();
        let out = health(&c, None, &cook).await.unwrap();
        assert!(
            out.starts_with("I don't have a service or host called ollama.\n1 checks OK"),
            "{out}"
        );
        for said in ["hows the homelab doing", "is everything green"] {
            c.text = said.into();
            let out = health(&c, None, &cook).await.unwrap();
            assert!(!out.contains("don't have"), "{out}");
        }
    }

    #[tokio::test]
    async fn a_service_named_in_the_words_is_asked_after_alone() {
        let (mut c, cook, log) = ctx("fleet-said", "echo 'nas: OK (pong)'", OVERVIEW).await;
        c.text = "is the nas alive".into();
        let out = health(&c, None, &cook).await.unwrap();
        assert!(!out.contains("don't have"), "{out}");
        assert_eq!(std::fs::read_to_string(log).unwrap().trim(), "nas status");
    }

    #[tokio::test]
    async fn no_homelab_is_said() {
        let (mut c, cook, _) = ctx("fleet-none", "echo hi", OVERVIEW).await;
        c.homelab = None;
        let out = health(&c, None, &cook).await.unwrap();
        assert!(out.contains("no homelab checkout"), "{out}");
    }
}
