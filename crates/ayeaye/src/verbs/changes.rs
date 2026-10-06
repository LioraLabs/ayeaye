//! What changed on the board since a time, from cliban's activity brief.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::route::{MILESTONE, Target, WHAT_CHANGED, normalise};
use serde_json::Value;

use super::{Ctx, Verb, status::show_with};

pub const VERB: Verb = Verb {
    intent: WHAT_CHANGED,
    run,
};

const LINES: usize = 40;

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(changes(ctx, target))
}

/// cliban's `--since` for what the user said; a day when they said nothing.
fn since(text: &str) -> String {
    let toks = normalise(text);
    let said = format!(" {} ", toks.join(" "));
    let has = |p: &str| said.contains(&format!(" {p} "));
    if let Some(i) = toks.iter().position(|t| t == "hour" || t == "hours")
        && i > 0
        && toks[i - 1].chars().all(|c| c.is_ascii_digit())
    {
        return format!("{}h", toks[i - 1]);
    }
    if has("few hours") || has("couple of hours") {
        "4h".into()
    } else if has("this morning") || has("today") {
        "today".into()
    } else if has("yesterday") || has("last night") {
        "yesterday".into()
    } else if has("this week") || has("past week") || has("last week") {
        "7d".into()
    } else {
        "1d".into()
    }
}

/// One line per event in the `--json` fallback.
fn events(json: &str) -> String {
    json.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .map(|r| {
            let said = ["message", "title", "summary"]
                .iter()
                .find_map(|k| r[*k].as_str())
                .unwrap_or_default();
            let key = ["key", "issue"].iter().find_map(|k| r[*k].as_str());
            format!("{} {said}", key.unwrap_or_default())
                .trim()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn changes(ctx: &Ctx, target: Option<&Target>) -> Result<String, String> {
    let since = since(&ctx.text);
    let tail = target.map_or("", |t| t.tail());
    let mut args = vec!["activity"];
    match target.map(|t| t.kind.as_str()) {
        Some("project") => args.extend(["-p", tail]),
        Some(MILESTONE) => {
            let (key, name) = tail.split_once('/').unwrap_or(("", tail));
            args.extend(["-p", key, "-m", name]);
        }
        Some("issue") => args.extend(["--issue", tail]),
        _ => args.extend(["-p", "*"]),
    }
    args.extend(["--since", &since]);
    let brief = show_with(&ctx.cliban, &args, events).await?;
    Ok(brief.lines().take(LINES).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::super::fakes;
    use super::*;

    async fn argv(text: &str, target: Option<&Target>, name: &str) -> String {
        let (cliban, log) = fakes::cliban(name, "echo changed");
        let ctx = fakes::ctx(cliban, None, text);
        (VERB.run)(&ctx, target).await.unwrap();
        std::fs::read_to_string(log).unwrap().trim().to_string()
    }

    #[tokio::test]
    async fn since_comes_from_the_words() {
        assert_eq!(
            argv("what happened since this morning", None, "c1").await,
            "activity -p * --since today --brief"
        );
        assert!(
            argv("anything in the last three hours", None, "c2")
                .await
                .contains("--since 3h ")
        );
        assert!(
            argv("what changed yesterday", None, "c3")
                .await
                .contains("--since yesterday ")
        );
        assert!(argv("this week", None, "c4").await.contains("--since 7d "));
        assert!(
            argv("in the last few hours", None, "c5")
                .await
                .contains("--since 4h ")
        );
        assert!(
            argv("what changed", None, "c6")
                .await
                .contains("--since 1d ")
        );
    }

    #[tokio::test]
    async fn scope_comes_from_the_target() {
        let p = Target::project("SDF", "SDF kit");
        assert!(
            argv("what changed", Some(&p), "s1")
                .await
                .contains("-p SDF --since")
        );
        let m = Target::milestone("SDF", "Beta", "SDF kit");
        assert!(
            argv("what changed", Some(&m), "s2")
                .await
                .contains("-p SDF -m Beta --since")
        );
        let i = Target::issue("SDF-4", "in-progress", "x");
        assert!(
            argv("what changed", Some(&i), "s3")
                .await
                .contains("--issue SDF-4 --since")
        );
    }

    #[tokio::test]
    async fn the_brief_is_capped_at_forty_lines() {
        let (cliban, _) = fakes::cliban("c-cap", "seq 1 100");
        let out = (VERB.run)(&fakes::ctx(cliban, None, "what changed"), None)
            .await
            .unwrap();
        assert_eq!(out.lines().count(), 40);
    }
}
