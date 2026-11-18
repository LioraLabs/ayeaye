//! Butler's router, the deterministic half: which targets could an utterance
//! be naming, and which intents may it be asking for.
//!
//! An utterance and the turns before it go in; the few targets worth asking a
//! model about come out, scored. Targets are only what the enumerator supplies:
//! an id, a kind and a label. The rules are the ones the eval harness in
//! `scripts/butler-eval.py` scores, and the golden fixture under
//! `tests/fixtures` keeps this port and that script saying the same thing.

/// Something an utterance can name, as the enumerator describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// `kind:tail`, e.g. `project:AYEAYE`.
    pub id: String,
    /// What sort of thing it is: project, milestone, issue, pane, ...
    pub kind: String,
    /// How it reads aloud and on screen.
    pub label: String,
}

impl Target {
    /// `Name (project KEY)`, as the eval harness describes a project.
    pub fn project(key: &str, name: &str) -> Target {
        Target {
            id: format!("project:{key}"),
            kind: "project".into(),
            label: format!("{name} (project {key})"),
        }
    }

    /// `Name milestone of ProjectName`, id `milestone:KEY/Name`.
    pub fn milestone(key: &str, name: &str, project_name: &str) -> Target {
        Target {
            id: format!("{MILESTONE}:{key}/{name}"),
            kind: MILESTONE.into(),
            label: format!("{name} milestone of {project_name}"),
        }
    }

    /// `KEY-N (status): title`.
    pub fn issue(key: &str, status: &str, title: &str) -> Target {
        Target {
            id: format!("issue:{key}"),
            kind: "issue".into(),
            label: format!("{key} ({status}): {title}"),
        }
    }

    /// `checkout ~/dev/name`.
    pub fn checkout(name: &str) -> Target {
        Target {
            id: format!("{CHECKOUT}:{name}"),
            kind: CHECKOUT.into(),
            label: format!("checkout ~/dev/{name}"),
        }
    }

    /// `pane:session:window`, with `@host` on a satellite's pane, where `window`
    /// is the agent's TuiOS window id; labelled `what name in session session`,
    /// plus `, on host` for a satellite. `what` is e.g. `claude agent`, and
    /// `name` the agent's TuiOS name (empty when it has none).
    pub fn pane(host: Option<&str>, session: &str, name: &str, window: &str, what: &str) -> Target {
        let (at, on) = match host {
            Some(host) => (format!("@{host}"), format!(", on {host}")),
            None => (String::new(), String::new()),
        };
        let name = if name.is_empty() {
            String::new()
        } else {
            format!(" {name}")
        };
        Target {
            id: format!("{PANE}:{session}:{window}{at}"),
            kind: PANE.into(),
            label: format!("{what}{name} in {session} session{on}"),
        }
    }

    /// `name service`, a service the homelab runs.
    pub fn service(name: &str) -> Target {
        Target {
            id: format!("{SERVICE}:{name}"),
            kind: SERVICE.into(),
            label: format!("{name} service"),
        }
    }

    /// `host name`, a machine ayeaye knows.
    pub fn host(name: &str) -> Target {
        Target {
            id: format!("{HOST}:{name}"),
            kind: HOST.into(),
            label: format!("host {name}"),
        }
    }

    /// The part of the id after its first colon.
    pub fn tail(&self) -> &str {
        self.id.split_once(':').map_or("", |(_, t)| t)
    }
}

/// One thing the router can decide the user wants.
#[derive(Debug)]
pub struct Intent {
    /// The name the router answers with.
    pub name: &'static str,
    /// What it means, for the model choosing between intents.
    pub description: &'static str,
    /// Sample utterances.
    pub examples: &'static [&'static str],
    /// The kinds of target it may name; empty when it names none.
    pub target_kinds: &'static [&'static str],
}

/// The intent called `name`.
pub fn intent(name: &str) -> Option<&'static Intent> {
    INTENTS.iter().find(|i| i.name == name)
}

/// How an intent is named aloud when Butler asks "X, or Y?". The descriptions
/// are written for the router and read badly as speech. `None` for a name the
/// catalog does not hold.
pub fn asked(name: &str) -> Option<&'static str> {
    Some(match name {
        "status" => "a status update",
        NEEDS_ME => "what's waiting on you",
        AGENT_RECAP => "a recap of an agent",
        "crew" => "an agent's helpers",
        TELL_AGENT => "a message to an agent",
        WHAT_CHANGED => "what changed lately",
        SPAWN_AGENT => "starting an agent",
        MOVE_ISSUE => "moving a ticket",
        CAPTURE_ISSUE => "a new ticket",
        BLOG_IDEA => "a blog idea",
        DROP => "your clipboard or a drop",
        PUSH_PHONE => "sending to your phone",
        SCHEDULE => "a reminder",
        FLEET_HEALTH => "whether the homelab is up",
        HOMELAB_ACTION => "a homelab action",
        FIND_ISSUES => "a list of tickets",
        EDIT_ISSUE => "changing a ticket",
        "agents" => "a list of your agents",
        ANSWER_PROMPT => "answering an agent's prompt",
        STOP_AGENT => "closing an agent",
        CLEAN_UP => "a clean-up",
        CANCEL => "stopping",
        OUT_OF_SCOPE => "something I can't do",
        "choose" => "picking one of the options",
        LAST_ANSWER => "more about my last answer",
        _ => return None,
    })
}

/// The target kind (and cliban noun) for a milestone.
pub const MILESTONE: &str = "milestone";
/// The target kind for a directory under the checkouts root.
pub const CHECKOUT: &str = "checkout";
/// The target kind for an agent or shell pane, on any host.
pub const PANE: &str = "pane";
/// The target kind for a homelab service.
pub const SERVICE: &str = "service";
/// The target kind for a machine.
pub const HOST: &str = "host";
/// The intent for what is waiting on the user.
pub const NEEDS_ME: &str = "needs_me";
/// The intent for a recap of one agent.
pub const AGENT_RECAP: &str = "agent_recap";
/// The intent for what changed lately.
pub const WHAT_CHANGED: &str = "what_changed";
/// The intent for a list of tickets, projects or milestones.
pub const FIND_ISSUES: &str = "find_issues";
/// The intent for whether the homelab is up.
pub const FLEET_HEALTH: &str = "fleet_health";
/// The intent for what Butler has no verb for.
pub const OUT_OF_SCOPE: &str = "out_of_scope";
/// The intent for saving a blog idea.
pub const BLOG_IDEA: &str = "blog_idea";
/// The intent for reading the clipboard or a paste drop.
pub const DROP: &str = "drop";
/// The intent for sending a short note to the user's phone and devices.
pub const PUSH_PHONE: &str = "push_phone";
/// The intent for reminders and scheduled jobs.
pub const SCHEDULE: &str = "schedule";
/// The intent for sending a message to one agent pane.
pub const TELL_AGENT: &str = "tell_agent";
/// The intent for starting an agent in a checkout with a task.
pub const SPAWN_AGENT: &str = "spawn_agent";
/// The intent for a restart, cook action or runbook on the homelab.
pub const HOMELAB_ACTION: &str = "homelab_action";
/// The intent for moving one issue to another status.
pub const MOVE_ISSUE: &str = "move_issue";
/// The intent for changing one thing on an issue other than its status.
pub const EDIT_ISSUE: &str = "edit_issue";
/// The intent for making a backlog ticket from what was said.
pub const CAPTURE_ISSUE: &str = "capture_issue";
/// The intent for closing one agent pane.
pub const STOP_AGENT: &str = "stop_agent";
/// The intent for stopping or dropping what is pending.
pub const CANCEL: &str = "cancel";
/// The intent for clearing out idle agents, merged branches and their worktrees.
pub const CLEAN_UP: &str = "clean_up";
/// The intent for answering an agent's prompt or pressing a key in its pane.
pub const ANSWER_PROMPT: &str = "answer_prompt";
/// The intent for a question about Butler's own previous answer.
pub const LAST_ANSWER: &str = "last_answer";

const STOP: &[&str] = &[
    "a", "an", "and", "the", "of", "to", "in", "on", "at", "for", "is", "it", "its", "my", "me",
    "i", "we", "you", "that", "this", "these", "those", "what", "whats", "how", "hows", "where",
    "wheres", "who", "when", "which", "do", "does", "did", "can", "could", "would", "should",
    "will", "please", "just", "now", "with", "about", "up", "out", "back", "from", "by", "be",
    "are", "was", "any", "some", "there", "then", "than", "so", "as", "or", "but", "not", "no",
    "s",
];

/// The value of a spoken number word.
fn num_word(t: &str) -> Option<u64> {
    const SMALL: &[&str] = &[
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: &[&str] = &[
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if t == "oh" {
        return Some(0);
    }
    SMALL
        .iter()
        .position(|w| *w == t)
        .or_else(|| TENS.iter().position(|w| *w == t).map(|i| 20 + 10 * i))
        .map(|v| v as u64)
}

/// Lowercase tokens (runs of letters or of digits), with spoken numbers folded
/// into one digit-string token: "one twenty seven" is "127".
pub fn normalise(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut toks: Vec<&str> = Vec::new();
    let mut start = None;
    let mut digit = false;
    for (i, c) in lower.char_indices() {
        let kind = if c.is_ascii_lowercase() {
            Some(false)
        } else if c.is_ascii_digit() {
            Some(true)
        } else {
            None
        };
        if let Some(s) = start {
            if kind != Some(digit) {
                toks.push(&lower[s..i]);
                start = None;
            }
        }
        if start.is_none() && kind.is_some() {
            start = Some(i);
            digit = kind == Some(true);
        }
    }
    if let Some(s) = start {
        toks.push(&lower[s..]);
    }

    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let a_hundred = toks[i] == "a" && toks.get(i + 1) == Some(&"hundred");
        if (num_word(toks[i]).is_none() || toks[i] == "oh") && !a_hundred {
            out.push(toks[i].to_string());
            i += 1;
            continue;
        }
        let mut groups: Vec<u64> = Vec::new();
        while i < toks.len() {
            let t = toks[i];
            let nxt = toks.get(i + 1).copied().unwrap_or("");
            if t == "a" && nxt == "hundred" {
                groups.push(1);
            } else if t == "hundred" && !groups.is_empty() {
                let last = groups.len() - 1;
                groups[last] = groups[last].saturating_mul(100);
            } else if t == "and"
                && groups.last().is_some_and(|g| *g >= 100 && g % 100 == 0)
                && num_word(nxt).is_some()
            {
                // "a hundred and eighteen": the "and" is absorbed.
            } else if let Some(v) = num_word(t) {
                let rest = groups.last().map(|g| (g % 100) as i64).unwrap_or(-1);
                let hund = groups.last().is_some_and(|g| *g >= 100);
                let tens = rest >= 20 && rest % 10 == 0;
                if !groups.is_empty()
                    && ((v < 10 && v != 0 && (tens || (hund && rest == 0)))
                        || ((10..100).contains(&v) && hund && rest == 0))
                {
                    let last = groups.len() - 1;
                    groups[last] += v;
                } else {
                    groups.push(v);
                }
            } else {
                break;
            }
            i += 1;
        }
        out.push(groups.iter().map(u64::to_string).collect());
    }
    out
}

/// A sound-alike key: "imitch" and "immich" share one.
pub fn phonetic(word: &str) -> String {
    let lower = word.to_lowercase();
    let w: String = lower
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    let w = w.replace("tch", "ch");
    let mut chars = w.chars();
    let mut key = String::new();
    key.extend(chars.next());
    for c in chars {
        let c = match c {
            'b' | 'p' => 'p',
            'd' | 't' => 't',
            'c' | 'g' | 'k' | 'q' => 'k',
            'f' | 'v' => 'f',
            's' | 'z' | 'x' => 's',
            'm' | 'n' => 'n',
            'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'h' | 'w' => continue,
            c => c,
        };
        if !key.ends_with(c) {
            key.push(c);
        }
    }
    key
}

/// The spoken names a target answers to.
fn candidate_names(t: &Target) -> Vec<String> {
    let tail = t.tail();
    let after = |s: &str, sep: &str| {
        s.split_once(sep)
            .map_or(s.to_string(), |(_, r)| r.to_string())
    };
    match t.kind.as_str() {
        "project" => vec![
            tail.to_string(),
            t.label.split(" (project").next().unwrap_or("").to_string(),
        ],
        MILESTONE => vec![after(tail, "/")],
        "issue" => vec![tail.to_string(), after(&t.label, "): ")],
        "pane" => vec![
            tail.split(':').next().unwrap_or("").to_string(),
            t.label
                .rsplit_once("~/")
                .map_or("", |(_, r)| r.rsplit('/').next().unwrap_or(""))
                .to_string(),
        ],
        _ => vec![tail.to_string()],
    }
}

/// Ratcliff/Obershelp similarity, the same as Python's
/// `difflib.SequenceMatcher(None, a, b).ratio()`.
pub fn ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let mut matched = 0;
    let mut queue = vec![(0, a.len(), 0, b.len())];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(&a, &b, alo, ahi, blo, bhi);
        if k > 0 {
            matched += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    2.0 * matched as f64 / total as f64
}

/// The longest common block inside the given windows: earliest in `a`, then
/// earliest in `b`, among the longest. There are no junk elements, and strings
/// this short never trip difflib's autojunk, so this is its whole algorithm.
fn longest_match(
    a: &[char],
    b: &[char],
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
    let mut j2len = vec![0usize; b.len() + 1];
    let mut new = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate().take(ahi).skip(alo) {
        new.fill(0);
        for (j, cb) in b.iter().enumerate().take(bhi).skip(blo) {
            if ca == cb {
                let k = j2len[j] + 1; // j2len is shifted by one: index j holds the run ending at j - 1
                new[j + 1] = k;
                if k > bestsize {
                    (besti, bestj, bestsize) = (i + 1 - k, j + 1 - k, k);
                }
            }
        }
        std::mem::swap(&mut j2len, &mut new);
    }
    (besti, bestj, bestsize)
}

/// Every 1-4 token n-gram that survives the stop-word and short-word rule, as
/// (spaced, de-spaced).
fn grams(toks: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for n in 1..=4 {
        for g in toks.windows(n) {
            let all_stop = g.iter().all(|t| STOP.contains(&t.as_str()));
            if !all_stop && (n > 1 || g[0].chars().count() >= 3) {
                out.push((g.join(" "), g.concat()));
            }
        }
    }
    out
}

/// The n-gram most like `name` (its raw similarity and spaced form), 0 for a name with no letters.
fn best_gram<'a>(grams: &'a [(String, String)], name: &str) -> (f64, &'a str) {
    let nt = normalise(name);
    let (sp, ds) = (nt.join(" "), nt.concat());
    let mut best = (0.0f64, "");
    if ds.is_empty() {
        return best;
    }
    let ph = phonetic(&ds);
    let phonetic_ok = ds.chars().count() >= 3;
    for (gs, gd) in grams {
        let sound = if phonetic_ok && phonetic(gd) == ph {
            0.9
        } else {
            0.0
        };
        let sim = ratio(gs, &sp).max(ratio(gd, &ds)).max(sound);
        if sim > best.0 {
            best = (sim, gs);
        }
    }
    best
}

fn name_sim(grams: &[(String, String)], name: &str) -> f64 {
    let len = normalise(name).concat().chars().count();
    best_gram(grams, name).0 * (0.9 + 0.1 * len.min(12) as f64 / 12.0)
}

fn score_one(toks: &[String], t: &Target) -> f64 {
    let tail = t.tail();
    let grams = grams(toks);
    let names = candidate_names(t);
    let sims: Vec<f64> = names.iter().map(|n| name_sim(&grams, n)).collect();
    let mut best = sims.iter().fold(f64::MIN, |m, s| m.max(*s));
    match t.kind.as_str() {
        "pane" => {
            let cmd = normalise(&t.label).into_iter().next().unwrap_or_default();
            let window = tail
                .split(':')
                .nth(1)
                .unwrap_or("")
                .split('.')
                .next()
                .unwrap_or("");
            let has = |w: &str| toks.iter().any(|t| t == w);
            return 0.8 * best
                + if has(&cmd) { 0.1 } else { 0.0 }
                + if sims[0] > 0.8 && has(window) {
                    0.1
                } else {
                    0.0
                };
        }
        MILESTONE | "issue" => {
            let issue = t.kind == "issue";
            let words: Vec<String> = normalise(&names[names.len() - 1])
                .into_iter()
                .filter(|w| {
                    w.chars().count() >= 3
                        && w.chars().all(|c| c.is_ascii_alphabetic())
                        && !STOP.contains(&w.as_str())
                })
                .collect();
            if words.len() >= 2 {
                let hit = words
                    .iter()
                    .filter(|w| toks.iter().any(|t| ratio(w, t) >= 0.75))
                    .count();
                let prefix = if issue {
                    name_sim(&grams, tail.rsplit_once('-').map_or(tail, |(p, _)| p))
                } else {
                    0.0
                };
                let from_words = 0.9 * hit as f64 / words.len().min(3) as f64
                    + if hit > 0 { 0.1 * prefix } else { 0.0 };
                best = best.max(from_words);
            }
            if issue {
                let (key, num) = tail.rsplit_once('-').unwrap_or((tail, ""));
                if toks.iter().any(|t| t == num) {
                    best = best.max(0.85 + 0.15 * name_sim(&grams, key));
                }
            }
        }
        _ => {}
    }
    best.min(1.0)
}

/// How well the target fits the utterance, in [0, 1]; `ctx` is the prior turns,
/// both already normalised.
pub fn score(utt: &[String], ctx: &[String], target: &Target) -> f64 {
    let now = score_one(utt, target);
    if ctx.is_empty() {
        now
    } else {
        now.max(0.8 * score_one(ctx, target))
    }
}

/// The top `k` targets of the allowed kinds (all when `None`; `none` never) for
/// an utterance and the turns before it, best first, ties by id.
pub fn shortlist(
    text: &str,
    context: &[String],
    targets: &[Target],
    kinds: Option<&[&str]>,
    k: usize,
) -> Vec<(String, f64)> {
    let utt = normalise(text);
    let ctx = normalise(&context.join(" . "));
    let mut scored: Vec<(String, f64)> = targets
        .iter()
        .filter(|t| t.kind != "none" && kinds.is_none_or(|ks| ks.contains(&t.kind.as_str())))
        .map(|t| {
            // Python's round(x, 6): exact decimal rounding, not x * 1e6 arithmetic.
            let s = format!("{:.6}", score(&utt, &ctx, t))
                .parse()
                .unwrap_or(0.0);
            (t.id.clone(), s)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    scored.truncate(k);
    scored
}

/// Below this probability Butler asks rather than acts. Picked from the fine-tuned
/// router's eval ask table: at 0.7 it asks on about one turn in seven and acts
/// rightly on about 96% of the rest.
pub const ASK_BELOW: f64 = 0.70;

/// Whether the router was too unsure of the intent, or of the target when the
/// intent needs one, to act on.
pub fn should_ask(intent_p: f64, target_p: f64, targetless: bool) -> bool {
    intent_p.min(if targetless { intent_p } else { target_p }) < ASK_BELOW
}

/// How a target reads aloud.
pub fn spoken(target: &Target) -> String {
    let tail = target.tail();
    match target.kind.as_str() {
        "project" => target
            .label
            .split(" (project")
            .next()
            .unwrap_or("")
            .to_string(),
        MILESTONE => tail.split_once('/').map_or(tail, |(_, n)| n).to_string(),
        "issue" => match target.label.split_once("): ") {
            Some((_, title)) => format!("{tail}: {title}"),
            None => tail.to_string(),
        },
        "pane" => target.label.clone(),
        _ => tail.to_string(),
    }
}

/// Which of `options` an answer to "A, or B?" means: the one whose name more of
/// the answer's content words match, else an ordinal ("the first one", "the
/// other"). `None` when it matches neither, or both equally.
pub fn choose(answer: &str, options: &[Target]) -> Option<usize> {
    const FIRST: &[&str] = &["first", "former", "1st"];
    const SECOND: &[&str] = &["second", "latter", "other", "last", "2nd"];
    // Words that never make an answer a new request: fillers and kind nouns.
    const NEUTRAL: &[&str] = &[
        "yeah",
        "yes",
        "yep",
        "okay",
        "ok",
        "sure",
        "thanks",
        "thank",
        "guess",
        "think",
        "mean",
        "um",
        "uh",
        "hmm",
        "go",
        "with",
        "pick",
        "take",
        "option",
        "choice",
        "issue",
        "ticket",
        "project",
        "milestone",
        "checkout",
        "pane",
        "agent",
        "session",
        "window",
        "service",
        "host",
        "machine",
        "server",
        "box",
    ];
    let lower = answer.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    // "the claude one": the pronoun goes, "one twenty" stays a number.
    let kept: Vec<&str> = words
        .iter()
        .enumerate()
        .filter(|(i, w)| {
            let near = |j: Option<usize>| {
                j.and_then(|j| words.get(j))
                    .is_some_and(|n| num_word(n).is_some())
            };
            **w != "one" || near(i.checked_sub(1)) || near(Some(i + 1))
        })
        .map(|(_, w)| *w)
        .collect();
    let content: Vec<String> = normalise(&kept.join(" "))
        .into_iter()
        .filter(|t| {
            t.starts_with(|c: char| c.is_ascii_digit())
                || (t.chars().count() >= 3
                    && !STOP.contains(&t.as_str())
                    && !FIRST.contains(&t.as_str())
                    && !SECOND.contains(&t.as_str())
                    && !NEUTRAL.contains(&t.as_str())
                    && t != "number")
        })
        .collect();
    let names: Vec<Vec<String>> = options
        .iter()
        .map(|o| normalise(&format!("{} {}", o.label, o.tail())))
        .collect();
    let hit = |t: &String, names: &[String]| {
        let digit = t.starts_with(|c: char| c.is_ascii_digit());
        names
            .iter()
            .any(|n| n == t || (!digit && (ratio(t, n) >= 0.8 || phonetic(t) == phonetic(n))))
    };
    let hits: Vec<usize> = names
        .iter()
        .map(|n| content.iter().filter(|t| hit(t, n)).count())
        .collect();
    // A name or an ordinal answers only a bare answer: a fresh request ("tell the other agent to stop")
    // has words no option explains and is not one.
    if content
        .iter()
        .any(|t| t != "1" && t != "2" && !names.iter().any(|n| hit(t, n)))
    {
        return None;
    }
    // "the deadwood project" when both are called deadwood: the kind tells
    // them apart, unless an ordinal says which ("the other project").
    let ordinal = words
        .iter()
        .any(|w| FIRST.contains(w) || SECOND.contains(w));
    let kinded: Vec<usize> = (0..options.len())
        .filter(|&i| words.contains(&options[i].kind.as_str()))
        .collect();
    if let ([i], false) = (&kinded[..], ordinal)
        && hits.iter().all(|&h| h == hits[0])
    {
        return Some(*i);
    }
    // "deadwood" when the other is "deadwood-spike": the answer is all of one
    // option's own name, which the other only contains.
    let whole: Vec<usize> = (0..options.len())
        .filter(|&i| normalise(options[i].tail()) == content)
        .collect();
    if let [i] = whole[..] {
        return Some(i);
    }
    if hits.len() == 2 && hits[0] != hits[1] {
        return Some(usize::from(hits[1] > hits[0]));
    }
    let said = |w: &[&str]| words.iter().any(|x| w.contains(x));
    // "number two", "option 2": a label word then the ordinal.
    let labelled = |n: &str| {
        words
            .windows(2)
            .any(|p| ["number", "option", "choice"].contains(&p[0]) && p[1] == n)
    };
    let index = if said(FIRST)
        || labelled("one")
        || labelled("1")
        || words == ["one"]
        || words == ["1"]
    {
        0
    } else if said(SECOND) || labelled("two") || labelled("2") || words == ["two"] || words == ["2"]
    {
        1
    } else {
        return None;
    };
    (index < options.len()).then_some(index)
}

/// The words of `text` that were probably a misheard name of one of `options`:
/// the n-gram most like one of their names, when it is close but not exact.
pub fn heard(text: &str, options: &[Target]) -> Option<String> {
    let grams = grams(&normalise(text));
    let (sim, gram) = options
        .iter()
        .flat_map(candidate_names)
        .map(|name| best_gram(&grams, &name))
        .fold((0.0, ""), |b, c| if c.0 > b.0 { c } else { b });
    (0.6..0.95).contains(&sim).then(|| gram.to_string())
}

/// Whether every number in `reply` (spoken ones read as digits) is one the
/// sources contain.
// ponytail: number-only grounding check; names and statuses are trusted to the
// prompt, a claim checker if replies drift
pub fn grounded(reply: &str, sources: &[&str]) -> bool {
    ungrounded(reply, sources).is_none()
}

/// The number a reply invented: the first one in `reply` that the sources do
/// not contain, for the trace.
pub fn ungrounded(reply: &str, sources: &[&str]) -> Option<String> {
    let numbers = |text: &str| -> Vec<String> {
        normalise(text)
            .into_iter()
            .filter(|t| t.starts_with(|c: char| c.is_ascii_digit()))
            .collect()
    };
    let known = numbers(&sources.join(" "));
    numbers(reply).into_iter().find(|n| !known.contains(n))
}

/// A word that is no use read aloud: a link, or a commit hash (7 to 40 hex
/// characters with a digit and a letter), punctuation around it ignored.
pub fn noise(word: &str) -> bool {
    let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let hash = (7..=40).contains(&bare.len())
        && bare.chars().all(|c| c.is_ascii_hexdigit())
        && bare.chars().any(|c| c.is_ascii_digit())
        && bare.chars().any(|c| c.is_ascii_alphabetic());
    hash || word.contains("://")
}

/// One line made fit to be heard: no URLs, commit hashes or markdown heading
/// marks, "12m ago" read as "12 minutes ago", and a full stop at the end.
fn speakable(line: &str) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let bare = word
            .trim_start_matches('#')
            .trim_end_matches([',', '.', ':', ')']);
        let word = word.trim_start_matches('#');
        if noise(word) || word.is_empty() {
            continue;
        }
        let next = words
            .get(i + 1)
            .map(|w| w.trim_end_matches([',', '.', ':', ')']));
        let age = [("m", "minute"), ("h", "hour"), ("d", "day")]
            .iter()
            .find_map(|(s, unit)| Some((bare.strip_suffix(s)?, unit)))
            .filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if let (Some((n, unit)), Some("ago")) = (age, next) {
            let tail = &word[bare.len()..];
            out.push(format!(
                "{n} {unit}{}{tail}",
                if n == "1" { "" } else { "s" }
            ));
        } else {
            out.push(word.to_string());
        }
    }
    sentence(&out.join(" "))
}

/// `s` without trailing `,;:` and ending in a full stop (or `?` / `!`); empty stays empty.
fn sentence(s: &str) -> String {
    let s = s.trim_end().trim_end_matches([',', ';', ':']);
    if s.is_empty() || s.ends_with(['.', '?', '!']) {
        s.to_string()
    } else {
        format!("{s}.")
    }
}

/// How a line says something could not be read.
pub const UNREAD: &str = "Couldn't read";

/// The line saying `what` could not be read.
pub fn unread(what: &str) -> String {
    format!("{UNREAD} {what}.")
}

/// The brief's first two content lines (not headings), cleaned for speech and
/// cut near 300 characters: the answer when nothing better can be said. Lines
/// that only say something could not be read are passed over unless nothing
/// else is left.
pub fn lead(brief: &str) -> String {
    const CAP: usize = 300;
    let content: Vec<&str> = brief
        .lines()
        .map(str::trim)
        // Heading lines ("Source: …", "Untrusted source text (…):") say nothing.
        .filter(|l| !l.is_empty() && !l.ends_with(':') && !l.starts_with("Source:"))
        .collect();
    let failed = |l: &&str| l.starts_with(UNREAD) || l.starts_with("Could not read");
    let mut kept: Vec<&str> = content.iter().filter(|l| !failed(l)).copied().collect();
    if kept.is_empty() {
        kept = content;
    }
    let said = kept
        .iter()
        .map(|l| speakable(l))
        .filter(|l| !l.is_empty())
        .take(2)
        .collect::<Vec<_>>()
        .join(" ");
    match said.char_indices().nth(CAP) {
        None => said,
        Some((at, _)) => {
            let cut = &said[..at];
            let cut = cut
                .rsplit_once(char::is_whitespace)
                .map_or(cut, |(head, _)| head)
                .trim_end();
            sentence(cut)
        }
    }
}

/// The router's intents, in the order of the eval fixture.
pub const INTENTS: &[Intent] = &[
    Intent {
        name: "status",
        description: "status of a project, milestone, issue or checkout",
        examples: &[
            "how's the loom project coming along",
            "where does AYEAYE-120 stand",
            "give me a quick rundown of the cook project",
        ],
        target_kinds: &["project", MILESTONE, "issue", "checkout"],
    },
    Intent {
        name: NEEDS_ME,
        description: "what is waiting on the user: in-review issues and agents waiting for input",
        examples: &[
            "what do I need to look at today",
            "any agents stuck waiting for me",
            "what's in review that I should approve",
        ],
        target_kinds: &[],
    },
    Intent {
        name: AGENT_RECAP,
        description: "summarise what a specific agent pane is doing or finished",
        examples: &[
            "fill me in on the codex pane in the loom session",
            "did the codex agent finish",
            "catch me up on the agent working in ppu toys",
        ],
        target_kinds: &["pane"],
    },
    Intent {
        name: "crew",
        description: "what the subagents under an agent pane are doing",
        examples: &[
            "how many helpers does that agent have running",
            "what are the child agents up to",
            "list the subagents on that pane",
        ],
        target_kinds: &["pane"],
    },
    Intent {
        name: TELL_AGENT,
        description: "send a message to one agent pane",
        examples: &[
            "ping the claude in dev and ask for a summary",
            "tell that agent to commit what it has",
            "type continue into the sdfkit pane",
        ],
        target_kinds: &["pane"],
    },
    Intent {
        name: WHAT_CHANGED,
        description: "digest of board activity since some time",
        examples: &[
            "what's been happening around here",
            "give me the changelog for today",
            "anything new in the last few hours",
        ],
        target_kinds: &["project", MILESTONE, "issue", "none"],
    },
    Intent {
        name: MOVE_ISSUE,
        description: "move or approve an issue to a new status",
        examples: &[
            "close out issue 119",
            "put 80 back in progress",
            "okay the draft launch post",
        ],
        target_kinds: &["issue"],
    },
    Intent {
        name: CAPTURE_ISSUE,
        description: "create a backlog ticket from what was said",
        examples: &[
            "file a bug for the sync button not responding",
            "add an item to the backlog about dark mode",
            "new ticket please, rename the settings page",
        ],
        target_kinds: &["project"],
    },
    Intent {
        name: SPAWN_AGENT,
        description: "start a new codex or claude agent in a project with a task",
        examples: &[
            "fire up claude on cook and have it fix the flaky test",
            "launch a codex agent in the loom checkout",
            "get a codex going on git canvas to profile the pan code",
        ],
        target_kinds: &["checkout", "project", "issue", "service"],
    },
    Intent {
        name: BLOG_IDEA,
        description: "save a blog idea or spoken ramble verbatim",
        examples: &[
            "idea for a post, why I stopped using agents loops",
            "jot down a blog thought about local models being enough",
            "here's a ramble for the blog about kanban for agents",
        ],
        target_kinds: &[],
    },
    Intent {
        name: DROP,
        description: "read the clipboard or a paste drop, or look at a photo sent from the phone",
        examples: &[
            "peek at whatever I copied last",
            "look at the thing I just pasted",
            "open the drop link and tell me what it is",
        ],
        target_kinds: &[],
    },
    Intent {
        name: PUSH_PHONE,
        description: "send text or a file to the user's phone, or notify",
        examples: &[
            "buzz my phone with this",
            "send that over to my phone",
            "ping my phone with that link",
        ],
        target_kinds: &[],
    },
    Intent {
        name: SCHEDULE,
        description: "add, list or cancel reminders and scheduled jobs",
        examples: &[
            "remind me to stretch in an hour",
            "show me everything I've set up for later",
            "delete the recurring weekly job",
        ],
        target_kinds: &[
            "project", MILESTONE, "issue", "pane", "service", "host", "none",
        ],
    },
    Intent {
        name: FLEET_HEALTH,
        description: "is a service or host up, online, reachable or down, or how the homelab is doing; also something-is-down questions",
        examples: &[
            "is the nas alive",
            "is everything green",
            "check on the servers",
            "can you reach the laptop",
            "is ollama down",
        ],
        target_kinds: &["service", "host", "project", "none"],
    },
    Intent {
        name: HOMELAB_ACTION,
        description: "logs, restart, cook action or runbook on a homelab service",
        examples: &[
            "show me the caddy logs",
            "bounce the dns container",
            "run the backup runbook",
        ],
        target_kinds: &["service", "host", "none"],
    },
    Intent {
        name: FIND_ISSUES,
        description: "list board issues by status, priority, label, due date, milestone or words: what's in progress, blocked, urgent, due, open bugs, open milestones, what projects exist, find a ticket",
        examples: &[
            "what's blocked right now",
            "find the ticket about the sync button",
            "what bugs are open on cook",
        ],
        target_kinds: &["project", MILESTONE, "none"],
    },
    Intent {
        name: EDIT_ISSUE,
        description: "change one issue other than its status: add a note, set priority, due date, milestone, label, blocked-by link, title, claim, archive, tick a plan step",
        examples: &[
            "bump 42 to high priority",
            "add a note to 118, the retry is still flaky",
            "put 80 in the car mode milestone",
        ],
        target_kinds: &["issue"],
    },
    Intent {
        name: "agents",
        description: "list agent panes and their state: which agents are running, idle or done, how long one has been idle, what is running on a host",
        examples: &[
            "which agents are running right now",
            "how long has the loom agent been idle",
            "what's running on the gpu box",
        ],
        target_kinds: &["pane", "host", "project", "none"],
    },
    Intent {
        name: ANSWER_PROMPT,
        description: "answer an agent's on-screen question or permission prompt, or press a key in its pane: yes, no, an option number, allow, enter, escape, control c",
        examples: &[
            "say yes to the codex prompt",
            "pick option two on the deadwood prompt",
            "hit enter in the sdfkit pane",
        ],
        target_kinds: &["pane"],
    },
    Intent {
        name: STOP_AGENT,
        description: "close or kill one named agent pane",
        examples: &[
            "kill the codex pane in cook",
            "close the claude in loom, it's done",
            "shut down that agent",
        ],
        target_kinds: &["pane"],
    },
    Intent {
        name: CLEAN_UP,
        description: "clean up everything stale in a project, checkout, host or everywhere: idle or finished agent panes, merged branches and stale worktrees",
        examples: &[
            "clean up sdfkit",
            "kill every agent that hasn't said anything in a day",
            "delete the merged branches in deadwood",
        ],
        target_kinds: &["project", "checkout", "host", "none"],
    },
    Intent {
        name: CANCEL,
        description: "stop speaking or drop a pending confirmation",
        examples: &["abort", "forget it", "hold on, don't do that"],
        target_kinds: &[],
    },
    Intent {
        name: OUT_OF_SCOPE,
        description: "anything Butler has no verb for: arbitrary shell, coding, package management, general chat",
        examples: &[
            "write me a python script to rename files",
            "run ls in my home directory",
            "what's the capital of France",
        ],
        target_kinds: &[],
    },
    Intent {
        name: "choose",
        description: "answering Butler's either-or question by picking one of the options it offered",
        examples: &["number two", "the latter", "that one"],
        target_kinds: &[
            "project", MILESTONE, "issue", "pane", "checkout", "service", "host",
        ],
    },
    Intent {
        name: LAST_ANSWER,
        description: "a question about Butler's own previous answer: which file, service or command it meant, which one, why it failed, what the error or logs said, or that answer again in more detail",
        examples: &[
            "what was the file",
            "why did it fail",
            "say that again in more detail",
        ],
        target_kinds: &[],
    },
];

/// The agents a spawn may name, with how each is described.
pub const AGENTS: &[(&str, &str)] = &[
    ("codex", "OpenAI Codex CLI agent"),
    ("claude", "Claude Code agent"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The generator and the eval build Kev's questions from the fixture, the
    /// router from these tables: the two must say the same thing.
    #[test]
    fn the_eval_fixture_describes_the_router_s_intents_and_agents() {
        use crate::json::{self, Value};
        let fixture =
            json::parse(include_str!("../../../tests/butler-eval/candidates.json")).unwrap();
        let texts = |v: &Value| -> Vec<String> {
            match v {
                Value::List(items) => items
                    .iter()
                    .map(|i| i.text().unwrap().to_string())
                    .collect(),
                _ => panic!("not a list"),
            }
        };
        let Some(Value::Map(intents)) = fixture.get("intents") else {
            panic!("no intents")
        };
        let names: Vec<&str> = intents.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, INTENTS.iter().map(|i| i.name).collect::<Vec<_>>());
        for ((_, f), i) in intents.iter().zip(INTENTS) {
            assert_eq!(
                f.get("description").and_then(Value::text),
                Some(i.description),
                "{}",
                i.name
            );
            assert_eq!(
                texts(f.get("examples").unwrap()),
                i.examples.to_vec(),
                "{}",
                i.name
            );
            assert_eq!(
                texts(f.get("target_kinds").unwrap()),
                i.target_kinds.to_vec(),
                "{}",
                i.name
            );
        }
        let Some(Value::Map(agents)) = fixture.get("agents") else {
            panic!("no agents")
        };
        let agents: Vec<(&str, &str)> = agents
            .iter()
            .map(|(n, d)| (n.as_str(), d.text().unwrap()))
            .collect();
        let mut want = AGENTS.to_vec();
        want.sort();
        let mut got = agents;
        got.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn constructors_round_trip_through_names_and_speech() {
        let project = Target::project("PROJ", "Proj Kit");
        assert_eq!(project.label, "Proj Kit (project PROJ)");
        assert_eq!(candidate_names(&project), ["PROJ", "Proj Kit"]);
        assert_eq!(spoken(&project), "Proj Kit");

        let milestone = Target::milestone("PROJ", "Car mode", "Proj Kit");
        assert_eq!(milestone.id, "milestone:PROJ/Car mode");
        assert_eq!(milestone.label, "Car mode milestone of Proj Kit");
        assert_eq!(milestone.tail(), "PROJ/Car mode");
        assert_eq!(candidate_names(&milestone), ["Car mode"]);
        assert_eq!(spoken(&milestone), "Car mode");

        let issue = Target::issue("PROJ-4", "blocked", "Fix: the pan");
        assert_eq!(issue.label, "PROJ-4 (blocked): Fix: the pan");
        assert_eq!(candidate_names(&issue), ["PROJ-4", "Fix: the pan"]);
        assert_eq!(spoken(&issue), "PROJ-4: Fix: the pan");

        let pane = Target::pane(None, "deadwood", "x", "w12", "codex agent");
        assert_eq!(pane.id, "pane:deadwood:w12");
        assert_eq!(pane.label, "codex agent x in deadwood session");
        assert_eq!(candidate_names(&pane)[0], "deadwood");
        let utt = normalise("tell the deadwood codex to rebase");
        assert!(
            score(&utt, &[], &pane) > 0.85,
            "session and command both count"
        );
        let remote = Target::pane(Some("workmac"), "loom", "", "w3", "claude agent");
        assert_eq!(remote.id, "pane:loom:w3@workmac");
        assert_eq!(remote.label, "claude agent in loom session, on workmac");
        assert_eq!(candidate_names(&remote)[0], "loom");

        let service = Target::service("immich");
        assert_eq!(
            (service.id.as_str(), service.label.as_str()),
            ("service:immich", "immich service")
        );
        assert_eq!(spoken(&service), "immich");
        let host = Target::host("workmac");
        assert_eq!(
            (host.id.as_str(), host.label.as_str()),
            ("host:workmac", "host workmac")
        );
        assert_eq!(candidate_names(&host), ["workmac"]);

        let checkout = Target::checkout("loom");
        assert_eq!(checkout.label, "checkout ~/dev/loom");
        assert_eq!(checkout.tail(), "loom");
        assert_eq!(candidate_names(&checkout), ["loom"]);
        assert_eq!(spoken(&checkout), "loom");
    }

    fn deadwood() -> Vec<Target> {
        vec![
            Target::checkout("deadwood"),
            Target::checkout("deadwood-spike"),
        ]
    }

    fn panes() -> Vec<Target> {
        vec![
            Target::pane(None, "ayeaye", "n1", "%1", "codex agent"),
            Target::pane(None, "ayeaye", "n2", "%2", "claude agent"),
        ]
    }

    fn sdf() -> Vec<Target> {
        vec![
            Target::project("SDFKIT", "SDF Kit"),
            Target::project("SDFV", "sdf viewer"),
        ]
    }

    #[test]
    fn an_answer_picks_the_option_it_names() {
        let services = [Target::service("immich"), Target::service("paperless")];
        let hosts = [Target::host("cachy"), Target::host("mini")];
        let issues = [
            Target::issue("AYEAYE-119", "Done", "Something"),
            Target::issue("AYEAYE-120", "Done", "Else"),
        ];
        let cases: [(&str, &[Target], Option<usize>); 33] = [
            ("the claude one", &panes(), Some(1)),
            ("clod", &panes(), Some(1)),
            ("the window", &panes(), None),
            ("the first one", &services, Some(0)),
            ("on mini please", &hosts, Some(1)),
            ("one twenty", &issues, Some(1)),
            ("the spike one", &deadwood(), Some(1)),
            ("deadwood", &deadwood(), Some(0)),
            ("deadwood spike", &deadwood(), Some(1)),
            ("sdf kit", &sdf(), Some(0)),
            ("the viewer", &sdf(), Some(1)),
            ("how's loom going", &sdf(), None),
            ("the other one", &sdf(), Some(1)),
            ("number two", &sdf(), Some(1)),
            ("one", &sdf(), Some(0)),
            ("the second one", &sdf()[..1], None),
            ("what needs me first", &sdf(), None),
            ("tell the other agent to stop", &panes(), None),
            ("restart the other service", &services, None),
            ("the other agent", &panes(), Some(1)),
            ("yeah the first one", &services, Some(0)),
            ("okay the first one", &services, Some(0)),
            ("yes the second", &services, Some(1)),
            ("first one thanks", &services, Some(0)),
            ("the first one I guess", &services, Some(0)),
            ("the first issue", &issues, Some(0)),
            ("the first machine", &hosts, Some(0)),
            ("option two", &sdf(), Some(1)),
            ("the second option", &sdf(), Some(1)),
            ("number 1", &sdf(), Some(0)),
            ("number 2", &sdf(), Some(1)),
            ("check the last build", &sdf(), None),
            ("what's next on the board", &sdf(), None),
        ];
        for (answer, options, want) in cases {
            assert_eq!(choose(answer, options), want, "{answer}");
        }
    }

    #[test]
    fn a_new_request_naming_an_option_is_not_an_answer() {
        let pair = [
            Target::project("LOOM", "Loom"),
            Target::project("AYEAYE", "ayeaye"),
        ];
        for (answer, want) in [
            ("tell the loom agent to stop", None),
            ("loom", Some(0)),
            ("the loom one", Some(0)),
        ] {
            assert_eq!(choose(answer, &pair), want, "{answer}");
        }
    }

    #[test]
    fn the_kind_answers_between_two_options_named_alike() {
        let pair = [
            Target::service("deadwood"),
            Target::project("DEAD", "Deadwood"),
        ];
        for (answer, want) in [
            ("the project", Some(1)),
            ("deadwood service", Some(0)),
            ("the deadwood project please", Some(1)),
            ("the first one", Some(0)),
        ] {
            assert_eq!(choose(answer, &pair), want, "{answer}");
        }
    }

    #[test]
    fn heard_names_a_near_miss_and_nothing_else() {
        let sdfkit = Target {
            id: "project:SDFKIT".into(),
            kind: "project".into(),
            label: "sdfkit (project SDFKIT)".into(),
        };
        let loom = Target::project("LOOM", "Loom");
        let kit = Target::project("SDFKIT", "SDF Kit");
        let services = [Target::service("immich"), Target::service("paperless")];
        let pair = [sdfkit, loom.clone()];
        assert_eq!(
            heard("how's sdf kid looking", &pair).as_deref(),
            Some("sdf kid")
        );
        assert_eq!(heard("is imitch ok", &services).as_deref(), Some("imitch"));
        assert_eq!(heard("How's it going?", &[kit.clone(), loom]), None);
        assert_eq!(heard("how's sdf kit going", &[kit]), None);
    }
}
