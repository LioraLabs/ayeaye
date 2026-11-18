//! What a claude session id and its transcript file are called.

/// Canonical metadata field shared with filesystem observers.
pub const SESSION_ID: &str = "sessionId";

/// What a transcript is called.
const TRANSCRIPT: &str = ".jsonl";

/// How much of a session id must be plain hex before the dashes start.
const HEX_HEAD: usize = 8;

/// Whether `id` is a session id claude could have written.
///
/// **This is a security control, not a formatting nicety.** The id comes out of
/// a file this server did not write, and it goes on to select entries from a
/// directory scan; an id carrying a separator or a `..` is one that could aim
/// that scan outside the projects directory. Matched rather than trusted, the
/// way the daemon matches it: eight hex characters, then hex and dashes.
pub fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let Some((head, tail)) = bytes.split_at_checked(HEX_HEAD) else {
        return false;
    };
    head.iter()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && tail
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

/// Whether `name` — one entry of one directory under the projects root — is
/// the transcript of session `id`.
///
/// A fixed prefix-and-suffix test rather than a pattern match, which is what
/// the daemon's `glob(projects/*/<id>*.jsonl)` comes to once the wildcard is
/// gone. The id is re-checked here rather than only at its source: this is the
/// function that turns an id into a file, so it is the one that must refuse an
/// id that is not one.
pub fn transcript_name(name: &str, id: &str) -> bool {
    valid_id(id) && name.starts_with(id) && name.ends_with(TRANSCRIPT)
}

#[cfg(test)]
mod tests {
    use super::{transcript_name, valid_id};

    const ID: &str = "0123abcd-dead-beef-0000-111122223333";

    // AYEAYE-45 — the id is pasted into a directory scan, and this is what
    // stops a file that says something else about itself from aiming that scan
    // somewhere else. The pattern is the control; the scan is not.
    #[test]
    fn an_id_that_could_aim_a_scan_elsewhere_is_refused() {
        for hostile in [
            "../../../../etc/passwd",
            "0123abcd/../../secrets",
            "0123abcd/..",
            "/etc/passwd",
            "0123ABCD",
            "0123abc",
            "",
            "0123abcz",
            "0123abcd*",
        ] {
            assert!(!valid_id(hostile), "{hostile} is not a session id");
        }
        assert!(
            valid_id("0123abcd"),
            "eight hex is the shortest one there is"
        );
        assert!(valid_id(ID));
    }

    // AYEAYE-45 — a fixed prefix-and-suffix test is what the daemon's
    // `<id>*.jsonl` comes to, and the id is re-checked here because this is the
    // function that turns an id into a file.
    #[test]
    fn a_transcript_is_named_for_its_session() {
        assert!(transcript_name(&format!("{ID}.jsonl"), ID));
        assert!(transcript_name(&format!("{ID}-1.jsonl"), ID));
        assert!(!transcript_name(&format!("{ID}.json"), ID));
        assert!(!transcript_name("something-else.jsonl", ID));
        assert!(!transcript_name(".jsonl", ""));
        assert!(
            !transcript_name("passwd.jsonl", "../../etc/passwd"),
            "an id that is not one names no transcript"
        );
    }
}
