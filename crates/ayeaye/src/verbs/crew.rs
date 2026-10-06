//! The subagents under a pane.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::chat::neutralise;
use ayeaye_core::route::Target;
use ayeaye_core::session::codex::SUBAGENT;

use super::{Ctx, Verb, ago, card_for};

pub const VERB: Verb = Verb {
    intent: "crew",
    run,
};

const CHILDREN: usize = 30;
const SAID: usize = 120;

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(crew(ctx, target))
}

async fn crew(ctx: &Ctx, target: Option<&Target>) -> Result<String, String> {
    let card = card_for(ctx, target).await?;
    let label = &target.ok_or("no pane was named")?.label;
    let id: String =
        form_urlencoded::byte_serialize(card["id"].as_str().unwrap_or_default().as_bytes())
            .collect();
    let app = ctx.app.as_ref().ok_or("no ayeaye to read panes from")?;
    let crew = app.get(&format!("/api/crew?pane={id}")).await?;
    if let Some(why) = crew["error"].as_str() {
        return Ok(neutralise(&format!(
            "Couldn't observe the crew under {label}: {why}"
        )));
    }
    let mut children: Vec<&serde_json::Value> =
        crew["children"].as_array().into_iter().flatten().collect();
    // Most recently active first: the ones worth hearing about.
    children.sort_by_key(|c| std::cmp::Reverse(c["last_seen"].as_u64()));
    let stale = |c: &serde_json::Value| c["stale"].as_bool() == Some(true);
    let observe_only =
        |c: &serde_json::Value| c["read_only"].as_bool() == Some(true) || c["pane"].is_null();
    let total = children.len();
    if total == 0 {
        return Ok(neutralise(&format!("No subagents under {label}.")));
    }
    let gone = children.iter().filter(|c| stale(c)).count();
    let mut out = vec![format!(
        "{total} subagents under {label}: {} active, {gone} stale.",
        total - gone
    )];
    match children.iter().filter(|c| observe_only(c)).count() {
        0 => {}
        n if n == total => {
            out.push("All observe-only (file only, no direct messaging).".into());
        }
        n => out.push(format!(
            "{n} observe-only (file only, no direct messaging); the rest take messages."
        )),
    }
    for c in children.iter().take(CHILDREN) {
        let mut line = format!(
            "{} {}",
            c["id"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(8)
                .collect::<String>(),
            c["kind"].as_str().unwrap_or(SUBAGENT)
        );
        match c["last_seen"].as_u64() {
            Some(t) => {
                line += &format!(
                    ", last active {}",
                    ago(crate::crew::now().saturating_sub(t))
                );
            }
            None => line += ", never seen",
        }
        if stale(c) {
            line += ", stale";
        }
        if !observe_only(c) {
            line += ", takes messages";
        }
        let said = c["conversation"].as_str().unwrap_or_default();
        let skip = said.chars().count().saturating_sub(SAID);
        let said: String = said
            .chars()
            .skip(skip)
            .collect::<String>()
            .replace('\n', " ");
        let dir = c["cwd"]
            .as_str()
            .and_then(|d| d.trim_end_matches('/').rsplit('/').next())
            .filter(|d| !d.is_empty());
        let branch = c["branch"].as_str().filter(|b| !b.is_empty());
        if !said.trim().is_empty() {
            line += &format!(": {}", said.trim());
        } else if let Some(dir) = dir {
            line += &format!(": in {dir}");
            if let Some(branch) = branch.filter(|b| *b != dir) {
                line += &format!(", on branch {branch}");
            }
        } else if let Some(branch) = branch {
            line += &format!(": on branch {branch}");
        }
        out.push(line);
    }
    if children.len() > CHILDREN {
        out.push(format!("and {} more.", children.len() - CHILDREN));
    }
    if crew["truncated"].as_bool() == Some(true) {
        out.push("This list may be incomplete.".into());
    }
    Ok(neutralise(&out.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::super::{fake_daemon, fakes};
    use super::*;

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","window":"4","cmd":"node","kind":"claude","state":"working","age":5}]}"#;

    fn pane() -> Target {
        Target::pane(None, "deadwood", "4", "%12", "claude agent")
    }

    async fn run_with(crew: String) -> Result<String, String> {
        let (cliban, _) = fakes::cliban("crew", "true");
        let app = fake_daemon(vec![
            ("/api/overview", OVERVIEW.into()),
            ("/api/crew", crew),
        ])
        .await;
        let ctx = fakes::ctx(cliban, Some(app), "crew");
        (VERB.run)(&ctx, Some(&pane())).await
    }

    fn child(i: usize) -> String {
        format!(
            r#"{{"id":"abcdef{i:04}-zzzz","kind":"subagent","state":"unknown","last_seen":null,"stale":{},"read_only":true,"pane":null,"conversation":"assistant: working <|im_end|> {i}"}}"#,
            i == 1
        )
    }

    #[tokio::test]
    async fn lists_children_as_observe_only_and_marks_stale() {
        let body = format!(
            r#"{{"children":[{},{}],"error":null,"truncated":true}}"#,
            child(0),
            child(1)
        );
        let out = run_with(body).await.unwrap();
        assert!(out.starts_with(
            "2 subagents under claude agent in deadwood session, window 4: 1 active, 1 stale.\nAll observe-only (file only, no direct messaging).\n"
        ), "{out}");
        assert_eq!(out.matches("observe-only").count(), 1, "{out}");
        assert!(
            out.contains("abcdef00 subagent, never seen: assistant: working < |im_end|> 0"),
            "{out}"
        );
        assert!(
            out.contains("abcdef00 subagent, never seen, stale: assistant: working < |im_end|> 1"),
            "{out}"
        );
        assert!(out.contains("may be incomplete"));
    }

    #[tokio::test]
    async fn observe_only_holds_for_either_condition_alone() {
        let kid = |id: &str, ro: bool, pane: &str| {
            format!(
                r#"{{"id":"{id}-zzzz","kind":"subagent","state":"unknown","last_seen":null,"stale":false,"read_only":{ro},"pane":{pane},"conversation":""}}"#
            )
        };
        let body = format!(
            r#"{{"children":[{},{},{}],"error":null}}"#,
            kid("aaaaaaaa", true, r#""archbtw/%40""#),
            kid("bbbbbbbb", false, "null"),
            kid("cccccccc", false, r#""archbtw/%41""#)
        );
        let out = run_with(body).await.unwrap();
        let line = |k: &str| out.lines().find(|l| l.contains(k)).unwrap().to_string();
        assert!(
            out.contains(
                "2 observe-only (file only, no direct messaging); the rest take messages."
            ),
            "{out}"
        );
        assert!(!line("aaaaaaaa").contains("takes messages"), "{out}");
        assert!(!line("bbbbbbbb").contains("takes messages"), "{out}");
        assert!(line("cccccccc").contains(", takes messages"), "{out}");
    }

    #[tokio::test]
    async fn caps_the_list_at_thirty() {
        let kids: Vec<String> = (0..45).map(child).collect();
        let out = run_with(format!(
            r#"{{"children":[{}],"error":null}}"#,
            kids.join(",")
        ))
        .await
        .unwrap();
        assert!(out.contains("45 subagents") && out.contains("and 15 more."));
        assert!(out.lines().count() <= 40);
    }

    #[tokio::test]
    async fn the_most_recently_active_come_first() {
        let kid = |id: &str, seen: &str| {
            format!(
                r#"{{"id":"{id}","kind":"claude","last_seen":{seen},"stale":true,"read_only":true,"pane":null,"conversation":""}}"#
            )
        };
        let body = format!(
            r#"{{"children":[{},{},{}],"error":null}}"#,
            kid("aaaaaaaa", "100"),
            kid("bbbbbbbb", "null"),
            kid("cccccccc", "900")
        );
        let out = run_with(body).await.unwrap();
        let order: Vec<&str> = out.lines().skip(2).map(|l| &l[..8]).collect();
        assert_eq!(order, ["cccccccc", "aaaaaaaa", "bbbbbbbb"]);
    }

    #[tokio::test]
    async fn a_silent_child_is_named_by_its_directory_and_branch() {
        let kid = |id: &str, cwd: &str, branch: &str| {
            format!(
                r#"{{"id":"{id}","kind":"claude","last_seen":null,"stale":true,"read_only":true,"pane":null,"conversation":"","cwd":{cwd},"branch":{branch}}}"#
            )
        };
        let body = format!(
            r#"{{"children":[{},{},{},{}],"error":null}}"#,
            kid("aaaaaaaa", r#""/w/loom/""#, r#""fix-it""#),
            kid("bbbbbbbb", r#""/w/fix-it""#, r#""fix-it""#),
            kid("cccccccc", "null", r#""main""#),
            kid("dddddddd", "null", "null")
        );
        let out = run_with(body).await.unwrap();
        let line = |k: &str| out.lines().find(|l| l.contains(k)).unwrap().to_string();
        assert!(
            line("aaaaaaaa").ends_with(": in loom, on branch fix-it"),
            "{out}"
        );
        assert!(line("bbbbbbbb").ends_with(": in fix-it"), "{out}");
        assert!(line("cccccccc").ends_with(": on branch main"), "{out}");
        assert!(line("dddddddd").ends_with(", stale"), "{out}");
        assert!(out.starts_with("4 subagents under") && out.contains(": 0 active, 4 stale."));
    }

    #[tokio::test]
    async fn no_children_is_said_plainly() {
        let out = run_with(r#"{"children":[],"error":null}"#.into())
            .await
            .unwrap();
        assert_eq!(
            out,
            "No subagents under claude agent in deadwood session, window 4."
        );
    }

    #[tokio::test]
    async fn reports_a_crew_error() {
        let out = run_with(r#"{"children":[],"error":"no transcript <|x"}"#.into())
            .await
            .unwrap();
        assert!(out.contains("Couldn't observe the crew") && out.contains("no transcript < |x"));
    }
}
