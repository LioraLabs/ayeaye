//! Telling an agent something: proposes typing a message into its pane.
//! The message comes from the transcript by plain string scanning, never from
//! a model.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::confirm::Write;
use ayeaye_core::route::{TELL_AGENT, Target, spoken};
use ayeaye_core::session::status::State;

use super::{Ctx, Writer, card_for};

pub const WRITER: Writer = Writer {
    intent: TELL_AGENT,
    propose,
};

const TRIGGERS: [&str; 5] = ["tell", "ask", "send", "ping", "message"];
/// Word starts naming children that only have files, so the message goes to
/// the parent: subagent(s), sub agent, helper(s), child(ren).
const CHILDREN: [&str; 4] = [" subag", " sub agent", " helper", " child"];

fn propose<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(tell(ctx, target))
}

async fn tell(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
    let target = target.ok_or("I couldn't tell which agent you meant")?;
    let (text, recipient) = message(&ctx.text).ok_or("I didn't catch what to tell it")?;
    let words = format!(
        " {} ",
        recipient.replace(|c: char| !c.is_alphanumeric(), " ")
    );
    let relay = CHILDREN.iter().any(|w| words.contains(w));
    // The card's id is the qualified pane id `/api/send` takes.
    let card = card_for(ctx, Some(target)).await?;
    let pane = agent_id(&card)?;
    Ok(Write::Tell {
        pane: pane.to_string(),
        to: spoken(target),
        text: addressed(&text),
        relay,
        state: card["state"].as_str().and_then(State::of),
    })
}

/// What the user said about the agent, as the agent should read it: "ask
/// for X" becomes a request, and "it"/"its" become "you"/"your".
fn addressed(msg: &str) -> String {
    let lower = msg.to_ascii_lowercase();
    let msg = ["ask for ", "ask it for ", "ask them for "]
        .iter()
        .find_map(|p| {
            lower
                .starts_with(p)
                .then(|| format!("Please give me {}", &msg[p.len()..]))
        })
        .unwrap_or_else(|| msg.to_string());
    // ponytail: "it" turns into "you" only before a verb in this list, so
    // "push it" keeps its object; widen the list as misses turn up.
    const SUBJECT: [(&str, &str); 16] = [
        ("has", "have"),
        ("is", "are"),
        ("was", "were"),
        ("does", "do"),
        ("hasn't", "haven't"),
        ("isn't", "aren't"),
        ("wasn't", "weren't"),
        ("doesn't", "don't"),
        ("did", "did"),
        ("can", "can"),
        ("will", "will"),
        ("should", "should"),
        ("made", "made"),
        ("wrote", "wrote"),
        ("changed", "changed"),
        ("found", "found"),
    ];
    let words: Vec<&str> = msg.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        let bare = word.trim_end_matches(|c: char| c.is_ascii_punctuation());
        let tail = &word[bare.len()..];
        let next = words.get(i + 1).map(|w| {
            let b = w.trim_end_matches(|c: char| c.is_ascii_punctuation());
            (b.to_ascii_lowercase(), &w[b.len()..])
        });
        match bare.to_ascii_lowercase().as_str() {
            "its" => out.push(format!("your{tail}")),
            "itself" => out.push(format!("yourself{tail}")),
            "it's" => out.push(format!("you're{tail}")),
            "it" if tail.is_empty() => {
                match next
                    .and_then(|(n, t)| SUBJECT.iter().find(|(v, _)| *v == n).map(|(_, y)| (y, t)))
                {
                    Some((verb, t)) => {
                        out.push("you".into());
                        out.push(format!("{verb}{t}"));
                        i += 1;
                    }
                    None => out.push(word.into()),
                }
            }
            _ => out.push(word.into()),
        }
        i += 1;
    }
    out.join(" ")
}

/// The qualified pane id of an agent card. A null kind is a plain shell, and
/// Butler never types into one.
pub(super) fn agent_id(card: &serde_json::Value) -> Result<&str, String> {
    if card["kind"].is_null() {
        return Err("that pane is a shell, not an agent".into());
    }
    card["id"]
        .as_str()
        .ok_or_else(|| "that pane has no id".into())
}

/// The message and the text naming who it is for, both from the original casing.
fn message(text: &str) -> Option<(String, String)> {
    let lower = text.to_ascii_lowercase(); // same byte offsets as `text`
    let (start, end, recipient) = if let Some(rest) = lower.trim_start().strip_prefix("type ") {
        let from = lower.len() - rest.len();
        let into = from + rest.find(" into ")?;
        (from, into, &lower[into + 6..])
    } else {
        let after = trigger_end(&lower)?;
        let tail = &lower[after..];
        let start = tail
            .find(" to ")
            .map(|i| i + 4)
            .or_else(|| tail.find(" and ").map(|i| i + 5))?
            + after;
        (start, lower.len(), &lower[after..start])
    };
    // `;` must go: tmux's send-keys reads a trailing one as a command
    // separator even after `--`, and the typing path does not escape it.
    let msg = text[start..end]
        .trim_start()
        .trim_end_matches(|c: char| c.is_whitespace() || ".?!;,".contains(c));
    (!msg.is_empty()).then(|| (msg.to_string(), recipient.to_string()))
}

/// Where the first whole-word trigger ends.
fn trigger_end(lower: &str) -> Option<usize> {
    let mut start = None;
    // The trailing space ends a word that runs to the end of the text.
    for (i, c) in lower.char_indices().chain([(lower.len(), ' ')]) {
        match (start, c.is_ascii_alphanumeric()) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                if TRIGGERS.contains(&&lower[s..i]) {
                    return Some(i);
                }
                start = None;
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cliban::Cliban;

    const LABEL: &str = "codex agent in ayeaye session, window 1, ~/dev/ayeaye";

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"archbtw/%3","session":"ayeaye","window":"1","name":"x","cmd":"node","active":true,"kind":"codex","state":null}]}"#;

    async fn ctx(text: &str, id: &str) -> (Ctx, Target) {
        ctx_over(text, id, OVERVIEW).await
    }

    async fn ctx_over(text: &str, id: &str, overview: &str) -> (Ctx, Target) {
        let pane = Target {
            id: id.into(),
            kind: "pane".into(),
            label: LABEL.into(),
        };
        let app = crate::verbs::fake_daemon(vec![("/api/overview", overview.into())]).await;
        let ctx = Ctx {
            cliban: Cliban::new("/nonexistent/cliban".into()),
            app: Some(app),
            homelab: None,
            targets: vec![pane.clone()],
            text: text.into(),
            turns: vec![],
            checkouts: None,
            phraser: None,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            devices: Default::default(),
            material: None,
        };
        (ctx, pane)
    }

    async fn run(text: &str) -> Result<Write, String> {
        let (c, t) = ctx(text, "pane:ayeaye:1.3").await;
        propose(&c, Some(&t)).await
    }

    #[tokio::test]
    async fn extracts_the_message() {
        let cases = [
            (
                "Tell the codex agent in ayeaye to run the tests again",
                "run the tests again",
            ),
            (
                "tell the claude in sdf kit window two to commit what it has",
                "commit what you have",
            ),
            (
                "send deadwood window six a message, tell it to keep going",
                "keep going",
            ),
            (
                "tell the deadwood codex to rebase on main",
                "rebase on main",
            ),
            (
                "ask the claude in the dev session to list what's in the repo",
                "list what's in the repo",
            ),
            (
                "tell the ayeaye claude to also update the readme",
                "also update the readme",
            ),
            ("tell it to keep going", "keep going"),
            (
                "tell the claude on deadwood to run the tests.",
                "run the tests",
            ),
            ("type continue into the sdfkit pane", "continue"),
            (
                "ping the claude in dev and ask for a summary",
                "Please give me a summary",
            ),
            (
                "tell the codex in ayeaye to push its branch",
                "push your branch",
            ),
            (
                "tell the codex to fix the test and push it",
                "fix the test and push it",
            ),
            (
                "tell the codex to say what it's doing and whether it is stuck, and check itself.",
                "say what you're doing and whether you are stuck, and check yourself",
            ),
            (
                "tell the ayeaye codex to rerun the deadwood tests",
                "rerun the deadwood tests",
            ),
            ("okay—tell it to stop", "stop"),
            ("café, tell the codex to rebase", "rebase"),
            ("——————tell it to keep going", "keep going"),
            (
                "tell the codex to move the notes to the docs folder",
                "move the notes to the docs folder",
            ),
        ];
        for (said, msg) in cases {
            assert_eq!(
                run(said).await,
                Ok(Write::Tell {
                    pane: "archbtw/%3".into(),
                    to: LABEL.into(),
                    text: msg.into(),
                    relay: false,
                    state: None,
                }),
                "{said}"
            );
        }
    }

    #[tokio::test]
    async fn helpers_relay_to_the_parent() {
        assert_eq!(
            run("tell the helpers under the ayeaye codex to stop").await,
            Ok(Write::Tell {
                pane: "archbtw/%3".into(),
                to: LABEL.into(),
                text: "stop".into(),
                relay: true,
                state: None,
            })
        );
    }

    #[tokio::test]
    async fn says_why_it_cannot() {
        let (c, _) = ctx("tell the codex agent to stop", "pane:ayeaye:1.3").await;
        assert_eq!(
            propose(&c, None).await,
            Err("I couldn't tell which agent you meant".into())
        );
        for nothing in ["tell the codex agent", "tell the codex agent to ..."] {
            assert_eq!(
                run(nothing).await,
                Err("I didn't catch what to tell it".into()),
                "{nothing}"
            );
        }
    }

    #[tokio::test]
    async fn a_shell_pane_is_refused() {
        let shell = OVERVIEW.replace(r#""kind":"codex""#, r#""kind":null"#);
        let (c, t) = ctx_over("tell the codex to stop", "pane:ayeaye:1.3", &shell).await;
        assert_eq!(
            propose(&c, Some(&t)).await,
            Err("that pane is a shell, not an agent".into())
        );
    }

    #[tokio::test]
    async fn an_absent_pane_fails_closed() {
        let (c, t) = ctx("tell the codex to stop", "pane:ayeaye:9.9").await;
        assert!(propose(&c, Some(&t)).await.is_err());
    }

    #[test]
    fn reads_back_both_shapes() {
        let tell = |relay, state| Write::Tell {
            pane: "desk/%3".into(),
            to: "codex".into(),
            text: "stop".into(),
            relay,
            state,
        };
        assert_eq!(
            super::super::readback(&tell(false, None)),
            "Send \"stop\" to the codex? Say yes to send it, or no to cancel."
        );
        assert_eq!(
            super::super::readback(&tell(true, None)),
            "Its helpers can't take messages directly. Send \"stop\" to their parent, the codex, instead? Say yes to send it, or no to cancel."
        );
        assert_eq!(
            super::super::readback(&tell(false, Some(State::Waiting))),
            "The codex finished its turn and is waiting for you. Send \"stop\" to it? Say yes to send it, or no to cancel."
        );
        assert_eq!(
            super::super::readback(&tell(false, Some(State::Running))),
            "The codex is running a tool, so this will queue. Send \"stop\" to it? Say yes to send it, or no to cancel."
        );
        assert_eq!(
            super::super::readback(&tell(true, Some(State::Delegating))),
            "Its helpers can't take messages directly. Their parent, the codex, is waiting on background agents of its own, so this will queue. Send \"stop\" to it instead? Say yes to send it, or no to cancel."
        );
    }

    #[tokio::test]
    async fn carries_the_pane_state() {
        let working = OVERVIEW.replace(r#""state":null"#, r#""state":"working""#);
        let (c, t) = ctx_over("tell the codex to stop", "pane:ayeaye:1.3", &working).await;
        assert!(matches!(
            propose(&c, Some(&t)).await,
            Ok(Write::Tell {
                state: Some(State::Working),
                ..
            })
        ));
    }
}
