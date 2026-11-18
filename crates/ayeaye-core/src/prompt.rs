//! The question an agent is stopped on, as the phone reads it.
//!
//! This is the one thing the app exists to get right: a session at a prompt is
//! the answer to "who needs me", and it must never read `working`. TuiOS peeks
//! the prompt; this module is the shape it is carried in and the JSON it is
//! written as.

use crate::json;
use crate::risk;

/// One option the pane is offering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// What to press to pick it: `1` through `9`, as the TUI numbers them.
    pub key: String,
    /// What it says, wrapped rows and the description under it folded in.
    pub label: String,
}

/// A question a pane is stopped on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The prose above the options, read back until the agent's turn starts.
    pub question: String,
    /// Every option, in the order they are drawn.
    pub options: Vec<Choice>,
}

/// The longest a label is carried at, in characters.
pub const LABEL_LIMIT: usize = 90;

/// The longest a question is carried at, in characters.
pub const QUESTION_LIMIT: usize = 400;

/// The body `/api/prompt` answers with.
///
/// `{"prompt":null}` when the pane is not stopped on anything, which is not the
/// same as an error and must not be sent as one: `share/app.html`'s `pollPrompt`
/// reads `d && d.prompt` and clears the card on a null, while a failed request
/// leaves the last card standing for the next poll to correct.
pub fn body(prompt: Option<&Prompt>) -> String {
    match prompt {
        None => r#"{"prompt":null}"#.to_string(),
        Some(prompt) => wrapped(&object(prompt)),
    }
}

/// An already-written prompt object (a TuiOS card's) in `{"prompt": …}`.
pub fn wrapped(object: &str) -> String {
    format!(r#"{{"prompt":{object}}}"#)
}

/// One prompt as a bare JSON object, without the `{"prompt": …}` wrapper.
///
/// Split from [`body`] because the overview carries the same object as a
/// field of every pane's card, where the wrapper would be a second spelling
/// of the shape `share/app.html` reads.
///
/// `risk` is computed here rather than carried on [`Prompt`] itself, which is
/// what lets both this endpoint and the overview's card carry it without a
/// second look at the screen: [`risk::classify`] is a pure function of the same
/// question and options already in hand, so there is nothing to fetch.
pub fn object(prompt: &Prompt) -> String {
    object_with_risk(prompt, risk::classify(prompt).as_str())
}

/// One prompt object carrying an already-published risk verdict.
///
/// Remote cards use this to relay the spoke's verdict byte-for-byte instead
/// of reclassifying it with a potentially different hub version.
pub fn object_with_risk(prompt: &Prompt, published_risk: &str) -> String {
    let mut out = format!(
        r#"{{"question":{},"options":["#,
        json::string(&prompt.question)
    );
    for (index, choice) in prompt.options.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            r#"{{"key":{},"label":{}}}"#,
            json::string(&choice.key),
            json::string(&choice.label)
        ));
    }
    out.push_str(&format!(r#"],"risk":{}}}"#, json::string(published_risk)));
    out
}

#[cfg(test)]
mod tests {
    use super::{Choice, Prompt, body};

    // AYEAYE-48 — the body `share/app.html`'s pollPrompt reads. A pane that is
    // not stopped on anything answers a null prompt rather than an error: the
    // page clears its card on a null and keeps the last one on a failure, and
    // those are opposite instructions.
    //
    // "Hook range?" names no recognized action at all, so `risk` lands
    // `desk` by the refusal bias's last rule — proof the field is on the
    // wire, not proof of any one marker.
    #[test]
    fn the_body_carries_the_question_and_a_card_per_option() {
        assert_eq!(body(None), r#"{"prompt":null}"#);
        let prompt = Prompt {
            question: "Hook range?".to_string(),
            options: vec![
                Choice {
                    key: "1".to_string(),
                    label: "Explicit".to_string(),
                },
                Choice {
                    key: "2".to_string(),
                    label: "Span it".to_string(),
                },
            ],
        };
        assert_eq!(
            body(Some(&prompt)),
            concat!(
                r#"{"prompt":{"question":"Hook range?","options":["#,
                r#"{"key":"1","label":"Explicit"},"#,
                r#"{"key":"2","label":"Span it"}"#,
                r#"],"risk":"desk"}}"#,
            )
        );
    }

    // AYEAYE-48 — a label is whatever an agent drew on a screen, escape bytes
    // and quotes included. One badly-drawn option must not end the string that
    // carries it, or the panel gets no prompt at all for the pane that has one.
    #[test]
    fn a_label_off_a_real_screen_cannot_break_the_body() {
        let prompt = Prompt {
            question: "say \"hi\"".to_string(),
            options: vec![Choice {
                key: "1".to_string(),
                label: "a\u{1b}[31mb".to_string(),
            }],
        };
        assert_eq!(
            body(Some(&prompt)),
            concat!(
                r#"{"prompt":{"question":"say \"hi\"","options":["#,
                r#"{"key":"1","label":"a\u001b[31mb"}],"risk":"desk"}}"#,
            )
        );
    }
}
