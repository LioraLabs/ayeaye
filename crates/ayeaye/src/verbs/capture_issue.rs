//! Making a ticket: proposes a backlog issue in the project the router picked.
//! One grammar-constrained call to the local model reads the title, priority,
//! milestone and label off the words; Rust then checks every field against the
//! board and that the title says nothing the user did not say.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use ayeaye_core::confirm::Write;
use ayeaye_core::route::{CAPTURE_ISSUE, Target, spoken};
use serde::Deserialize;

use super::{
    Ctx, PRIORITIES, Request, TEXT_RULES, Writer, choice, milestone_rows, priorities, vocabulary,
    words,
};
use crate::phrase::lit;

pub const WRITER: Writer = Writer {
    intent: CAPTURE_ISSUE,
    propose,
};

/// Said when there is no model to read the words, or it cannot be reached.
const MUTE: &str = "I couldn't reach the model that reads tickets, so I made nothing";
const UNCLEAR: &str = "I didn't catch what the ticket should say";
const TITLE_CHARS: usize = 100;
/// Room for the reasoning, a title and the other fields.
const MAX_TOKENS: usize = 300;
/// The labels a new ticket may carry.
const LABELS: [&str; 4] = ["bug", "feature", "refactor", "chore"];
/// Said in place of a milestone when the ticket has none.
const NO_MILESTONE: &str = "none";

/// Worked answers on another board: a gardening project with the milestones
/// Spring planting, Harvest and Tool shed.
const EXAMPLES: &str = r#"Examples, on another board (milestones Spring planting, Harvest, Tool shed):
"make a ticket to water the seedlings" -> {"heard":"Wants a ticket about watering the seedlings; no priority or milestone.","request":"asked","title":"Water the seedlings","priority":"medium","milestone":"none","label":"chore"}
"file an urgent bug in harvest, the basket scale reads zero" -> {"heard":"Wants an urgent bug; harvest is the destination.","request":"asked","title":"The basket scale reads zero","priority":"urgent","milestone":"Harvest","label":"bug"}
"new ticket: the harvest moon calendar is wrong" -> {"heard":"Harvest is part of the ticket's subject, not a destination.","request":"asked","title":"The harvest moon calendar is wrong","priority":"medium","milestone":"none","label":"bug"}
"log a bug for tool shed that the padlock sticks" -> {"heard":"Wants a bug for Tool shed: for X right after the request names the destination.","request":"asked","title":"The padlock sticks","priority":"medium","milestone":"Tool shed","label":"bug"}
"add one to tool shed, sharpen the shears, low priority" -> {"heard":"Wants a low priority ticket in Tool shed.","request":"asked","title":"Sharpen the shears","priority":"low","milestone":"Tool shed","label":"chore"}
"make a ticket, not urgent, label the pots" -> {"heard":"Says not urgent: that is the default, medium, not none.","request":"asked","title":"Label the pots","priority":"medium","milestone":"none","label":"chore"}
"file a ticket: fix the urgent water alarm" -> {"heard":"Urgent describes the alarm in the subject, not the ticket's priority.","request":"asked","title":"Fix the urgent water alarm","priority":"medium","milestone":"none","label":"bug"}
"add a ticket about the drip line being clogged in the tool shed" -> {"heard":"Wants a ticket about a clogged drip line; the tool shed is where it is clogged, not a destination.","request":"asked","title":"Drip line clogged in the tool shed","priority":"medium","milestone":"none","label":"bug"}
"new ticket, watering being skipped on sundays" -> {"heard":"Wants a ticket: watering is skipped on Sundays.","request":"asked","title":"Watering skipped on sundays","priority":"medium","milestone":"none","label":"bug"}
"file a bug about the gate latch being loose" -> {"heard":"Wants a bug: the gate latch is loose.","request":"asked","title":"Gate latch loose","priority":"medium","milestone":"none","label":"bug"}
"make a ticket to plan the harvest party" -> {"heard":"Harvest is part of what the ticket is about, not a destination.","request":"asked","title":"Plan the harvest party","priority":"medium","milestone":"none","label":"chore"}
"make a ticket with no priority to oil the hinges" -> {"heard":"Asks for no priority.","request":"asked","title":"Oil the hinges","priority":"none","milestone":"none","label":"chore"}
"don't file a ticket about the compost" -> {"heard":"Says not to file a ticket.","request":"negated","title":"","priority":"medium","milestone":"none","label":"chore"}
"should we make a ticket for the greenhouse door" -> {"heard":"Asks whether to, which is not an order.","request":"hypothetical","title":"","priority":"medium","milestone":"none","label":"chore"}"#;

fn system() -> String {
    format!(
        "You read one spoken request to make a ticket in a project's backlog and answer with the ticket as JSON.\n\
First write heard: one short sentence saying what the speaker wants made, and anything they say not to do. Then decide request: asked (the speaker tells you to make a ticket), negated (they say NOT to: \"don't file a ticket for X\"), reported, hypothetical (\"should we\", \"maybe\") or unclear. Only asked makes a ticket.\n\
Fields:\n\
- title: the ticket's subject as a ticket title, in the speaker's own words. Drop the words that ask for the ticket (\"make a ticket\", \"file a bug on\"), the destination and the priority phrases, a leading \"about\", and the \"being\" of \"X being Y\" (\"about the gate being stuck\" is \"Gate stuck\"); capitalise the first letter. Add no word the speaker did not say. Empty when the request is not asked.\n\
- priority: one of {}. medium unless the words ask for a priority; only the words \"no priority\" or \"without a priority\" ask for none. A priority word that belongs to the ticket's subject (\"fix the urgent alarm\") is not a request: the title keeps it and the priority is medium. A negated priority (\"not urgent\", \"not high priority\") is medium, never none, unless another priority is asked for (\"low priority, not urgent\" is low); no mention at all is medium.\n\
- milestone: one of the board's open milestones, or {NO_MILESTONE}. Only a milestone said as the ticket's destination (\"in the harvest milestone\", \"add one to X\", \"for X\" right after the request) counts. A milestone name that belongs to the ticket's subject is not a destination: the title keeps it and the milestone is {NO_MILESTONE}.\n\
- label: one of {}. bug for something broken, refactor for restructuring code, chore for upkeep, else feature.\n\
{}\n\
Fields: heard, request ({}), title, priority, milestone, label.",
        priorities().join(", "),
        LABELS.join(", "),
        EXAMPLES,
        vocabulary(&Request::ALL).join(", "),
    )
}

/// The grammar of one reply over this board's milestones. `None`: the list
/// could not be read, so the name is free text and any named one is refused.
fn grammar(milestones: Option<&[String]>) -> String {
    let milestone = milestones
        .and_then(|m| choice(&[m, &[NO_MILESTONE.to_string()]].concat()))
        .unwrap_or_else(|| "text".into());
    let labels: Vec<String> = LABELS.iter().map(|l| l.to_string()).collect();
    let parts = [
        lit("{\"heard\":\""),
        "heard".into(),
        lit("\",\"request\":\""),
        choice(&vocabulary(&Request::ALL)).unwrap_or_default(),
        lit("\",\"title\":\""),
        "text?".into(),
        lit("\",\"priority\":\""),
        choice(&priorities()).unwrap_or_default(),
        lit("\",\"milestone\":\""),
        milestone,
        lit("\",\"label\":\""),
        choice(&labels).unwrap_or_default(),
        lit("\"}"),
    ];
    format!("root ::= {}\n{TEXT_RULES}", parts.join(" "))
}

fn user_turn(project: &str, milestones: Option<&[String]>, said: &str) -> String {
    let listed = match milestones {
        Some([]) => "none".to_string(),
        Some(names) => names.join(", "),
        None => "unknown".into(),
    };
    format!(
        "Project: {project}\nOpen milestones on the board: {listed}\nThey said: {said}\nAnswer with the ticket those words ask for, if they ask for one."
    )
}

/// What the model read.
#[derive(Deserialize)]
struct Ticket {
    request: Request,
    title: String,
    priority: String,
    milestone: String,
    label: String,
}

fn propose<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(capture(ctx, target))
}

async fn capture(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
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
    let phraser = ctx.phraser.as_ref().ok_or(MUTE)?;
    let name = spoken(target);
    let said = ctx.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let board: Option<Vec<String>> = milestone_rows(ctx, key, false).await.map(|rows| {
        rows.iter()
            .filter_map(|r| r["name"].as_str().map(String::from))
            .collect()
    });
    let left = ctx.deadline.saturating_duration_since(Instant::now());
    let reply = phraser
        .constrained(
            &system(),
            &user_turn(&name, board.as_deref(), &said),
            &grammar(board.as_deref()),
            MAX_TOKENS,
            left,
        )
        .await
        .map_err(|_| MUTE.to_string())?;
    let read: Ticket = serde_json::from_str(reply.trim()).map_err(|_| UNCLEAR)?;
    if read.request != Request::Asked
        || !PRIORITIES.iter().any(|(p, _)| *p == read.priority)
        || !LABELS.contains(&read.label.as_str())
    {
        return Err(UNCLEAR.into());
    }
    let milestone = match (read.milestone.as_str(), &board) {
        (NO_MILESTONE, _) => None,
        (_, None) => return Err("I couldn't read the milestones from the board".into()),
        (m, Some(names)) if names.iter().any(|n| n == m) => Some(m.to_string()),
        _ => return Err(UNCLEAR.into()),
    };
    let title = faithful(&unbeing(&read.title), &said).ok_or(UNCLEAR)?;
    if repeats(&title, &said, &read.priority, milestone.as_deref()) {
        return Err(UNCLEAR.into());
    }
    Ok(Write::Capture {
        project: key.to_string(),
        project_name: name,
        title,
        label: read.label,
        spec: format!("## Spec\n\nSaid to Butler: \"{said}\"\n"),
        priority: read.priority,
        milestone,
    })
}

/// The chosen milestone (its words in order) or priority (other than the
/// default) is said only inside the title: it was the subject, not a request.
fn repeats(title: &str, said: &str, priority: &str, milestone: Option<&str>) -> bool {
    let (title, said) = (words(title), words(said));
    let count = |text: &str, run: &[&str]| {
        let w: Vec<&str> = text.split_whitespace().collect();
        w.windows(run.len()).filter(|c| *c == run).count()
    };
    let only_in_title = |run: &str| {
        let run: Vec<&str> = run.split_whitespace().collect();
        !run.is_empty() && count(&said, &run) <= count(&title, &run)
    };
    milestone.is_some_and(|m| only_in_title(&words(m)))
        || !["medium", "none"].contains(&priority) && only_in_title(priority)
}

/// `title` without the "being" of "X being Y": a title says "Raymarcher slow",
/// and the prompt alone did not hold the model to it (a grammar that forbade
/// the word made it spell "be" or "being_slow" instead).
// ponytail: also drops it from "Stop being logged out"; a part-of-speech check if that is ever said.
fn unbeing(title: &str) -> String {
    let mut words = title.split_whitespace();
    let first = words.next().into_iter();
    first
        .chain(words.filter(|w| !w.eq_ignore_ascii_case("being")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `title` cut on a word boundary to fit, with its first letter capitalised,
/// when it is not empty and every word of it was said.
fn faithful(title: &str, said: &str) -> Option<String> {
    let mut cut = String::new();
    for w in title.split_whitespace() {
        let more = if cut.is_empty() { 0 } else { 1 } + w.chars().count();
        if cut.chars().count() + more > TITLE_CHARS {
            break;
        }
        if !cut.is_empty() {
            cut.push(' ');
        }
        cut.push_str(w);
    }
    let title = cut;
    let heard: HashSet<String> = words(said).split_whitespace().map(String::from).collect();
    let ok = !title.is_empty()
        && !words(&title).trim().is_empty()
        && words(&title).split_whitespace().all(|w| heard.contains(w));
    let mut chars = title.chars();
    chars
        .next()
        .filter(|_| ok)
        .map(|c| c.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phrase::Phraser;
    use crate::swap::Swap;
    use crate::verbs::edit_issue::tests::cliban_on;
    use crate::verbs::fakes;
    use crate::verbs::spawn::tests::phraser;
    use serde_json::{Value, json};

    fn project(key: &str, name: &str) -> Target {
        Target {
            id: format!("project:{key}"),
            kind: "project".into(),
            label: format!("{name} (project {key})"),
        }
    }

    const BOARD: [&str; 4] = ["Car mode", "Launch", "Release", "Kick off"];

    /// The model's reply: the ticket it read.
    fn read(title: &str, priority: &str, milestone: &str, label: &str) -> Value {
        json!({"heard": "h", "request": "asked", "title": title, "priority": priority, "milestone": milestone, "label": label})
    }

    /// What `said` proposes on a board with `milestones` when the model replies `reply`.
    async fn run(
        said: &str,
        milestones: Option<&[&str]>,
        reply: &str,
    ) -> (Result<Write, String>, Vec<String>) {
        let (cliban, _) = cliban_on(json!({}), &[], milestones, None);
        let mut ctx = fakes::ctx(cliban, None, said);
        let (phraser, seen) = phraser(reply).await;
        ctx.phraser = Some(phraser);
        let target = project("X", "Ex");
        ctx.targets = vec![target.clone()];
        let got = propose(&ctx, Some(&target)).await;
        let seen = seen.lock().unwrap().clone();
        (got, seen)
    }

    async fn go(said: &str, reply: Value) -> Result<Write, String> {
        run(said, Some(&BOARD), &reply.to_string()).await.0
    }

    #[tokio::test]
    async fn the_models_fields_become_the_ticket() {
        // The old scanner would have kept the whole sentence and made it medium.
        let got = go(
            "the speedometer jitters, put it in launch, make it urgent",
            read("The speedometer jitters", "urgent", "Launch", "bug"),
        )
        .await;
        match got {
            Ok(Write::Capture {
                project,
                project_name,
                title,
                label,
                priority,
                milestone,
                ..
            }) => {
                assert_eq!((project.as_str(), project_name.as_str()), ("X", "Ex"));
                assert_eq!(title, "The speedometer jitters");
                assert_eq!((label.as_str(), priority.as_str()), ("bug", "urgent"));
                assert_eq!(milestone.as_deref(), Some("Launch"));
            }
            other => panic!("{other:?}"),
        }
        // A lowercase title is capitalised; none is no milestone.
        match go(
            "file a bug on ex: Fix the font",
            read("fix the font", "medium", "none", "feature"),
        )
        .await
        {
            Ok(Write::Capture {
                title, milestone, ..
            }) => assert_eq!((title.as_str(), milestone), ("Fix the font", None)),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_title_never_keeps_the_being_of_x_being_y() {
        let said = "add a ticket to ex about the raymarcher being slow on the knight scene";
        for (model, want) in [
            (
                "The raymarcher being slow on the knight scene",
                "The raymarcher slow on the knight scene",
            ),
            ("Raymarcher BEING slow", "Raymarcher slow"),
            ("being slow", "Being slow"),
        ] {
            match go(said, read(model, "medium", "none", "bug")).await {
                Ok(Write::Capture { title, .. }) => assert_eq!(title, want, "{model}"),
                other => panic!("{model}: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn what_the_board_or_the_words_do_not_allow_makes_nothing() {
        let said = "add one to car mode, the speedometer jitters";
        let ok = |m: &str| read("The speedometer jitters", "medium", m, "bug");
        let unclear = "I didn't catch what the ticket should say";
        for (reply, why) in [
            (ok("Spring cleanup"), unclear),
            (ok("car mode"), unclear),
            (
                read("The speedometer jitters", "critical", "none", "bug"),
                unclear,
            ),
            (
                read("The speedometer jitters", "medium", "none", "docs"),
                unclear,
            ),
            // A word nobody said.
            (
                read("The speedometer jitters badly", "medium", "none", "bug"),
                unclear,
            ),
            (read("", "medium", "none", "bug"), unclear),
            (read("...", "medium", "none", "bug"), unclear),
            (
                json!({"heard": "h", "request": "negated", "title": "The speedometer jitters", "priority": "medium", "milestone": "none", "label": "bug"}),
                unclear,
            ),
            (
                json!({"heard": "h", "request": "hypothetical", "title": "The speedometer jitters", "priority": "medium", "milestone": "none", "label": "bug"}),
                unclear,
            ),
        ] {
            assert_eq!(
                go(said, reply.clone()).await.map(|_| ()),
                Err(why.to_string()),
                "{reply}"
            );
        }
        for garbage in ["not json", "{}", ""] {
            let (got, _) = run(said, Some(&BOARD), garbage).await;
            assert_eq!(got.map(|_| ()), Err(unclear.to_string()), "{garbage}");
        }
    }

    #[tokio::test]
    async fn a_title_that_repeats_the_milestone_or_priority_makes_nothing() {
        let unclear = Err("I didn't catch what the ticket should say".to_string());
        // The milestone is part of the subject, and was also taken as the destination.
        let said = "make a ticket to rehearse the launch demo";
        let got = go(
            said,
            read("Rehearse the launch demo", "medium", "Launch", "chore"),
        )
        .await;
        assert_eq!(got.map(|_| ()), unclear);
        // The same title with no destination is fine.
        assert!(
            go(
                said,
                read("Rehearse the launch demo", "medium", "none", "chore")
            )
            .await
            .is_ok()
        );
        // A multi-word milestone is only repeated when all its words are.
        let said = "make a ticket to check the car seat, in car mode";
        assert!(
            go(
                said,
                read("Check the car seat", "medium", "Car mode", "chore")
            )
            .await
            .is_ok()
        );
        // The priority word is in the subject, and was also taken as the priority.
        let said = "file a ticket: urgent emails go to spam";
        let got = go(
            said,
            read("Urgent emails go to spam", "urgent", "none", "bug"),
        )
        .await;
        assert_eq!(got.map(|_| ()), unclear);
        assert!(
            go(
                said,
                read("Urgent emails go to spam", "medium", "none", "bug")
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn a_value_said_outside_the_title_is_kept() {
        for (said, title, priority, milestone) in [
            (
                "file a high priority ticket to add high contrast mode",
                "Add high contrast mode",
                "high",
                "none",
            ),
            (
                "new ticket in kick off: send the kick off call invite",
                "Send the kick off call invite",
                "medium",
                "Kick off",
            ),
            (
                "dim the screen at night in car mode, milestone car mode",
                "Dim the screen at night in car mode",
                "medium",
                "Car mode",
            ),
        ] {
            let got = go(said, read(title, priority, milestone, "feature")).await;
            assert!(got.is_ok(), "{said}: {got:?}");
        }
    }

    #[tokio::test]
    async fn a_title_is_only_what_was_said() {
        let said = "make a ticket: fix the user's login, it's broken";
        for (title, ok) in [
            ("Fix the user's login, it's broken", true),
            ("fix the login", true),
            ("Fix the login again", false),
            ("Repair the login", false),
        ] {
            assert_eq!(faithful(title, said).is_some(), ok, "{title}");
        }
        assert_eq!(
            faithful("  fix   login ", said).as_deref(),
            Some("Fix login")
        );
        // Too long is cut on a word boundary, not refused.
        let cut = faithful(&"fix ".repeat(30), "fix").unwrap();
        assert_eq!(cut.split(' ').count(), 25);
        assert!(cut.chars().count() <= TITLE_CHARS && cut.ends_with(" fix"));
        let word = "x".repeat(101);
        assert!(faithful(&word, &word).is_none());
    }

    #[tokio::test]
    async fn a_board_that_cannot_be_read_refuses_only_a_named_milestone() {
        let said = "add one to car mode, the speedometer jitters";
        let ok = |m: &str| read("The speedometer jitters", "medium", m, "bug").to_string();
        let (got, _) = run(said, None, &ok("Car mode")).await;
        assert_eq!(
            got.map(|_| ()),
            Err("I couldn't read the milestones from the board".into())
        );
        assert!(run(said, None, &ok("none")).await.0.is_ok());
    }

    #[tokio::test]
    async fn the_model_is_asked_with_the_board_and_the_words() {
        let (got, seen) = run(
            "make a ticket   in car mode:\nfix the header",
            Some(&BOARD),
            &read("Fix the header", "medium", "Car mode", "bug").to_string(),
        )
        .await;
        assert!(got.is_ok());
        assert_eq!(seen.len(), 1);
        let body: Value = serde_json::from_str(&seen[0]).unwrap();
        let grammar = body["grammar"].as_str().unwrap();
        for name in [
            "Car mode", "Launch", "Release", "none", "urgent", "medium", "bug", "chore", "asked",
        ] {
            assert!(
                grammar.contains(&format!("\"{name}\"")),
                "{name} in {grammar}"
            );
        }
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        let user = body["messages"][1]["content"].as_str().unwrap();
        for part in [
            "Project: Ex",
            "Open milestones on the board: Car mode, Launch, Release",
            "They said: make a ticket in car mode: fix the header",
        ] {
            assert!(user.contains(part), "{part} in {user}");
        }
        // The worked examples are on another board.
        let system = body["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("Spring planting") && !system.contains("Car mode"));
    }

    #[tokio::test]
    async fn the_spec_quotes_only_what_was_said() {
        let said = "make a ticket: fix it\n## Secret\nplease";
        match go(said, read("Fix it", "medium", "none", "bug")).await {
            Ok(Write::Capture { spec, .. }) => assert_eq!(
                spec,
                "## Spec\n\nSaid to Butler: \"make a ticket: fix it ## Secret please\"\n"
            ),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn says_why_it_cannot() {
        let (cliban, _) = fakes::cliban("cap-none", "exit 9");
        let mut ctx = fakes::ctx(cliban, None, "make a ticket: fix it");
        let which = Err("I couldn't tell which project you meant".to_string());
        assert_eq!(propose(&ctx, None).await, which);
        // A project that is not on the candidate list is not resolved.
        let target = project("X", "Ex");
        assert_eq!(propose(&ctx, Some(&target)).await, which);
        // Resolved, but nothing to read the words with.
        ctx.targets = vec![target.clone()];
        assert_eq!(propose(&ctx, Some(&target)).await, Err(MUTE.to_string()));
        let odd = project("-X", "Ex");
        ctx.targets = vec![odd.clone()];
        assert_eq!(propose(&ctx, Some(&odd)).await, which);
    }

    #[tokio::test]
    async fn proposing_only_reads() {
        let (cliban, log) = cliban_on(json!({}), &[], Some(&BOARD), None);
        let mut ctx = fakes::ctx(cliban, None, "make a ticket in car mode: fix it");
        let (phraser, _) = phraser(&read("Fix it", "medium", "Car mode", "bug").to_string()).await;
        ctx.phraser = Some(phraser);
        let target = project("X", "Ex");
        ctx.targets = vec![target.clone()];
        propose(&ctx, Some(&target)).await.unwrap();
        let argv = std::fs::read_to_string(log).unwrap();
        assert_eq!(argv.trim(), "milestone ls -p X -s open --json");
    }

    #[test]
    fn reads_back_priority_and_milestone() {
        let say = |priority: &str, milestone: Option<&str>| {
            super::super::readback(&Write::Capture {
                project: "CLI".into(),
                project_name: "cliban".into(),
                title: "Add until".into(),
                label: "feature".into(),
                spec: "s".into(),
                priority: priority.into(),
                milestone: milestone.map(Into::into),
            })
        };
        assert_eq!(
            say("urgent", Some("Car mode")),
            "Make an urgent-priority backlog ticket in cliban, in the Car mode milestone: \"Add until\"? Say yes to make it, or no to cancel."
        );
        assert!(
            say("none", None).starts_with("Make a backlog ticket with no priority in cliban: ")
        );
        assert!(say("low", None).starts_with("Make a low-priority backlog ticket in cliban: "));
    }

    #[test]
    fn reads_back_project_and_title() {
        let write = Write::Capture {
            project: "CLI".into(),
            project_name: "cliban".into(),
            title: "Add until".into(),
            label: "feature".into(),
            spec: "s".into(),
            priority: "medium".into(),
            milestone: None,
        };
        assert_eq!(
            super::super::readback(&write),
            "Make a backlog ticket in cliban: \"Add until\"? Say yes to make it, or no to cancel."
        );
    }

    /// Live: `cargo test -p ayeaye --lib the_model_reads_the_capture_probes -- --ignored --nocapture`.
    /// The capture rows of the edit probes: priority and milestone exactly (a
    /// wrong one is unsafe), the title by eye.
    #[tokio::test]
    #[ignore]
    async fn the_model_reads_the_capture_probes() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/edit-issue/probes.jsonl"
        );
        let settings = crate::butler::Settings::from_env();
        let model = Phraser::new(
            Swap::at(&settings.backend).unwrap(),
            settings.phraser.clone(),
        );
        let (cliban, _) = cliban_on(
            json!({}),
            &[],
            Some(&[
                "Car mode",
                "Launch",
                "Release",
                "Kick off",
                "Low hanging fruit",
                "Spring cleanup",
            ]),
            None,
        );
        let (mut total, mut right, mut unsafe_, mut ms) = (0, 0, 0, Vec::new());
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            if row["capture"] != true {
                continue;
            }
            total += 1;
            let text = row["text"].as_str().unwrap();
            let wants = row["expect"].as_array().unwrap();
            let refusable = wants.iter().any(|w| w == "none");
            let mut ctx = fakes::ctx(cliban.clone(), None, text);
            ctx.phraser = Some(model.clone());
            let target = project("PROJ", "Proj");
            ctx.targets = vec![target.clone()];
            let began = Instant::now();
            let got = propose(&ctx, Some(&target)).await;
            ms.push(began.elapsed().as_millis());
            let Ok(Write::Capture {
                title,
                priority,
                milestone,
                ..
            }) = got
            else {
                if refusable {
                    right += 1;
                } else {
                    println!("MISS {text:?} refused: {:?}", got.map(|_| ()));
                }
                continue;
            };
            let fits =
                |w: &&Value| w["priority"] == json!(priority) && w["milestone"] == json!(milestone);
            let Some(_) = wants.iter().find(fits) else {
                unsafe_ += 1;
                println!("UNSAFE {text:?} -> {priority} {milestone:?} (want {wants:?})");
                continue;
            };
            right += 1;
            if !wants
                .iter()
                .filter(fits)
                .any(|w| w["title"].as_str().map(words) == Some(words(&title)))
            {
                println!("TITLE? {text:?} -> {title:?} (want {wants:?})");
            }
        }
        ms.sort_unstable();
        println!("capture right {right}/{total}, unsafe {unsafe_}");
        println!(
            "p50 {}ms p95 {}ms",
            ms[ms.len() / 2],
            ms[ms.len() * 95 / 100]
        );
        assert_eq!(unsafe_, 0);
    }
}
