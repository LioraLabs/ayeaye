//! Moving an issue: proposes a status change for one ticket. The target status
//! comes from the transcript by plain word scanning, never from a model, and
//! the issue's real key, title and current status are read off the board
//! before anything is read back.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::confirm::Write;
use ayeaye_core::route::{MOVE_ISSUE, Target};
use serde_json::Value;

use super::{Ctx, Writer, has, words};

pub const WRITER: Writer = Writer {
    intent: MOVE_ISSUE,
    propose,
};

/// Spoken words for each status; the last one said wins.
const STATUSES: [(&str, &[&str]); 5] = [
    ("backlog", &["backlog"]),
    ("in-progress", &["in progress", "progress"]),
    ("blocked", &["blocked", "block"]),
    ("in-review", &["in review", "review"]),
    (
        "done",
        &[
            "done",
            "close",
            "close out",
            "finish",
            "finished",
            "complete",
        ],
    ),
];
const BACK: [&str; 3] = ["back", "send back", "reopen"];
const APPROVE: [&str; 9] = [
    "approve", "approved", "okay", "ok", "accept", "lgtm", "sign off", "ship it", "ship",
];
/// How much of what was said goes into the move's note.
const NOTE_CHARS: usize = 120;

fn propose<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(move_issue(ctx, target))
}

async fn move_issue(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
    let target = target.ok_or("I couldn't tell which ticket you meant")?;
    let asked = target.tail();
    if asked.is_empty() || asked.starts_with('-') {
        return Err("I couldn't tell which ticket you meant".into());
    }
    // The board's own answer is the id and state the readback speaks from.
    let shown = ctx
        .cliban
        .run(&["issue", "show", asked, "--json"])
        .await
        .map_err(|_| format!("I couldn't read {asked} from the board"))?;
    let shown: Value = serde_json::from_str(shown.trim())
        .map_err(|_| format!("I couldn't read {asked} from the board"))?;
    let field = |name: &str| shown[name].as_str().filter(|s| !s.is_empty());
    let (key, title, from) = (
        field("key").ok_or("the board didn't say which ticket that is")?,
        field("title").ok_or("the board didn't say what that ticket is called")?,
        field("status").ok_or("the board didn't say where that ticket is")?,
    );
    // The ticket's own title says status words too ("review checklist"); they
    // name the ticket, not where it goes.
    let named = words(title);
    let said = words(&ctx.text);
    let words = format!(
        " {} ",
        said.split_whitespace()
            .filter(|w| !has(&named, w))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let to = status_said(&words)
        .or_else(|| BACK.iter().any(|w| has(&words, w)).then_some("in-progress"))
        .or_else(|| {
            APPROVE
                .iter()
                .any(|w| has(&words, w))
                .then_some("done")
                .filter(|_| from == "in-review")
        });
    let Some(to) = to else {
        if APPROVE.iter().any(|w| has(&words, w)) {
            return Err(format!(
                "{key} is {from}, not in review, so I won't approve it; say which status you want"
            ));
        }
        return Err("I didn't catch which status to move it to".into());
    };
    if to == from {
        return Err(format!("{key} is already {from}"));
    }
    let said = ctx.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let gist: String = said.chars().take(NOTE_CHARS).collect();
    Ok(Write::Move {
        key: key.to_string(),
        title: title.to_string(),
        from: from.to_string(),
        to: to.to_string(),
        note: format!("from Butler: {gist}"),
    })
}

/// The status named last in the transcript, if any is named at all.
fn status_said(words: &str) -> Option<&'static str> {
    STATUSES
        .iter()
        .flat_map(|(status, phrases)| phrases.iter().map(move |p| (*status, *p)))
        .filter_map(|(status, p)| words.rfind(&format!(" {p} ")).map(|at| (at, status)))
        .max()
        .map(|(_, status)| status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verbs::fakes;

    fn shown(status: &str) -> String {
        format!(
            r#"case "$*" in "issue show"*) echo '{{"key":"CLI-9","title":"Launch post","status":"{status}"}}';; *) exit 9;; esac"#
        )
    }

    async fn run(said: &str, status: &str) -> Result<Write, String> {
        titled(said, status, "Launch post").await
    }

    async fn titled(said: &str, status: &str, title: &str) -> Result<Write, String> {
        let body = shown(status).replace("Launch post", title);
        let (cliban, _) = fakes::cliban("mv", &body);
        let ctx = fakes::ctx(cliban, None, said);
        let target = Target {
            id: "issue:CLI-9".into(),
            kind: "issue".into(),
            label: "x".into(),
        };
        propose(&ctx, Some(&target)).await
    }

    fn to(write: Result<Write, String>) -> String {
        match write {
            Ok(Write::Move { to, .. }) => to,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn reads_the_status_off_what_was_said() {
        let cases = [
            ("Mark CLI-123 done", "done"),
            ("send cli 122 back to in progress", "in-progress"),
            ("move PPU-205 to in progress, I unblocked it", "in-progress"),
            ("mark home twelve as in review", "in-review"),
            ("ship it, mark cli one nineteen done", "done"),
            ("close out issue 119", "done"),
            ("put 80 back in progress", "in-progress"),
            ("send it back", "in-progress"),
            ("block it", "blocked"),
        ];
        for (said, want) in cases {
            assert_eq!(to(run(said, "backlog").await), want, "{said}");
        }
        assert_eq!(to(run("put it in the backlog", "blocked").await), "backlog");
    }

    #[tokio::test]
    async fn the_title_does_not_name_the_status() {
        let cases = [
            ("mark the review checklist done", "Review checklist", "done"),
            (
                "move the block parser ticket to done",
                "Block parser",
                "done",
            ),
            (
                "how's progress on 119, mark it done",
                "Progress on 119",
                "done",
            ),
            ("how's progress on 119, mark it done", "Other", "done"),
        ];
        for (said, title, want) in cases {
            assert_eq!(to(titled(said, "backlog", title).await), want, "{said}");
        }
    }

    #[tokio::test]
    async fn approving_means_done_only_from_review() {
        assert_eq!(
            to(run("approve the launch post", "in-review").await),
            "done"
        );
        let why = run("approve the launch post", "in-progress")
            .await
            .unwrap_err();
        assert_eq!(
            why,
            "CLI-9 is in-progress, not in review, so I won't approve it; say which status you want"
        );
    }

    #[tokio::test]
    async fn carries_the_board_state_and_a_note() {
        assert_eq!(
            run("mark   it done", "blocked").await,
            Ok(Write::Move {
                key: "CLI-9".into(),
                title: "Launch post".into(),
                from: "blocked".into(),
                to: "done".into(),
                note: "from Butler: mark it done".into(),
            })
        );
    }

    #[tokio::test]
    async fn says_why_it_cannot() {
        assert_eq!(
            run("mark it done", "done").await,
            Err("CLI-9 is already done".into())
        );
        assert_eq!(
            run("do the thing", "blocked").await,
            Err("I didn't catch which status to move it to".into())
        );
        let (cliban, _) = fakes::cliban("mv-none", "exit 1");
        let ctx = fakes::ctx(cliban, None, "mark it done");
        assert_eq!(
            propose(&ctx, None).await,
            Err("I couldn't tell which ticket you meant".into())
        );
    }

    #[test]
    fn reads_back_key_title_and_target() {
        let write = Write::Move {
            key: "CLI-9".into(),
            title: "Launch post".into(),
            from: "in-review".into(),
            to: "done".into(),
            note: "n".into(),
        };
        assert_eq!(
            super::super::readback(&write),
            "Move CLI-9, \"Launch post\", from in-review to done? Say yes to move it, or no to cancel."
        );
    }

    #[tokio::test]
    async fn a_ticket_without_a_title_is_refused() {
        let (cliban, _) = fakes::cliban(
            "mv-untitled",
            r#"echo '{"key":"CLI-9","title":"","status":"blocked"}'"#,
        );
        let ctx = fakes::ctx(cliban, None, "mark it done");
        let target = Target {
            id: "issue:CLI-9".into(),
            kind: "issue".into(),
            label: "x".into(),
        };
        assert!(propose(&ctx, Some(&target)).await.is_err());
    }

    #[tokio::test]
    async fn an_unknown_key_is_refused() {
        let (cliban, _) = fakes::cliban("mv-missing", "echo 'error: not found: CLI-9' >&2; exit 1");
        let ctx = fakes::ctx(cliban, None, "mark it done");
        let target = Target {
            id: "issue:CLI-9".into(),
            kind: "issue".into(),
            label: "x".into(),
        };
        assert!(propose(&ctx, Some(&target)).await.is_err());
    }

    #[tokio::test]
    async fn proposing_only_reads() {
        let (cliban, log) = fakes::cliban("mv-log", &shown("blocked"));
        let ctx = fakes::ctx(cliban, None, "mark it done");
        let target = Target {
            id: "issue:CLI-9".into(),
            kind: "issue".into(),
            label: "x".into(),
        };
        propose(&ctx, Some(&target)).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(log).unwrap().trim(),
            "issue show CLI-9 --json"
        );
    }
}
