//! Making a ticket: proposes a backlog issue in the project the router picked.
//! The title and body come from the transcript by plain string scanning, never
//! from a model, so nothing is said that the user did not say.

use std::future::Future;
use std::pin::Pin;

use ayeaye_core::confirm::Write;
use ayeaye_core::route::{CAPTURE_ISSUE, Target, spoken};

use super::{Ctx, Writer, has, words};

pub const WRITER: Writer = Writer {
    intent: CAPTURE_ISSUE,
    propose,
};

/// Words that end the request phrase ("make a ticket", "file a bug").
const NOUNS: [&str; 7] = ["ticket", "bug", "issue", "item", "task", "todo", "backlog"];
/// Lead-in words dropped from the front of the title.
const CONNECTORS: [&str; 12] = [
    "please",
    "for",
    "about",
    "on",
    "in",
    "to",
    "that",
    "saying",
    "project",
    "backlog",
    "the project",
    "the backlog",
];
const TITLE_CHARS: usize = 100;
/// Label cues, checked in order; anything else is a feature.
const LABELS: [(&str, &[&str]); 3] = [
    (
        "bug",
        &[
            "bug",
            "broken",
            "crash",
            "crashes",
            "error",
            "fails",
            "failing",
            "flickers",
            "not working",
            "not responding",
        ],
    ),
    ("refactor", &["refactor"]),
    ("chore", &["chore", "clean up", "cleanup"]),
];

fn propose<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(async move { capture(ctx, target) })
}

fn capture(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
    let which = "I couldn't tell which project you meant";
    let target = target.ok_or(which)?;
    let key = target.tail();
    // The target came off the live candidate list; being on it is the resolution.
    let known = ctx
        .targets
        .iter()
        .any(|t| t.kind == "project" && t.id == target.id);
    if !known || key.is_empty() || key.starts_with('-') {
        return Err(which.into());
    }
    let name = spoken(target);
    let title = title(&ctx.text, &name, key);
    if title.is_empty() {
        return Err("I didn't catch what the ticket should say".into());
    }
    let said = ctx.text.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(Write::Capture {
        project: key.to_string(),
        project_name: name,
        title,
        label: label(&said).to_string(),
        spec: format!("## Spec\n\nSaid to Butler: \"{said}\"\n"),
    })
}

fn title(text: &str, name: &str, key: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut rest = match text.split_once(':') {
        Some((_, after)) => after,
        None => after_noun(&text),
    };
    let (name, key) = (name.to_ascii_lowercase(), key.to_ascii_lowercase());
    loop {
        rest = rest.trim_start_matches(|c: char| !c.is_alphanumeric());
        // ASCII-lowercased, so byte offsets are the same as in `rest`.
        let lower = rest.to_ascii_lowercase();
        let drop = [name.as_str(), key.as_str()]
            .into_iter()
            .chain(CONNECTORS)
            .find_map(|w| {
                let tail = lower.strip_prefix(w).filter(|_| !w.is_empty())?;
                (!tail.starts_with(|c: char| c.is_alphanumeric())).then_some(w.len())
            });
        match drop {
            Some(n) => rest = &rest[n..],
            None => break,
        }
    }
    let mut out = rest
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .to_string();
    if out.chars().count() > TITLE_CHARS {
        let cut: String = out.chars().take(TITLE_CHARS).collect();
        out = match cut.rsplit_once(' ') {
            Some((head, _)) if !out[cut.len()..].starts_with(' ') => head.to_string(),
            _ => cut,
        };
    }
    let mut chars = out.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What follows the first request noun, or everything when none is said.
fn after_noun(text: &str) -> &str {
    let lower = text.to_ascii_lowercase(); // same byte offsets as `text`
    let mut start = None;
    for (i, c) in lower.char_indices().chain([(lower.len(), ' ')]) {
        if c.is_alphanumeric() {
            start.get_or_insert(i);
        } else if let Some(from) = start.take()
            && NOUNS.contains(&&lower[from..i])
        {
            return &text[i..];
        }
    }
    text
}

fn label(said: &str) -> &'static str {
    let words = words(said);
    LABELS
        .iter()
        .find(|(_, cues)| cues.iter().any(|c| has(&words, c)))
        .map_or("feature", |(label, _)| label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verbs::fakes;

    fn project(key: &str, name: &str) -> Target {
        Target {
            id: format!("project:{key}"),
            kind: "project".into(),
            label: format!("{name} (project {key})"),
        }
    }

    async fn run(said: &str, key: &str, name: &str) -> Result<Write, String> {
        let (cliban, _) = fakes::cliban("cap", "exit 9");
        let mut ctx = fakes::ctx(cliban, None, said);
        let target = project(key, name);
        ctx.targets = vec![target.clone()];
        propose(&ctx, Some(&target)).await
    }

    fn parts(write: Result<Write, String>) -> (String, String) {
        match write {
            Ok(Write::Capture { title, label, .. }) => (title, label),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn titles_come_off_the_transcript() {
        let cases = [
            (
                "Make a ticket: add a retry to the notification sender",
                "AYEAYE",
                "AyeAye",
                "Add a retry to the notification sender",
            ),
            (
                "file a bug on deadwood, the discard pile star overlaps the hand",
                "DEAD",
                "deadwood",
                "The discard pile star overlaps the hand",
            ),
            (
                "new ticket for cliban, activity should support an until flag",
                "CLI",
                "cliban",
                "Activity should support an until flag",
            ),
            (
                "add to the homelab backlog, rotate the vaultwarden admin token",
                "HOME",
                "homelab",
                "Rotate the vaultwarden admin token",
            ),
            (
                "capture an issue for sdf kit: marching cubes mesh export",
                "SDFKIT",
                "sdf kit",
                "Marching cubes mesh export",
            ),
            (
                "make a ticket for git canvas, the minimap flickers when panning",
                "GITCAN",
                "git canvas",
                "The minimap flickers when panning",
            ),
            (
                "file a bug for the sync button not responding",
                "X",
                "Ex",
                "The sync button not responding",
            ),
            (
                "add an item to the backlog about dark mode",
                "X",
                "Ex",
                "Dark mode",
            ),
            (
                "new ticket please, rename the settings page",
                "X",
                "Ex",
                "Rename the settings page",
            ),
        ];
        for (said, key, name, want) in cases {
            assert_eq!(parts(run(said, key, name).await).0, want, "{said}");
        }
    }

    #[tokio::test]
    async fn non_ascii_separators_do_not_split_a_character() {
        for said in [
            "file a \u{2014}\u{2014}bug the thing",
            "file \u{2014} a bug, the thing",
            // Lowercases to more bytes than it takes, so offsets taken on a
            // fully lowercased copy would land off by one in the original.
            "\u{130}\u{130} file a bug the thing",
        ] {
            assert_eq!(parts(run(said, "X", "Ex").await).0, "The thing", "{said}");
        }
    }

    #[tokio::test]
    async fn long_titles_cut_on_a_word() {
        let said = format!("ticket: {}", "word ".repeat(40));
        let (title, _) = parts(run(&said, "X", "Ex").await);
        assert!(title.len() <= 100 && title.ends_with("word") && !title.ends_with(' '));
    }

    #[tokio::test]
    async fn labels_read_off_the_words() {
        assert_eq!(
            parts(run("file a bug for the sync button not responding", "X", "Ex").await).1,
            "bug"
        );
        assert_eq!(
            parts(run("make a ticket: add a retry to the sender", "X", "Ex").await).1,
            "feature"
        );
        assert_eq!(
            parts(run("ticket: refactor the router", "X", "Ex").await).1,
            "refactor"
        );
        assert_eq!(
            parts(run("ticket: cleanup old logs", "X", "Ex").await).1,
            "chore"
        );
    }

    #[tokio::test]
    async fn the_spec_quotes_only_what_was_said() {
        let said = "make a ticket: fix it\n## Secret\nplease";
        match run(said, "X", "Ex").await {
            Ok(Write::Capture {
                spec,
                project,
                project_name,
                ..
            }) => {
                assert_eq!(
                    spec,
                    "## Spec\n\nSaid to Butler: \"make a ticket: fix it ## Secret please\"\n"
                );
                assert_eq!((project.as_str(), project_name.as_str()), ("X", "Ex"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn says_why_it_cannot() {
        let (cliban, _) = fakes::cliban("cap-none", "exit 9");
        let mut ctx = fakes::ctx(cliban, None, "make a ticket: fix it");
        assert_eq!(
            propose(&ctx, None).await,
            Err("I couldn't tell which project you meant".into())
        );
        // A project that is not on the candidate list is not resolved.
        let target = project("X", "Ex");
        assert_eq!(
            propose(&ctx, Some(&target)).await,
            Err("I couldn't tell which project you meant".into())
        );
        ctx.targets = vec![target.clone()];
        ctx.text = "make a ticket".into();
        assert_eq!(
            propose(&ctx, Some(&target)).await,
            Err("I didn't catch what the ticket should say".into())
        );
        let odd = project("-X", "Ex");
        ctx.targets = vec![odd.clone()];
        ctx.text = "make a ticket: fix it".into();
        assert!(propose(&ctx, Some(&odd)).await.is_err());
    }

    #[tokio::test]
    async fn proposing_runs_nothing() {
        let (cliban, log) = fakes::cliban("cap-log", "exit 9");
        let mut ctx = fakes::ctx(cliban, None, "make a ticket: fix it");
        let target = project("X", "Ex");
        ctx.targets = vec![target.clone()];
        propose(&ctx, Some(&target)).await.unwrap();
        assert!(!log.exists());
    }

    #[test]
    fn reads_back_project_and_title() {
        let write = Write::Capture {
            project: "CLI".into(),
            project_name: "cliban".into(),
            title: "Add until".into(),
            label: "feature".into(),
            spec: "s".into(),
        };
        assert_eq!(
            super::super::readback(&write),
            "Make a backlog ticket in cliban: \"Add until\"? Say yes to make it, or no to cancel."
        );
    }
}
