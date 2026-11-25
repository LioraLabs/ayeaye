//! Where each TuiOS agent sits: its place in the agent tree, its task card,
//! and what the board says about its work.
//!
//! The tree is TuiOS's `parent`/`root` links, read over one `list-agents`
//! answer. A link to a window that answer does not list is a closed agent: it
//! stays in the chain, marked gone, so its children keep their place.

use crate::json::{self, Value};
use crate::peer::{HostName, PaneId};
use crate::tuios::{self, Agent, Link};

/// TuiOS stops a chain at this many agents; a walk never goes further, so a
/// malformed answer with a cycle still ends.
pub const DEPTH: usize = 8;

/// One TuiOS task card, as `tuios task ls --json` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCard {
    pub id: String,
    pub session: String,
    pub title: String,
    /// todo|plan|doing|verify|review|shipped|done.
    pub stage: String,
    pub blocked: bool,
    /// The window holding it, when a pane does.
    pub holder: Option<String>,
}

/// Read `tuios task ls --json` (with or without `--all-sessions`). A card
/// without an id is skipped.
pub fn task_cards(text: &str) -> Result<Vec<TaskCard>, String> {
    let mut slot = None;
    let text_of =
        |v: &Value, name: &str| v.get(name).and_then(Value::text).unwrap_or("").to_string();
    Ok(tuios::list(text, "tasks", &mut slot)?
        .iter()
        .filter_map(|t| {
            let id = text_of(t, "id");
            (!id.is_empty()).then(|| TaskCard {
                session: text_of(t, "session"),
                title: text_of(t, "title"),
                stage: text_of(t, "stage"),
                // `null` when it is not blocked, an object when it is.
                blocked: matches!(t.get("blocked"), Some(Value::Map(_))),
                holder: t
                    .get("holder")
                    .map(|h| text_of(h, "window"))
                    .filter(|w| !w.is_empty()),
                id,
            })
        })
        .collect())
}

/// Another agent in the tree, by id; `gone` when `list-agents` no longer lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kin {
    /// `host/<window>`, the id the overview selects with.
    pub id: String,
    pub session: String,
    pub window: String,
    pub gone: bool,
}

/// A pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pr {
    pub number: u64,
    pub url: String,
    /// open|merged|closed as the source said it, when it said.
    pub state: Option<String>,
}

/// One agent's place: the tree from TuiOS, the rest from its card and the board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    pub project: Option<String>,
    pub milestone: Option<String>,
    pub ticket: Option<String>,
    pub parent: Option<Kin>,
    pub root: Option<Kin>,
    /// How many ancestors the chain shows: 0 for a top-level agent.
    pub depth: usize,
    /// Nearest first, ending at the root. A gone ancestor ends the walk (its
    /// own parent is unknown), and the root follows it when that is known.
    pub ancestors: Vec<Kin>,
    /// The other agents with the same parent; none for a top-level agent.
    pub siblings: Vec<String>,
    pub pr: Option<Pr>,
    pub task: Option<TaskCard>,
}

/// The tree part of each agent's [`Place`], in `agents`' order.
pub fn tree(host: &HostName, agents: &[Agent]) -> Vec<Place> {
    let id = |window: &str| match PaneId::new(host.clone(), window) {
        Ok(id) => id.qualified(),
        Err(_) => format!("{}/{window}", host.as_str()),
    };
    let find = |link: &Link| agents.iter().find(|a| a.window == link.window);
    let kin = |link: &Link| Kin {
        id: id(&link.window),
        session: link.session.clone(),
        window: link.window.clone(),
        gone: find(link).is_none(),
    };
    agents
        .iter()
        .map(|agent| {
            let mut ancestors: Vec<Kin> = Vec::new();
            let mut next = agent.parent.clone();
            while let Some(link) = next.take() {
                if ancestors.len() == DEPTH
                    || link.window == agent.window
                    || ancestors.iter().any(|k| k.window == link.window)
                {
                    break;
                }
                let up = kin(&link);
                next = find(&link).and_then(|a| a.parent.clone());
                ancestors.push(up);
            }
            if let Some(root) = &agent.root
                && root.window != agent.window
                && ancestors.len() < DEPTH
                && !ancestors.iter().any(|k| k.window == root.window)
            {
                ancestors.push(kin(root));
            }
            let siblings = match &agent.parent {
                Some(parent) => agents
                    .iter()
                    .filter(|a| {
                        a.window != agent.window
                            && a.parent.as_ref().is_some_and(|p| p.window == parent.window)
                    })
                    .map(|a| id(&a.window))
                    .collect(),
                None => Vec::new(),
            };
            Place {
                parent: agent.parent.as_ref().map(kin),
                root: agent.root.as_ref().map(kin),
                depth: ancestors.len(),
                ancestors,
                siblings,
                ..Place::default()
            }
        })
        .collect()
}

/// The pull request a link names: `…/pull/N` (GitHub) or `…/pulls/N` (Gitea).
pub fn pr(url: &str, state: Option<&str>) -> Option<Pr> {
    let path = url.split(['?', '#']).next()?.trim_end_matches('/');
    let (rest, number) = path.rsplit_once('/')?;
    if !(rest.ends_with("/pull") || rest.ends_with("/pulls")) {
        return None;
    }
    Some(Pr {
        number: number.parse().ok()?,
        url: url.to_string(),
        state: state.filter(|s| !s.is_empty()).map(str::to_string),
    })
}

/// The Gitea `owner/repo` out of `git remote -v`: the first fetch remote that
/// is a URL and not GitHub (TuiOS draws GitHub PRs itself).
pub fn gitea_repo(remotes: &str) -> Option<String> {
    forge_repo(remotes, false)
}

/// The GitHub `owner/repo` out of `git remote -v`: the first github.com fetch remote.
pub fn github_repo(remotes: &str) -> Option<String> {
    forge_repo(remotes, true)
}

fn forge_repo(remotes: &str, github: bool) -> Option<String> {
    remotes.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let url = words.nth(1)?;
        if words.next() != Some("(fetch)") || url.contains("github.com") != github {
            return None;
        }
        // ssh://host/o/r.git, https://host/o/r, or scp-style git@host:o/r.git.
        let path = match url.split_once("://") {
            Some((_, rest)) => rest.split_once('/')?.1,
            None => url.split_once(':')?.1,
        };
        let path = path.trim_end_matches('/').trim_end_matches(".git");
        let (owner, repo) = path.rsplit_once('/')?;
        let owner = owner.rsplit('/').next()?;
        (!owner.is_empty() && !repo.is_empty()).then(|| format!("{owner}/{repo}"))
    })
}

/// The newest PR `tea pr ls --state all --fields index,state,url,head -o json`
/// lists for `branch`: its url and state (open|merged|closed). A state tea
/// never documented is no answer rather than a guess.
pub fn branch_pr(text: &str, branch: &str) -> Option<(String, String)> {
    let Ok(Value::List(prs)) = json::parse(text) else {
        return None;
    };
    let field = |v: &Value, name: &str| v.get(name).and_then(Value::text).map(str::to_string);
    prs.iter()
        .filter(|v| field(v, "head").as_deref() == Some(branch))
        .filter_map(|v| {
            let index: u64 = field(v, "index")?.parse().ok()?;
            let state = field(v, "state")?;
            matches!(state.as_str(), "open" | "merged" | "closed").then_some((
                index,
                field(v, "url")?,
                state,
            ))
        })
        .max_by_key(|(index, _, _)| *index)
        .map(|(_, url, state)| (url, state))
}

/// The `/api/prs` body of a conversation with no PR.
pub const NO_PRS: &str = r#"{"prs":[]}"#;

/// Every repo a transcript links a pull request of, first mention first, as
/// (on GitHub, `owner/repo`): a conversation opens PRs outside its own checkout.
pub fn linked_pr_repos(transcript: &str) -> Vec<(bool, String)> {
    let mut found: Vec<(bool, String)> = Vec::new();
    for (at, _) in transcript.match_indices("https://") {
        let url = &transcript[at + "https://".len()..];
        let end = url
            .find(|c: char| !(c.is_ascii_alphanumeric() || "-._~/:%".contains(c)))
            .unwrap_or(url.len());
        let mut parts = url[..end].split('/');
        let (Some(host), Some(owner), Some(repo), Some(kind), Some(number)) =
            (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if !matches!(kind, "pull" | "pulls")
            || !number.starts_with(|c: char| c.is_ascii_digit())
            || owner.is_empty()
            || repo.is_empty()
        {
            continue;
        }
        let entry = (host == "github.com", format!("{owner}/{repo}"));
        if !found.contains(&entry) {
            found.push(entry);
        }
    }
    found
}

/// Every PR a conversation has had, as the `/api/prs` body (newest first):
/// of the PRs `tea pr ls --fields index,state,url,head,title -o json` lists,
/// those whose URL the transcript names, and the checkout's (`here`) PR for
/// the branch checked out now. `elsewhere` are other repos' listings, which
/// count only by name: their heads are not this checkout's branches.
pub fn conversation_prs(
    here: &str,
    elsewhere: &[String],
    transcript: &str,
    branch: Option<&str>,
) -> String {
    let Ok(Value::List(mut prs)) = json::parse(here) else {
        return NO_PRS.to_string();
    };
    let ours = prs.len();
    for listed in elsewhere {
        if let Ok(Value::List(more)) = json::parse(listed) {
            prs.extend(more);
        }
    }
    let field = |v: &Value, name: &str| v.get(name).and_then(Value::text).unwrap_or("").to_string();
    // `…/pulls/2` must not count as named by `…/pulls/20`.
    let named = |url: &str| {
        !url.is_empty()
            && transcript.match_indices(url).any(|(at, _)| {
                !transcript[at + url.len()..].starts_with(|c: char| c.is_ascii_digit())
            })
    };
    let mut kept: Vec<(u64, String)> = prs
        .iter()
        .enumerate()
        .filter(|(i, v)| {
            named(&field(v, "url"))
                || (*i < ours && branch.is_some() && field(v, "head") == branch.unwrap_or(""))
        })
        .map(|(_, v)| v)
        .filter_map(|v| {
            let number: u64 = field(v, "index").parse().ok()?;
            Some((
                number,
                format!(
                    r#"{{"number":{number},"url":{},"state":{},"title":{}}}"#,
                    json::string(&field(v, "url")),
                    json::string(&field(v, "state")),
                    json::string(&field(v, "title")),
                ),
            ))
        })
        .collect();
    kept.sort_by(|a, b| b.0.cmp(&a.0));
    format!(
        r#"{{"prs":[{}]}}"#,
        kept.into_iter()
            .map(|(_, o)| o)
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// The agent meta keys that hold a PR's url and state.
pub const PR: &str = "pr";
pub const PR_STATE: &str = "pr_state";

/// The `set-agent-meta` pairs that bring an agent's meta to this PR, or `None`
/// when its meta already says it: the feed writes once per change. TuiOS
/// keeps 80 characters of a value, so that is what is compared.
pub fn pr_meta_change(meta: &[(String, String)], url: &str, state: &str) -> Option<[String; 2]> {
    let kept = |text: &str| text.chars().take(80).collect::<String>();
    let has = |key: &str, want: &str| meta.iter().any(|(k, v)| k == key && *v == kept(want));
    (!(has(PR, url) && has(PR_STATE, state)))
        .then(|| [format!("{PR}={url}"), format!("{PR_STATE}={state}")])
}

/// The ticket key a card title starts with ("AYEAYE-188: …" or "AYEAYE-188 …").
pub fn ticket_in(title: &str) -> Option<&str> {
    let word = title.split([' ', ':']).next()?;
    crate::board::is_issue_key(word).then_some(word)
}

/// The key and milestone out of `cliban issue current|show --json`.
pub fn issue(text: &str) -> Option<(String, Option<String>)> {
    let value = json::parse(text).ok()?;
    let key = value.get("key")?.text()?.to_string();
    let milestone = value
        .get("milestone")
        .and_then(Value::text)
        .map(str::to_string);
    Some((key, milestone))
}

/// The open card Start should claim for `key`: it names the ticket, nobody
/// holds it, it is not blocked, and it is not finished.
pub fn card_to_start<'a>(cards: &'a [TaskCard], key: &str) -> Option<&'a TaskCard> {
    cards.iter().find(|card| {
        ticket_in(&card.title) == Some(key)
            && card.holder.is_none()
            && !card.blocked
            && !matches!(card.stage.as_str(), "done" | "shipped")
    })
}

/// Each distinct (project, milestone) among `agents` (place, cwd) with the cwd of
/// the shallowest agent in it, first on a tie. No milestone, no pair.
pub fn ready_pairs<'a>(
    agents: impl Iterator<Item = (&'a Place, &'a str)>,
) -> Vec<(String, String, String)> {
    let mut found: Vec<(String, String, String, usize)> = Vec::new();
    for (place, cwd) in agents {
        let (Some(project), Some(milestone)) = (&place.project, &place.milestone) else {
            continue;
        };
        if cwd.is_empty() {
            continue;
        }
        match found
            .iter_mut()
            .find(|f| (&f.0, &f.1) == (project, milestone))
        {
            Some(f) if place.depth < f.3 => (f.2, f.3) = (cwd.to_string(), place.depth),
            Some(_) => {}
            None => found.push((
                project.clone(),
                milestone.clone(),
                cwd.to_string(),
                place.depth,
            )),
        }
    }
    found.into_iter().map(|(p, m, d, _)| (p, m, d)).collect()
}

/// The project a ticket key belongs to: its prefix.
pub fn project_of(key: &str) -> Option<&str> {
    key.split_once('-').map(|(project, _)| project)
}

fn named(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_string(), json::string)
}

fn kin_object(kin: &Kin) -> String {
    format!(
        "{{\"id\":{},\"session\":{},\"window\":{},\"gone\":{}}}",
        json::string(&kin.id),
        json::string(&kin.session),
        json::string(&kin.window),
        kin.gone
    )
}

fn list(items: impl Iterator<Item = String>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(","))
}

/// The overview's `tree` member for one agent.
pub fn object(place: &Place) -> String {
    let kin = |k: &Option<Kin>| k.as_ref().map_or_else(|| "null".to_string(), kin_object);
    let pr = place.pr.as_ref().map_or_else(
        || "null".to_string(),
        |pr| {
            format!(
                "{{\"number\":{},\"url\":{},\"state\":{}}}",
                pr.number,
                json::string(&pr.url),
                named(pr.state.as_deref())
            )
        },
    );
    let task = place.task.as_ref().map_or_else(
        || "null".to_string(),
        |t| {
            format!(
                "{{\"id\":{},\"session\":{},\"stage\":{},\"blocked\":{}}}",
                json::string(&t.id),
                json::string(&t.session),
                json::string(&t.stage),
                t.blocked
            )
        },
    );
    format!(
        concat!(
            "{{\"project\":{},\"milestone\":{},\"ticket\":{},\"parent\":{},\"root\":{},",
            "\"depth\":{},\"ancestors\":{},\"siblings\":{},\"pr\":{},\"task\":{}}}"
        ),
        named(place.project.as_deref()),
        named(place.milestone.as_deref()),
        named(place.ticket.as_deref()),
        kin(&place.parent),
        kin(&place.root),
        place.depth,
        list(place.ancestors.iter().map(kin_object)),
        list(place.siblings.iter().map(|s| json::string(s))),
        pr,
        task,
    )
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_conversation_has_every_pr_its_transcript_names_and_its_branch_pr() {
        let listed = r#"[
          {"index":"20","state":"open","url":"https://g/o/r/pulls/20","head":"other","title":"Twenty"},
          {"index":"3","state":"open","url":"https://g/o/r/pulls/3","head":"mine","title":"Three"},
          {"index":"2","state":"merged","url":"https://g/o/r/pulls/2","head":"old","title":"Two"},
          {"index":"1","state":"merged","url":"https://g/o/r/pulls/1","head":"older","title":"One"}
        ]"#;
        let transcript = "opened https://g/o/r/pulls/2\nsee https://g/o/r/pulls/20x? no: https://g/o/r/pulls/200";
        let body = conversation_prs(listed, &[], transcript, Some("mine"));
        let v = json::parse(&body).unwrap();
        let Some(Value::List(prs)) = v.get("prs") else {
            panic!("{body}")
        };
        let numbers: Vec<_> = prs.iter().map(|p| p.get("number").cloned()).collect();
        assert_eq!(
            numbers,
            [
                Some(Value::Number(20.0)),
                Some(Value::Number(3.0)),
                Some(Value::Number(2.0))
            ],
            "{body}"
        );
        assert_eq!(prs[2].get("title").and_then(Value::text), Some("Two"));
        assert_eq!(conversation_prs("not json", &[], "", None), NO_PRS);
    }

    #[test]
    fn a_conversation_has_the_prs_it_opened_in_other_repos() {
        let here = r#"[{"index":"4","state":"open","url":"https://g/o/here/pulls/4","head":"main","title":"Ours"}]"#;
        let there = r#"[
          {"index":"7","state":"open","url":"https://g/o/there/pulls/7","head":"main","title":"Theirs"},
          {"index":"8","state":"open","url":"https://g/o/there/pulls/8","head":"main","title":"Unnamed"}
        ]"#;
        let transcript = r#"{"text":"PR: https://g/o/there/pulls/7\n"}"#;
        let body = conversation_prs(here, &[there.to_string()], transcript, Some("main"));
        let v = json::parse(&body).unwrap();
        let Some(Value::List(prs)) = v.get("prs") else {
            panic!("{body}")
        };
        let titles: Vec<_> = prs.iter().filter_map(|p| p.get("title").and_then(Value::text)).collect();
        // #8 shares the branch name, but `main` is this checkout's branch, not theirs.
        assert_eq!(titles, ["Theirs", "Ours"], "{body}");
    }

    #[test]
    fn repos_a_transcript_links_prs_of() {
        // As a JSONL transcript stores them: escaped newlines and OSC 8 links.
        let transcript = r#"opened https://git.gilbert.haus/lioralabs/cliban/pulls/7\n again \u001b]8;;https://git.gilbert.haus/lioralabs/cliban/pulls/7\u001b\\ and https://github.com/o/r/pull/12/files, not https://github.com/o/r/issues/3 nor https://g/o/r/pulls/ or https://g/o"#;
        assert_eq!(
            linked_pr_repos(transcript),
            [(false, "lioralabs/cliban".to_string()), (true, "o/r".to_string())]
        );
    }
    use super::*;

    fn tcard(title: &str, stage: &str, blocked: bool, holder: Option<&str>) -> TaskCard {
        TaskCard {
            id: "t3".into(),
            session: "s".into(),
            title: title.into(),
            stage: stage.into(),
            blocked,
            holder: holder.map(str::to_string),
        }
    }

    #[test]
    fn start_claims_only_an_open_unheld_card_for_the_key() {
        let cards = vec![
            tcard("X-1: held", "doing", false, Some("w")),
            tcard("X-1: blocked", "todo", true, None),
            tcard("X-1: done", "done", false, None),
            tcard("X-1: shipped", "shipped", false, None),
            tcard("X-2: other", "todo", false, None),
        ];
        assert_eq!(card_to_start(&cards, "X-1"), None);
        let mut cards = cards;
        cards.push(tcard("X-1: open", "plan", false, None));
        assert_eq!(card_to_start(&cards, "X-1").unwrap().title, "X-1: open");
        assert_eq!(card_to_start(&cards, "X-3"), None);
    }

    #[test]
    fn ready_pairs_take_the_shallowest_agents_dir() {
        let at = |m: Option<&str>, depth| Place {
            project: Some("X".into()),
            milestone: m.map(str::to_string),
            depth,
            ..Place::default()
        };
        let (deep, root, none) = (at(Some("M"), 2), at(Some("M"), 0), at(None, 0));
        let pairs = ready_pairs([(&deep, "/deep"), (&root, "/root"), (&none, "/n")].into_iter());
        assert_eq!(pairs, vec![("X".into(), "M".into(), "/root".into())]);
    }

    const CARDS: &str = include_str!("../../../tests/fixtures/tuios/task-ls.json");

    fn host() -> HostName {
        HostName::new("desk").unwrap()
    }

    /// A window uuid whose last group is `n`.
    fn w(n: u32) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }

    fn link(n: u32) -> Link {
        Link {
            session: "s".into(),
            window: w(n),
        }
    }

    fn agent(n: u32, parent: Option<u32>, root: Option<u32>) -> Agent {
        Agent {
            window: w(n),
            session: "s".into(),
            name: format!("a{n}"),
            state: "idle".into(),
            last_state: String::new(),
            blocked_by: String::new(),
            needs_you: false,
            ready: true,
            message: String::new(),
            cwd: String::new(),
            harness: "claude-code".into(),
            agent_session_id: None,
            parent: parent.map(link),
            root: root.map(link),
            meta: vec![],
            focused: false,
            toolbound: false,
        }
    }

    fn windows(kin: &[Kin]) -> Vec<(String, bool)> {
        kin.iter().map(|k| (k.window.clone(), k.gone)).collect()
    }

    #[test]
    fn reads_held_and_blocked_cards() {
        let cards = task_cards(CARDS).unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].id, "t1");
        assert!(cards[0].blocked);
        assert_eq!(cards[0].stage, "doing");
        assert_eq!(cards[1].id, "t2");
        assert!(!cards[1].blocked);
        assert_eq!(
            cards[1].holder.as_deref(),
            Some("f0eea839-0948-4bad-860f-618a369b6678")
        );
        assert!(task_cards(r#"{"success":false,"message":"no"}"#).is_err());
        assert!(
            task_cards(r#"{"tasks":[{"id":"","stage":"todo"}]}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn top_level_agents_have_no_ancestors_or_siblings() {
        let places = tree(&host(), &[agent(1, None, None), agent(2, None, None)]);
        assert_eq!(places[0], Place::default());
        assert_eq!(places[1], Place::default());
    }

    #[test]
    fn children_know_parent_root_depth_and_siblings() {
        let agents = [
            agent(1, None, None),
            agent(2, Some(1), Some(1)),
            agent(3, Some(1), Some(1)),
            agent(4, Some(2), Some(1)),
        ];
        let places = tree(&host(), &agents);
        assert_eq!(places[1].siblings, vec![format!("desk/{}", w(3))]);
        assert_eq!(places[2].siblings, vec![format!("desk/{}", w(2))]);
        assert_eq!(places[3].depth, 2);
        assert_eq!(
            windows(&places[3].ancestors),
            vec![(w(2), false), (w(1), false)]
        );
        assert_eq!(
            places[3].parent.as_ref().unwrap().id,
            format!("desk/{}", w(2))
        );
        assert_eq!(places[3].root.as_ref().unwrap().window, w(1));
        assert!(places[3].siblings.is_empty());
    }

    #[test]
    fn a_closed_parent_stays_in_the_chain_marked_gone() {
        // 2 closed; 3 and 4 were its children, under root 1.
        let agents = [
            agent(1, None, None),
            agent(3, Some(2), Some(1)),
            agent(4, Some(2), Some(1)),
        ];
        let places = tree(&host(), &agents);
        let child = &places[1];
        assert!(child.parent.as_ref().unwrap().gone);
        assert!(!child.root.as_ref().unwrap().gone);
        assert_eq!(windows(&child.ancestors), vec![(w(2), true), (w(1), false)]);
        assert_eq!(child.depth, 2);
        assert_eq!(child.siblings, vec![format!("desk/{}", w(4))]);
    }

    #[test]
    fn an_eight_deep_chain_is_walked_whole() {
        // 1 is the root; 8 has seven ancestors: the eighth agent of the chain.
        let agents: Vec<Agent> = (1..=8)
            .map(|n| agent(n, (n > 1).then(|| n - 1), (n > 1).then_some(1)))
            .collect();
        let places = tree(&host(), &agents);
        let deepest = &places[7];
        assert_eq!(deepest.depth, 7);
        assert_eq!(
            windows(&deepest.ancestors),
            (1..=7).rev().map(|n| (w(n), false)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_cycle_ends_the_walk() {
        let agents = [agent(1, Some(2), None), agent(2, Some(1), None)];
        let places = tree(&host(), &agents);
        assert_eq!(windows(&places[0].ancestors), vec![(w(2), false)]);
    }

    #[test]
    fn pull_request_links() {
        let gitea = pr(
            "https://git.gilbert.haus/alex/ayeaye/pulls/12",
            Some("open"),
        )
        .unwrap();
        assert_eq!((gitea.number, gitea.state.as_deref()), (12, Some("open")));
        assert_eq!(
            pr("https://github.com/o/r/pull/7/", None).unwrap().number,
            7
        );
        assert_eq!(pr("https://github.com/o/r/issues/7", None), None);
        assert_eq!(pr("not a link", None), None);
    }

    #[test]
    fn ticket_keys_in_card_titles() {
        assert_eq!(
            ticket_in("AYEAYE-188: Each agent knows"),
            Some("AYEAYE-188")
        );
        assert_eq!(ticket_in("CLI-7 add retry"), Some("CLI-7"));
        assert_eq!(ticket_in("card two"), None);
        assert_eq!(
            issue(r#"{"key":"AYEAYE-188","milestone":"AyeAye on TuiOS","x":1}"#),
            Some(("AYEAYE-188".into(), Some("AyeAye on TuiOS".into())))
        );
        assert_eq!(
            issue(r#"{"key":"A-1","milestone":null}"#),
            Some(("A-1".into(), None))
        );
        assert_eq!(issue("no issue"), None);
        assert_eq!(project_of("AYEAYE-188"), Some("AYEAYE"));
    }

    #[test]
    fn the_object_names_every_field() {
        let agents = [agent(1, None, None), agent(2, Some(1), Some(1))];
        let mut place = tree(&host(), &agents).remove(1);
        place.project = Some("AYEAYE".into());
        place.ticket = Some("AYEAYE-188".into());
        place.pr = pr("https://g/o/r/pulls/3", None);
        place.task = task_cards(CARDS).unwrap().pop();
        let v = json::parse(&object(&place)).unwrap();
        for name in [
            "project",
            "milestone",
            "ticket",
            "parent",
            "root",
            "depth",
            "ancestors",
            "siblings",
            "pr",
            "task",
        ] {
            assert!(v.get(name).is_some(), "{name}");
        }
        assert_eq!(v.get("milestone"), Some(&Value::Null));
        assert_eq!(v.get("depth"), Some(&Value::Number(1.0)));
        assert_eq!(
            v.get("pr").unwrap().get("number"),
            Some(&Value::Number(3.0))
        );
        assert_eq!(
            v.get("task").unwrap().get("stage").and_then(Value::text),
            Some("doing")
        );
        assert_eq!(
            v.get("parent").unwrap().get("id").and_then(Value::text),
            Some(format!("desk/{}", w(1)).as_str())
        );
    }

    #[test]
    fn the_gitea_repo_is_the_first_fetch_remote_off_github() {
        let remotes = "gitea\tssh://gitea/lioralabs/ayeaye.git (fetch)\n\
                       gitea\tno_push (push)\n\
                       origin\thttps://github.com/LioraLabs/ayeaye.git (fetch)\n";
        assert_eq!(gitea_repo(remotes).as_deref(), Some("lioralabs/ayeaye"));
        assert_eq!(
            gitea_repo("o\tgit@git.gilbert.haus:ppu.toys/ppu.toys.git (fetch)\n").as_deref(),
            Some("ppu.toys/ppu.toys")
        );
        assert_eq!(
            gitea_repo("o\thttps://git.gilbert.haus/sandbox/brocard/ (fetch)\n").as_deref(),
            Some("sandbox/brocard")
        );
        assert_eq!(
            gitea_repo("origin\thttps://github.com/a/b.git (fetch)\n"),
            None
        );
        assert_eq!(gitea_repo("local\t/srv/repo (fetch)\n"), None);
        assert_eq!(gitea_repo(""), None);
    }

    #[test]
    fn the_github_repo_is_the_first_github_fetch_remote() {
        let remotes = "gitea\tssh://gitea/lioralabs/ayeaye.git (fetch)\n\
                       origin\thttps://github.com/LioraLabs/ayeaye.git (fetch)\n\
                       work\tgit@github.com:acme/api.git (fetch)\n";
        assert_eq!(github_repo(remotes).as_deref(), Some("LioraLabs/ayeaye"));
        assert_eq!(
            github_repo("o\tgit@github.com:acme/api.git (fetch)\n").as_deref(),
            Some("acme/api")
        );
        assert_eq!(github_repo("o\tssh://gitea/o/r.git (fetch)\n"), None);
    }

    #[test]
    fn the_branch_pr_is_the_newest_with_that_head_and_a_known_state() {
        let tea = r#"[
            {"index":"3","state":"closed","url":"https://g/o/r/pulls/3","head":"b"},
            {"index":"7","state":"merged","url":"https://g/o/r/pulls/7","head":"b"},
            {"index":"9","state":"open","url":"https://g/o/r/pulls/9","head":"other"},
            {"index":"11","state":"draft?","url":"https://g/o/r/pulls/11","head":"b"}
        ]"#;
        assert_eq!(
            branch_pr(tea, "b"),
            Some(("https://g/o/r/pulls/7".into(), "merged".into()))
        );
        assert_eq!(branch_pr(tea, "none"), None);
        assert_eq!(branch_pr("[]", "b"), None);
        assert_eq!(branch_pr("Error: not found", "b"), None);
    }

    #[test]
    fn meta_is_written_only_when_it_differs() {
        let url = "https://g/o/r/pulls/7";
        let meta = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let want = Some([format!("pr={url}"), "pr_state=open".to_string()]);
        assert_eq!(pr_meta_change(&meta(&[]), url, "open"), want);
        assert_eq!(
            pr_meta_change(&meta(&[("pr", url), ("pr_state", "open")]), url, "open"),
            None
        );
        assert_eq!(
            pr_meta_change(&meta(&[("pr", url), ("pr_state", "open")]), url, "merged"),
            Some([format!("pr={url}"), "pr_state=merged".to_string()])
        );
        assert_eq!(
            pr_meta_change(
                &meta(&[("pr", "https://g/o/r/pulls/3"), ("pr_state", "open")]),
                url,
                "open"
            ),
            want
        );
        let long = format!("https://g/{}/pulls/7", "o".repeat(90));
        let stored = meta(&[("pr", &long[..80]), ("pr_state", "open")]);
        assert_eq!(pr_meta_change(&stored, &long, "open"), None);
    }
}
