//! A terminal capture, read as the lines a client shows.

use crate::json;
use crate::peer::{HostName, PaneId};

/// The lines of a capture, as they are held and sent.
///
/// A line carrying escapes keeps its trailing spaces — they may be painted
/// background, and trimming them would strip the colour off the right-hand end
/// of a TUI's panel. A line with no escapes in it is right-trimmed, because the
/// spaces a terminal pads it to the grid width with are nothing but bytes on the
/// radio.
pub fn lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(|line| {
            if line.contains(ESC) {
                line.to_string()
            } else {
                line.trim_end().to_string()
            }
        })
        .collect()
}

/// The escape byte a capture writes colour with.
const ESC: char = '\u{1b}';

/// Whether a line would look empty on screen.
///
/// A capture emits SGR sequences and nothing cursor-y, so a line that is
/// blank apart from its colouring is blank. Written as a scan rather than a
/// pattern because there is no regex crate below the shell and there must not
/// be one: the core declares no dependencies at all.
pub fn blank(line: &str) -> bool {
    let mut rest = line;
    while let Some(start) = rest.find(ESC) {
        if !rest[..start].trim().is_empty() {
            return false;
        }
        // `\x1b[` then the parameter bytes then `m`. Anything else is not an SGR
        // sequence, and is left alone rather than guessed at — a line that is
        // not blank must never be mistaken for one.
        let Some(after) = rest[start..].strip_prefix("\u{1b}[") else {
            return false;
        };
        let end = after.find(|c: char| !matches!(c, '0'..='9' | ';' | ':'));
        match end {
            Some(index) if after[index..].starts_with('m') => rest = &after[index + 1..],
            _ => return false,
        }
    }
    rest.trim().is_empty()
}

/// The whole capture as one block.
///
/// The whole thing rather than the last `rows` of it: trimming decapitates a
/// full-screen TUI, whose top box is as important as its bottom.
pub fn whole(lines: &[String]) -> String {
    let mut kept = lines;
    while kept.last().is_some_and(|line| blank(line)) {
        kept = &kept[..kept.len() - 1];
    }
    kept.join("\n")
}

/// Number of lines in a regular terminal poll.
pub const POLL_LINES: usize = 500;

/// The body `/api/pane` answers with.
pub fn whole_body(text: &str, more: bool) -> String {
    let extra = if more { r#","more":true"# } else { "" };
    format!("{{\"text\":{}{extra}}}", json::string(text))
}

/// A live pane, as the panel needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    /// Qualified with the machine it is on, always.
    pub id: PaneId,
    /// The TuiOS session.
    pub session: String,
    /// The agent's name.
    pub name: String,
    /// What the pane is running, by the harness's reckoning.
    pub cmd: String,
    /// Whether TuiOS has it focused.
    pub active: bool,
}

impl Pane {
    /// `<agent> <name> in <session>`: how a listener or a lock screen tells one
    /// agent from another. `agent` is what the caller calls the harness; the
    /// name is left out when the agent has none.
    pub fn subject(&self, agent: &str) -> String {
        let name = if self.name.is_empty() {
            String::new()
        } else {
            format!(" {}", self.name)
        };
        format!("{agent}{name} in {}", self.session)
    }
}

/// The body `/api/panes` answers with.
///
/// The daemon's shape — the host this list came from, then the panes — with the
/// five fields `share/app.html` reads off each card. The id is qualified, and
/// the client carries it opaquely: nothing in the page splits it, which is what
/// lets a federated id and a local one be the same string to everything above
/// this line.
///
/// `failed` is what to say when TuiOS could not be asked at all. It is a field
/// rather than a status code because the panel must keep rendering; an empty
/// list with no explanation is the specific lie this app exists to prevent,
/// since "no agents need you" and "I could not look" are opposite answers.
pub fn panes_body(host: &HostName, panes: &[Pane], failed: Option<&str>) -> String {
    let mut body = format!("{{\"host\":{},\"panes\":[", json::string(host.as_str()));
    for (index, pane) in panes.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        body.push_str(&format!(
            "{{\"id\":{},\"session\":{},\"name\":{},\"cmd\":{},\"active\":{}}}",
            json::string(&pane.id.qualified()),
            json::string(&pane.session),
            json::string(&pane.name),
            json::string(&pane.cmd),
            pane.active,
        ));
    }
    body.push(']');
    if let Some(failed) = failed {
        body.push_str(&format!(",\"error\":{}", json::string(failed)));
    }
    body.push('}');
    body
}

#[cfg(test)]
mod tests {
    use super::{blank, lines, whole, whole_body};

    fn owned(list: &[&str]) -> Vec<String> {
        list.iter().map(|line| line.to_string()).collect()
    }

    // AYEAYE-47 — a line that is blank apart from its colouring is blank. A terminal
    // pads a repainted screen with them, and a screen whose trailing lines were
    // kept would change its token every time a TUI repainted the same frame.
    #[test]
    fn a_line_is_blank_when_nothing_but_colour_is_left_of_it() {
        assert!(blank(""));
        assert!(blank("   "));
        assert!(blank("\u{1b}[0m"));
        assert!(blank("\u{1b}[38;5;244m   \u{1b}[0m"));
        // The colon form is real: `38:2:255:0:0` is the direct-colour spelling.
        assert!(blank("\u{1b}[38:2:255:0:0m \u{1b}[m"));
        assert!(!blank("x"));
        assert!(!blank("\u{1b}[31mx\u{1b}[0m"));
        assert!(!blank("  text  "));
    }

    // AYEAYE-47 — only SGR. A capture emits colour and nothing
    // cursor-y, so anything else in a line is content: a sequence this does not
    // understand must leave the line looking non-blank rather than being
    // skipped over as decoration.
    #[test]
    fn an_escape_that_is_not_colour_is_not_treated_as_decoration() {
        assert!(!blank("\u{1b}[2J"));
        assert!(!blank("\u{1b}]0;title\u{7}"));
        assert!(!blank("\u{1b}"));
        assert!(!blank("\u{1b}[31"));
    }

    // AYEAYE-47 — a line with escapes keeps its trailing spaces, because they
    // may be painted background; a line without them is right-trimmed, because
    // the terminal padded it to the grid and those bytes are nothing.
    #[test]
    fn a_coloured_line_keeps_its_padding_and_a_plain_one_does_not() {
        let raw = "plain   \n\u{1b}[44mpainted   \u{1b}[0m   \nlast";
        assert_eq!(
            lines(raw),
            owned(&["plain", "\u{1b}[44mpainted   \u{1b}[0m   ", "last"])
        );
        assert!(lines("").is_empty());
        // A trailing newline is a line ending, not an extra line — `str::lines`
        // and Python's `splitlines` agree, and the daemon relies on it.
        assert_eq!(lines("one\n"), owned(&["one"]));
    }

    // AYEAYE-47 — the whole-text shape is the whole capture, not the last
    // screenful. Trimming to the screen decapitates a full-screen TUI, whose top
    // box is as important as its bottom.
    #[test]
    fn the_whole_shape_is_the_whole_capture_without_its_trailing_blanks() {
        assert_eq!(whole(&owned(&["a", "", "b", "", "  "])), "a\n\nb");
        assert_eq!(whole(&owned(&["", " "])), "");
        assert!(whole(&[]).is_empty());
    }

    // AYEAYE-47 — the body the panel reads when it did not ask for a diff:
    // the text is a JSON string, so an escape byte in a coloured line cannot
    // end it.
    #[test]
    fn the_whole_body_carries_the_text() {
        assert_eq!(whole_body("x", true), r#"{"text":"x","more":true}"#);
        assert_eq!(whole_body("hi\nthere", false), r#"{"text":"hi\nthere"}"#);
        assert_eq!(
            whole_body("\u{1b}[31mred\"", false),
            r#"{"text":"\u001b[31mred\""}"#
        );
    }
}
