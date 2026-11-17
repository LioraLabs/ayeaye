//! Starting an agent in a pane, and stopping one.
//!
//! Nothing here runs TuiOS, opens a directory or types anything. This is what
//! there is to decide — which agents may be started, what the session is
//! called, what a prompt may hold, and what each answer and refusal says — and
//! the shell above turns the answers into subprocesses.

use crate::json;
use crate::peer::PaneId;

/// One agent this daemon knows how to start.
///
/// There is no way to make one but [`agent`], and no way to make that answer
/// with something that is not on [`AGENTS`]. That is the whole design: this
/// endpoint starts processes on the user's machine at the word of anything
/// holding the token, so "which program" must not be a string any caller can
/// spell. A function taking `&str` would have left the allowlist a convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    name: &'static str,
    command: &'static str,
}

impl Agent {
    /// What the panel calls it, which is also what the request asked for.
    pub fn name(self) -> &'static str {
        self.name
    }

    /// The program that starts it.
    pub fn command(self) -> &'static str {
        self.command
    }
}

/// The agents that may be started, and the command each one is.
///
/// `bin/ayeaye:1387`. A line added here is a program this daemon will start on
/// somebody's machine when a request asks it to, so
/// `the_list_is_exactly_these_two_agents` pins the whole table rather than the
/// entries somebody thought to check.
pub const AGENTS: &[Agent] = &[
    Agent {
        name: "claude",
        command: "claude",
    },
    Agent {
        name: "codex",
        command: "codex",
    },
];

/// The agent this name asks for, if it is one we start at all.
pub fn agent(name: &str) -> Option<Agent> {
    AGENTS.iter().copied().find(|agent| agent.name == name)
}

/// How much of a prompt is kept. `bin/ayeaye:2701`.
///
/// Characters, not bytes, because that is what the daemon counts and because a
/// cut in the middle of a character is not text. The number lives here rather
/// than beside the request that applies it: it is a decision about what this
/// app does with a prompt, and a decision that exists only as a literal in a
/// request handler is one that disappears the next time the handler is
/// rewritten.
pub const PROMPT_LIMIT: usize = 4000;

/// The prompt, cut to [`PROMPT_LIMIT`].
pub fn within_limit(prompt: &str) -> &str {
    match prompt.char_indices().nth(PROMPT_LIMIT) {
        Some((end, _)) => &prompt[..end],
        None => prompt,
    }
}

/// What the tmux session for a project is called.
///
/// The `ftz`/`ftn` convention `bin/ayeaye` mirrors: the last path component,
/// unless the project names itself in `.tmux.yaml`, with the two characters
/// tmux reads as target separators folded to underscores.
///
/// The file's *text* is the argument rather than the path, so this stays a
/// decision. Reading it is the shell's, and a project without one passes
/// `None` — which is not the same as passing an empty file, though both end up
/// at the directory's own name.
pub fn session_name(dir: &str, tmux_yaml: Option<&str>) -> String {
    // Split on the separator rather than asking `std::path`: the daemon uses
    // `os.path.basename`, which is POSIX-only wherever it runs, and a path that
    // came out of a JSON body should not be read one way here and another way
    // on the machine that will `cd` into it.
    let trimmed = dir.trim_end_matches('/');
    let from_dir = match trimmed.rsplit('/').next().unwrap_or_default() {
        "" => "root",
        last => last,
    };
    tmux_yaml
        .and_then(declared_name)
        .unwrap_or(from_dir)
        .replace(SEPARATORS, "_")
}

/// The characters tmux reads as target separators, folded out of a session
/// name.
///
/// A tmux target is `session:window.pane`, so a name carrying either of these
/// cannot be typed at a tmux prompt as the session it names — `tmux attach -t
/// work:9` attaches to window 9 of `work`. The name is something a person uses,
/// and this keeps it usable. `bin/ayeaye:1403` folds only the dot.
///
/// **This is not what stops a project from reaching another project's session.**
/// TuiOS gets the name as one `--session=` argv word, so nothing here can make
/// it read as another flag or a second word. The fold is for TuiOS's own sake:
/// it reads `HOST:SESSION` as another machine, so a name with a colon would
/// start the agent somewhere else; the dot is folded as it always was.
const SEPARATORS: &[char] = &[':', '.'];

/// The `session_name:` a project declares, if it declares one.
///
/// The first such line and nothing else — this is not a YAML parser and must
/// not become one. `bin/ayeaye` reads the file the same way, one line at a
/// time, stopping at the first hit.
fn declared_name(tmux_yaml: &str) -> Option<&str> {
    tmux_yaml
        .lines()
        .find_map(|line| line.strip_prefix("session_name:"))
        .map(str::trim)
        .filter(|declared| !declared.is_empty())
}

/// Every run of whitespace becomes one space, and the ends lose theirs.
///
/// `bin/ayeaye`'s `" ".join(prompt.split())`, with one difference worth naming:
/// Python counts the C0 separators `\x1c`–`\x1f` as whitespace and Rust does
/// not, so those survive this and the caller refuses any control character left
/// over. That is the safe direction — a byte nobody typed on purpose is refused
/// rather than silently becoming a space.
pub fn one_line(prompt: &str) -> String {
    prompt.split_whitespace().collect::<Vec<&str>>().join(" ")
}

/// Whether the text holds a character a terminal would act on.
pub fn carries_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// The prompt an agent is started with: cut to [`PROMPT_LIMIT`], collapsed to one
/// line, or the sentence saying why it cannot be one.
pub fn prompt(raw: &str) -> Result<String, &'static str> {
    let one = one_line(within_limit(raw));
    if carries_control(&one) {
        return Err(refused::CONTROL_IN_PROMPT);
    }
    Ok(one)
}

/// What the panel is told after an agent has been started.
///
/// The pane id is **qualified** — `desktop/<window uuid>` — because every id
/// `/api/panes` hands out carries its host and the panel takes this field as
/// its selection; hence a [`PaneId`] and not a string. `waits` is present only
/// when the agent is not at its prompt: the pane exists either way, and a
/// blocked start must still name it.
pub fn started_body(
    pane: &PaneId,
    session: &str,
    created_session: bool,
    agent: Agent,
    waits: Option<&str>,
) -> String {
    let waits = waits.map_or(String::new(), |why| {
        format!(",\"waits\":{}", json::string(why))
    });
    format!(
        "{{\"pane\":{},\"session\":{},\"created\":{},\"agent\":{}{waits}}}",
        json::string(&pane.qualified()),
        json::string(session),
        json::string(if created_session { "session" } else { "window" }),
        json::string(agent.name()),
    )
}

/// What the panel is told after a pane has been killed.
///
/// That it happened, and nothing about what is left. The panel re-reads the
/// pane list afterwards, which is what makes "the panel reflects it" a fact
/// about tmux rather than a claim made here.
pub fn killed_body() -> &'static str {
    r#"{"ok":true}"#
}

/// The sentences a spawn or a kill is refused with.
///
/// Transcribed from `bin/ayeaye` rather than reinvented. They are read by
/// whoever is holding the phone — `share/app.html` puts `d.error` on screen
/// unchanged — and the daemon's wording is what that person has been reading
/// until now. Keeping them here rather than at the call site is also what
/// makes them somebody's decision instead of a literal in a request handler.
pub mod refused {
    /// The agent named is not on the allowlist. `bin/ayeaye:1889`.
    pub const UNKNOWN_AGENT: &str = "unknown agent";
    /// The project path is not a directory. `bin/ayeaye:1891`.
    pub const NO_SUCH_DIRECTORY: &str = "no such directory";
    /// A kill naming a pane that is not in the list this server just read.
    /// `bin/ayeaye:1934`. Deliberately the same answer for a pane that does not
    /// exist, one that is hidden, and one on a machine we have never heard of:
    /// the panel offers only panes it was given, so anything else is a caller
    /// asking about a pane that is not theirs to ask about.
    pub const NO_SUCH_PANE: &str = "no such pane";

    /// A request naming a machine this deployment has never heard of.
    ///
    /// One of the two refusals here with no counterpart in `bin/ayeaye`, which
    /// has never had a second machine to be asked about. The name is quoted
    /// back because the caller is the only one who can correct it, and it came
    /// from the caller in the first place.
    pub fn no_such_machine(named: &str) -> String {
        format!("no machine here is called {named:?}")
    }

    /// A request naming a machine we know but cannot reach.
    ///
    /// Unreachable today — the registry holds one peer and it is this one — and
    /// written anyway, because it is what the `host` field means. The federated
    /// case arrives as this branch being taken rather than as a new one.
    pub fn not_reachable_yet(host: &str) -> String {
        format!("{host} is another machine, and reaching one is not built yet")
    }

    /// Start was given something that is not a ticket key.
    pub fn not_a_ticket(key: &str) -> String {
        format!("{key:?} is not a ticket key")
    }

    /// A prompt holding a control character that collapsing whitespace left.
    pub const CONTROL_IN_PROMPT: &str = "the prompt cannot carry control characters";

    /// Text typed into a pane holding a control character.
    pub const CONTROL_IN_TEXT: &str = "text cannot carry control characters";

    /// A delegated task with nothing to do.
    pub const EMPTY_TASK: &str = "a delegated agent needs a prompt: the task is empty";

    /// tmux refused the kill, quoting what it said. `bin/ayeaye:1939` for a
    /// tmux that could not be run at all, `:1941` for the empty-stderr
    /// fallback, `:1942` for a tmux that ran and said no.
    pub fn could_not_kill(said: &str) -> String {
        let said = said.trim();
        let said = if said.is_empty() {
            "tmux refused the request"
        } else {
            said
        };
        format!("could not kill pane: {said}")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AGENTS, Agent, PROMPT_LIMIT, agent, killed_body, one_line, prompt, refused, session_name,
        started_body, within_limit,
    };
    use crate::peer::{HostName, PaneId};

    fn claude() -> Agent {
        agent("claude").expect("claude is an agent")
    }

    fn pane(host: &str, pane: &str) -> PaneId {
        PaneId::new(HostName::new(host).expect("a host name"), pane).expect("a pane id")
    }

    // AYEAYE-51 — the agent is matched against a list, never interpolated: this
    // endpoint starts a process, and `bin/ayeaye` says so where it declares the
    // same table. A name that is not on it is refused rather than tried, and
    // there is no other way to get an `Agent` — which is what makes the list a
    // rule rather than a habit.
    #[test]
    fn only_the_agents_on_the_list_may_be_started() {
        assert_eq!(claude().command(), "claude");
        assert_eq!(claude().name(), "claude");
        assert_eq!(agent("codex").map(|it| it.command()), Some("codex"));
        for spelling in ["", "bash", "rm", "claude; rm -rf ~", "CLAUDE", " claude"] {
            assert!(agent(spelling).is_none(), "{spelling:?} is not an agent");
        }
    }

    // AYEAYE-51 — and the list is *these two*, whole. Asserting that claude and
    // codex are on it and that six other spellings are not leaves the table
    // open at the top: adding `("sh", "sh")` would keep every one of those
    // assertions true. This is the security boundary of the endpoint, so the
    // test closes the world rather than sampling it.
    #[test]
    fn the_agent_list_is_closed() {
        let listed: Vec<(&str, &str)> = AGENTS
            .iter()
            .map(|agent| (agent.name(), agent.command()))
            .collect();
        assert_eq!(listed, [("claude", "claude"), ("codex", "codex"),]);
    }

    // AYEAYE-51 — the session a project's agents live in, transcribed from
    // `bin/ayeaye`'s `session_name_for` rather than derived from this code. Two
    // agents started in one directory have to land in one session, and they can
    // only do that if this agrees with what the daemon has been naming sessions
    // all along.
    #[test]
    fn a_project_is_named_the_way_the_daemon_names_it() {
        assert_eq!(session_name("/home/alex/dev/ayeaye", None), "ayeaye");
        // Trailing slashes are stripped first, however many there are.
        assert_eq!(session_name("/home/alex/dev/ayeaye/", None), "ayeaye");
        assert_eq!(session_name("/home/alex/dev/ayeaye///", None), "ayeaye");
        // A dot is a pane separator to tmux, so it cannot be in the name.
        assert_eq!(session_name("/home/alex/.config/nvim.d", None), "nvim_d");
        // The root directory has no last component, and a session still needs
        // a name.
        assert_eq!(session_name("/", None), "root");
        assert_eq!(session_name("", None), "root");
        // A relative path is still a path.
        assert_eq!(session_name("ayeaye", None), "ayeaye");
    }

    // AYEAYE-51 — the fold, and what it is *for*. A session name is something a
    // person types: `tmux attach -t work:9` attaches to window 9 of `work`, so
    // a session nobody can name at a prompt is a session that is awkward to
    // reach outside this app. `bin/ayeaye:1403` folds the dot for the same
    // reason; the colon is folded here as well because it is the half of the
    // grammar that a person hits first.
    //
    // **It is not what stops one project reaching another project's session.**
    // That is `create` targeting the session id — see
    // `an_existing_session_is_targeted_by_its_id_and_never_by_its_name`. This
    // fold was tried as the defence and was one character out of date twice
    // over, which is the argument against ever making a character list load
    // bearing.
    //
    // It has one effect worth knowing: `say.hi` and `say_hi` fold together, so
    // two such directories share a session. Both are the user's own projects,
    // and the daemon has done this since it started folding the dot.
    #[test]
    fn a_name_cannot_carry_a_character_tmux_reads_as_a_target_separator() {
        assert_eq!(session_name("/dev/work:9", None), "work_9");
        assert_eq!(session_name("/dev/a:b.c", None), "a_b_c");
        assert_eq!(
            session_name("/dev/proj", Some("session_name: work:9\n")),
            "work_9",
            "a project that names itself does not get to skip this"
        );
    }

    // AYEAYE-51 — a project that names itself wins over its directory, which is
    // what makes `ftz` and this app agree about where a project's windows go.
    #[test]
    fn a_project_that_names_itself_in_tmux_yaml_wins() {
        let yaml = "windows:\n  - editor\nsession_name: work.bench\nroot: .\n";
        assert_eq!(
            session_name("/home/alex/dev/ayeaye", Some(yaml)),
            "work_bench"
        );
        // Only at the start of a line, and only the first one.
        assert_eq!(
            session_name(
                "/dev/proj",
                Some("session_name: first\nsession_name: second\n")
            ),
            "first"
        );
        assert_eq!(
            session_name("/dev/proj", Some("  session_name: indented\n")),
            "proj",
            "an indented key is not the key"
        );
        // A key with nothing after it leaves the directory's name standing,
        // rather than naming the session the empty string.
        assert_eq!(session_name("/dev/proj", Some("session_name:\n")), "proj");
        assert_eq!(
            session_name("/dev/proj", Some("   session_name:  \n")),
            "proj"
        );
        assert_eq!(session_name("/dev/proj", Some("")), "proj");
        // A file written on Windows, or by an editor that thinks it was. The
        // carriage return is trimmed with the rest of the whitespace, as
        // Python's `.strip()` trims it.
        assert_eq!(
            session_name("/dev/proj", Some("session_name: work\r\n")),
            "work"
        );
    }

    // AYEAYE-51 — a prompt arrives from the network, so its length is somebody
    // else's decision until this is applied. The cut is by character rather
    // than by byte: `bin/ayeaye`'s `[:4000]` counts characters, and a cut in
    // the middle of one is not text at all.
    #[test]
    fn a_prompt_is_cut_to_the_length_the_daemon_keeps() {
        assert_eq!(PROMPT_LIMIT, 4000);
        assert_eq!(within_limit("fix the tests"), "fix the tests");

        let long = "é".repeat(PROMPT_LIMIT + 500);
        let kept = within_limit(&long);
        assert_eq!(kept.chars().count(), PROMPT_LIMIT);
        // And it is still a string: cutting 4000 *bytes* off this would land
        // inside a character and could not be one.
        assert!(long.starts_with(kept));

        let exactly = "a".repeat(PROMPT_LIMIT);
        assert_eq!(within_limit(&exactly), exactly);
    }

    #[test]
    fn a_prompt_collapses_to_one_line() {
        assert_eq!(
            one_line("  fix\n  the\ttests \r\n please  "),
            "fix the tests please"
        );
        assert_eq!(one_line("   \n "), "");
    }

    #[test]
    fn a_prompt_is_cut_collapsed_and_refused_with_a_control_character() {
        assert_eq!(prompt(" a\n b "), Ok("a b".to_string()));
        assert_eq!(prompt("   "), Ok(String::new()));
        assert_eq!(prompt("a\u{1b}b"), Err(refused::CONTROL_IN_PROMPT));
        assert_eq!(
            prompt(&"a".repeat(PROMPT_LIMIT + 9)).unwrap().len(),
            PROMPT_LIMIT
        );
    }

    // AYEAYE-51 — the refusals, transcribed from `bin/ayeaye` rather than
    // reinvented. They are put on screen unchanged by `share/app.html`, so they
    // are the wording somebody has been reading until now; a fresh set would be
    // a change to the product nobody asked for.
    #[test]
    fn a_refusal_says_what_the_daemon_says() {
        assert_eq!(refused::UNKNOWN_AGENT, "unknown agent");
        assert_eq!(refused::NO_SUCH_DIRECTORY, "no such directory");
        assert_eq!(refused::NO_SUCH_PANE, "no such pane");
        assert_eq!(
            refused::could_not_kill("can't find pane: %99\n"),
            "could not kill pane: can't find pane: %99"
        );
        // tmux that failed and said nothing still has to produce a sentence,
        // or the panel shows "could not kill pane: " and trails off.
        assert_eq!(
            refused::could_not_kill("  \n"),
            "could not kill pane: tmux refused the request"
        );
    }

    // The body `share/app.html` reads after a spawn: the id is qualified, and
    // `waits` appears only when the agent is not at its prompt.
    #[test]
    fn a_start_answers_with_a_qualified_pane_and_what_was_made() {
        let window = "6084c1fd-cdda-4cf6-a155-1a482036692b";
        assert_eq!(
            started_body(&pane("desktop", window), "ayeaye", true, claude(), None),
            format!(
                r#"{{"pane":"desktop/{window}","session":"ayeaye","created":"session","agent":"claude"}}"#
            )
        );
        assert_eq!(
            started_body(
                &pane("desktop", window),
                r#"say "hi""#,
                false,
                claude(),
                Some("waits")
            ),
            format!(
                r#"{{"pane":"desktop/{window}","session":"say \"hi\"","created":"window","agent":"claude","waits":"waits"}}"#
            )
        );
    }

    // AYEAYE-51 — a kill says only that it happened. The panel re-reads the
    // pane list afterwards rather than being told what is left, which is what
    // makes "the panel reflects it" a fact about tmux rather than a claim in
    // this body.
    #[test]
    fn a_kill_answers_that_it_happened_and_nothing_else() {
        assert_eq!(killed_body(), r#"{"ok":true}"#);
    }
}
