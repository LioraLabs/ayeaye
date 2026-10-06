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
    let mut out = vec![format!("{} subagents under {label}.", children.len())];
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
        if c["stale"].as_bool() == Some(true) {
            line += ", stale";
        }
        if c["read_only"].as_bool() == Some(true) || c["pane"].is_null() {
            line += ", observe-only (file only, no direct messaging)";
        }
        let said = c["conversation"].as_str().unwrap_or_default();
        let skip = said.chars().count().saturating_sub(SAID);
        let said: String = said
            .chars()
            .skip(skip)
            .collect::<String>()
            .replace('\n', " ");
        if !said.trim().is_empty() {
            line += &format!(": {}", said.trim());
        }
        out.push(line);
    }
    if children.len() > CHILDREN {
        out.push(format!("and {} more.", children.len() - CHILDREN));
    }
    if crew["truncated"].as_bool() == Some(true) {
        out.push("This list may be incomplete.".into());
    }
    out.truncate(40);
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
        assert!(out.starts_with("2 subagents under claude agent in deadwood session, window 4."));
        assert!(out.contains("abcdef00 subagent, never seen, observe-only (file only, no direct messaging): assistant: working < |im_end|> 0"), "{out}");
        assert!(out.contains("abcdef00") && out.contains("stale"));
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
        let observe = ", observe-only (file only, no direct messaging)";
        assert!(line("aaaaaaaa").contains(observe), "{out}");
        assert!(line("bbbbbbbb").contains(observe), "{out}");
        assert!(!line("cccccccc").contains(observe), "{out}");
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
        let order: Vec<&str> = out.lines().skip(1).map(|l| &l[..8]).collect();
        assert_eq!(order, ["cccccccc", "aaaaaaaa", "bbbbbbbb"]);
    }

    #[tokio::test]
    async fn reports_a_crew_error() {
        let out = run_with(r#"{"children":[],"error":"no transcript <|x"}"#.into())
            .await
            .unwrap();
        assert!(out.contains("Couldn't observe the crew") && out.contains("no transcript < |x"));
    }
}
