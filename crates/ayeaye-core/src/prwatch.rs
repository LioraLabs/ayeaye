//! What on an agent's pull request is news to the agent, and how it is told.
//!
//! The shell asks the forge CLI (`tea api` on Gitea, `gh pr view` on GitHub)
//! about a PR on its clock and keeps the keys it has already seen; this reads
//! those answers into [`Facts`] ([`gitea`], [`github`]), decides which of them
//! are new ([`news`]) and words each one ([`message`]). Nothing here runs a
//! command or remembers anything between calls.
//!
//! News is keyed, not compared: `ci:<head sha>` while that commit's CI is red,
//! `review:<id>` and `comment:<id>`. A key once seen stays seen, so a CI that
//! goes green and red again on the same commit, or a daemon restart that
//! reloads the set, never says the same thing twice.

use std::collections::BTreeSet;

use crate::json::{self, Value};

/// What a PR shows right now.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// The head commit's sha.
    pub head: String,
    /// Whether that commit's CI has failed.
    pub red: bool,
    /// Every review and comment, oldest first as the forge lists them.
    pub said: Vec<Said>,
}

/// One review or comment.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    /// `review:<id>` or `comment:<id>`.
    pub key: String,
    /// The author's login, empty when the forge names nobody (a deleted user).
    pub author: String,
    /// The review's verdict (`APPROVED`, `REQUEST_CHANGES`...); `None` for a comment.
    pub review: Option<String>,
    /// What it says.
    pub body: String,
    /// A link to it, when the forge gives one.
    pub url: Option<String>,
}

/// Something new on the PR the agent should hear about.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// CI failed on this head commit.
    Red(String),
    /// Somebody reviewed or commented.
    Said(Said),
}

impl Event {
    /// The key [`news`] remembers this event under.
    pub fn key(&self) -> String {
        match self {
            Event::Red(head) => format!("ci:{head}"),
            Event::Said(said) => said.key.clone(),
        }
    }
}

/// Facts from Gitea's four `tea api` bodies: `pulls/N`, `commits/<head>/status`,
/// `pulls/N/reviews` and `issues/N/comments`.
pub fn gitea(pull: &str, status: &str, reviews: &str, comments: &str) -> Result<Facts, String> {
    let head = gitea_head(pull)?;
    // Unknown or missing states (pending, warning, "") are not red.
    let red = matches!(
        read("status", status)?.get("state").and_then(Value::text),
        Some("failure" | "error")
    );
    let mut said = Vec::new();
    for review in &list("reviews", reviews)? {
        let state = field(review, "state");
        if matches!(state.as_str(), "PENDING" | "REQUEST_REVIEW") {
            continue; // a draft nobody else can see yet, or a request naming a reviewer
        }
        said.push(item("review", review, "user", Some(state), "html_url")?);
    }
    for comment in &list("comments", comments)? {
        said.push(item("comment", comment, "user", None, "html_url")?);
    }
    Ok(Facts { head, red, said })
}

/// The head commit's sha from Gitea's `pulls/N` body: the commit whose
/// status [`gitea`] then needs.
pub fn gitea_head(pull: &str) -> Result<String, String> {
    read("pull", pull)?
        .get("head")
        .and_then(|h| h.get("sha"))
        .and_then(Value::text)
        .map(str::to_string)
        .ok_or_else(|| "pull has no head.sha".to_string())
}

/// Facts from `gh pr view N --json headRefOid,statusCheckRollup,reviews,comments`.
pub fn github(view: &str) -> Result<Facts, String> {
    let view = read("pr view", view)?;
    let head = view
        .get("headRefOid")
        .and_then(Value::text)
        .ok_or("pr view has no headRefOid")?
        .to_string();
    // Rollup items of a kind or value not named here are not red.
    let red = list_in(&view, "statusCheckRollup")?.iter().any(|check| {
        matches!(
            (
                field(check, "__typename").as_str(),
                field(check, "conclusion").as_str(),
                field(check, "state").as_str()
            ),
            (
                "CheckRun",
                "FAILURE" | "TIMED_OUT" | "CANCELLED" | "STARTUP_FAILURE",
                _
            ) | ("StatusContext", _, "FAILURE" | "ERROR")
        )
    });
    let mut said = Vec::new();
    for review in list_in(&view, "reviews")? {
        let state = field(review, "state");
        if state == "PENDING" {
            continue;
        }
        said.push(item("review", review, "author", Some(state), "url")?);
    }
    for comment in list_in(&view, "comments")? {
        said.push(item("comment", comment, "author", None, "url")?);
    }
    Ok(Facts { head, red, said })
}

/// The events in `facts` that `seen` does not hold, and the keys to remember.
///
/// `seen` of `None` is the first look at this PR: everything already there is
/// history, so nothing is news and every key is recorded. Whatever `me` wrote
/// is recorded but never news; an empty `me` is nobody. The returned keys are `seen` and every current
/// key together, never fewer.
pub fn news(
    seen: Option<&BTreeSet<String>>,
    facts: &Facts,
    me: &str,
) -> (Vec<Event>, BTreeSet<String>) {
    let mut keys = seen.cloned().unwrap_or_default();
    let mut events = Vec::new();
    let mut note = |key: String, event: Option<Event>| {
        if keys.insert(key) && seen.is_some() {
            events.extend(event);
        }
    };
    if facts.red {
        let red = Event::Red(facts.head.clone());
        note(red.key(), Some(red));
    }
    for said in &facts.said {
        let mine = !me.is_empty() && said.author.eq_ignore_ascii_case(me);
        note(said.key.clone(), (!mine).then(|| Event::Said(said.clone())));
    }
    (events, keys)
}

/// The line the agent is sent about one event on the PR at `pr_url`.
pub fn message(event: &Event, pr_url: &str) -> String {
    match event {
        Event::Red(head) => format!(
            "CI failed on your PR {pr_url} (commit {}). Look at the failing checks and fix them.",
            &head[..head.len().min(7)]
        ),
        Event::Said(said) => {
            let who = if said.author.is_empty() {
                "Someone"
            } else {
                &said.author
            };
            let what = match &said.review {
                Some(state) => format!("reviewed your PR ({state})"),
                None => "commented on your PR".to_string(),
            };
            let words = said.body.split_whitespace().collect::<Vec<_>>().join(" ");
            let quote = match words.char_indices().nth(200) {
                Some((cut, _)) => format!(": \"{}…\"", &words[..cut]),
                None if words.is_empty() => String::new(),
                None => format!(": \"{words}\""),
            };
            let link = said.url.as_deref().unwrap_or(pr_url);
            format!("{who} {what}{quote} — {link} . Look at it and respond.")
        }
    }
}

fn read(what: &str, text: &str) -> Result<Value, String> {
    json::parse(text).map_err(|e| format!("{what} is not JSON: {e:?}"))
}

fn list(what: &str, text: &str) -> Result<Vec<Value>, String> {
    match read(what, text)? {
        Value::List(items) => Ok(items),
        _ => Err(format!("{what} is not a list")),
    }
}

fn list_in<'a>(view: &'a Value, name: &str) -> Result<&'a [Value], String> {
    match view.get(name) {
        Some(Value::List(items)) => Ok(items),
        Some(Value::Null) | None => Ok(&[]),
        Some(_) => Err(format!("pr view {name} is not a list")),
    }
}

fn field(value: &Value, name: &str) -> String {
    value
        .get(name)
        .and_then(Value::text)
        .unwrap_or_default()
        .to_string()
}

fn item(
    kind: &str,
    value: &Value,
    by: &str,
    review: Option<String>,
    link: &str,
) -> Result<Said, String> {
    let id = match value.get("id") {
        Some(Value::Number(n)) if n.fract() == 0.0 => format!("{n:.0}"),
        Some(Value::Text(t)) if !t.is_empty() => t.clone(),
        _ => return Err(format!("a {kind} has no id")),
    };
    let author = value.get(by).map(|u| field(u, "login")).unwrap_or_default();
    let url = Some(field(value, link)).filter(|u| !u.is_empty());
    Ok(Said {
        key: format!("{kind}:{id}"),
        author,
        review,
        body: field(value, "body"),
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PULL: &str = r#"{"number":12,"head":{"ref":"b","sha":"abc1234def"}}"#;
    const GREEN: &str = r#"{"state":"success","statuses":[{"state":"success"}]}"#;
    const RED: &str = r#"{"state":"failure","statuses":[{"state":"failure"}]}"#;
    const REVIEW: &str = r#"[{"id":7,"user":{"login":"alex"},"state":"REQUEST_CHANGES","body":"Rename\nthis.","html_url":"https://git/p/12#r7"}]"#;
    const DRAFT: &str =
        r#"[{"id":8,"user":{"login":"alex"},"state":"PENDING","body":"hm","html_url":"u"}]"#;
    const MINE: &str = r#"[{"id":31,"user":{"login":"Agents"},"body":"Fixed.","html_url":"https://git/p/12#c31"}]"#;

    fn keys(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn gitea_head_reads_the_pull_head_sha() {
        assert_eq!(gitea_head(PULL).unwrap(), "abc1234def");
        assert!(gitea_head(r#"{"head":{}}"#).is_err());
        assert!(gitea_head("not json").is_err());
    }

    #[test]
    fn first_sight_seeds_every_key_and_says_nothing() {
        let facts = gitea(PULL, RED, REVIEW, MINE).unwrap();
        let (events, seen) = news(None, &facts, "agents");
        assert_eq!(events, vec![]);
        assert_eq!(seen, keys(&["ci:abc1234def", "review:7", "comment:31"]));
    }

    #[test]
    fn green_then_red_is_one_ci_event() {
        let (_, seen) = news(None, &gitea(PULL, GREEN, "[]", "[]").unwrap(), "agents");
        assert_eq!(seen, keys(&[]));
        let (events, seen) = news(
            Some(&seen),
            &gitea(PULL, RED, "[]", "[]").unwrap(),
            "agents",
        );
        assert_eq!(events, vec![Event::Red("abc1234def".into())]);
        assert_eq!(seen, keys(&["ci:abc1234def"]));
    }

    #[test]
    fn a_new_review_is_one_event() {
        let (_, seen) = news(None, &gitea(PULL, GREEN, "[]", "[]").unwrap(), "agents");
        let (events, _) = news(
            Some(&seen),
            &gitea(PULL, GREEN, REVIEW, "[]").unwrap(),
            "agents",
        );
        assert_eq!(
            events,
            vec![Event::Said(Said {
                key: "review:7".into(),
                author: "alex".into(),
                review: Some("REQUEST_CHANGES".into()),
                body: "Rename\nthis.".into(),
                url: Some("https://git/p/12#r7".into()),
            })]
        );
    }

    #[test]
    fn a_seen_event_is_not_repeated() {
        let facts = gitea(PULL, RED, REVIEW, "[]").unwrap();
        let (events, seen) = news(Some(&keys(&[])), &facts, "agents");
        assert_eq!(events.len(), 2);
        let (again, kept) = news(Some(&seen), &facts, "agents");
        assert_eq!(again, vec![]);
        assert_eq!(kept, seen);
    }

    #[test]
    fn green_again_then_red_on_the_same_commit_stays_quiet() {
        let (_, seen) = news(
            Some(&keys(&[])),
            &gitea(PULL, RED, "[]", "[]").unwrap(),
            "agents",
        );
        let (_, seen) = news(
            Some(&seen),
            &gitea(PULL, GREEN, "[]", "[]").unwrap(),
            "agents",
        );
        assert_eq!(seen, keys(&["ci:abc1234def"]));
        let (events, _) = news(
            Some(&seen),
            &gitea(PULL, RED, "[]", "[]").unwrap(),
            "agents",
        );
        assert_eq!(events, vec![]);
    }

    #[test]
    fn my_own_comment_is_recorded_but_not_news() {
        let (events, seen) = news(
            Some(&keys(&[])),
            &gitea(PULL, GREEN, "[]", MINE).unwrap(),
            "agents",
        );
        assert_eq!(events, vec![]);
        assert_eq!(seen, keys(&["comment:31"]));
    }

    #[test]
    fn a_gitea_reviewer_request_is_not_a_review() {
        let asked = r#"[{"id":9,"user":{"login":"alex"},"state":"REQUEST_REVIEW","body":"","html_url":"u"}]"#;
        assert_eq!(gitea(PULL, GREEN, asked, "[]").unwrap().said, vec![]);
    }

    #[test]
    fn an_empty_me_is_nobody_not_an_author_without_a_login() {
        let anonymous = r#"[{"id":32,"body":"Hi.","html_url":"u"}]"#;
        let facts = gitea(PULL, GREEN, "[]", anonymous).unwrap();
        let (events, _) = news(Some(&keys(&[])), &facts, "");
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn a_pending_gitea_review_is_ignored() {
        assert_eq!(gitea(PULL, GREEN, DRAFT, "[]").unwrap().said, vec![]);
    }

    #[test]
    fn unreadable_json_is_refused() {
        assert_eq!(
            gitea("<html>", GREEN, "[]", "[]").unwrap_err(),
            "pull is not JSON: Malformed(0)"
        );
        assert_eq!(
            gitea(PULL, GREEN, "{}", "[]").unwrap_err(),
            "reviews is not a list"
        );
        assert_eq!(
            gitea(PULL, GREEN, r#"[{"user":{}}]"#, "[]").unwrap_err(),
            "a review has no id"
        );
        assert_eq!(github("").unwrap_err(), "pr view is not JSON: Ended");
    }

    const VIEW_REST: &str = r#""reviews":[{"id":"PRR_1","author":{"login":"alex"},"state":"COMMENTED","body":"ok"}],"comments":[{"id":"IC_2","author":{"login":"bob"},"body":"why?","url":"https://gh/p/3#c2"}]}"#;

    fn view(rollup: &str) -> String {
        format!(r#"{{"headRefOid":"fff000","statusCheckRollup":[{rollup}],{VIEW_REST}"#)
    }

    #[test]
    fn github_check_run_failure_is_red() {
        let facts = github(&view(
            r#"{"__typename":"CheckRun","status":"COMPLETED","conclusion":"FAILURE"}"#,
        ))
        .unwrap();
        assert!(facts.red);
        assert_eq!(facts.head, "fff000");
        assert_eq!(facts.said[0].key, "review:PRR_1");
        assert_eq!(facts.said[0].url, None);
        assert_eq!(facts.said[1].key, "comment:IC_2");
    }

    #[test]
    fn github_status_context_error_is_red() {
        assert!(
            github(&view(r#"{"__typename":"StatusContext","state":"ERROR"}"#))
                .unwrap()
                .red
        );
    }

    #[test]
    fn github_passing_or_pending_checks_are_not_red() {
        let rollup = r#"{"__typename":"CheckRun","status":"IN_PROGRESS","conclusion":""},{"__typename":"StatusContext","state":"SUCCESS"}"#;
        assert!(!github(&view(rollup)).unwrap().red);
    }

    #[test]
    fn messages_name_what_happened_and_where() {
        let pr = "https://git/p/12";
        assert_eq!(
            message(&Event::Red("abc1234def".into()), pr),
            "CI failed on your PR https://git/p/12 (commit abc1234). Look at the failing checks and fix them."
        );
        let review = Said {
            key: "review:PRR_1".into(),
            author: "alex".into(),
            review: Some("APPROVED".into()),
            body: "  Looks\n\ngood. ".into(),
            url: None,
        };
        assert_eq!(
            message(&Event::Said(review), pr),
            "alex reviewed your PR (APPROVED): \"Looks good.\" — https://git/p/12 . Look at it and respond."
        );
        let long = Said {
            key: "comment:1".into(),
            author: String::new(),
            review: None,
            body: "é".repeat(250),
            url: Some("https://git/p/12#c1".into()),
        };
        assert_eq!(
            message(&Event::Said(long), pr),
            format!(
                "Someone commented on your PR: \"{}…\" — https://git/p/12#c1 . Look at it and respond.",
                "é".repeat(200)
            )
        );
    }
}
