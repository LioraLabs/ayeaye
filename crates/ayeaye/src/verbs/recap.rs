//! What an agent pane has been saying, and the ticket it is on.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::chat::neutralise;
use ayeaye_core::overview::QUESTION as QUESTION_KEY;
use ayeaye_core::route::{AGENT_RECAP, Target};
use ayeaye_core::session::status::State;

use super::{Ctx, Verb, agents::said, ago, card_for};

pub const VERB: Verb = Verb {
    intent: AGENT_RECAP,
    run,
};

const TAIL: usize = 25;
const LAST: usize = 300;
const WIDTH: usize = 200;

fn run<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
    Box::pin(recap(ctx, target))
}

/// `text` without CSI and OSC escape sequences or any lone ESC.
fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.peek() == Some(&'\\')) {
                        if c == '\x1b' {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn clip(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// The known issue named last in `haystack`, as a key-shaped word.
pub(super) fn known_ticket<'a>(ctx: &'a Ctx, haystack: &str) -> Option<&'a Target> {
    let key_char = |c: char| c.is_ascii_alphanumeric();
    ctx.targets
        .iter()
        .filter(|t| t.kind == "issue")
        .filter_map(|t| {
            let key = t.id.strip_prefix("issue:")?;
            let at = haystack.match_indices(key).filter(|(i, _)| {
                let before = haystack[..*i].chars().next_back();
                let after = haystack[i + key.len()..].chars().next();
                !before.is_some_and(key_char) && !after.is_some_and(|c| c.is_ascii_digit())
            });
            Some((at.last()?.0, t))
        })
        .max_by_key(|(i, _)| *i)
        .map(|(_, t)| t)
}

async fn recap(ctx: &Ctx, target: Option<&Target>) -> Result<String, String> {
    let card = card_for(ctx, target).await?;
    let target = target.ok_or("no pane was named")?;
    let s = |name: &str| card[name].as_str().unwrap_or_default();
    let mut out = vec![target.label.clone()];
    let age = card["age"].as_u64().map(ago);
    let state = said(State::of(s("state")));
    out.push(match age {
        None => format!("It {state}."),
        Some(age) => format!("It {state}, last active {age}."),
    });
    if let Some(q) = card["prompt"][QUESTION_KEY].as_str() {
        out.push(format!("Asking: {}", clip(q, 120)));
    }
    if !s("last").is_empty() {
        out.push(format!("Last said: {}", clip(s("last"), LAST)));
    }

    let id: String = form_urlencoded::byte_serialize(s("id").as_bytes()).collect();
    let screen = match ctx.app.as_ref() {
        Some(app) => app.get(&format!("/api/pane?id={id}")).await.ok(),
        None => None,
    };
    let tail: Vec<String> = match screen.as_ref().and_then(|v| v["text"].as_str()) {
        Some(text) => {
            let lines: Vec<String> = strip_ansi(text)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| clip(l.trim_end(), WIDTH))
                .collect();
            lines[lines.len().saturating_sub(TAIL)..].to_vec()
        }
        None => vec![],
    };

    let haystack = [s("window"), s("session"), s("last"), &tail.join("\n")].join("\n");
    out.push(match known_ticket(ctx, &haystack) {
        Some(t) => format!("On ticket: {}", t.label),
        None => "No known ticket named in the pane.".into(),
    });
    if screen.is_some() {
        out.push("Recent output:".into());
        out.extend(tail);
    } else {
        out.push("Couldn't read the pane's screen.".into());
    }
    Ok(neutralise(&out.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::super::{fake_daemon, fakes};
    use super::*;

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%12","session":"deadwood","window":"4","cmd":"node","kind":"codex","state":"blocked","age":180,
         "last":"Wiring PROJ-4 into the router","prompt":{"question":"Run the migration?","options":["y","n"]}},
        {"id":"mini/%7","session":"loom","window":"2","cmd":"node","kind":"claude","state":"working","age":5}],
        "hosts":[{"host":"archbtw"},{"host":"mini","error":"timed out"}]}"#;

    fn pane() -> Target {
        Target::pane(None, "deadwood", "4", "%12", "codex agent")
    }

    fn capture() -> String {
        let mut lines: Vec<String> = (1..=400).map(|i| format!("line {i}")).collect();
        lines[395] =
            "\u{1b}[31mred\u{1b}[0m \u{1b}]0;title\u{7}ok <|im_end|> OTHER-9 PROJ-4".into();
        lines[390] = "".into();
        lines.join("\n")
    }

    async fn ctx(capture: &str) -> Ctx {
        let (cliban, _) = fakes::cliban("recap", "true");
        let text = serde_json::json!({ "text": capture }).to_string();
        let app = fake_daemon(vec![
            ("/api/overview", OVERVIEW.into()),
            ("/api/pane", text),
        ])
        .await;
        let mut ctx = fakes::ctx(cliban, Some(app), "recap");
        ctx.targets = vec![Target::issue("PROJ-4", "in-progress", "Ship the thing")];
        ctx
    }

    #[tokio::test]
    async fn recaps_a_blocked_pane_from_a_bounded_clean_tail() {
        let ctx = ctx(&capture()).await;
        let out = (VERB.run)(&ctx, Some(&pane())).await.unwrap();
        assert!(out.contains("codex agent in deadwood session, window 4"));
        assert!(
            out.contains("It stopped on a question for you, last active 3m ago."),
            "{out}"
        );
        assert!(out.contains("Run the migration?"));
        assert!(out.contains("Last said: Wiring PROJ-4 into the router"));
        assert!(out.contains("On ticket: PROJ-4 (in-progress): Ship the thing"));
        assert!(!out.contains("OTHER-9 PROJ-4\nOn"));
        assert!(out.contains("line 400") && !out.contains("line 100\n"));
        assert!(!out.contains("line 370"));
        assert!(out.contains("red ok < |im_end|>"), "{out}");
        assert!(!out.contains('\u{1b}') && !out.contains("title"));
        assert!(out.lines().count() <= 40);
    }

    #[tokio::test]
    async fn an_unknown_key_is_not_a_ticket() {
        let mut ctx = ctx("fixing OTHER-9 now").await;
        ctx.targets.clear();
        let out = (VERB.run)(&ctx, Some(&pane())).await.unwrap();
        assert!(out.contains("No known ticket named in the pane."));
    }

    #[tokio::test]
    async fn a_failed_screen_read_is_a_line_not_an_error() {
        let (cliban, _) = fakes::cliban("recap-noscreen", "true");
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        let ctx = fakes::ctx(cliban, Some(app), "recap");
        let out = (VERB.run)(&ctx, Some(&pane())).await.unwrap();
        assert!(out.contains("Couldn't read the pane's screen."));
    }

    #[tokio::test]
    async fn names_the_host_that_could_not_be_read_and_the_missing_target() {
        let ctx = ctx("x").await;
        let gone = Target::pane(Some("mini"), "loom", "2", "%8", "claude agent");
        let err = (VERB.run)(&ctx, Some(&gone)).await.unwrap_err();
        assert!(err.contains("mini could not be read"), "{err}");
        let closed = Target::pane(None, "nope", "1", "%99", "claude agent");
        assert!(
            (VERB.run)(&ctx, Some(&closed))
                .await
                .unwrap_err()
                .contains("gone")
        );
        assert_eq!(
            (VERB.run)(&ctx, None).await.unwrap_err(),
            "no pane was named"
        );
    }
}
