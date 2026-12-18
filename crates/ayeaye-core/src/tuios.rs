//! TuiOS's own answers, read: `--version`, `list-agents --json`,
//! `list-attention --json`, and what they add up to on the overview.
//!
//! Text in, structs out. The shell runs `tuios`; this only reads what it said.

use crate::json::{self, Value};
use crate::overview::Card;
use crate::pane::Pane;
use crate::peer::{HostName, PaneId};
use crate::prompt::{Choice, Prompt};
use crate::risk;
use crate::session::Kind;
use crate::session::status::State;

/// The TuiOS release this build was written against.
pub const PINNED: &str = "0.13.3";

/// The version out of `tuios --version` output
/// ("tuios version 0.13.3 [pure-Go backend]\n..."), or `None` if the first line
/// does not say one.
pub fn version(text: &str) -> Option<&str> {
    let rest = text.lines().next()?.trim().strip_prefix("tuios version ")?;
    rest.split_whitespace().next()
}

/// A link to another agent pane: parent or root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub session: String,
    pub window: String,
}

/// One agent pane, as `tuios list-agents` reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    /// The window id, a full uuid.
    pub window: String,
    pub session: String,
    pub name: String,
    /// TuiOS's word: none|working|needs_input|idle|done|errored|unknown|limit_reached.
    pub state: String,
    pub last_state: String,
    /// ""|approval|question|auth.
    pub blocked_by: String,
    pub needs_you: bool,
    pub ready: bool,
    pub message: String,
    pub cwd: String,
    /// `harness_id`.
    pub harness: String,
    /// `None` when TuiOS has no session id for it yet.
    pub agent_session_id: Option<String>,
    pub parent: Option<Link>,
    pub root: Option<Link>,
    /// Ordered (key, text) pairs; members whose value is not a string are left out.
    pub meta: Vec<(String, String)>,
    pub focused: bool,
    /// A background shell (`waits_on`) or Claude Code subagent (`subagents`)
    /// it started still runs.
    pub toolbound: bool,
}

/// One item of `tuios list-attention`.
#[derive(Debug, Clone, PartialEq)]
pub struct Attention {
    pub id: String,
    pub kind: String,
    pub window: String,
    pub session: String,
    pub name: String,
    pub harness: String,
    pub summary: String,
    pub parent: Option<Link>,
    pub root: Option<Link>,
}

fn text(v: &Value, name: &str) -> String {
    v.get(name).and_then(Value::text).unwrap_or("").to_string()
}

fn flag(v: &Value, name: &str) -> bool {
    v.get(name).is_some_and(Value::truthy)
}

fn link(v: &Value, name: &str) -> Option<Link> {
    let l = v.get(name)?;
    let (session, window) = (text(l, "session"), text(l, "window"));
    (!session.is_empty() && !window.is_empty()).then_some(Link { session, window })
}

/// The envelope check shared by every tuios answer: JSON, and `success` not false.
fn envelope(text: &str) -> Result<Value, String> {
    let value = json::parse(text).map_err(|e| format!("tuios output is not JSON: {e:?}"))?;
    if value.get("success").is_some_and(|s| !s.truthy()) {
        let said = value
            .get("message")
            .and_then(Value::text)
            .unwrap_or("no message");
        return Err(format!("tuios said it failed: {said}"));
    }
    Ok(value)
}

/// The envelope check shared by both lists, and the array under `key`.
pub(crate) fn list<'a>(
    text: &str,
    key: &str,
    parsed: &'a mut Option<Value>,
) -> Result<&'a [Value], String> {
    match parsed.insert(envelope(text)?).get(key) {
        Some(Value::List(items)) => Ok(items),
        _ => Err(format!("tuios output has no `{key}` array")),
    }
}

/// Read `tuios list-agents --json`. An agent object missing `window_id` or
/// `session` is skipped, not guessed; unknown fields are ignored.
pub fn agents(text: &str) -> Result<Vec<Agent>, String> {
    let mut slot = None;
    Ok(list(text, "agents", &mut slot)?
        .iter()
        .filter_map(|a| {
            let (window, session) = (self::text(a, "window_id"), self::text(a, "session"));
            if window.is_empty() || session.is_empty() {
                return None;
            }
            let meta = match a.get("meta") {
                Some(Value::Map(members)) => members
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.text()?.to_string())))
                    .collect(),
                _ => Vec::new(),
            };
            Some(Agent {
                window,
                session,
                name: self::text(a, "name"),
                state: self::text(a, "state"),
                last_state: self::text(a, "last_state"),
                blocked_by: self::text(a, "blocked_by"),
                needs_you: flag(a, "needs_you"),
                ready: flag(a, "ready"),
                message: self::text(a, "message"),
                cwd: self::text(a, "cwd"),
                harness: self::text(a, "harness_id"),
                agent_session_id: Some(self::text(a, "agent_session_id")).filter(|s| !s.is_empty()),
                parent: link(a, "parent"),
                root: link(a, "root"),
                meta,
                focused: flag(a, "focused"),
                toolbound: flag(a, "waits_on") || flag(a, "subagents"),
            })
        })
        .collect())
}

/// Read `tuios list-attention --json`. An item missing `window` is skipped.
pub fn attention(text: &str) -> Result<Vec<Attention>, String> {
    let mut slot = None;
    Ok(list(text, "items", &mut slot)?
        .iter()
        .filter_map(|a| {
            let window = self::text(a, "window");
            if window.is_empty() {
                return None;
            }
            Some(Attention {
                id: self::text(a, "id"),
                kind: self::text(a, "kind"),
                window,
                session: self::text(a, "session"),
                name: self::text(a, "name"),
                harness: self::text(a, "harness"),
                summary: self::text(a, "summary"),
                parent: link(a, "parent"),
                root: link(a, "root"),
            })
        })
        .collect())
}

/// A prompt read off `tuios peek-prompt`: its id, the plain question for
/// notify/risk, and the backend-neutral prompt object the clients render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peeked {
    /// TuiOS's `prompt_id`.
    pub id: String,
    pub prompt: Prompt,
    pub object: String,
}

struct Opt {
    key: String,
    label: String,
    description: Option<String>,
    preview: Option<String>,
    effect: Option<&'static str>,
    scope: Option<String>,
    recommended: bool,
}

fn is_rule(line: &str, ch: char) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().all(|c| c == ch)
}

fn is_hint(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("Enter to select") || t.starts_with("Esc to cancel")
}

/// `❯ 2. label` or `  2. label` as (number, label).
fn option_row(line: &str) -> Option<(&str, &str)> {
    let t = line.trim_start();
    let t = t.strip_prefix('❯').unwrap_or(t).trim_start();
    let end = t.find(|c: char| !c.is_ascii_digit())?;
    let rest = t[end..].strip_prefix(". ")?;
    (end > 0).then_some((&t[..end], rest.trim()))
}

fn strs(v: &Value, name: &str) -> Vec<String> {
    match v.get(name) {
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|i| i.text().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// One option row being read: line index, number, label, continuation lines.
type OptionRow<'a> = (usize, String, String, Vec<(&'a str, &'a str)>);

/// Read `tuios peek-prompt --json`: `None` when the pane is not waiting on a
/// prompt TuiOS can answer, `Err` when the output is not a tuios answer.
/// `attention` (the pane's list-attention item) tells a question from an
/// approval, which peek calls both "approval"; without it the offered actions do.
/// `asked` is the `questions` of an AskUserQuestion the agent's transcript has
/// not answered: when the screen is a question, its card is read from there, since
/// a preview or a narrow pane pushes the question off the screen.
pub fn prompt(
    peek_text: &str,
    attention: Option<&Attention>,
    asked: Option<&Value>,
) -> Result<Option<Peeked>, String> {
    let peek = envelope(peek_text)?;
    match peek.get("found") {
        None => return Err("tuios peek-prompt output has no `found`".into()),
        Some(f) if !f.truthy() => return Ok(None),
        Some(_) => {}
    }
    if !flag(&peek, "answerable") {
        return Ok(None);
    }
    let lines = strs(&peek, "lines");
    // A real permission prompt names its tool ("approve Bash: …"); tuios calls a
    // squeezed question an approval too, so the kind alone cannot rule it out.
    if attention.is_none_or(|a| !a.summary.starts_with("approve "))
        && let Some(q) = asked.and_then(|qs| question_on_screen(qs, attention, &lines))
    {
        return Ok(Some(from_question(&peek, q)));
    }
    let permission = match attention.map(|a| a.kind.as_str()) {
        Some("question") => false,
        Some("approval") => true,
        _ => strs(&peek, "actions").iter().any(|a| a == "approve"),
    };

    // Option rows with the indented rows under them.
    // A row that ran to the screen's edge was wrapped mid-token: its
    // continuation joins with no space. The pane width is the longest row.
    let width = lines
        .iter()
        .map(|l| l.trim_end().chars().count())
        .max()
        .unwrap_or(0);
    let glue = |line: &str| {
        if line.trim_end().chars().count() + 1 >= width {
            ""
        } else {
            " "
        }
    };
    let mut rows: Vec<OptionRow> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if let Some((n, label)) = option_row(line) {
            rows.push((i, n.into(), label.into(), Vec::new()));
        } else if let Some(row) = rows.last_mut()
            && line.starts_with(' ')
            && !line.trim().is_empty()
            && !is_hint(line)
            && !is_rule(line, '─')
            && !is_rule(line, '╌')
            && row.0 + row.3.len() + 1 == i
        {
            row.3.push((glue(&lines[i - 1]), line.trim()));
        }
    }
    let first_row = rows.first().map(|r| r.0);
    if rows.is_empty() {
        // shortcut: labels only, no descriptions or wrapped rows; the screen layout was not recognised.
        if let Some(Value::List(items)) = peek.get("options") {
            for o in items {
                let (n, label) = (
                    match o.get("n") {
                        Some(Value::Number(n)) => Some(*n),
                        _ => None,
                    },
                    text(o, "label"),
                );
                if let (Some(n), false) = (n, label.is_empty()) {
                    rows.push((0, (n as i64).to_string(), label, Vec::new()));
                }
            }
        }
    }

    let above = &lines[..first_row.unwrap_or(0).min(lines.len())];
    let mut opts: Vec<Opt> = rows
        .into_iter()
        .map(|(_, key, label, conts)| {
            let joined: String = conts.iter().map(|(g, t)| format!("{g}{t}")).collect();
            let (mut label, mut description) = (label, None);
            if permission {
                if !joined.is_empty() {
                    label = format!("{label}{joined}");
                }
            } else if !joined.is_empty() {
                description = Some(joined.trim().to_string());
            }
            Opt {
                key,
                label,
                description,
                preview: None,
                effect: None,
                scope: None,
                recommended: false,
            }
        })
        .collect();

    let (tool, summary, question, command, other);
    if permission {
        let rules: Vec<usize> = (0..above.len())
            .filter(|&i| is_rule(&above[i], '╌'))
            .collect();
        question = text(&peek, "message");
        command = match rules[..] {
            [a, b, ..] => Some(
                above[a + 1..b]
                    .iter()
                    .map(|l| l.trim())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        };
        summary = rules.first().and_then(|&a| {
            above[..a]
                .iter()
                .rev()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())
                .map(String::from)
        });
        tool = attention
            .and_then(|a| a.summary.strip_prefix("approve "))
            .and_then(|s| s.split_once(':'))
            .map(|(t, _)| t.trim().to_string())
            .filter(|t| !t.is_empty());
        other = None;
        let mut once = false;
        for o in &mut opts {
            let low = o.label.to_lowercase();
            if low.contains("always")
                || low.contains("don't ask again")
                || low.contains("don’t ask again")
            {
                o.effect = Some("always");
                o.scope = ["for: ", "access to "]
                    .iter()
                    .find_map(|m| o.label.split_once(m).map(|(_, s)| s.trim().to_string()))
                    .map(|s| {
                        s.strip_suffix(" from this project")
                            .unwrap_or(&s)
                            .to_string()
                    });
            } else if o.label.starts_with("No") {
                o.effect = Some("deny");
            } else if o.label == "Yes" && !once {
                once = true;
                o.effect = Some("once");
            }
        }
    } else {
        tool = Some("AskUserQuestion".to_string());
        summary = above
            .iter()
            .find_map(|l| l.trim().strip_prefix('☐'))
            .map(|s| s.trim().to_string());
        question = above
            .iter()
            .rev()
            .map(|l| l.trim())
            .find(|l| !l.is_empty() && !l.starts_with('☐') && !is_rule(l, '─') && !is_rule(l, '╌'))
            .unwrap_or("")
            .to_string();
        command = None;
        for o in &mut opts {
            if let Some(l) = o.label.strip_suffix(" (Recommended)") {
                o.label = l.to_string();
                o.recommended = true;
            }
        }
        other = opts
            .iter()
            .position(|o| o.label == "Type something.")
            .map(|i| opts.remove(i));
    }

    Ok(Some(finish(
        &peek, permission, tool, summary, question, command, opts, other,
    )))
}

/// The `questions` of the last AskUserQuestion in a claude transcript, when no
/// tool result has answered it yet.
pub fn pending_questions(transcript: &str) -> Option<Value> {
    let mut answered: Vec<String> = Vec::new();
    for line in transcript.lines().rev() {
        // Most lines are not tool traffic; skip them before parsing.
        if !line.contains("\"tool_") {
            continue;
        }
        let Ok(v) = json::parse(line) else { continue };
        let Some(Value::List(content)) = v.get("message").and_then(|m| m.get("content")) else {
            continue;
        };
        for c in content {
            match text(c, "type").as_str() {
                "tool_result" => answered.push(text(c, "tool_use_id")),
                "tool_use" if text(c, "name") == "AskUserQuestion" => {
                    if answered.contains(&text(c, "id")) {
                        return None;
                    }
                    return c.get("input")?.get("questions").cloned();
                }
                _ => {}
            }
        }
    }
    None
}

/// Which of `questions` the screen is on: the one the attention item or the
/// screen's `☐ header` tab names, else the first.
fn question_on_screen<'a>(
    questions: &'a Value,
    attention: Option<&Attention>,
    lines: &[String],
) -> Option<&'a Value> {
    let Value::List(qs) = questions else { return None };
    let header = lines
        .iter()
        .find_map(|l| l.trim().strip_prefix('☐'))
        .map(str::trim);
    qs.iter()
        .find(|q| attention.is_some_and(|a| a.summary == text(q, "question")))
        .or_else(|| qs.iter().find(|q| header == Some(text(q, "header").as_str())))
        .or(qs.first())
}

/// The card for one AskUserQuestion question, as the transcript holds it.
/// Options are numbered as the screen numbers them; "Type something." follows.
fn from_question(peek: &Value, q: &Value) -> Peeked {
    let mut opts: Vec<Opt> = match q.get("options") {
        Some(Value::List(items)) => items
            .iter()
            .enumerate()
            .map(|(i, o)| Opt {
                key: (i + 1).to_string(),
                label: text(o, "label"),
                description: Some(text(o, "description")).filter(|d| !d.is_empty()),
                preview: Some(text(o, "preview")).filter(|p| !p.is_empty()),
                effect: None,
                scope: None,
                recommended: false,
            })
            .collect(),
        _ => Vec::new(),
    };
    for o in &mut opts {
        if let Some(l) = o.label.strip_suffix(" (Recommended)") {
            o.label = l.to_string();
            o.recommended = true;
        }
    }
    let other = Some(Opt {
        key: (opts.len() + 1).to_string(),
        label: "Type something.".into(),
        description: None,
        preview: None,
        effect: None,
        scope: None,
        recommended: false,
    });
    let header = Some(text(q, "header")).filter(|h| !h.is_empty());
    finish(
        peek,
        false,
        Some("AskUserQuestion".into()),
        header,
        text(q, "question"),
        None,
        opts,
        other,
    )
}

/// The neutral prompt object, and the plain prompt risk is judged on.
#[allow(clippy::too_many_arguments)]
fn finish(
    peek: &Value,
    permission: bool,
    tool: Option<String>,
    summary: Option<String>,
    question: String,
    command: Option<String>,
    opts: Vec<Opt>,
    other: Option<Opt>,
) -> Peeked {
    let plain = Prompt {
        question: match &command {
            Some(c) => format!("{question}\n{c}"),
            None => question.clone(),
        },
        options: opts
            .iter()
            .map(|o| Choice {
                key: o.key.clone(),
                label: o.label.clone(),
            })
            .collect(),
    };
    let opt = |v: &Option<String>| v.as_deref().map_or("null".to_string(), json::string);
    let mut object = format!(
        r#"{{"id":{},"kind":{},"tool":{},"summary":{},"question":{},"command":{},"options":["#,
        json::string(&text(peek, "prompt_id")),
        json::string(if permission { "permission" } else { "choice" }),
        opt(&tool),
        opt(&summary),
        json::string(&question),
        opt(&command),
    );
    for (i, o) in opts.iter().enumerate() {
        object.push_str(&format!(
            r#"{}{{"key":{},"label":{}"#,
            if i > 0 { "," } else { "" },
            json::string(&o.key),
            json::string(&o.label)
        ));
        if let Some(d) = &o.description {
            object.push_str(&format!(r#","description":{}"#, json::string(d)));
        }
        if let Some(e) = o.effect {
            object.push_str(&format!(r#","effect":{}"#, json::string(e)));
        }
        if let Some(s) = &o.scope {
            object.push_str(&format!(r#","scope":{}"#, json::string(s)));
        }
        if let Some(p) = &o.preview {
            object.push_str(&format!(r#","preview":{}"#, json::string(p)));
        }
        if o.recommended {
            object.push_str(r#","recommended":true"#);
        }
        object.push('}');
    }
    object.push_str(&format!(
        r#"],"other":{},"risk":{}}}"#,
        other.map_or("null".to_string(), |o| format!(
            r#"{{"key":{},"label":{}}}"#,
            json::string(&o.key),
            json::string(&o.label)
        )),
        json::string(risk::classify(&plain).as_str()),
    ));
    Peeked {
        id: text(peek, "prompt_id"),
        prompt: plain,
        object,
    }
}

/// What `tuios start-agent` and `tuios delegate` answered: the pane that now
/// exists, and whether the agent is at its prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    /// The new window's id, a full uuid.
    pub window: String,
    pub session: String,
    /// True when this start made the session.
    pub created_session: bool,
    pub ready: bool,
    /// Why the task has not started yet, when the agent is not ready.
    pub waits: Option<String>,
}

/// The session and window `tuios worktree new --json` names, when it names
/// them: its shape is tuios's, so anything unrecognized is just "unknown".
pub fn worktree_started(text: &str) -> (Option<String>, Option<String>) {
    let Ok(v) = json::parse(text) else {
        return (None, None);
    };
    let first = |names: [&str; 2]| {
        names
            .iter()
            .find_map(|name| v.get(name).and_then(Value::text))
            .map(str::to_string)
    };
    (first(["session", "name"]), first(["window_id", "window"]))
}

/// Read the JSON of `start-agent` or `delegate`. A blocked start still has a
/// pane, so it is a `Started` with `waits`; JSON without a `window_id` is
/// refused, because there is no pane to name. `start-agent` says `outcome`,
/// `delegate` says `start_outcome`; anything but "ready" is a wait.
pub fn started(text: &str) -> Result<Started, String> {
    let v = json::parse(text).map_err(|e| format!("tuios output is not JSON: {e:?}"))?;
    let window = self::text(&v, "window_id");
    if window.is_empty() {
        let said = v
            .get("message")
            .and_then(Value::text)
            .unwrap_or("no window_id");
        return Err(format!("tuios started no window: {said}"));
    }
    let outcome = ["outcome", "start_outcome"]
        .iter()
        .map(|k| self::text(&v, k))
        .find(|o| !o.is_empty())
        .unwrap_or_else(|| {
            if flag(&v, "ready") {
                "ready"
            } else {
                "unknown"
            }
            .into()
        });
    let waits = (outcome != "ready").then(|| match self::text(&v, "blocked_by").as_str() {
        "approval" => "is waiting on a question of its own (for Claude in a new folder: whether to trust it); answer it and the task runs".to_string(),
        "auth" => "is waiting for you to sign in; do that and the task runs".to_string(),
        "question" => "is waiting on a question of its own; answer it and the task runs".to_string(),
        _ => format!("is not ready yet ({outcome}); check it before relying on the task"),
    });
    Ok(Started {
        window,
        session: self::text(&v, "session"),
        created_session: flag(&v, "created_session"),
        ready: waits.is_none(),
        waits,
    })
}

/// Whether a pane id (the part after "host/") is a TuiOS window id (a uuid,
/// 8-4-4-4-12 hex) rather than an old `%N`.
pub fn is_window_id(pane: &str) -> bool {
    let groups: Vec<&str> = pane.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The `tuios send-keys` word for a key the app or Butler names
/// (`enter`, `esc`, `ctrl-c`, `q`, `ctrl-alt-x`), or `None` when it is not a
/// key a client may press. The list is closed: `send-keys` splits its argument
/// on spaces and commas, so a free word could press several keys.
pub fn key(name: &str) -> Option<String> {
    let mut rest = name;
    let mut chord = String::new();
    for (prefix, word) in [("ctrl-", "ctrl+"), ("alt-", "alt+")] {
        if let Some(after) = rest.strip_prefix(prefix)
            && !after.is_empty()
        {
            chord.push_str(word);
            rest = after;
        }
    }
    let named = match rest {
        "enter" => "Enter",
        "esc" => "Escape",
        "tab" => "Tab",
        "space" | " " => "Space",
        "," => "Comma",
        "backspace" => "Backspace",
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        "home" => "Home",
        "end" => "End",
        "delete" => "Delete",
        "insert" => "Insert",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        _ => "",
    };
    if !named.is_empty() {
        return Some(chord + named);
    }
    let mut chars = rest.chars();
    match (chars.next(), chars.next()) {
        // A modifier goes on a letter only, as the app's keyboard allows. The
        // characters send-keys reads as syntax (ctrl+X, \e[A, ^C, <Up>) are refused.
        (Some(c), None)
            if c.is_ascii_alphabetic()
                || (chord.is_empty() && c.is_ascii_graphic() && !"+\\^<".contains(c)) =>
        {
            Some(chord + rest)
        }
        _ => None,
    }
}

/// TuiOS's state word as the overview's state; `None` for "none" and anything
/// unrecognized.
fn word(state: &str) -> Option<State> {
    match state {
        "needs_input" | "errored" => Some(State::Blocked),
        "working" => Some(State::Working),
        "done" => Some(State::Done),
        "idle" | "limit_reached" => Some(State::Waiting),
        _ => None,
    }
}

/// TuiOS's state as the overview's: `unknown` falls back to `last_state`, and
/// to `Gone` if that says nothing either; `none` is no state at all.
pub fn state(agent: &Agent) -> Option<State> {
    match agent.state.as_str() {
        "none" => None,
        // TuiOS reads a rested pane as done or idle even while work it started runs on.
        "done" | "idle" if agent.toolbound => Some(State::Toolbound),
        "unknown" => Some(word(&agent.last_state).unwrap_or(State::Gone)),
        s => Some(word(s).unwrap_or(State::Gone)),
    }
}

/// Whether the agent is blocked: asking, errored, or unknown-but-last-seen so.
pub fn needs_input(agent: &Agent) -> bool {
    state(agent) == Some(State::Blocked)
}

/// The transcript format for this harness.
pub fn kind(agent: &Agent) -> Option<Kind> {
    match agent.harness.as_str() {
        "claude-code" => Some(Kind::Claude),
        "codex" => Some(Kind::Codex),
        _ => None,
    }
}

/// The claude session id behind this agent, when it is a claude-code agent
/// that TuiOS has an id for.
pub fn claude_session_id(agent: &Agent) -> Option<&str> {
    (kind(agent) == Some(Kind::Claude))
        .then_some(agent.agent_session_id.as_deref())
        .flatten()
        .filter(|id| !id.is_empty())
}

/// The pane for one TuiOS agent on this host, or `None` if its window id
/// cannot be a pane id.
pub fn pane(host: &HostName, agent: &Agent) -> Option<Pane> {
    Some(Pane {
        id: PaneId::new(host.clone(), &agent.window).ok()?,
        session: agent.session.clone(),
        name: agent.name.clone(),
        cmd: agent.harness.clone(),
        active: agent.focused,
    })
}

/// The overview card for one TuiOS agent on this host, or `None` if its window
/// id cannot be a pane id.
pub fn card(host: &HostName, agent: &Agent) -> Option<Card> {
    Some(Card {
        pane: pane(host, agent)?,
        kind: kind(agent),
        agent_id: agent.agent_session_id.clone(),
        state: state(agent),
        age: None,
        last: agent.message.clone(),
        prompt: None,
        risk: None,
        summary: None,
        neutral: None,
        tree: None,
    })
}

/// The attention item that means the agent is stopped on a prompt: an approval
/// or a question. Other kinds (mail, finished, errored...) do not block it.
pub fn asking<'a>(attention: &'a [Attention], window: &str) -> Option<&'a Attention> {
    attention
        .iter()
        .find(|a| a.window == window && matches!(a.kind.as_str(), "approval" | "question"))
}

/// [`card`] with the inbox applied: an agent with an approval or question in
/// `attention` is Blocked, and carries the prompt TuiOS peeked, if any.
pub fn inbox_card(
    host: &HostName,
    agent: &Agent,
    attention: &[Attention],
    peeked: Option<&Peeked>,
) -> Option<Card> {
    let mut card = card(host, agent)?;
    if asking(attention, &agent.window).is_some() {
        card.state = Some(State::Blocked);
        if let Some(peeked) = peeked {
            card.prompt = Some(peeked.prompt.clone());
            card.neutral = Some(peeked.object.clone());
        }
    }
    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_one_send_keys_word_from_a_closed_list() {
        for (name, word) in [
            ("enter", "Enter"),
            ("esc", "Escape"),
            ("tab", "Tab"),
            ("space", "Space"),
            (" ", "Space"),
            (",", "Comma"),
            ("backspace", "Backspace"),
            ("up", "Up"),
            ("left", "Left"),
            ("pagedown", "PageDown"),
            ("ctrl-c", "ctrl+c"),
            ("ctrl-alt-x", "ctrl+alt+x"),
            ("alt-enter", "alt+Enter"),
            ("q", "q"),
            ("G", "G"),
            ("/", "/"),
            ("-", "-"),
            ("0", "0"),
        ] {
            assert_eq!(key(name).as_deref(), Some(word), "{name}");
        }
        for name in [
            "",
            "yes",
            "Enter",
            "a b",
            "a,b",
            "ctrl-",
            "ctrl-;",
            "\n",
            "é",
            "ctrl-c,ctrl-c",
            "F1",
            "+",
            "\\",
            "^",
            "<",
        ] {
            assert_eq!(key(name), None, "{name:?}");
        }
    }

    #[test]
    fn a_worktree_answer_names_what_it_names_and_nothing_else() {
        assert_eq!(
            worktree_started(r#"{"name":"x-1","window_id":"w"}"#),
            (Some("x-1".into()), Some("w".into()))
        );
        assert_eq!(worktree_started("not json"), (None, None));
    }

    const AGENTS: &str = include_str!("../../../tests/fixtures/tuios/list-agents.json");
    const ATTENTION: &str = include_str!("../../../tests/fixtures/tuios/list-attention.json");
    const STARTED: &str = include_str!("../../../tests/fixtures/tuios/start-agent.json");
    const BLOCKED: &str = include_str!("../../../tests/fixtures/tuios/start-agent-blocked.json");
    const DELEGATED: &str = include_str!("../../../tests/fixtures/tuios/delegate.json");
    const PARENT: &str = "9cf206ec-841c-4920-a020-a4c7305d5bd0";

    fn agent(state: &str, last: &str) -> Agent {
        Agent {
            window: PARENT.into(),
            session: "s".into(),
            name: "n".into(),
            state: state.into(),
            last_state: last.into(),
            blocked_by: String::new(),
            needs_you: false,
            ready: false,
            message: String::new(),
            cwd: String::new(),
            harness: "codex".into(),
            agent_session_id: None,
            parent: None,
            root: None,
            meta: vec![],
            focused: false,
            toolbound: false,
        }
    }

    #[test]
    fn reads_parent_and_child() {
        let all = agents(AGENTS).unwrap();
        assert_eq!(all.len(), 2);
        let (p, c) = (&all[0], &all[1]);
        assert_eq!((p.name.as_str(), p.window.as_str()), ("parent", PARENT));
        assert_eq!((p.parent.clone(), p.root.clone()), (None, None));
        assert_eq!(p.agent_session_id, None);
        assert_eq!(p.harness, "claude-code");
        assert!(p.ready && !p.needs_you);
        assert!(p.meta.is_empty());
        assert_eq!(c.name, "child");
        assert_eq!(c.parent.as_ref().unwrap().window, PARENT);
        assert_eq!(c.root.as_ref().unwrap().window, PARENT);
        assert_eq!(c.parent.as_ref().unwrap().session, "probe");
        assert_eq!(
            (c.state.as_str(), c.blocked_by.as_str()),
            ("needs_input", "question")
        );
        assert!(c.needs_you);
        assert!(c.message.starts_with("answer: Do you prefer"));
        assert_eq!(state(c), Some(State::Blocked));
    }

    #[test]
    fn reads_attention() {
        let items = attention(ATTENTION).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, "question");
        assert_eq!(items[0].window, "e9eea3f1-77e6-4d38-b8ba-b7e6b31c42c9");
        assert_eq!(items[0].parent.as_ref().unwrap().window, PARENT);
        assert_eq!(items[0].root.as_ref().unwrap().window, PARENT);
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        assert!(agents("not json").unwrap_err().contains("not JSON"));
        let e = agents(r#"{"success":false,"message":"x"}"#).unwrap_err();
        assert!(e.contains("failed") && e.contains('x'));
        assert!(
            agents(r#"{"success":true}"#)
                .unwrap_err()
                .contains("agents")
        );
        assert!(attention("[").is_err());
        assert!(
            attention(r#"{"success":true}"#)
                .unwrap_err()
                .contains("items")
        );
        // An agent with no window id is skipped, not guessed.
        assert!(
            agents(r#"{"agents":[{"session":"s"}]}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn meta_keeps_order_and_text_only() {
        let a = agents(
            r#"{"agents":[{"window_id":"w","session":"s","meta":{"b":"1","a":"2","n":3}}]}"#,
        )
        .unwrap();
        assert_eq!(
            a[0].meta,
            vec![("b".into(), "1".into()), ("a".into(), "2".into())]
        );
    }

    #[test]
    fn state_table() {
        for (s, last, want) in [
            ("needs_input", "", Some(State::Blocked)),
            ("errored", "", Some(State::Blocked)),
            ("working", "", Some(State::Working)),
            ("idle", "", Some(State::Waiting)),
            ("done", "", Some(State::Done)),
            ("limit_reached", "", Some(State::Waiting)),
            ("unknown", "working", Some(State::Working)),
            ("unknown", "needs_input", Some(State::Blocked)),
            ("unknown", "unknown", Some(State::Gone)),
            ("unknown", "none", Some(State::Gone)),
            ("unknown", "", Some(State::Gone)),
            ("none", "idle", None),
            ("mystery", "", Some(State::Gone)),
        ] {
            assert_eq!(state(&agent(s, last)), want, "{s}/{last}");
        }
        for (s, want) in [
            ("done", State::Toolbound),
            ("idle", State::Toolbound),
            ("working", State::Working),
            ("needs_input", State::Blocked),
        ] {
            let busy = Agent {
                toolbound: true,
                ..agent(s, "")
            };
            assert_eq!(state(&busy), Some(want), "{s} with background work");
        }
        let read = |extra: &str| {
            agents(&format!(
                r#"{{"agents":[{{"window_id":"w","session":"s"{extra}}}]}}"#
            ))
            .unwrap()[0]
            .toolbound
        };
        assert!(read(r#","waits_on":"1 background shell""#));
        assert!(read(r#","subagents":2"#));
        assert!(!read(r#","waits_on":"","subagents":0"#));
    }

    #[test]
    fn blocked_agents_need_input() {
        for (s, last, want) in [
            ("needs_input", "", true),
            ("errored", "", true),
            ("unknown", "needs_input", true),
            ("working", "", false),
            ("unknown", "idle", false),
        ] {
            assert_eq!(needs_input(&agent(s, last)), want, "{s}/{last}");
        }
    }

    #[test]
    fn window_ids() {
        assert!(is_window_id(PARENT));
        assert!(!is_window_id("%7"));
        assert!(!is_window_id(""));
        assert!(!is_window_id("9cf206ec-841c-4920-a020-a4c7305d5bd")); // one short
        assert!(!is_window_id("9cf206ec-841c-4920-a020-a4c7305d5bdg")); // not hex
    }

    #[test]
    fn version_of_real_output() {
        let out = "tuios version 0.13.3 [pure-Go backend]\ncommit abc\n";
        assert_eq!(version(out), Some(PINNED));
        assert_eq!(version("hello"), None);
        assert_eq!(version(""), None);
    }

    #[test]
    fn card_id_is_host_slash_uuid() {
        let host = HostName::new("box").unwrap();
        let all = agents(AGENTS).unwrap();
        let card = card(&host, &all[1]).unwrap();
        assert_eq!(card.pane.id.qualified(), format!("box/{PARENT_CHILD}"));
        assert_eq!(card.kind, Some(Kind::Claude));
        assert_eq!(card.state, Some(State::Blocked));
        assert_eq!(card.pane.name, "child");
    }

    const PEEK_APPROVAL: &str = include_str!("../../../tests/fixtures/tuios/peek-approval.json");
    const PEEK_QUESTION: &str = include_str!("../../../tests/fixtures/tuios/peek-question.json");
    const PEEK_NONE: &str = include_str!("../../../tests/fixtures/tuios/peek-none.json");
    const ATTENTION_APPROVAL: &str =
        include_str!("../../../tests/fixtures/tuios/list-attention-approval.json");

    fn field(v: &Value, name: &str) -> String {
        text(v, name)
    }

    fn options(v: &Value) -> &[Value] {
        match v.get("options") {
            Some(Value::List(o)) => o,
            _ => panic!("no options"),
        }
    }

    #[test]
    fn permission_prompt() {
        let att = attention(ATTENTION_APPROVAL).unwrap();
        let p = prompt(PEEK_APPROVAL, att.first(), None).unwrap().unwrap();
        assert_eq!(p.id, "3238f3e4bf6294dd");
        let v = json::parse(&p.object).unwrap();
        assert_eq!(field(&v, "id"), "3238f3e4bf6294dd");
        assert_eq!(field(&v, "kind"), "permission");
        assert_eq!(field(&v, "tool"), "Bash");
        assert_eq!(field(&v, "command"), "date > stamp.txt && ls -la");
        assert_eq!(
            field(&v, "summary"),
            "Write date to stamp.txt and list directory"
        );
        assert_eq!(field(&v, "question"), "Do you want to proceed?");
        assert_eq!(field(&v, "risk"), "desk");
        let o = options(&v);
        let keys: Vec<_> = o.iter().map(|o| field(o, "key")).collect();
        assert_eq!(keys, ["1", "2", "3", "4"]);
        assert_eq!(field(&o[0], "effect"), "once");
        assert_eq!(field(&o[1], "effect"), "always");
        assert!(field(&o[1], "label").contains("for-the-prompt-width/probe"));
        assert_eq!(
            field(&o[1], "scope"),
            "/home/user/dev/probe/a-long-folder-name-that-wraps-over-the-line-for-the-prompt-width/probe"
        );
        assert_eq!(field(&o[2], "effect"), "");
        assert_eq!(field(&o[3], "effect"), "deny");
        assert_eq!(p.prompt.options.len(), 4);
        assert_eq!(
            p.prompt.question,
            "Do you want to proceed?\ndate > stamp.txt && ls -la"
        );
    }

    // A question with previews on a phone-width pane: the screen holds only the
    // footer (as tuios peeked it), so the card comes from the transcript.
    #[test]
    fn a_pending_transcript_question_is_the_card_when_the_screen_lost_it() {
        let narrow = r#"{"found":true,"answerable":true,"actions":["deny","choose"],"kind":"approval","message":"notes · Esc to cancel","lines":["  Chat about this","Enter to select · ↑/↓ to navigate · n to add","notes · Esc to cancel"],"options":[],"prompt_id":"p1"}"#;
        let ask = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"AskUserQuestion","input":{"questions":[{"question":"Where should the tree live?","header":"Tree","multiSelect":false,"options":[{"label":"Sheet on tap (Recommended)","description":"One sheet","preview":"┌─┐\n└─┘"},{"label":"Third tab","description":"A tab"}]}]}}]}}"#;
        let transcript = format!("{{\"type\":\"user\"}}\n{ask}\n");
        let asked = pending_questions(&transcript).expect("pending");
        // What tuios lists for it at 44 columns.
        let att = Attention {
            id: "1".into(),
            kind: "approval".into(),
            window: "w".into(),
            session: "s".into(),
            name: "n".into(),
            harness: "claude-code".into(),
            summary: "approval: notes · Esc to cancel".into(),
            parent: None,
            root: None,
        };
        let p = prompt(narrow, Some(&att), Some(&asked)).unwrap().unwrap();
        let v = json::parse(&p.object).unwrap();
        assert_eq!(field(&v, "kind"), "choice");
        assert_eq!(field(&v, "id"), "p1");
        assert_eq!(field(&v, "question"), "Where should the tree live?");
        assert_eq!(field(&v, "summary"), "Tree");
        let o = options(&v);
        assert_eq!(o.len(), 2);
        assert_eq!(field(&o[0], "label"), "Sheet on tap");
        assert_eq!(o[0].get("recommended").map(Value::truthy), Some(true));
        assert_eq!(field(&o[0], "description"), "One sheet");
        assert_eq!(field(&o[0], "preview"), "┌─┐\n└─┘");
        assert_eq!(field(&o[1], "key"), "2");
        assert_eq!(field(v.get("other").unwrap(), "key"), "3");

        // Answered, or an approval on screen: the transcript is not used.
        let answered = format!(
            "{transcript}{{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"t1\"}}]}}}}\n"
        );
        assert_eq!(pending_questions(&answered), None);
        let approval = Attention {
            summary: "approve Bash: ls".into(),
            ..att
        };
        let p = prompt(narrow, Some(&approval), Some(&asked)).unwrap().unwrap();
        assert_eq!(field(&json::parse(&p.object).unwrap(), "kind"), "permission");
    }

    #[test]
    fn question_prompt() {
        let att = Attention {
            id: "1".into(),
            kind: "question".into(),
            window: "w".into(),
            session: "probe".into(),
            name: "perm".into(),
            harness: "claude-code".into(),
            summary: "ask".into(),
            parent: None,
            root: None,
        };
        let p = prompt(PEEK_QUESTION, Some(&att), None).unwrap().unwrap();
        let v = json::parse(&p.object).unwrap();
        assert_eq!(field(&v, "kind"), "choice");
        assert_eq!(field(&v, "tool"), "AskUserQuestion");
        assert_eq!(field(&v, "question"), "Which colour should the badge be?");
        assert_eq!(field(&v, "summary"), "Badge colour");
        let o = options(&v);
        assert_eq!(o.len(), 4);
        assert_eq!(field(&o[0], "label"), "Red");
        assert_eq!(field(&o[0], "description"), "Warm");
        assert_eq!(o[0].get("recommended").map(Value::truthy), Some(true));
        assert_eq!(field(&o[1], "description"), "Calm");
        assert_eq!(field(&o[2], "description"), "Fresh");
        assert_eq!(
            (field(&o[3], "key").as_str(), field(&o[3], "label").as_str()),
            ("5", "Chat about this")
        );
        let other = v.get("other").unwrap();
        assert_eq!(
            (field(other, "key").as_str(), field(other, "label").as_str()),
            ("4", "Type something.")
        );
        // No attention item: the offered actions (no "approve") say it is a choice.
        let q = prompt(PEEK_QUESTION, None, None).unwrap().unwrap();
        assert_eq!(q.object, p.object);
    }

    #[test]
    fn unrecognised_layout_keeps_option_labels() {
        let p = prompt(
            r#"{"found":true,"answerable":true,"actions":["choose"],"lines":["???"],"options":[{"n":1,"label":"A"}],"prompt_id":"x"}"#,
            None,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            p.prompt.options,
            [Choice {
                key: "1".into(),
                label: "A".into()
            }]
        );
    }

    #[test]
    fn prompt_none_and_refusals() {
        assert_eq!(prompt(PEEK_NONE, None, None), Ok(None));
        assert!(prompt("nope", None, None).unwrap_err().contains("not JSON"));
        assert!(
            prompt(r#"{"success":false,"message":"x"}"#, None, None)
                .unwrap_err()
                .contains("failed")
        );
        assert!(
            prompt(r#"{"success":true}"#, None, None)
                .unwrap_err()
                .contains("found")
        );
        assert_eq!(
            prompt(r#"{"found":true,"answerable":false}"#, None, None),
            Ok(None)
        );
    }

    const PARENT_CHILD: &str = "e9eea3f1-77e6-4d38-b8ba-b7e6b31c42c9";

    #[test]
    fn reads_a_ready_start() {
        let s = started(STARTED).unwrap();
        assert_eq!(s.window, "6084c1fd-cdda-4cf6-a155-1a482036692b");
        assert_eq!(s.session, "ay187probe");
        assert!(s.created_session && s.ready && s.waits.is_none());
    }

    #[test]
    fn a_blocked_start_keeps_its_pane_and_says_what_it_waits_on() {
        let s = started(BLOCKED).unwrap();
        assert_eq!(s.window, "83959747-9242-45f4-9a0e-6c1ae2b4a18d");
        assert!(!s.ready && !s.created_session);
        assert!(s.waits.unwrap().contains("trust"));
    }

    #[test]
    fn reads_a_delegation() {
        let s = started(DELEGATED).unwrap();
        assert_eq!(s.window, "47d9a0c5-1f43-428d-a964-dffb4c82c7ef");
        assert!(s.ready && s.waits.is_none());
    }

    #[test]
    fn json_without_a_window_is_refused() {
        assert!(
            started(r#"{"success":false,"message":"no"}"#)
                .unwrap_err()
                .contains("no")
        );
        assert!(started("nope").is_err());
        let odd = started(r#"{"window_id":"w","outcome":"timeout"}"#).unwrap();
        assert!(!odd.ready && odd.waits.unwrap().contains("timeout"));
    }
}
