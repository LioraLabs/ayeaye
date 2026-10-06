//! Closing one agent pane: proposes killing it, saying what it was doing so
//! the user knows what they are about to lose. Shells are never closed.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::chat::neutralise;
use ayeaye_core::confirm::Write;
use ayeaye_core::http::route::KILL;
use ayeaye_core::route::{STOP_AGENT, Target, spoken};
use serde_json::json;

use super::tell::agent_id;
use super::{App, Ctx, Writer, card_for};

pub const WRITER: Writer = Writer {
    intent: STOP_AGENT,
    propose,
};

/// The most of the pane's last line read back.
const GIST: usize = 80;

fn propose<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(stop(ctx, target))
}

async fn stop(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
    let target = target.ok_or("I couldn't tell which agent you meant")?;
    // The app only closes panes on its own machine.
    if let Some((_, host)) = target.id.rsplit_once('@') {
        return Err(format!(
            "I can only close agents on this machine, and that one is on {host}."
        ));
    }
    let card = card_for(ctx, Some(target)).await?;
    let pane = agent_id(&card)?;
    let s = |name: &str| card[name].as_str().unwrap_or_default().trim().to_string();
    Ok(Write::StopAgent {
        pane: pane.to_string(),
        to: spoken(target),
        state: s("state"),
        last: gist(&s("last")),
    })
}

/// The first line of what the pane last said, fit to be read aloud: no
/// markdown emphasis, and cut on a word with "..." when it runs long.
fn gist(last: &str) -> String {
    let plain = neutralise(last).replace(['*', '`', '"'], "");
    let line = plain.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= GIST {
        return line.to_string();
    }
    let cut: String = line.chars().take(GIST).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(w, _)| w);
    format!("{}...", cut.trim_end_matches([',', ';', ':', ' ']))
}

/// What to say when it is not known whether the pane closed.
pub(crate) fn unsure_closed(to: &str, why: &str) -> String {
    format!(
        "I'm not sure the {to} closed: {why}. I won't retry it; check tmux before asking again."
    )
}

/// Close the pane `pane` (a qualified pane id, read aloud as `to`) and say
/// what happened: never "closed" past what the app answered.
pub(crate) async fn close(pane: &str, to: &str, app: Option<&App>) -> String {
    let Some(app) = app else {
        return "I can't reach the app to close that.".into();
    };
    match app.post(KILL, &json!({ "pane": pane })).await {
        Ok((200, said)) if said["ok"] == true => format!("Closed the {to}."),
        Ok((status, said)) if (400..500).contains(&status) => {
            let why = said["error"].as_str().unwrap_or("the app refused it");
            format!("I didn't close it: {}.", why.trim_end_matches('.'))
        }
        Ok((status, _)) => unsure_closed(to, &format!("the app answered {status}")),
        Err(why) => unsure_closed(to, &why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cliban::Cliban;
    use crate::verbs::{fake_daemon, fakes, readback};

    const OVERVIEW: &str = r#"{"host":"archbtw","panes":[
        {"id":"workmac/%7","session":"loom","window":"2","name":"x","cmd":"node","active":true,"kind":"codex","state":"waiting","age":5,"last":"hi"},
        {"id":"archbtw/%5","session":"cook","window":"2","name":"x","cmd":"node","active":true,"kind":"codex","state":"waiting","age":120,"last":"  All tests pass; ready for review.  "},
        {"id":"archbtw/%6","session":"cook","window":"3","name":"x","cmd":"fish","active":true,"kind":null,"state":null}]}"#;

    const AGENT: &str = "codex agent in cook session, window 2";

    async fn propose_for(id: &str, label: &str) -> Result<Write, String> {
        let app = fake_daemon(vec![("/api/overview", OVERVIEW.into())]).await;
        let ctx = fakes::ctx(Cliban::new("/nonexistent/cliban".into()), Some(app), "");
        let target = Target {
            id: id.into(),
            kind: "pane".into(),
            label: label.into(),
        };
        propose(&ctx, Some(&target)).await
    }

    #[tokio::test]
    async fn proposes_closing_the_agent_and_reads_back_what_it_was_doing() {
        let write = propose_for("pane:cook:2.5", AGENT).await.unwrap();
        assert_eq!(
            write,
            Write::StopAgent {
                pane: "archbtw/%5".into(),
                to: "codex agent in cook session, window 2".into(),
                state: "waiting".into(),
                last: "All tests pass; ready for review.".into(),
            }
        );
        assert_eq!(
            readback(&write),
            "Close the codex agent in cook session, window 2? It's waiting, last said \"All tests pass; ready for review.\" Say yes to close it, or no to cancel."
        );
    }

    #[tokio::test]
    async fn a_shell_a_vanished_pane_and_no_pane_are_refused() {
        assert_eq!(
            propose_for("pane:cook:3.6", "fish shell in cook session, window 3").await,
            Err("that pane is a shell, not an agent".into())
        );
        assert!(propose_for("pane:cook:9.9", AGENT).await.is_err());
        let ctx = fakes::ctx(Cliban::new("/nonexistent/cliban".into()), None, "");
        assert_eq!(
            propose(&ctx, None).await,
            Err("I couldn't tell which agent you meant".into())
        );
    }

    #[tokio::test]
    async fn an_agent_on_another_host_is_refused() {
        let write = propose_for(
            "pane:loom:2.7@workmac",
            "codex agent in loom session, window 2, on workmac",
        )
        .await;
        assert_eq!(
            write,
            Err("I can only close agents on this machine, and that one is on workmac.".into())
        );
    }

    #[test]
    fn the_gist_is_one_plain_line_cut_on_a_word() {
        assert_eq!(
            gist("**Done.** Tests pass\nsecond line"),
            "Done. Tests pass"
        );
        let long = format!("{} tail", "word ".repeat(16));
        assert_eq!(gist("said \"hi\" there"), "said hi there");
        assert_eq!(gist(&long), format!("{}...", ["word"; 16].join(" ")));
    }

    #[test]
    fn reads_back_without_a_state_or_a_last_line() {
        let write = |state: &str, last: &str| Write::StopAgent {
            pane: "p".into(),
            to: "claude agent".into(),
            state: state.into(),
            last: last.into(),
        };
        assert_eq!(
            readback(&write("", "")),
            "Close the claude agent? Say yes to close it, or no to cancel."
        );
        assert_eq!(
            readback(&write("working", "")),
            "Close the claude agent? It's working. Say yes to close it, or no to cancel."
        );
        assert_eq!(
            readback(&write("", "done")),
            "Close the claude agent? It last said \"done\". Say yes to close it, or no to cancel."
        );
    }

    #[tokio::test]
    async fn close_says_what_the_app_answered() {
        let ok = fake_daemon(vec![(KILL, r#"{"ok":true}"#.into())]).await;
        assert_eq!(
            close("archbtw/%5", "codex agent", Some(&ok)).await,
            "Closed the codex agent."
        );
        // Any other path is a 404 with an error, as a refusal is.
        let refused = fake_daemon(vec![]).await;
        assert_eq!(
            close("archbtw/%5", "codex agent", Some(&refused)).await,
            "I didn't close it: not found."
        );
        let down = App::new("http://127.0.0.1:1".into(), Some("t".into()));
        assert!(
            close("archbtw/%5", "codex agent", Some(&down))
                .await
                .starts_with("I'm not sure the codex agent closed: ")
        );
        assert_eq!(
            close("archbtw/%5", "codex agent", None).await,
            "I can't reach the app to close that."
        );
    }
}
