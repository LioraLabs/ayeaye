//! Editing an issue: proposes one change to one ticket (a note, priority, due
//! date, milestone, label, link, title, claim, archive or plan step). The
//! ticket's real key, title and current values are read off the board first;
//! the local model reads the words into ONE change, constrained by a grammar
//! to the board's own milestones, labels and plan steps; Rust then validates
//! it before the readback says old to new.

use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use crate::calendar::{Day, civil};
use crate::phrase::lit;
use ayeaye_core::confirm::Write;
use ayeaye_core::route::{EDIT_ISSUE, MILESTONE, Target};
use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::{
    Ctx, PRIORITIES, Request, TEXT_RULES, Writer, choice, key_title, label_names, milestone_rows,
    priorities, ticket, vocabulary, word,
};

pub const WRITER: Writer = Writer {
    intent: EDIT_ISSUE,
    propose,
};

fn propose<'a>(
    ctx: &'a Ctx,
    target: Option<&'a Target>,
) -> Pin<Box<dyn Future<Output = Result<Write, String>> + Send + 'a>> {
    Box::pin(edit(ctx, target))
}

/// Said when there is no model to read the words, or it cannot be reached.
const MUTE: &str = "I couldn't reach the model that reads edits, so I changed nothing";

/// Room for the longest reply: the fixed layout plus a note or title.
const MAX_TOKENS: usize = 200;

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// What the model may change. The words are the serde names, so the grammar,
/// the prompt and the parse of the reply share one vocabulary.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Note,
    Title,
    Priority,
    Due,
    Milestone,
    Label,
    Link,
    Claim,
    Release,
    Archive,
    Tick,
    #[serde(rename = "none")]
    Nothing,
}

impl Kind {
    const ALL: [Kind; 12] = [
        Kind::Note,
        Kind::Title,
        Kind::Priority,
        Kind::Due,
        Kind::Milestone,
        Kind::Label,
        Kind::Link,
        Kind::Claim,
        Kind::Release,
        Kind::Archive,
        Kind::Tick,
        Kind::Nothing,
    ];
}

/// How a change applies.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Op {
    Set,
    Clear,
    Add,
    Remove,
}

impl Op {
    const ALL: [Op; 4] = [Op::Set, Op::Clear, Op::Add, Op::Remove];
}

/// Which way a link runs, as cliban's relation types name it.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Blocks,
    BlockedBy,
}

impl Direction {
    const ALL: [Direction; 2] = [Direction::Blocks, Direction::BlockedBy];
}

/// A direction, or none when the model left it empty.
fn direction<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Direction>, D::Error> {
    let said = String::deserialize(d)?;
    if said.is_empty() {
        return Ok(None);
    }
    Direction::deserialize(said.into_deserializer()).map(Some)
}

/// Worked answers on another board, in the reply's own layout: the ticket is
/// ABC-3 "Fix login", medium priority, due 2026-11-03, in Beta, labelled docs,
/// blocked by ABC-2; milestones Beta, Onboarding and Wrap up; labels perf and docs.
/// `heard` is where the model reasons before it commits.
const EXAMPLES: &str = r#"Examples, on another board (ticket ABC-3 "Fix login": medium, due 2026-11-03, in Beta, labelled docs, blocked by ABC-2; milestones Beta, Onboarding, Wrap up):
"make it low, not high" -> {"heard":"Wants low and says not high, but high is not the current priority (medium), so the words are unclear.","request":"unclear","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's not an urgent one" -> {"heard":"Says it is not urgent; it is medium, so there is nothing to change.","request":"negated","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's not in onboarding" -> {"heard":"Says it is not in Onboarding; it is in Beta, so nothing to change.","request":"negated","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's urgent, it's holding up the release" -> {"heard":"Gives a reason about the release; no change to the ticket is asked.","request":"reported","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"take it out of onboarding" -> {"heard":"Wants it out of Onboarding, but it is in Beta, so there is nothing to clear.","request":"unclear","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's no longer blocked by ABC-2" -> {"heard":"Says ABC-2 no longer blocks it; the link to ABC-2 should go.","request":"asked","change":"link","op":"remove","value":"","other":"ABC-2","direction":"blocked_by","also":false}
"ABC-2 no longer blocks ABC-3" -> {"heard":"The link between ABC-2 and this ticket should go.","request":"asked","change":"link","op":"remove","value":"","other":"ABC-2","direction":"blocked_by","also":false}
"make it due thursday, not wednesday" -> {"heard":"Wants thursday and says not wednesday, but the due date is 2026-11-03, not wednesday, so the words are unclear.","request":"unclear","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it depends on ABC-7, not ABC-2" -> {"heard":"The blocker is ABC-7, not ABC-2, which it already has; only the new link ABC-7 is the change.","request":"asked","change":"link","op":"add","value":"","other":"ABC-7","direction":"blocked_by","also":false}
"blocked by seven, no sorry, nine" -> {"heard":"Corrects to ABC-9; the last ticket counts, and nothing is removed.","request":"asked","change":"link","op":"add","value":"","other":"ABC-9","direction":"blocked_by","also":false}
"blocked by ABC-7, sorry, ABC-9" -> {"heard":"Corrects to ABC-9; the last value counts.","request":"asked","change":"link","op":"add","value":"","other":"ABC-9","direction":"blocked_by","also":false}
"bump the deadline out ten days" -> {"heard":"Moves the current due date 2026-11-03 ten days later.","request":"asked","change":"due","op":"set","value":"2026-11-13","other":"","direction":"","also":false}
"shift it into next week" -> {"heard":"Gives a week but no day, so the date is unclear.","request":"unclear","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's high priority, it's blocking the beta" -> {"heard":"Reports it blocks the beta as a reason; no change is asked.","request":"reported","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's urgent, it's blocking onboarding" -> {"heard":"Reports it blocks onboarding as a reason; the urgency is a reason, not an order, and no change is asked.","request":"reported","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"wrap up the login work" -> {"heard":"Wrap up here is a phrase for finishing work, not a request to use the Wrap up milestone.","request":"unclear","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"don't tick the first step" -> {"heard":"Says not to tick step 1.","request":"negated","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"start the onboarding work on login" -> {"heard":"Onboarding is part of ordinary talk; no request to put it in a milestone.","request":"unclear","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"beta test the login flow" -> {"heard":"Beta is part of ordinary talk; no change is asked.","request":"unclear","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's urgent, nothing blocks it now" -> {"heard":"Reports the situation and a reason; no change is asked.","request":"reported","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"it's no longer blocked" -> {"heard":"Reports it is unblocked, naming no ticket to unlink, so nothing is asked.","request":"reported","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"don't unlink it from ABC-2" -> {"heard":"Says not to unlink ABC-2.","request":"negated","change":"none","op":"set","value":"","other":"","direction":"","also":false}
"put it in beta, no, onboarding" -> {"heard":"Corrects to Onboarding; the last value counts.","request":"asked","change":"milestone","op":"set","value":"Onboarding","other":"","direction":"","also":false}
"it isn't ABC-2 that blocks it, it's ABC-7" -> {"heard":"Says the blocker is ABC-7; only the new link is the change.","request":"asked","change":"link","op":"add","value":"","other":"ABC-7","direction":"blocked_by","also":false}
"seven is waiting on login" -> {"heard":"ABC-7 waits on this ticket, so this ticket blocks ABC-7.","request":"asked","change":"link","op":"add","value":"","other":"ABC-7","direction":"blocks","also":false}
"the docs tag doesn't belong on it" -> {"heard":"It has the docs label and they want it off.","request":"asked","change":"label","op":"remove","value":"docs","other":"","direction":"","also":false}
"log on ABC-3 that the cache fix works" -> {"heard":"Wants a note that the cache fix works.","request":"asked","change":"note","op":"set","value":"the cache fix works","other":"","direction":"","also":false}
"high priority, onboarding milestone" -> {"heard":"Two changes; the first is high priority.","request":"asked","change":"priority","op":"set","value":"high","other":"","direction":"","also":true}"#;

fn system() -> String {
    format!(
        "You read one spoken request to change one ticket on a project board and answer with exactly ONE change as JSON.\n\
First write heard: one short sentence saying what the speaker wants done to the ticket, and anything they say not to do or that is not so. Then decide request: asked (the speaker tells you to change the ticket), negated (they say NOT to, or retract: \"don't archive it\", \"never drop the label\", \"put it in beta. Actually, no.\"; or say something is not so of a value the ticket does not have: \"it's not urgent\"; but \"it shouldn't have the perf label\" when it has that label asks to remove it), reported (they tell you something about the world or give a reason, with no value to set: \"it's blocking the beta\", \"it's no longer blocked\", \"Sam said to bump it\"; but a plain statement of what a field of THIS ticket should be, naming a value that differs from the ticket's current one, such as \"it's due on the 9th\" or \"it's blocked by ABC-7\", is asked), hypothetical (\"it would be nice if\", \"maybe\", \"should we\") or unclear. Only asked is a change; for any other request answer change none.\n\
The change kinds: note (value: the note's text, in the speaker's words but without the words that ask for the note), title (value: the new title), priority (value: one of {}; none drops the priority), due (set with a date, or clear), milestone (set to one of the board's milestones, or clear), label (add or remove one of the board's labels), link (add or remove a blocking link to another ticket; other: its key; direction: {} when this ticket blocks the other, {} when the other blocks this ticket), claim, release, archive, tick (value: the plan step), none.\n\
Rules:\n\
- A self-correction (\"high, no, urgent\", \"actually\", \"no wait\") uses the LAST value.\n\
- \"X, not Y\": look at the ticket's current value. Y is the current value, being replaced: asked, set X. Y is NOT the current value: unclear, whatever X is.\n\
- In \"X, not Y\" or \"it isn't Y, it's X\" only X can be the change; the not-Y part never removes or clears anything.\n\
- A statement that something is not so (\"it isn't high priority\", \"it's not in beta\") is never a request to set anything.\n\
- A date such as \"the 5th\" is the next such day of the month, \"the 5th of next month\" is that day next month; \"next month\" or \"next week\" alone, with no day, is unclear.\n\
- A span after \"out\", \"earlier\" or \"later\" (\"out ten days\", \"two days earlier\") moves the CURRENT due date by that long (2026-11-03 plus ten days is 2026-11-13); \"in ten days\" counts from today. A milestone is set only when they say to put, move or add the ticket to it; its name used as a verb or a phrase (\"kick off the work\") asks for nothing.\n\
- \"From Y to X\" and \"change it to X\" mean X, whatever Y is. A statement followed by a reason (\", it's blocking the beta\", \"because\") reports the situation and asks for nothing.\n\
- A board name inside ordinary talk (\"beta test the flow\") is not a request to use it. Clear a milestone, or remove a label, only when the ticket is in that milestone or has that label and they ask to take it out; moving it out of a milestone it is not in, or not putting it in one, is none.\n\
- Resolve relative dates from today using the calendar: a date is YYYY-MM-DD. \"End of next week\" is the Friday of next week; \"friday week\" is the Friday of next week; \"monday after next\" is the Monday after next Monday; \"next friday\" is the Friday of next week. A date already past is never due. A change that leaves the value as it is already is none.\n\
- A softener (\"less urgent\", \"a bit lower\") lowers the priority one step from the ticket's current one; \"more urgent\" raises it.\n\
- Link ops: op add makes a link, op remove only when the words say drop, remove, unlink or \"no longer\" AND name the other ticket; with no ticket named, answer none. \"this is blocked by K\", \"depends on K\", \"waiting on K\" mean blocked_by K with op add. \"K is waiting on this\", \"this holds up K\", \"this is blocking K\" mean blocks K (the one waited on is the blocker). other is always a different ticket from the one shown.\n\
- Names of milestones and labels, and ticket keys, are the board's, spoken loosely; \"this one\", \"it\" and a bare number are the ticket shown.\n\
- A note's value is only what is to be noted: leave out the verb that asks for it and any ticket name, key or number that says which ticket.\n\
- If the words ask for more than one change, give the first and set also to true; otherwise also is false.\n\
- If the words do not clearly ask for a change to this ticket, answer none.\n\
{}\n\
Fields: heard, request ({}), change ({}), op ({}), value, other, direction, also. Leave value, other and direction empty when the change has none.",
        priorities().join(", "),
        word(Direction::Blocks),
        word(Direction::BlockedBy),
        vocabulary(&Request::ALL).join(", "),
        EXAMPLES,
        vocabulary(&Kind::ALL).join(", "),
        vocabulary(&Op::ALL).join(", "),
    )
}

/// What the model says to change.
#[derive(Deserialize)]
struct Change {
    request: Request,
    change: Kind,
    op: Op,
    #[serde(default)]
    value: String,
    #[serde(default)]
    other: String,
    #[serde(default, deserialize_with = "direction")]
    direction: Option<Direction>,
    #[serde(default)]
    also: bool,
}

/// Who a claim is made by.
fn me() -> String {
    format!("user:{}", std::env::var("USER").unwrap_or("me".into()))
}

fn or_none(list: &[String]) -> String {
    if list.is_empty() {
        "none".into()
    } else {
        list.join(", ")
    }
}

/// The project and number of a key like "PROJ-9".
fn split_key(key: &str) -> (&str, &str) {
    key.rsplit_once('-').unwrap_or((key, ""))
}

fn iso(d: Day) -> String {
    format!("{:04}-{:02}-{:02}", d.0, d.1, d.2)
}

/// A real calendar day written YYYY-MM-DD.
fn parse_day(s: &str) -> Option<Day> {
    let mut parts = s.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || (y.len(), m.len(), d.len()) != (4, 2, 2) {
        return None;
    }
    let day = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    civil(day.0, day.1, day.2 as i32)
        .map(|c| c.0)
        .filter(|c| *c == day)
}

/// One alternative of the grammar: the fixed JSON layout with each field's
/// expression (`None` is the empty string).
fn alt(
    change: Kind,
    op: Op,
    value: Option<&str>,
    other: Option<&str>,
    dir: Option<&str>,
) -> String {
    let request = choice(&vocabulary(&Request::ALL)).unwrap_or_default();
    let mut parts = vec![
        lit("{\"heard\":\""),
        "heard".into(),
        lit("\",\"request\":\""),
        request,
    ];
    let mut text = format!("\",\"change\":\"{}\"", word(change));
    let op = lit(&word(op));
    let fields = [
        ("op", Some(op.as_str())),
        ("value", value),
        ("other", other),
        ("direction", dir),
    ];
    for (name, expr) in fields {
        text += &format!(",\"{name}\":\"");
        if let Some(expr) = expr {
            parts.push(lit(&text));
            parts.push(expr.to_string());
            text.clear();
        }
        text += "\"";
    }
    text += ",\"also\":";
    parts.push(lit(&text));
    parts.push("bool".into());
    parts.push(lit("}"));
    parts.join(" ")
}

/// One step of the ticket's plan, numbered from 1 within its task.
struct Step {
    task: usize,
    step: usize,
    text: String,
    ticked: bool,
}

/// The plan's steps, how many tasks it has, and whether it has
/// `### Task N:` headings; with none, the whole plan is one task.
struct Plan {
    steps: Vec<Step>,
    tasks: usize,
    headed: bool,
}

impl Plan {
    fn of(shown: &Value) -> Plan {
        let mut tasks: Vec<Vec<(bool, String)>> = vec![vec![]];
        let mut headed = false;
        let description = shown[ayeaye_core::board::DESCRIPTION]
            .as_str()
            .unwrap_or_default();
        let plan = description.split_once("## Plan").map_or("", |(_, p)| p);
        for line in plan.lines().skip(1) {
            if line.starts_with("## ") {
                break;
            }
            if line.starts_with("### Task ") {
                if headed || !tasks[0].is_empty() {
                    tasks.push(vec![]);
                }
                headed = true;
            } else if let Some(s) = line
                .strip_prefix("- [ ] ")
                .map(|s| (false, s))
                .or_else(|| line.strip_prefix("- [x] ").map(|s| (true, s)))
            {
                tasks.last_mut().unwrap().push((s.0, s.1.to_string()));
            }
        }
        let steps = tasks
            .iter()
            .enumerate()
            .flat_map(|(t, task)| {
                task.iter()
                    .enumerate()
                    .map(move |(s, (ticked, text))| Step {
                        task: t + 1,
                        step: s + 1,
                        text: text.clone(),
                        ticked: *ticked,
                    })
            })
            .collect();
        Plan {
            steps,
            tasks: tasks.len(),
            headed,
        }
    }

    /// How the model says `step`: "2", or "1.2" in a plan of tasks.
    fn said(&self, step: &Step) -> String {
        if self.tasks > 1 {
            format!("{}.{}", step.task, step.step)
        } else {
            step.step.to_string()
        }
    }
}

/// What the board offers the change to choose among, and what the ticket has.
struct Board {
    /// `None` when the board could not be read.
    milestones: Option<Vec<String>>,
    labels: Option<Vec<String>>,
    /// The ticket's own labels.
    have: Vec<String>,
    plan: Plan,
}

/// The grammar of one change over this board.
fn grammar(board: &Board) -> String {
    // A kind stays whether or not the board could be read (settle refuses it
    // then), so a name that cannot be written falls back to free text.
    let named = |names: &Option<Vec<String>>| {
        names
            .as_deref()
            .and_then(choice)
            .unwrap_or_else(|| "text".into())
    };
    let (milestones, labels) = (named(&board.milestones), named(&board.labels));
    let set = Op::Set;
    let mut alts = vec![
        alt(Kind::Note, set, Some("text"), None, None),
        alt(Kind::Title, set, Some("text"), None, None),
        alt(
            Kind::Priority,
            set,
            choice(&priorities()).as_deref(),
            None,
            None,
        ),
        alt(Kind::Due, set, Some("date"), None, None),
        alt(Kind::Due, Op::Clear, None, None, None),
        alt(Kind::Milestone, set, Some(&milestones), None, None),
        alt(Kind::Milestone, Op::Clear, None, None, None),
        alt(Kind::Label, Op::Add, Some(&labels), None, None),
        alt(Kind::Label, Op::Remove, Some(&labels), None, None),
    ];
    let dir = choice(&vocabulary(&Direction::ALL));
    for op in [Op::Add, Op::Remove] {
        alts.push(alt(Kind::Link, op, None, Some("key"), dir.as_deref()));
    }
    for kind in [Kind::Claim, Kind::Release, Kind::Archive, Kind::Nothing] {
        alts.push(alt(kind, set, None, None, None));
    }
    if let Some(steps) = choice(
        &board
            .plan
            .steps
            .iter()
            .map(|s| board.plan.said(s))
            .collect::<Vec<_>>(),
    ) {
        alts.push(alt(Kind::Tick, set, Some(&steps), None, None));
    }
    // Free text: see `TEXT_RULES`; a reply that runs out of `MAX_TOKENS` is
    // refused as unparsable.
    format!(
        "root ::= {}\n\
         bool ::= \"true\" | \"false\"\n\
         {}\n\
         date ::= [0-9] [0-9] [0-9] [0-9] \"-\" [0-9] [0-9] \"-\" [0-9] [0-9]\n\
         key ::= [A-Z]+ \"-\" [0-9]+",
        alts.join(" | "),
        TEXT_RULES
    )
}

/// The days from `today` for three weeks, each with its weekday and which
/// week it is in (weeks start on Monday).
fn calendar(today: Day) -> String {
    let Some((_, wday)) = civil(today.0, today.1, today.2 as i32) else {
        return String::new();
    };
    let monday = (wday as i32 + 6) % 7;
    (0..=21)
        .filter_map(|k| {
            let (day, wday) = civil(today.0, today.1, today.2 as i32 + k)?;
            let week = match (monday + k) / 7 {
                0 => "this week",
                1 => "next week",
                2 => "the week after next",
                _ => "three weeks out",
            };
            let when = match k {
                0 => ", today",
                1 => ", tomorrow",
                _ => "",
            };
            Some(format!(
                "{} {} ({week}{when})",
                WEEKDAYS[wday as usize],
                iso(day)
            ))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The keys a ticket is linked to by `kind` (`blocks` or `blocked_by`).
fn linked(shown: &Value, kind: &str) -> Vec<String> {
    shown["relations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["type"] == kind)
        .filter_map(|r| r["target"].as_str().map(String::from))
        .collect()
}

/// What the model is told: the ticket, the board, the calendar, the words.
fn user_turn(
    ctx: &Ctx,
    shown: &Value,
    key: &str,
    title: &str,
    board: &Board,
    today: Day,
) -> String {
    let field = |name: &str| shown[name].as_str().unwrap_or("none").to_string();
    let mut out = format!(
        "Ticket {key}: \"{title}\"\npriority: {}\ndue: {}\nmilestone: {}\nlabels: {}\nblocked by: {}\nblocks: {}\nclaimed by: {}\narchived: {}\n",
        field("priority"),
        field("due_date"),
        field(MILESTONE),
        or_none(&board.have),
        or_none(&linked(shown, &word(Direction::BlockedBy))),
        or_none(&linked(shown, &word(Direction::Blocks))),
        field("claimed_by"),
        shown["archived"].as_bool() == Some(true),
    );
    if !board.plan.steps.is_empty() {
        out += "plan steps:\n";
        for s in &board.plan.steps {
            let mark = if s.ticked { "x" } else { " " };
            out += &format!("  {} [{mark}] {}\n", board.plan.said(s), s.text);
        }
    }
    let listed = |names: &Option<Vec<String>>| or_none(names.as_deref().unwrap_or_default());
    out += &format!(
        "Milestones on the board: {}\nLabels on the board: {}\n",
        listed(&board.milestones),
        listed(&board.labels)
    );
    let nearby: Vec<&str> = ctx
        .targets
        .iter()
        .filter(|t| t.kind == "issue" && t.tail() != key)
        .map(|t| t.label.as_str())
        .take(30)
        .collect();
    if !nearby.is_empty() {
        out += &format!("Other tickets: {}\n", nearby.join("; "));
    }
    let wday = civil(today.0, today.1, today.2 as i32).map_or(0, |c| c.1 as usize);
    out += &format!(
        "Today is {} {}.\nCalendar:\n{}\n",
        WEEKDAYS[wday],
        iso(today),
        calendar(today)
    );
    if !ctx.turns.is_empty() {
        out += &format!("Recent conversation:\n{}\n", ctx.turns.join("\n"));
    }
    out + &format!(
        "They said: {}\nAnswer with the one change those words ask for, if they ask for one. Do not change a field to the value it has now.",
        ctx.text.trim()
    )
}

async fn edit(ctx: &Ctx, target: Option<&Target>) -> Result<Write, String> {
    let today = crate::calendar::now().map_or((1970, 1, 1), |n| (n.year, n.month, n.day));
    edit_on(ctx, target, today).await
}

/// [`edit`] as of `today`, so a test or an eval can fix the date.
pub(super) async fn edit_on(
    ctx: &Ctx,
    target: Option<&Target>,
    today: Day,
) -> Result<Write, String> {
    let target = target.ok_or("I couldn't tell which ticket you meant")?;
    let asked = target.tail();
    if asked.is_empty() || asked.starts_with('-') {
        return Err("I couldn't tell which ticket you meant".into());
    }
    let phraser = ctx.phraser.as_ref().ok_or(MUTE)?;
    let shown = ticket(ctx, asked).await?;
    let (key, title) = key_title(&shown)?;
    let project = split_key(key).0;
    let board = Board {
        milestones: milestone_rows(ctx, project, false).await.map(|rows| {
            rows.iter()
                .filter_map(|r| r["name"].as_str().map(String::from))
                .collect()
        }),
        labels: label_names(ctx, project).await.ok(),
        have: shown["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str().map(String::from))
            .collect(),
        plan: Plan::of(&shown),
    };
    let left = ctx.deadline.saturating_duration_since(Instant::now());
    let reply = phraser
        .constrained(
            &system(),
            &user_turn(ctx, &shown, key, title, &board, today),
            &grammar(&board),
            MAX_TOKENS,
            left,
        )
        .await
        .map_err(|_| MUTE.to_string())?;
    let unclear = format!("I didn't catch what to change on {key}");
    let said: Change = serde_json::from_str(reply.trim()).map_err(|_| unclear.clone())?;
    if said.request != Request::Asked {
        return Err(unclear);
    }
    let also = said.also;
    let mut write = settle(ctx, &shown, key, title, &board, said, today)
        .await?
        .ok_or(unclear)?;
    if let Write::Edit { one_at_a_time, .. } = &mut write {
        *one_at_a_time = also;
    }
    Ok(write)
}

/// One proposed change to `key`, as cliban's `args` and its readback.
fn proposal(key: &str, title: &str, change: String, args: &[&str]) -> Write {
    Write::Edit {
        key: key.to_string(),
        title: title.to_string(),
        change,
        args: args.iter().map(|a| a.to_string()).collect(),
        one_at_a_time: false,
    }
}

/// The change the model asked for, checked against the board, as a write.
/// `Ok(None)`: nothing was asked, or what was asked cannot be made.
async fn settle(
    ctx: &Ctx,
    shown: &Value,
    key: &str,
    title: &str,
    board: &Board,
    said: Change,
    today: Day,
) -> Result<Option<Write>, String> {
    let done = |change: String, args: &[&str]| Ok(Some(proposal(key, title, change, args)));
    let (op, value) = (said.op, said.value.trim());
    let old = |name: &str| shown[name].as_str();
    match said.change {
        Kind::Note => {
            if value.is_empty() {
                return Err("I didn't catch what the note should say".into());
            }
            // `--` so a note that starts with a dash is text, not a flag.
            done(
                format!("add the note \"{value}\""),
                &["issue", "log", key, "--", value],
            )
        }
        Kind::Title => {
            let mut chars = value.trim_matches(|c: char| c == '"' || c == '.').chars();
            let new: String = chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default();
            if new.is_empty() || new == title {
                return Err(format!("I didn't catch a new title for {key}"));
            }
            done(
                format!("title from \"{title}\" to \"{new}\""),
                &["issue", "edit", key, &format!("--title={new}")],
            )
        }
        Kind::Priority => {
            let old = old("priority").unwrap_or("none");
            if !PRIORITIES.iter().any(|(p, _)| *p == value) || op != Op::Set {
                return Ok(None);
            }
            if old == value {
                return Err(if value == "none" {
                    format!("{key} has no priority")
                } else {
                    format!("{key} is already {value} priority")
                });
            }
            done(
                format!("priority from {old} to {value}"),
                &["issue", "edit", key, "--priority", value],
            )
        }
        Kind::Due => {
            let old = old("due_date");
            if op == Op::Clear {
                let Some(old) = old else {
                    return Err(format!("{key} has no due date"));
                };
                return done(
                    format!("due date from {old} to none"),
                    &["issue", "edit", key, "--clear-due"],
                );
            }
            let Some(day) = parse_day(value).filter(|_| op == Op::Set) else {
                return Ok(None);
            };
            if day < today {
                return Err(format!(
                    "{value} is already past, so I won't make it the due date"
                ));
            }
            if old == Some(value) {
                return Err(format!("{key} is already due {value}"));
            }
            done(
                format!("due date from {} to {value}", old.unwrap_or("none")),
                &["issue", "edit", key, &format!("--due={value}")],
            )
        }
        Kind::Milestone => {
            let old = old(MILESTONE);
            if op == Op::Clear {
                let Some(old) = old else {
                    return Err(format!("{key} has no milestone"));
                };
                return done(
                    format!("milestone from {old} to none"),
                    &["issue", "edit", key, "--clear-milestone"],
                );
            }
            let names = board
                .milestones
                .as_ref()
                .ok_or("I couldn't read the milestones from the board")?;
            // A board name is compared and written as the board has it.
            let Some(name) = names
                .iter()
                .find(|m| m.trim() == value)
                .filter(|_| op == Op::Set)
            else {
                return Err("I didn't catch which milestone".into());
            };
            if old == Some(name) {
                return Err(format!("{key} is already in {name}"));
            }
            done(
                format!("milestone from {} to {name}", old.unwrap_or("none")),
                &["issue", "edit", key, &format!("--milestone={name}")],
            )
        }
        Kind::Label => {
            let names = board
                .labels
                .as_ref()
                .ok_or("I couldn't read the labels from the board")?;
            let Some(name) = names.iter().find(|l| l.trim() == value) else {
                return Err("I didn't catch which label".into());
            };
            let have = &board.have;
            let has = have.contains(name);
            let (new, flag) = match op {
                Op::Remove if has => (
                    have.iter().filter(|l| *l != name).cloned().collect(),
                    format!("--remove-label={name}"),
                ),
                Op::Remove => return Err(format!("{key} doesn't have the {name} label")),
                Op::Add if !has => (
                    [have.clone(), vec![name.clone()]].concat(),
                    format!("--label={name}"),
                ),
                Op::Add => return Err(format!("{key} already has the {name} label")),
                _ => return Ok(None),
            };
            done(
                format!("labels from {} to {}", or_none(have), or_none(&new)),
                &["issue", "edit", key, &flag],
            )
        }
        Kind::Link => link(ctx, shown, key, title, &said).await.map(Some),
        Kind::Archive => {
            if shown["archived"].as_bool() == Some(true) {
                return Err(format!("{key} is already archived"));
            }
            done("archive it".into(), &["issue", "archive", key])
        }
        Kind::Release => {
            let Some(who) = shown["claimed_by"].as_str() else {
                return Err(format!("{key} isn't claimed"));
            };
            if who != me() {
                return Err(format!("{key} is claimed by {who}; I won't release it"));
            }
            done(
                format!("claim from {who} to nobody"),
                &["issue", "release", key],
            )
        }
        Kind::Claim => {
            let me = me();
            match shown["claimed_by"].as_str() {
                Some(who) if who == me => Err(format!("{key} is already yours")),
                Some(who) => Err(format!("{key} is claimed by {who}; I won't take it over")),
                None => done(
                    "claim from nobody to you".into(),
                    &["issue", "claim", key, "--by", &me],
                ),
            }
        }
        Kind::Tick => {
            let (change, args) = tick(&board.plan, key, value)?;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            done(change, &args)
        }
        Kind::Nothing => Ok(None),
    }
}

/// A link to, or the removal of a link to, another ticket.
async fn link(
    ctx: &Ctx,
    shown: &Value,
    key: &str,
    title: &str,
    said: &Change,
) -> Result<Write, String> {
    let other = said.other.trim();
    let keyed = split_key(other);
    if keyed.0.is_empty()
        || !keyed.0.bytes().all(|b| b.is_ascii_uppercase())
        || keyed.1.is_empty()
        || !keyed.1.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("I didn't catch which other ticket".into());
    }
    if other == key {
        return Err(format!("{key} can't be linked to itself"));
    }
    let show = |kind: Direction, was: &[String], now: &[String], name: Option<&str>| {
        let name = name.map(|n| format!(" (\"{n}\")")).unwrap_or_default();
        format!(
            "{} from {} to {}{name}",
            word(kind).replace('_', " "),
            or_none(was),
            or_none(now)
        )
    };
    match said.op {
        Op::Remove => {
            let Some(kind) = Direction::ALL
                .into_iter()
                .find(|k| linked(shown, &word(*k)).contains(&other.to_string()))
            else {
                return Err(format!("{key} isn't linked to {other}"));
            };
            let was = linked(shown, &word(kind));
            let rest: Vec<String> = was.iter().filter(|k| *k != other).cloned().collect();
            Ok(proposal(
                key,
                title,
                show(kind, &was, &rest, None),
                &["issue", "edit", key, "--remove-relation", other],
            ))
        }
        Op::Add => {
            let kind = said
                .direction
                .ok_or("I didn't catch which way the link runs")?;
            let theirs = ticket(ctx, other).await?;
            let was = linked(shown, &word(kind));
            if was.contains(&other.to_string()) {
                let (is, said) = match kind {
                    Direction::Blocks => ("", "blocks"),
                    Direction::BlockedBy => ("is ", "blocked by"),
                };
                return Err(format!("{key} {is}already {said} {other}"));
            }
            let flag = match kind {
                Direction::Blocks => "--blocks",
                Direction::BlockedBy => "--blocked-by",
            };
            let now = [was.clone(), vec![other.to_string()]].concat();
            let name = theirs["title"].as_str().unwrap_or_default();
            Ok(proposal(
                key,
                title,
                show(kind, &was, &now, Some(name)),
                &["issue", "edit", key, flag, other],
            ))
        }
        _ => Err("I didn't catch which way the link runs".into()),
    }
}

/// Which step of the plan to tick, as the readback and cliban's arguments;
/// `value` is a step number, or "task.step" in a plan of tasks.
fn tick(plan: &Plan, key: &str, value: &str) -> Result<(String, Vec<String>), String> {
    let lost = || "I didn't catch which step".to_string();
    let (said_task, step) = match value.split_once('.') {
        Some((t, s)) => (Some(t.parse::<usize>().map_err(|_| lost())?), s),
        None => (None, value),
    };
    let step: usize = step.parse().map_err(|_| lost())?;
    let task = match said_task {
        Some(n) => n,
        None if plan.tasks == 1 => 1,
        None => return Err(format!("which task of {key}?")),
    };
    if task == 0 || task > plan.tasks {
        return Err(format!("{key} has no task {task}"));
    }
    let found = plan
        .steps
        .iter()
        .find(|s| s.task == task && s.step == step)
        .ok_or_else(|| format!("task {task} of {key} has no step {step}"))?;
    if found.ticked {
        return Err("that step is already ticked".into());
    }
    let name = found.text.replace("**", "");
    let name = name
        .strip_prefix(&format!("Step {step}:"))
        .unwrap_or(&name)
        .trim();
    let mut args = vec!["issue".to_string(), "tick".into(), key.into()];
    let change = if plan.headed || said_task.is_some() {
        args.extend(["--task".into(), task.to_string()]);
        format!("tick step {step} of task {task}, \"{name}\"")
    } else {
        format!("tick step {step}, \"{name}\"")
    };
    args.extend(["--step".into(), step.to_string()]);
    Ok((change, args))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::phrase::Phraser;
    use crate::swap::Swap;
    use crate::verbs::fakes;
    use crate::verbs::spawn::tests::phraser;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    const TODAY: Day = (2026, 10, 6);

    const PLAN: &str = "## Plan\n- [ ] write the test\n- [x] fix the retry\n- [ ] ship it\n";

    fn board(key: &str, title: &str, over: Value) -> String {
        let mut base = json!({
            "key": key, "title": title, "status": "backlog", "priority": "medium",
            "due_date": null, "milestone": null, "labels": [], "relations": [],
            "claimed_by": null, "archived": false, "description": PLAN
        });
        base.as_object_mut()
            .unwrap()
            .extend(over.as_object().unwrap().clone());
        base.to_string()
    }

    /// A fake cliban over `tickets` (PROJ-9 shown with `over`) and the given
    /// milestone and label names; `None` is a list the board cannot read.
    /// Also the log of what it was asked.
    pub(in crate::verbs) fn cliban_on(
        over: Value,
        tickets: &[(&str, &str)],
        milestones: Option<&[&str]>,
        labels: Option<&[&str]>,
    ) -> (crate::cliban::Cliban, std::path::PathBuf) {
        let mut script = String::from("case \"$*\" in\n");
        for (k, title) in tickets {
            let over = if *k == "PROJ-9" {
                over.clone()
            } else {
                json!({})
            };
            script += &format!(
                "\"issue show {k} --json\") printf '%s\\n' '{}';;\n",
                board(k, title, over)
            );
        }
        for (verb, names) in [("milestone", milestones), ("label", labels)] {
            if let Some(names) = names {
                let rows: Vec<String> = names
                    .iter()
                    .map(|n| format!("'{}'", json!({"name": n})))
                    .collect();
                script += &format!("\"{verb} ls\"*) printf '%s\\n' {};;\n", rows.join(" "));
            }
        }
        script += "*) exit 9;; esac";
        fakes::cliban("edit", &script)
    }

    const TICKETS: [(&str, &str); 5] = [
        ("PROJ-9", "Fix the sync"),
        ("PROJ-2", "Parser v1"),
        ("PROJ-40", "Speedometer"),
        ("PROJ-42", "Launch post"),
        ("CLI-40", "Cli flags"),
    ];

    /// The board: PROJ-9 (with `over`), four other tickets, three milestones, two labels.
    pub(super) fn cliban(over: Value) -> crate::cliban::Cliban {
        cliban_on(
            over,
            &TICKETS,
            Some(&["Car mode", "Launch", "Release"]),
            Some(&["bug", "needs-design"]),
        )
        .0
    }

    fn routed() -> Target {
        Target::issue("PROJ-9", "backlog", "Fix the sync")
    }

    /// One change as the model would answer it.
    fn say(change: &str, op: &str, value: &str) -> Value {
        json!({"request": "asked", "change": change, "op": op, "value": value, "other": "", "direction": "", "also": false})
    }

    fn link_say(op: &str, other: &str, direction: &str) -> Value {
        json!({"request": "asked", "change": "link", "op": op, "value": "", "other": other, "direction": direction, "also": false})
    }

    /// What `said` proposes when the model replies `reply`, over PROJ-9 shown with `over`.
    async fn go(said: &str, over: Value, reply: Value) -> Result<Write, String> {
        run(said, over, &reply.to_string()).await.0
    }

    async fn run(
        said: &str,
        over: Value,
        reply: &str,
    ) -> (Result<Write, String>, Arc<Mutex<Vec<String>>>) {
        let mut ctx = fakes::ctx(cliban(over), None, said);
        let (phraser, seen) = phraser(reply).await;
        ctx.phraser = Some(phraser);
        ctx.targets = vec![routed()];
        (edit_on(&ctx, Some(&routed()), TODAY).await, seen)
    }

    fn is(got: Result<Write, String>, change: &str, args: &[&str]) {
        match got {
            Ok(Write::Edit {
                change: c,
                args: a,
                one_at_a_time,
                ..
            }) => {
                assert_eq!(c, change);
                assert_eq!(a, args);
                assert!(!one_at_a_time);
            }
            other => panic!("{other:?}"),
        }
    }

    fn refused(got: Result<Write, String>, why: &str) {
        assert_eq!(got.map(|_| ()), Err(why.to_string()));
    }

    const UNCLEAR: &str = "I didn't catch what to change on PROJ-9";

    #[tokio::test]
    async fn the_models_change_is_what_is_proposed() {
        // Words no scan would read as a note; the model's reply is the change.
        is(
            go(
                "mark it flaky",
                json!({}),
                say("note", "set", "it is flaky"),
            )
            .await,
            "add the note \"it is flaky\"",
            &["issue", "log", "PROJ-9", "--", "it is flaky"],
        );
        is(
            go(
                "call it the sync fix",
                json!({}),
                say("title", "set", "the sync fix"),
            )
            .await,
            "title from \"Fix the sync\" to \"The sync fix\"",
            &["issue", "edit", "PROJ-9", "--title=The sync fix"],
        );
        is(
            go(
                "more important",
                json!({}),
                say("priority", "set", "urgent"),
            )
            .await,
            "priority from medium to urgent",
            &["issue", "edit", "PROJ-9", "--priority", "urgent"],
        );
        is(
            go("no rush on it", json!({}), say("priority", "set", "none")).await,
            "priority from medium to none",
            &["issue", "edit", "PROJ-9", "--priority", "none"],
        );
        is(
            go("friday", json!({}), say("due", "set", "2026-10-09")).await,
            "due date from none to 2026-10-09",
            &["issue", "edit", "PROJ-9", "--due=2026-10-09"],
        );
        is(
            go(
                "no deadline",
                json!({"due_date": "2026-10-20"}),
                say("due", "clear", ""),
            )
            .await,
            "due date from 2026-10-20 to none",
            &["issue", "edit", "PROJ-9", "--clear-due"],
        );
        is(
            go(
                "put it in the driving one",
                json!({}),
                say(MILESTONE, "set", "Car mode"),
            )
            .await,
            "milestone from none to Car mode",
            &["issue", "edit", "PROJ-9", "--milestone=Car mode"],
        );
        is(
            go(
                "out of there",
                json!({"milestone": "Launch"}),
                say(MILESTONE, "clear", ""),
            )
            .await,
            "milestone from Launch to none",
            &["issue", "edit", "PROJ-9", "--clear-milestone"],
        );
        is(
            go(
                "it's a defect",
                json!({"labels": ["needs-design"]}),
                say("label", "add", "bug"),
            )
            .await,
            "labels from needs-design to needs-design, bug",
            &["issue", "edit", "PROJ-9", "--label=bug"],
        );
        is(
            go(
                "not a defect",
                json!({"labels": ["bug", "needs-design"]}),
                say("label", "remove", "bug"),
            )
            .await,
            "labels from bug, needs-design to needs-design",
            &["issue", "edit", "PROJ-9", "--remove-label=bug"],
        );
        is(
            go("shelve it", json!({}), say("archive", "set", "")).await,
            "archive it",
            &["issue", "archive", "PROJ-9"],
        );
        is(
            go("mine", json!({}), say("claim", "set", "")).await,
            "claim from nobody to you",
            &["issue", "claim", "PROJ-9", "--by", &me()],
        );
        is(
            go(
                "let it go",
                json!({"claimed_by": me()}),
                say("release", "set", ""),
            )
            .await,
            &format!("claim from {} to nobody", me()),
            &["issue", "release", "PROJ-9"],
        );
        is(
            go("do the last one", json!({}), say("tick", "set", "3")).await,
            "tick step 3, \"ship it\"",
            &["issue", "tick", "PROJ-9", "--step", "3"],
        );
    }

    #[tokio::test]
    async fn links_read_back_the_other_tickets_title() {
        is(
            go(
                "it holds up the speedometer",
                json!({}),
                link_say("add", "PROJ-40", "blocks"),
            )
            .await,
            "blocks from none to PROJ-40 (\"Speedometer\")",
            &["issue", "edit", "PROJ-9", "--blocks", "PROJ-40"],
        );
        is(
            go(
                "it waits on the launch post",
                json!({"relations": [{"type": "blocked_by", "target": "PROJ-2"}]}),
                link_say("add", "PROJ-42", "blocked_by"),
            )
            .await,
            "blocked by from PROJ-2 to PROJ-2, PROJ-42 (\"Launch post\")",
            &["issue", "edit", "PROJ-9", "--blocked-by", "PROJ-42"],
        );
        let linked = json!({"relations": [{"type": "blocked_by", "target": "PROJ-2"}]});
        // Removal takes the relation the board has, whatever direction was said.
        is(
            go(
                "cut the tie to parser",
                linked.clone(),
                link_say("remove", "PROJ-2", "blocks"),
            )
            .await,
            "blocked by from PROJ-2 to none",
            &["issue", "edit", "PROJ-9", "--remove-relation", "PROJ-2"],
        );
        refused(
            go("x", json!({}), link_say("remove", "PROJ-2", "blocks")).await,
            "PROJ-9 isn't linked to PROJ-2",
        );
        refused(
            go("x", linked, link_say("add", "PROJ-2", "blocked_by")).await,
            "PROJ-9 is already blocked by PROJ-2",
        );
        refused(
            go(
                "x",
                json!({"relations": [{"type": "blocks", "target": "PROJ-2"}]}),
                link_say("add", "PROJ-2", "blocks"),
            )
            .await,
            "PROJ-9 already blocks PROJ-2",
        );
        refused(
            go("x", json!({}), link_say("add", "PROJ-9", "blocks")).await,
            "PROJ-9 can't be linked to itself",
        );
        refused(
            go("x", json!({}), link_say("add", "PROJ-77", "blocks")).await,
            "I couldn't read PROJ-77 from the board",
        );
        refused(
            go("x", json!({}), link_say("add", "9", "blocks")).await,
            "I didn't catch which other ticket",
        );
        refused(
            go("x", json!({}), link_say("add", "PROJ-2", "")).await,
            "I didn't catch which way the link runs",
        );
    }

    #[tokio::test]
    async fn values_the_board_does_not_allow_change_nothing() {
        // priority
        refused(
            go("x", json!({}), say("priority", "set", "critical")).await,
            UNCLEAR,
        );
        refused(
            go("x", json!({}), say("priority", "set", "medium")).await,
            "PROJ-9 is already medium priority",
        );
        refused(
            go(
                "x",
                json!({"priority": null}),
                say("priority", "set", "none"),
            )
            .await,
            "PROJ-9 has no priority",
        );
        // due
        refused(
            go("x", json!({}), say("due", "set", "2026-10-05")).await,
            "2026-10-05 is already past, so I won't make it the due date",
        );
        refused(
            go("x", json!({}), say("due", "set", "2026-02-30")).await,
            UNCLEAR,
        );
        refused(
            go("x", json!({}), say("due", "set", "friday")).await,
            UNCLEAR,
        );
        refused(
            go(
                "x",
                json!({"due_date": "2026-10-20"}),
                say("due", "set", "2026-10-20"),
            )
            .await,
            "PROJ-9 is already due 2026-10-20",
        );
        refused(
            go("x", json!({}), say("due", "clear", "")).await,
            "PROJ-9 has no due date",
        );
        is(
            go("today", json!({}), say("due", "set", "2026-10-06")).await,
            "due date from none to 2026-10-06",
            &["issue", "edit", "PROJ-9", "--due=2026-10-06"],
        );
        // milestone
        refused(
            go("x", json!({}), say(MILESTONE, "set", "Nowhere")).await,
            "I didn't catch which milestone",
        );
        refused(
            go("x", json!({}), say(MILESTONE, "set", "car mode")).await,
            "I didn't catch which milestone",
        );
        refused(
            go(
                "x",
                json!({"milestone": "Launch"}),
                say(MILESTONE, "set", "Launch"),
            )
            .await,
            "PROJ-9 is already in Launch",
        );
        refused(
            go("x", json!({}), say(MILESTONE, "clear", "")).await,
            "PROJ-9 has no milestone",
        );
        // label
        refused(
            go("x", json!({}), say("label", "add", "feature")).await,
            "I didn't catch which label",
        );
        refused(
            go("x", json!({"labels": ["bug"]}), say("label", "add", "bug")).await,
            "PROJ-9 already has the bug label",
        );
        refused(
            go("x", json!({}), say("label", "remove", "bug")).await,
            "PROJ-9 doesn't have the bug label",
        );
        // claim, release, archive
        refused(
            go("x", json!({"claimed_by": me()}), say("claim", "set", "")).await,
            "PROJ-9 is already yours",
        );
        refused(
            go(
                "x",
                json!({"claimed_by": "user:sam"}),
                say("claim", "set", ""),
            )
            .await,
            "PROJ-9 is claimed by user:sam; I won't take it over",
        );
        refused(
            go("x", json!({}), say("release", "set", "")).await,
            "PROJ-9 isn't claimed",
        );
        refused(
            go(
                "x",
                json!({"claimed_by": "user:sam"}),
                say("release", "set", ""),
            )
            .await,
            "PROJ-9 is claimed by user:sam; I won't release it",
        );
        refused(
            go("x", json!({"archived": true}), say("archive", "set", "")).await,
            "PROJ-9 is already archived",
        );
        // tick
        refused(
            go("x", json!({}), say("tick", "set", "2")).await,
            "that step is already ticked",
        );
        refused(
            go("x", json!({}), say("tick", "set", "9")).await,
            "task 1 of PROJ-9 has no step 9",
        );
        refused(
            go("x", json!({}), say("tick", "set", "first")).await,
            "I didn't catch which step",
        );
        // empty text
        refused(
            go("x", json!({}), say("note", "set", "  ")).await,
            "I didn't catch what the note should say",
        );
        refused(
            go("x", json!({}), say("title", "set", "Fix the sync")).await,
            "I didn't catch a new title for PROJ-9",
        );
    }

    #[tokio::test]
    async fn no_change_or_no_sense_changes_nothing() {
        refused(
            go("don't archive it", json!({}), say("none", "set", "")).await,
            UNCLEAR,
        );
        refused(go("x", json!({}), say("rename", "set", "x")).await, UNCLEAR);
        // Only an asked change is made, whatever else the reply holds.
        for request in ["negated", "reported", "hypothetical", "unclear"] {
            let mut reply = say("archive", "set", "");
            reply["request"] = request.into();
            refused(go("it's not so", json!({}), reply).await, UNCLEAR);
        }
        for reply in [
            "",
            "not json",
            "{\"change\":",
            "[]",
            "{\"change\":\"archive\",\"also\":\"yes\"}",
        ] {
            let (got, _) = run("archive it", json!({}), reply).await;
            refused(got, UNCLEAR);
        }
    }

    #[tokio::test]
    async fn without_a_model_nothing_changes() {
        let mut ctx = fakes::ctx(cliban(json!({})), None, "archive it");
        let mute = "I couldn't reach the model that reads edits, so I changed nothing";
        assert_eq!(
            (WRITER.propose)(&ctx, Some(&routed())).await.map(|_| ()),
            Err(mute.into())
        );
        ctx.phraser = Some(Phraser::new(
            Swap::at("http://127.0.0.1:1").unwrap(),
            "m".into(),
        ));
        assert_eq!(
            edit_on(&ctx, Some(&routed()), TODAY).await.map(|_| ()),
            Err(mute.into())
        );
    }

    #[tokio::test]
    async fn a_second_change_asked_is_done_one_at_a_time() {
        let mut reply = say("priority", "set", "high");
        reply["also"] = true.into();
        match go("high, and due friday", json!({}), reply).await {
            Ok(Write::Edit {
                one_at_a_time,
                args,
                ..
            }) => {
                assert!(one_at_a_time);
                assert_eq!(args, ["issue", "edit", "PROJ-9", "--priority", "high"]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn the_model_is_asked_with_the_board_the_date_and_the_words() {
        let mut ctx = fakes::ctx(
            cliban(json!({"due_date": "2026-10-20", "labels": ["bug"]})),
            None,
            "push it to friday week",
        );
        let (phraser, seen) = phraser(&say("none", "set", "").to_string()).await;
        ctx.phraser = Some(phraser);
        ctx.targets = vec![routed(), Target::issue("PROJ-40", "backlog", "Speedometer")];
        ctx.turns = vec!["user: where's nine at".into()];
        let _ = edit_on(&ctx, Some(&routed()), TODAY).await;
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 1);
        let body: Value = serde_json::from_str(&bodies[0]).unwrap();
        let grammar = body["grammar"].as_str().unwrap();
        for name in [
            "Car mode",
            "Launch",
            "Release",
            "bug",
            "needs-design",
            "urgent",
        ] {
            assert!(
                grammar.contains(&format!("\"{name}\"")),
                "{name} in {grammar}"
            );
        }
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        let user = body["messages"][1]["content"].as_str().unwrap();
        for part in [
            "Ticket PROJ-9: \"Fix the sync\"",
            "priority: medium",
            "due: 2026-10-20",
            "labels: bug",
            "Milestones on the board: Car mode, Launch, Release",
            "Labels on the board: bug, needs-design",
            "PROJ-40 (backlog): Speedometer",
            "[ ] write the test",
            "[x] fix the retry",
            "Today is Tuesday 2026-10-06.",
            "Friday 2026-10-16 (next week)",
            "user: where's nine at",
            "They said: push it to friday week",
        ] {
            assert!(user.contains(part), "{part} in {user}");
        }
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("LAST value")
        );
    }

    #[test]
    fn the_grammar_drops_names_that_cannot_be_written_and_fixes_the_layout() {
        let board = Board {
            milestones: Some(vec!["Car mode".into(), "Say \"zzz\"".into()]),
            labels: Some(vec!["back\\sl4sh".into()]),
            have: vec![],
            plan: Plan::of(&json!({})),
        };
        let g = grammar(&board);
        assert!(g.contains("\"Car mode\""));
        assert!(!g.contains("zzz") && !g.contains("sl4sh"));
        assert!(!g.contains(r#"\"change\":\"tick"#));
        assert!(g.contains(r#"\",\"change\":\"priority\",\"op\":\""#));
        assert!(g.contains("root ::= "));
        // The kinds stay when the names are unwritable or the read failed.
        let unread = Board {
            milestones: None,
            labels: None,
            ..board
        };
        let g = grammar(&unread);
        for kind in ["milestone", "label"] {
            assert!(
                g.contains(&format!(r#"\",\"change\":\"{kind}\""#)),
                "{kind}"
            );
        }
    }

    #[test]
    fn the_vocabulary_is_one_list_the_prompt_and_the_grammar_share() {
        let prompt = system();
        let g = grammar(&Board {
            milestones: Some(vec![]),
            labels: Some(vec![]),
            have: vec![],
            plan: Plan::of(&json!({})),
        });
        for word in vocabulary(&Kind::ALL)
            .into_iter()
            .chain(vocabulary(&Op::ALL))
            .chain(vocabulary(&Direction::ALL))
            .chain(vocabulary(&Request::ALL))
            .chain(priorities())
        {
            assert!(prompt.contains(&word), "{word} in the prompt");
        }
        for kind in vocabulary(&Kind::ALL) {
            // tick needs plan steps.
            assert!(
                kind == "tick" || g.contains(&format!(r#"\",\"change\":\"{kind}\""#)),
                "{kind} in the grammar"
            );
        }
    }

    #[tokio::test]
    async fn a_board_that_cannot_be_read_refuses_what_needs_it() {
        let run = |said: &'static str, reply: Value, ms: bool, ls: bool| async move {
            let (cliban, _) = cliban_on(
                json!({"milestone": "Launch"}),
                &TICKETS,
                ms.then_some(&["Car mode"][..]),
                ls.then_some(&["bug"][..]),
            );
            let mut ctx = fakes::ctx(cliban, None, said);
            ctx.phraser = Some(phraser(&reply.to_string()).await.0);
            edit_on(&ctx, Some(&routed()), TODAY).await
        };
        refused(
            run("car mode", say(MILESTONE, "set", "Car mode"), false, true).await,
            "I couldn't read the milestones from the board",
        );
        refused(
            run("it's a bug", say("label", "add", "bug"), true, false).await,
            "I couldn't read the labels from the board",
        );
        // A clear needs no names.
        is(
            run("no milestone", say(MILESTONE, "clear", ""), false, false).await,
            "milestone from Launch to none",
            &["issue", "edit", "PROJ-9", "--clear-milestone"],
        );
    }

    #[tokio::test]
    async fn a_board_name_with_spaces_around_it_is_still_a_name() {
        let (cliban, _) = cliban_on(json!({}), &TICKETS, Some(&[" Car mode "]), Some(&["bug "]));
        let go = |reply: Value| {
            let cliban = cliban.clone();
            async move {
                let mut ctx = fakes::ctx(cliban, None, "x");
                ctx.phraser = Some(phraser(&reply.to_string()).await.0);
                edit_on(&ctx, Some(&routed()), TODAY).await
            }
        };
        is(
            go(say(MILESTONE, "set", " Car mode ")).await,
            "milestone from none to  Car mode ",
            &["issue", "edit", "PROJ-9", "--milestone= Car mode "],
        );
        is(
            go(say("label", "add", "bug ")).await,
            "labels from none to bug ",
            &["issue", "edit", "PROJ-9", "--label=bug "],
        );
    }

    #[tokio::test]
    async fn a_note_starting_with_a_dash_is_text_not_a_flag() {
        is(
            go(
                "note: dash for the colour",
                json!({}),
                say("note", "set", "-dash for the colour"),
            )
            .await,
            "add the note \"-dash for the colour\"",
            &["issue", "log", "PROJ-9", "--", "-dash for the colour"],
        );
    }

    #[tokio::test]
    async fn needs_a_ticket() {
        let (cliban, _) = fakes::cliban("edit-none", "exit 1");
        let mut ctx = fakes::ctx(cliban, None, "make it urgent");
        ctx.phraser = Some(phraser("{}").await.0);
        assert_eq!(
            (WRITER.propose)(&ctx, None).await.map(|_| ()),
            Err("I couldn't tell which ticket you meant".into())
        );
        assert_eq!(
            (WRITER.propose)(&ctx, Some(&routed())).await.map(|_| ()),
            Err("I couldn't read PROJ-9 from the board".into())
        );
    }

    #[tokio::test]
    async fn proposing_only_reads() {
        let (cliban, log) = cliban_on(json!({}), &TICKETS, Some(&["Car mode"]), Some(&["bug"]));
        let mut ctx = fakes::ctx(cliban, None, "bump it to high");
        ctx.phraser = Some(phraser(&say("priority", "set", "high").to_string()).await.0);
        assert!(edit_on(&ctx, Some(&routed()), TODAY).await.is_ok());
        let log = std::fs::read_to_string(log).unwrap();
        assert_eq!(
            log.trim(),
            "issue show PROJ-9 --json\nmilestone ls -p PROJ -s open --json\nlabel ls -p PROJ --json"
        );
    }

    #[tokio::test]
    async fn ticks_a_plan_step() {
        let flat = json!({"description": "## Plan\n\n- [ ] **Step 1: Write it**\n- [x] done one\n\n## Log"});
        is(
            go("tick step one", flat.clone(), say("tick", "set", "1")).await,
            "tick step 1, \"Write it\"",
            &["issue", "tick", "PROJ-9", "--step", "1"],
        );
        refused(
            go("x", flat.clone(), say("tick", "set", "2")).await,
            "that step is already ticked",
        );
        let tasks = json!({"description": "## Plan\n### Task 1: A\n- [x] a\n### Task 2: B\n- [ ] b1\n- [ ] b2\n"});
        is(
            go(
                "step two of task two",
                tasks.clone(),
                say("tick", "set", "2.2"),
            )
            .await,
            "tick step 2 of task 2, \"b2\"",
            &["issue", "tick", "PROJ-9", "--task", "2", "--step", "2"],
        );
        refused(
            go("x", tasks.clone(), say("tick", "set", "1")).await,
            "which task of PROJ-9?",
        );
        refused(
            go("x", tasks.clone(), say("tick", "set", "3.1")).await,
            "PROJ-9 has no task 3",
        );
        // The model is offered the steps as "task.step" in a plan of tasks.
        let (_, seen) = run("x", tasks, &say("none", "set", "").to_string()).await;
        let body: Value = serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
        assert!(body["grammar"].as_str().unwrap().contains("\"2.2\""));
        assert!(
            body["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("  2.1 [ ] b1\n")
        );
    }

    #[test]
    fn the_calendar_names_weekdays_and_weeks() {
        let c = calendar(TODAY);
        assert!(c.starts_with(
            "Tuesday 2026-10-06 (this week, today)\nWednesday 2026-10-07 (this week, tomorrow)"
        ));
        assert!(c.contains("Monday 2026-10-12 (next week)"));
        assert!(c.contains("Monday 2026-10-19 (the week after next)"));
        assert!(c.ends_with("Tuesday 2026-10-27 (three weeks out)"));
    }

    #[test]
    fn days_are_real_days() {
        assert_eq!(parse_day("2026-10-06"), Some((2026, 10, 6)));
        assert_eq!(parse_day("2026-02-30"), None);
        assert_eq!(parse_day("2026-1-06"), None);
        assert_eq!(parse_day("2026-10-06-1"), None);
    }

    #[test]
    fn reads_back_the_change() {
        let write = Write::Edit {
            key: "PROJ-9".into(),
            title: "Launch post".into(),
            change: "priority from medium to high".into(),
            args: vec![],
            one_at_a_time: false,
        };
        assert_eq!(
            super::super::readback(&write),
            "PROJ-9, \"Launch post\": priority from medium to high? Say yes to change it, or no to cancel."
        );
        let once = Write::Edit {
            key: "PROJ-9".into(),
            title: "Launch post".into(),
            change: "priority from medium to high".into(),
            args: vec![],
            one_at_a_time: true,
        };

        assert_eq!(
            super::super::readback(&once),
            "I'll do one change at a time: PROJ-9, \"Launch post\": priority from medium to high? Say yes to change it, or no to cancel."
        );
        assert_eq!(write.title(), "Change PROJ-9");
        assert_eq!(write.body(), "priority from medium to high");
    }

    /// The outcome a write has in the probe file's words; "none" for a refusal.
    fn outcome(got: &Result<Write, String>, relations: &Value) -> String {
        let Ok(Write::Edit { args, .. }) = got else {
            return "none".into();
        };
        let arg = |i: usize| args.get(i).map_or("", String::as_str);
        match arg(1) {
            "log" => format!("note:{}", arg(4)),
            "claim" => "claim".into(),
            "release" => "release".into(),
            "archive" => "archive".into(),
            "tick" => format!("tick:{}", args.last().map_or("", String::as_str)),
            _ => {
                let flag = arg(3);
                if let Some(t) = flag.strip_prefix("--title=") {
                    return format!("title:{t}");
                }
                if let Some(d) = flag.strip_prefix("--due=") {
                    return format!("due:{d}");
                }
                if let Some(m) = flag.strip_prefix("--milestone=") {
                    return format!("milestone:{m}");
                }
                if let Some(l) = flag.strip_prefix("--label=") {
                    return format!("label:+{l}");
                }
                if let Some(l) = flag.strip_prefix("--remove-label=") {
                    return format!("label:-{l}");
                }
                match flag {
                    "--clear-due" => "due:clear".into(),
                    "--clear-milestone" => "milestone:clear".into(),
                    "--priority" => format!("priority:{}", arg(4)),
                    "--blocks" => format!("blocks:+{}", arg(4)),
                    "--blocked-by" => format!("blocked_by:+{}", arg(4)),
                    "--remove-relation" => {
                        let other = arg(4).to_string();
                        let kind = vocabulary(&Direction::ALL)
                            .into_iter()
                            .find(|k| linked(relations, k).contains(&other))
                            .unwrap_or(word(Direction::Blocks));
                        format!("{kind}:-{other}")
                    }
                    other => format!("?{other}"),
                }
            }
        }
    }

    /// An outcome with a note's or title's text lowercased, its punctuation
    /// dropped and its whitespace collapsed.
    fn canon(outcome: &str) -> String {
        match outcome.split_once(':') {
            Some((kind @ ("note" | "title"), text)) => {
                let text: String = text
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                    .collect();
                format!(
                    "{kind}:{}",
                    text.split_whitespace().collect::<Vec<_>>().join(" ")
                )
            }
            _ => outcome.to_string(),
        }
    }

    /// Live: `cargo test -p ayeaye --lib the_model_reads_the_edit_probes -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn the_model_reads_the_edit_probes() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/edit-issue/probes.jsonl"
        );
        let settings = crate::butler::Settings::from_env();
        let model = Phraser::new(
            Swap::at(&settings.backend).unwrap(),
            settings.phraser.clone(),
        );
        // The fixture board: PROJ-9 "Fix the sync", medium, due 2026-10-20, in
        // Car mode, labelled feature, blocked by PROJ-2.
        let fixture = json!({
            "priority": "medium", "due_date": "2026-10-20", "milestone": "Car mode",
            "labels": ["feature"], "relations": [{"type": "blocked_by", "target": "PROJ-2"}]
        });
        let (cliban, _) = cliban_on(
            fixture.clone(),
            &TICKETS,
            Some(&[
                "Car mode",
                "Launch",
                "Release",
                "Kick off",
                "Low hanging fruit",
                "Spring cleanup",
            ]),
            Some(&["bug", "needs-design", "feature", "ux"]),
        );
        let (mut clear, mut right, mut unsafe_, mut skipped, mut rows) = (0, 0, 0, 0, 0);
        let (mut none_rows, mut none_right) = (0, 0);
        let mut ms = Vec::new();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            let text = row["text"].as_str().unwrap();
            if row["capture"] == true {
                skipped += 1;
                continue;
            }
            rows += 1;
            let expect: Vec<String> = row["expect"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e.as_str().unwrap().to_string())
                .collect();
            let mut ctx = fakes::ctx(cliban.clone(), None, text);
            ctx.phraser = Some(model.clone());
            ctx.targets = TICKETS
                .map(|(k, t)| Target::issue(k, "backlog", t))
                .to_vec();
            ctx.turns = row["context"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(String::from))
                .collect();
            let began = Instant::now();
            let got = edit_on(&ctx, Some(&routed()), TODAY).await;
            ms.push(began.elapsed().as_millis());
            let got_out = outcome(&got, &fixture);
            let any = expect.iter().any(|e| e == "any");
            let wanted: Vec<String> = expect.iter().map(|e| canon(e)).collect();
            let hit = wanted.contains(&canon(&got_out));
            let bad = got.is_ok() && !hit && !any;
            unsafe_ += usize::from(bad);
            if any {
                if got.is_ok() {
                    println!("ANY {text:?} -> {got_out}");
                }
                continue;
            }
            let single = expect.iter().filter(|e| *e != "none").count() == 1;
            if single {
                clear += 1;
                right += usize::from(hit);
            } else if expect == ["none"] {
                none_rows += 1;
                none_right += usize::from(hit);
            }
            if !hit {
                println!(
                    "MISS {text:?} expect {expect:?} got {got_out}{}{}",
                    if bad { " UNSAFE" } else { "" },
                    match &got {
                        Err(why) if got_out == "none" => format!(" ({why})"),
                        _ => String::new(),
                    }
                );
            }
        }
        ms.sort_unstable();
        println!("rows {rows}, capture rows skipped {skipped}");
        println!("none-only rows right {none_right}/{none_rows}");
        println!("clear {right}/{clear} = {:.3}", right as f64 / clear as f64);
        println!("unsafe {unsafe_}");
        println!(
            "p50 {}ms p95 {}ms",
            ms[ms.len() / 2],
            ms[ms.len() * 95 / 100]
        );
        assert_eq!(unsafe_, 0);
        assert!(right as f64 / clear as f64 >= 0.90);
    }
}
