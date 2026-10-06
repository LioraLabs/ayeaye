//! Saving a blog idea: proposes appending the user's own words to the ideas
//! file. The idea comes from the transcript, never from a model.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use ayeaye_core::confirm::Write;
use ayeaye_core::route::{BLOG_IDEA, Target};

use super::{Ctx, Writer};

pub const WRITER: Writer = Writer {
    intent: BLOG_IDEA,
    propose,
};

const KEYWORDS: [&str; 4] = ["blog", "post", "idea", "article"];
const LEAD_WORDS: usize = 8;
const KEY_WITHIN: usize = 3;
const MAX_CHARS: usize = 2000;

fn propose<'a>(
    ctx: &'a Ctx,
    _: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(async move {
        let file = ctx
            .devices
            .ideas
            .as_ref()
            .ok_or("blog ideas aren't set up")?;
        let idea = idea(&ctx.text).ok_or("I didn't catch the idea")?;
        if idea.chars().count() > MAX_CHARS {
            return Err("that idea is too long to save in one go".into());
        }
        Ok(Write::BlogIdea {
            file: file.display().to_string(),
            idea,
        })
    })
}

/// The transcript on one line, minus a short lead-in like "blog idea:".
fn idea(text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .trim()
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let one = lines.join(" ");
    let cut = [",", ":", " - ", "\u{2014}"]
        .iter()
        .filter_map(|s| one.find(s).map(|i| (i, s.len())))
        .min();
    let lead = cut.and_then(|(at, len)| {
        let prefix = &one[..at];
        let words: Vec<String> = prefix.split_whitespace().map(str::to_lowercase).collect();
        let keyed = words.iter().take(KEY_WITHIN).any(|w| {
            let w = w.strip_suffix('s').unwrap_or(w);
            KEYWORDS.contains(&w)
        });
        // "about" means the idea itself has started.
        (keyed && words.len() <= LEAD_WORDS && !words.iter().any(|w| w == "about"))
            .then(|| one[at + len..].trim().to_string())
    });
    let idea = lead.unwrap_or(one);
    (!idea.is_empty()).then_some(idea)
}

/// Append `- YYYY-MM-DD idea` to `file`; what to say about it.
pub async fn append(file: &str, idea: &str) -> String {
    match write(file, idea).await {
        Ok(()) => "Saved to your blog ideas.".into(),
        Err(why) => format!("I couldn't save it: {}.", why.trim_end_matches('.')),
    }
}

async fn write(file: &str, idea: &str) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let day = crate::command::run(&["date", "+%Y-%m-%d"], Duration::from_secs(2))
        .await
        .map_err(|why| why.to_string())?
        .stdout;
    let mut out = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .await
        .map_err(|why| why.to_string())?;
    out.write_all(format!("- {} {idea}\n", day.trim()).as_bytes())
        .await
        .map_err(|why| why.to_string())?;
    // tokio's file writes in the background; flush so the line is down before we say so.
    out.flush().await.map_err(|why| why.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verbs::{Devices, fakes, perform, readback};
    use ayeaye_core::confirm::{Pending, Slot};

    async fn run(text: &str, ideas: Option<&str>) -> Result<Write, String> {
        let mut ctx = fakes::ctx(
            crate::cliban::Cliban::new("/nonexistent".into()),
            None,
            text,
        );
        ctx.devices = Devices {
            ideas: ideas.map(Into::into),
            ..Devices::default()
        };
        propose(&ctx, None).await
    }

    #[test]
    fn a_short_lead_in_is_stripped_and_nothing_else() {
        let cases = [
            (
                "idea for a post, why I stopped using agent loops",
                "why I stopped using agent loops",
            ),
            ("Blog idea: kanban for agents", "kanban for agents"),
            ("blog idea \u{2014} x", "x"),
            ("blog idea - x: y", "x: y"),
            (
                "jot down a blog thought about local models being enough",
                "jot down a blog thought about local models being enough",
            ),
            ("I think, honestly, that X", "I think, honestly, that X"),
            (
                "one two three four five six seven eight nine blog, x",
                "one two three four five six seven eight nine blog, x",
            ),
            (
                "a post about kanban for agents, with diagrams",
                "a post about kanban for agents, with diagrams",
            ),
            ("postmortem thoughts, x", "postmortem thoughts, x"),
            ("poster ideal ideology, x", "poster ideal ideology, x"),
            ("blog ideas, x", "x"),
            ("  line one \n   line two  ", "line one line two"),
            ("an article idea,\n about\nthings", "about things"),
        ];
        for (said, want) in cases {
            assert_eq!(idea(said).as_deref(), Some(want), "{said}");
        }
        assert_eq!(idea("blog idea:  "), None);
    }

    #[tokio::test]
    async fn an_overlong_idea_is_refused() {
        let long = "a".repeat(2001);
        assert_eq!(
            run(&long, Some("/x")).await.unwrap_err(),
            "that idea is too long to save in one go"
        );
        assert!(run(&"a".repeat(2000), Some("/x")).await.is_ok());
    }

    #[tokio::test]
    async fn proposes_with_a_readback_and_needs_the_file_configured() {
        let write = run(
            "idea for a post, why I stopped using agent loops",
            Some("/x/ideas.md"),
        )
        .await
        .unwrap();
        assert_eq!(
            write,
            Write::BlogIdea {
                file: "/x/ideas.md".into(),
                idea: "why I stopped using agent loops".into()
            }
        );
        assert_eq!(
            readback(&write),
            "Save \"why I stopped using agent loops\" to your blog ideas? Say yes to save it, or no to cancel."
        );
        assert_eq!(
            run("idea, x", None).await.unwrap_err(),
            "blog ideas aren't set up"
        );
        assert_eq!(
            run("blog idea:", Some("/x")).await.unwrap_err(),
            "I didn't catch the idea"
        );
    }

    #[tokio::test]
    async fn performing_appends_one_dated_line_each_time() {
        let dir = std::env::temp_dir().join(format!("ayeaye-ideas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ideas.md");
        let _ = std::fs::remove_file(&file);
        for idea in ["first", "second"] {
            let mut slot = Slot::default();
            slot.hold(
                Pending::Confirm {
                    id: "c".into(),
                    write: Write::BlogIdea {
                        file: file.display().to_string(),
                        idea: idea.into(),
                    },
                },
                u64::MAX,
            );
            let confirmed = slot
                .confirm("c", 0, ayeaye_core::confirm::Reply::Yes)
                .unwrap();
            assert_eq!(perform(&confirmed).await, "Saved to your blog ideas.");
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        for (line, idea) in lines.iter().zip(["first", "second"]) {
            let rest = line.strip_prefix("- ").unwrap();
            let (day, said) = rest.split_once(' ').unwrap();
            assert_eq!(said, idea);
            assert!(day.len() == 10 && day.matches('-').count() == 2, "{day}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn an_unwritable_file_is_said_not_panicked() {
        let said = append("/nonexistent-dir/ideas.md", "x").await;
        assert!(said.starts_with("I couldn't save it: "), "{said}");
    }
}
