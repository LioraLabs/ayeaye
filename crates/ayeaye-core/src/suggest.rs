//! Shell commands an agent's message asks the person to run.
//!
//! Two spellings count: Claude Code's "type `! <command>`" and a fenced block
//! marked as shell. Each command gets an id, the hash of its text, so a page can
//! name a command without ever sending command text back: the server reads the
//! message again and runs only a command whose id matches.

use sha2::{Digest, Sha256};

/// Fence info strings that mark a block as something to type at a shell.
const SHELL_FENCES: &[&str] = &["sh", "bash", "shell", "zsh", "console", "terminal"];

/// The commands `text` suggests, in order, each once.
pub fn commands(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut add = |command: String| {
        if !command.is_empty() && !found.contains(&command) {
            found.push(command);
        }
    };
    let mut fence: Option<(bool, Vec<&str>)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(info) = trimmed.strip_prefix("```") {
            match fence.take() {
                Some((true, body)) => add(body.join("\n").trim().to_string()),
                Some((false, _)) => {}
                None => fence = Some((SHELL_FENCES.contains(&info.trim()), Vec::new())),
            }
            continue;
        }
        match &mut fence {
            // A console transcript's prompt is not part of the command.
            Some((_, body)) => body.push(line.strip_prefix("$ ").unwrap_or(line)),
            None => bang_spans(line).into_iter().for_each(&mut add),
        }
    }
    found
}

/// The `` `! command` `` code spans of one line.
fn bang_spans(line: &str) -> Vec<String> {
    line.split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|span| span.strip_prefix("! "))
        .map(|command| command.trim().to_string())
        .collect()
}

/// The id a page names `command` by.
pub fn id(command: &str) -> String {
    Sha256::digest(command.as_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{commands, id};

    #[test]
    fn claude_codes_bang_form_is_a_command() {
        assert_eq!(
            commands("Run it yourself: type `! gh auth login` in the prompt."),
            vec!["gh auth login"]
        );
    }

    #[test]
    fn plain_code_spans_and_inequalities_are_not() {
        assert!(commands("set `x != y` and `!important`, see `cargo test`").is_empty());
    }

    #[test]
    fn a_shell_fence_is_one_command_without_console_prompts() {
        let text =
            "Then:\n\n```bash\n$ cd ~/dev\n$ make deploy\n```\n\n```console\ngh auth status\n```";
        assert_eq!(
            commands(text),
            vec!["cd ~/dev\nmake deploy", "gh auth status"]
        );
    }

    #[test]
    fn other_fences_are_not_commands_and_hide_their_spans() {
        let text = "```rust\nlet a = \"`! rm -rf /`\";\n```\n```\nls\n```";
        assert!(commands(text).is_empty());
    }

    #[test]
    fn an_unclosed_fence_suggests_nothing_and_repeats_count_once() {
        assert_eq!(commands("`! make` or `! make`\n```sh\nmake"), vec!["make"]);
    }

    #[test]
    fn ids_are_short_stable_and_differ() {
        assert_eq!(id("make"), id("make"));
        assert_eq!(id("make").len(), 16);
        assert_ne!(id("make"), id("make "));
    }
}
