//! Status of a project, milestone, issue or checkout, from cliban's brief.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::route::{CHECKOUT, MILESTONE, Target, shortlist};
use serde_json::Value;

use super::{Ctx, Verb};
use crate::cliban::Cliban;

pub const VERB: Verb = Verb {
    intent: "status",
    run,
};

/// The brief is read aloud from its top; the rest is for the model's context.
const LINES: usize = 40;
/// How well a checkout's name must match a project's to stand for it.
const MATCH: f64 = 0.8;

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(status(ctx, target))
}

async fn status(ctx: &Ctx, target: Option<&Target>) -> Result<String, String> {
    let target = target.ok_or("no project, milestone, issue or checkout was named")?;
    let tail = target.tail();
    let brief = match target.kind.as_str() {
        "project" => show(&ctx.cliban, &["project", "show", tail]).await,
        MILESTONE => {
            let (key, name) = tail.split_once('/').unwrap_or(("", tail));
            show(&ctx.cliban, &[MILESTONE, "show", name, "-p", key]).await
        }
        "issue" => show(&ctx.cliban, &["issue", "show", tail]).await,
        CHECKOUT => {
            let best = shortlist(tail, &[], &ctx.targets, Some(&["project"]), 1);
            match best.first() {
                Some((id, score)) if *score >= MATCH => {
                    let key = ctx
                        .targets
                        .iter()
                        .find(|t| &t.id == id)
                        .map_or("", |t| t.tail());
                    show(&ctx.cliban, &["project", "show", key]).await
                }
                _ => Err(format!("no board project matches the {tail} checkout")),
            }
        }
        other => Err(format!("no status for a {other}")),
    }?;
    Ok(brief.lines().take(LINES).collect::<Vec<_>>().join("\n"))
}

/// `cliban <args> --brief`, falling back to `--json` for a cliban too old to
/// know the flag.
pub(super) async fn show(cliban: &Cliban, args: &[&str]) -> Result<String, String> {
    show_with(cliban, args, flatten).await
}

/// [`show`], with `flat` turning the `--json` fallback into lines.
pub(super) async fn show_with(
    cliban: &Cliban,
    args: &[&str],
    flat: fn(&str) -> String,
) -> Result<String, String> {
    let mut brief: Vec<&str> = args.to_vec();
    brief.push("--brief");
    match cliban.run(&brief).await {
        Err(why) if why.contains("--brief") => {
            let mut json: Vec<&str> = args.to_vec();
            json.push("--json");
            Ok(flat(&cliban.run(&json).await?))
        }
        other => other,
    }
}

/// `key: value` lines of the top-level scalar fields, description left out.
fn flatten(json: &str) -> String {
    let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(json.trim()) else {
        return json.to_string();
    };
    fields
        .iter()
        .filter(|(k, _)| *k != "description")
        .filter_map(|(k, v)| match v {
            Value::String(s) => Some(format!("{k}: {s}")),
            Value::Number(_) | Value::Bool(_) => Some(format!("{k}: {v}")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
