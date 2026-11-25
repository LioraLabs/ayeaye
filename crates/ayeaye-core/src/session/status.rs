//! What an agent is doing, as a card says it: the one vocabulary the wire, the
//! page and the notification settings share.
//!
//! The question behind every state is who the agent is waiting on. You:
//! [`State::Waiting`] or [`State::Done`]. Itself: [`State::Working`]. Its own
//! child agents: [`State::Delegating`]. Its own background tool calls:
//! [`State::Toolbound`].
//!
//! There is deliberately no state for "quiet for a while". How long it has
//! been quiet is what `age` is, and the card carries it next to the state: an
//! agent that handed you the turn three hours ago is still waiting on you, and
//! calling that idle only hid which of the two it was.

/// What a card says a session is doing.
///
/// The vocabulary `share/app.html` styles, exactly: a state the page has no
/// label for renders as a bare word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    /// A result landed, or you just sent something: the agent has the ball.
    Working,
    /// The turn is yours — the agent spoke last, or was never spoken to.
    Waiting,
    /// TuiOS says the agent finished: drawn as a filled disc, distinct from
    /// the idle ring.
    Done,
    /// Finished its own turn while a child agent in the TuiOS tree still works
    /// (or is blocked): the orchestrator is waiting on its delegates, not you.
    Delegating,
    /// Finished its own turn while a background tool call it started (a shell,
    /// a subagent) still runs: it will pick the turn back up itself. A busy
    /// child pane outranks this: such a card is [`State::Delegating`].
    Toolbound,
    /// Stopped at a prompt.
    Blocked,
    /// The agent could not be read. Distinct from working and from blocked,
    /// because rendering "could not read" as "fine" is the failure this app
    /// exists to prevent.
    Gone,
}

impl State {
    /// The turn is yours: the agent handed it back (waiting) or finished (done).
    pub fn turn_is_yours(self) -> bool {
        matches!(self, State::Waiting | State::Done)
    }

    /// The word the wire and the page use.
    pub fn as_str(self) -> &'static str {
        match self {
            State::Working => "working",
            State::Waiting => "waiting",
            State::Done => "done",
            State::Delegating => "delegating",
            State::Toolbound => "toolbound",
            State::Blocked => "blocked",
            State::Gone => "gone",
        }
    }

    /// The state this name means, or `None`.
    ///
    /// What `VOICE_NOTIFY_STATES` is read through: an unknown name in the
    /// setting (an old `running` included) configures nothing,
    /// exactly as it matched nothing when the daemon compared raw strings.
    pub fn of(name: &str) -> Option<State> {
        match name {
            "working" => Some(State::Working),
            "waiting" => Some(State::Waiting),
            "done" => Some(State::Done),
            "delegating" => Some(State::Delegating),
            "toolbound" => Some(State::Toolbound),
            "blocked" => Some(State::Blocked),
            "gone" => Some(State::Gone),
            _ => None,
        }
    }
}

/// An ISO-8601 UTC stamp's first nineteen characters as epoch seconds.
///
/// Both agents write `YYYY-MM-DDTHH:MM:SS` with a fractional part and a
/// trailing `Z`; only the whole seconds are read, as the daemon's
/// `strptime(ts[:19], ...)` reads them. Parsed as UTC rather than handed to
/// the local zone: this is compared against the clock, and a transcript
/// written in one timezone and read in another would otherwise be hours out —
/// in whichever direction made the session look freshest.
pub fn epoch(ts: &str) -> Option<f64> {
    let bytes = ts.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let bytes = &bytes[..19];
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let number = |range: core::ops::Range<usize>| -> Option<i64> {
        let piece = &bytes[range];
        if !piece.iter().all(u8::is_ascii_digit) {
            return None;
        }
        core::str::from_utf8(piece).ok()?.parse().ok()
    };
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        // 60 for a leap second, which `timegm` also accepts.
        || second > 60
    {
        return None;
    }
    Some((days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second) as f64)
}

fn leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year(year) => 29,
        _ => 28,
    }
}

/// Days since 1970-01-01 for a civil date. Howard Hinnant's `days_from_civil`,
/// which is exact over the whole proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::{State, epoch};

    // The vocabulary, as a whole: a state the client has no label
    // for renders as a bare word, so the page's label table has to carry
    // every state this can send — and `idle` has to be gone from both.
    #[test]
    fn every_state_the_server_can_send_has_a_label() {
        let app = include_str!("../../../../share/app.html");
        let labels = app
            .split("const STATE_LABEL = {")
            .nth(1)
            .expect("the label table")
            .split("};")
            .next()
            .expect("the table ends");
        for state in [
            State::Working,
            State::Waiting,
            State::Done,
            State::Delegating,
            State::Toolbound,
            State::Blocked,
            State::Gone,
        ] {
            assert!(
                labels.contains(&format!("{}:", state.as_str())),
                "no label for {}",
                state.as_str()
            );
            assert_eq!(State::of(state.as_str()), Some(state));
        }
        assert!(!labels.contains("idle"), "idle is gone from the client");
        assert_eq!(State::of("idle"), None, "idle is gone from the server");
    }

    // The stamp is read as UTC, against values `date -u +%s`
    // computed, so the arithmetic disagrees with the code rather than
    // agreeing by construction.
    #[test]
    fn a_stamp_is_epoch_seconds_in_utc() {
        assert_eq!(epoch("2026-03-04T09:00:00.000Z"), Some(1_772_614_800.0));
        assert_eq!(epoch("2026-03-04T11:00:00.000Z"), Some(1_772_622_000.0));
        assert_eq!(epoch("1970-01-01T00:00:00.000Z"), Some(0.0));
        // A leap year's extra day, through the civil-date arithmetic.
        assert_eq!(epoch("2000-02-29T12:30:45.000Z"), Some(951_827_445.0));
        // And what is not a stamp answers nothing rather than something.
        for bad in [
            "",
            "2026-03-04",
            "2026-03-04 09:00:00",
            "2026-13-04T09:00:00Z",
            "2026-02-30T09:00:00Z",
            "2026-03-04T24:00:00Z",
            "not a stamp at all!!",
        ] {
            assert_eq!(epoch(bad), None, "{bad:?} is not a stamp");
        }
    }
}
