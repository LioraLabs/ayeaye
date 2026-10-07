//! The machine's local calendar: the only place the C library's time zone code
//! is called, so that "today", "friday" and "a codex rollout's stamp" all mean
//! the same wall clock.

/// A calendar day: year, month, day.
pub type Day = (i32, u32, u32);

/// A moment as the local wall clock shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub epoch: i64,
    pub year: i32,
    pub month: u32,
    pub day: u32,
    /// 0 is Sunday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Seconds east of UTC at that moment.
    pub gmtoff: i64,
}

fn local(epoch: i64, tm: &libc::tm) -> Local {
    Local {
        epoch,
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        weekday: tm.tm_wday as u32,
        gmtoff: tm.tm_gmtoff,
    }
}

/// The local wall clock at `epoch` seconds.
pub fn at(epoch: i64) -> Option<Local> {
    // Zeroed rather than fielded: `tm` has members beyond the ones we read.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let secs = epoch as libc::time_t;
    // Reads the timezone and writes only `tm`.
    (!unsafe { libc::localtime_r(&secs, &mut tm) }.is_null()).then(|| local(epoch, &tm))
}

/// The local wall clock now.
pub fn now() -> Option<Local> {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    at(since.as_secs() as i64)
}

/// The instant a local wall-clock moment is, and that moment normalised
/// (`mktime` carries: day 40 is next month's). Month is 1-based.
///
/// `tm_isdst = -1` asks the C library to work out whether summer time was in
/// force on that day, rather than being told.
pub fn mktime(
    year: i32,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
) -> Option<Local> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year.checked_sub(1900)?;
    tm.tm_mon = month - 1;
    tm.tm_mday = day;
    tm.tm_hour = hour;
    tm.tm_min = minute;
    tm.tm_sec = second;
    tm.tm_isdst = -1;
    // Reads the timezone and writes back into `tm`, nothing else.
    let epoch = unsafe { libc::mktime(&mut tm) };
    (epoch != -1).then(|| local(epoch as i64, &tm))
}

/// `day` of `month` of `year` (any of them may overflow, `mktime` carries) and
/// its weekday (0 is Sunday). Noon, so the clock changing never moves the date.
pub fn civil(year: i32, month: u32, day: i32) -> Option<(Day, u32)> {
    let at = mktime(year, month as i32, day, 12, 0, 0)?;
    Some(((at.year, at.month, at.day), at.weekday))
}
