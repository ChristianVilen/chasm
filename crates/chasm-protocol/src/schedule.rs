//! Heartbeats: prompts chasm sends a session on a clock.

use chrono::{Offset, TimeZone};
use serde::{Deserialize, Serialize};

/// When a heartbeat wakes its session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeartbeatCadence {
    /// Every `every_ms`, from the heartbeat's creation. Never under a
    /// minute.
    Every { every_ms: u64 },
    /// Once, at `at_ms` (Unix milliseconds): a wake-up.
    At { at_ms: i64 },
    /// At the local clock times a 5-field cron expression names
    /// ([`Repeat::Cron`]).
    Cron { cron: String },
}

impl HeartbeatCadence {
    /// Whether it fires once.
    pub fn once(&self) -> bool {
        matches!(self, Self::At { .. })
    }

    /// How it repeats, unless it fires once.
    pub fn repeat(&self) -> Option<Repeat> {
        match self {
            Self::Every { every_ms } => Some(Repeat::Every {
                every_ms: *every_ms,
            }),
            Self::Cron { cron } => Some(Repeat::Cron { cron: cron.clone() }),
            Self::At { .. } => None,
        }
    }
}

/// How often a heartbeat or a watch repeats. A watch holds its field
/// inline: `"every_ms": 900000` or `"cron": "0 9 * * 1-5"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Repeat {
    /// Every `every_ms`, from an anchor (a creation or a start).
    Every { every_ms: u64 },
    /// At the times a standard 5-field cron expression (minute, hour, day
    /// of month, month, day of week) names, in the machine's local time
    /// zone. A time a clock change skips comes at the first instant after
    /// the change; one it repeats comes once.
    Cron { cron: String },
}

impl<'de> Deserialize<'de> for Repeat {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            every_ms: Option<u64>,
            cron: Option<String>,
        }
        let Fields { every_ms, cron } = Fields::deserialize(d)?;
        match (every_ms, cron) {
            (Some(every_ms), None) => Ok(Self::Every { every_ms }),
            (None, Some(cron)) => Ok(Self::Cron { cron }),
            (Some(_), Some(_)) => Err(serde::de::Error::custom("give every_ms or cron, not both")),
            (None, None) => Err(serde::de::Error::custom("say how often: every_ms or cron")),
        }
    }
}

impl Repeat {
    /// The first time after `after_ms` it falls due, with an interval
    /// counted from `anchor_ms`, in time zone `tz`. `None` for an
    /// expression that is invalid or never matches again.
    pub fn next_after<Tz: TimeZone>(&self, anchor_ms: i64, after_ms: i64, tz: &Tz) -> Option<i64> {
        match self {
            Self::Every { every_ms } => {
                let every = i64::try_from(*every_ms).unwrap_or(i64::MAX).max(1);
                let n = ((after_ms - anchor_ms).div_euclid(every) + 1).max(1);
                Some(anchor_ms.saturating_add(n.saturating_mul(every)))
            }
            Self::Cron { cron } => cron_next(&parse_cron(cron).ok()?, after_ms, tz),
        }
    }

    /// The repeat in words for the app: "Every 15 minutes", "Weekdays at
    /// 9:00", or a cron expression it can't put in words, as written.
    pub fn words(&self) -> String {
        match self {
            Self::Every { every_ms } => every_words(*every_ms),
            Self::Cron { cron } => cron_words(cron).unwrap_or_else(|| cron.trim().to_owned()),
        }
    }

    /// The repeat in short for the CLI: "every 10m", or "weekdays at 9:00
    /// (0 9 * * 1-5)".
    pub fn text(&self) -> String {
        match self {
            Self::Every { every_ms } => format!("every {}", every_text(*every_ms)),
            Self::Cron { cron } => match cron_words(cron) {
                Some(words) => format!("{} ({})", lower_first(&words), cron.trim()),
                None => format!("cron {}", cron.trim()),
            },
        }
    }
}

/// `s` with its first letter in lower case: "weekdays at 9:00".
pub fn lower_first(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_lowercase().chain(chars).collect())
}

fn parser() -> croner::parser::CronParser {
    croner::parser::CronParser::builder()
        .seconds(croner::parser::Seconds::Disallowed)
        .year(croner::parser::Year::Disallowed)
        // Every time named, wildcard or not, comes once in an hour the
        // clock repeats and just after the change in one it skips.
        .fixed_time_rule(croner::parser::FixedTimeRule::All)
        .build()
}

/// What is wrong with one of five fields, if one of them alone can't be
/// read: "the hour is 0 to 23, not “25”".
pub fn cron_fault(expr: &str) -> Option<String> {
    const FIELDS: [(&str, u32, u32); 5] = [
        ("minute", 0, 59),
        ("hour", 0, 23),
        ("day of the month", 1, 31),
        ("month", 1, 12),
        ("day of the week", 0, 7),
    ];
    let typed: Vec<&str> = expr.split_whitespace().collect();
    if typed.len() != FIELDS.len() {
        return None;
    }
    (typed.iter().zip(FIELDS).enumerate()).find_map(|(at, (field, (name, min, max)))| {
        let mut alone = ["*"; 5];
        alone[at] = field;
        let why = parser().parse(&alone.join(" ")).err()?;
        // A step isn't one of the values.
        let outside = (field.split(','))
            .filter_map(|part| part.split('/').next())
            .flat_map(|part| part.split('-'))
            .filter_map(|n| n.parse::<u32>().ok())
            .any(|n| !(min..=max).contains(&n));
        Some(match outside {
            true => format!("the {name} is {min} to {max}, not “{field}”"),
            false => format!(
                "the {name} can’t be “{field}”: {}",
                reason(&why.to_string())
            ),
        })
    })
}

/// What the parser said, as part of a sentence.
fn reason(why: &str) -> &str {
    why.trim_start_matches("Invalid pattern: ")
        .trim_end_matches('.')
}

/// Parses a standard 5-field cron expression (or a nickname such as
/// `@daily`), refusing one that never matches: why, if it can't be one.
pub fn parse_cron(expr: &str) -> Result<croner::Cron, String> {
    let cron = parser().parse(expr.trim()).map_err(|e| {
        cron_fault(expr).unwrap_or_else(|| {
            let why = e.to_string();
            let why = reason(&why);
            format!("not a 5-field cron expression, such as \"0 9 * * 1-5\" for weekdays at 9:00 ({why})")
        })
    })?;
    // Any time zone settles whether it ever matches.
    let from = chrono::Utc.timestamp_millis_opt(0).single();
    match from.map(|t| cron.find_next_occurrence(&t, false)) {
        Some(Ok(_)) => Ok(cron),
        _ => Err("the cron expression never matches: no date has that day and month".into()),
    }
}

/// The first time `cron` names that is after `after_ms`, in `tz`.
pub fn cron_next<Tz: TimeZone>(cron: &croner::Cron, after_ms: i64, tz: &Tz) -> Option<i64> {
    // Cron times are whole seconds: start from the second `after_ms` is in,
    // exclusively, so a time in that second's past is never returned.
    let from = tz
        .timestamp_millis_opt(after_ms.div_euclid(1000) * 1000)
        .single()?;
    let next = cron.find_next_occurrence(&from, false).ok()?;
    Some(next.timestamp_millis()).filter(|&ms| ms > after_ms)
}

/// "Every 15 minutes", "Every hour", "Every 1.5 seconds".
pub fn every_words(every_ms: u64) -> String {
    if !every_ms.is_multiple_of(1000) {
        return format!("Every {} seconds", every_ms as f64 / 1000.0);
    }
    let (n, unit) = match every_ms / 1000 {
        s if s >= 86_400 && s.is_multiple_of(86_400) => (s / 86_400, "day"),
        s if s >= 3600 && s.is_multiple_of(3600) => (s / 3600, "hour"),
        s if s >= 60 && s.is_multiple_of(60) => (s / 60, "minute"),
        s => (s, "second"),
    };
    match n {
        1 => format!("Every {unit}"),
        n => format!("Every {n} {unit}s"),
    }
}

/// A cron expression in words, for the common shapes: "Every hour on the
/// hour", "Every hour at :15", "Every day at 9:00", "Weekdays at 9:00",
/// "Fridays at 17:00", "Mondays and Thursdays at 8:30", "On the 1st of
/// each month at 8:00". `None` for any other.
pub fn cron_words(expr: &str) -> Option<String> {
    parse_cron(expr).ok()?;
    let expr = expr.trim();
    let expanded = match expr.to_ascii_lowercase().as_str() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        _ => expr,
    };
    let [minute, hour, dom, month, dow] = expanded
        .split_whitespace()
        .collect::<Vec<_>>()
        .try_into()
        .ok()?;
    if month != "*" {
        return None;
    }
    if let Some(step) = minute.strip_prefix("*/")
        && (hour, dom, dow) == ("*", "*", "*")
    {
        // A step that doesn't divide the hour isn't an even interval.
        let step: u32 = step.parse().ok().filter(|s| *s > 0 && 60 % s == 0)?;
        return Some(match step {
            1 => "Every minute".into(),
            s => format!("Every {s} minutes"),
        });
    }
    let minute: u32 = minute.parse().ok().filter(|m| *m < 60)?;
    if let Some(step) = hour.strip_prefix("*/")
        && (dom, dow) == ("*", "*")
    {
        // Nor does one that doesn't divide the day.
        let step: u32 = step.parse().ok().filter(|s| *s > 0 && 24 % s == 0)?;
        let every = match step {
            1 => "Every hour".to_owned(),
            s => format!("Every {s} hours"),
        };
        return Some(match (step, minute) {
            (1, 0) => "Every hour on the hour".into(),
            (_, 0) => every,
            (_, m) => format!("{every} at :{m:02}"),
        });
    }
    if hour == "*" {
        if dom != "*" || dow != "*" {
            return None;
        }
        return Some(match minute {
            0 => "Every hour on the hour".into(),
            m => format!("Every hour at :{m:02}"),
        });
    }
    // Up to four times of day; more say less than the expression does.
    let mut hours = (hour.split(','))
        .map(|h| h.parse::<u32>().ok().filter(|h| *h < 24))
        .collect::<Option<Vec<_>>>()?;
    hours.sort_unstable();
    hours.dedup();
    if hours.len() > 4 {
        return None;
    }
    let times = hours.iter().map(|h| format!("{h}:{minute:02}"));
    let time = listed(times.collect())?;
    match (dom, dow) {
        ("*", "*") => Some(format!("Every day at {time}")),
        ("*", dow) => Some(format!("{} at {time}", days_words(dow)?)),
        (dom, "*") => {
            let day: u32 = dom.parse().ok().filter(|d| (1..=31).contains(d))?;
            let suffix = match (day % 10, day) {
                (_, 11..=13) => "th",
                (1, _) => "st",
                (2, _) => "nd",
                (3, _) => "rd",
                _ => "th",
            };
            Some(format!("On the {day}{suffix} of each month at {time}"))
        }
        _ => None,
    }
}

/// A day-of-week field in words: "Weekdays", "Weekends", "Fridays",
/// "Mondays and Thursdays".
fn days_words(field: &str) -> Option<String> {
    const NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    const PLURAL: [&str; 7] = [
        "Sundays",
        "Mondays",
        "Tuesdays",
        "Wednesdays",
        "Thursdays",
        "Fridays",
        "Saturdays",
    ];
    // A range keeps 7 as its end (`0-7` is every day); one day folds it to 0.
    let day = |s: &str| -> Option<usize> {
        let s = s.to_ascii_lowercase();
        match s.parse::<usize>() {
            Ok(n) if n <= 7 => Some(n),
            Ok(_) => None,
            Err(_) => NAMES.iter().position(|n| *n == s),
        }
    };
    let mut days = [false; 7];
    for part in field.split(',') {
        match part.split_once('-') {
            Some((from, to)) => {
                let (from, to) = (day(from)?, day(to)?);
                if to < from {
                    return None;
                }
                for d in from..=to {
                    days[d % 7] = true;
                }
            }
            None => days[day(part)? % 7] = true,
        }
    }
    let set: Vec<usize> = (0..7).filter(|&d| days[d]).collect();
    Some(match set.as_slice() {
        [1, 2, 3, 4, 5] => "Weekdays".into(),
        [0, 6] => "Weekends".into(),
        [0, 1, 2, 3, 4, 5, 6] => "Every day".into(),
        [d] => PLURAL[*d].into(),
        _ => {
            // Monday first.
            let names: Vec<&str> = set
                .iter()
                .map(|&d| (d + 6) % 7)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .map(|d| PLURAL[(d + 1) % 7])
                .collect();
            listed(names.into_iter().map(str::to_owned).collect())?
        }
    })
}

/// "a", "a and b", "a, b and c". `None` for nothing.
fn listed(mut parts: Vec<String>) -> Option<String> {
    let last = parts.pop()?;
    Some(match parts.is_empty() {
        true => last,
        false => format!("{} and {last}", parts.join(", ")),
    })
}

/// Why a heartbeat ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeartbeatEnd {
    /// A wake-up woke the session.
    Fired {},
    /// Removed or cancelled.
    Removed {},
    /// Its `expires_ms` passed.
    Expired {},
    /// It woke the session `max_runs` times.
    MaxRuns {},
    /// Its session was archived or its worktree removed. Restoring the
    /// session brings back what that archive ended.
    Archived {},
    /// Its session was restored from the archive, but its folder was gone.
    FolderGone {},
}

/// Where the latest wake prompt of a heartbeat is on its way to the agent,
/// until the turn it starts shows in the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WakeState {
    /// Queued, behind a running turn or the session's start.
    Queued {},
    /// Written, or being written, to the agent; its turn hasn't begun.
    Sent {},
}

/// A session's heartbeat, as `FetchReq::Heartbeats` lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Heartbeat {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub prompt: String,
    pub cadence: HeartbeatCadence,
    pub created_ms: i64,
    /// The next slot, while it is live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<i64>,
    /// The slot of its wake that is due and waits for the session to be
    /// ready for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_ms: Option<i64>,
    /// Wakes sent so far.
    pub runs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<i64>,
    /// When a slot last fell due while a wake was pending, and so was
    /// folded into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_coalesced_ms: Option<i64>,
    /// How and when it ended, if it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<(HeartbeatEnd, i64)>,
    /// Its latest wake prompt, while that hasn't started a turn. A wake
    /// that is neither here nor in the transcript was dropped: the session
    /// was archived or the prompt discarded before it reached the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<WakeState>,
}

/// An interval as `10m`, `2h`, `1d` or `90s`.
pub fn every_text(every_ms: u64) -> String {
    let secs = every_ms / 1000;
    match secs {
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

/// A time zone for tests: UTC+1, and UTC+2 from 2026-03-29 01:00 UTC to
/// 2026-10-25 01:00 UTC, as central Europe in 2026.
#[doc(hidden)]
pub mod test_zone {
    use chrono::{FixedOffset, MappedLocalTime, NaiveDate, NaiveDateTime, TimeZone, Utc};

    #[derive(Clone, Copy, Debug)]
    pub struct Cet;

    fn transitions() -> (NaiveDateTime, NaiveDateTime) {
        let at = |m, d| {
            NaiveDate::from_ymd_opt(2026, m, d)
                .unwrap()
                .and_hms_opt(1, 0, 0)
                .unwrap()
        };
        (at(3, 29), at(10, 25))
    }

    fn offset(summer: bool) -> FixedOffset {
        FixedOffset::east_opt(if summer { 7200 } else { 3600 }).unwrap()
    }

    impl TimeZone for Cet {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Cet
        }

        fn offset_from_local_date(&self, local: &NaiveDate) -> MappedLocalTime<FixedOffset> {
            self.offset_from_local_datetime(&local.and_hms_opt(12, 0, 0).unwrap())
        }

        fn offset_from_local_datetime(
            &self,
            local: &NaiveDateTime,
        ) -> MappedLocalTime<FixedOffset> {
            let fits = |summer: bool| {
                let utc = *local - offset(summer);
                self.offset_from_utc_datetime(&utc) == offset(summer)
            };
            match (fits(false), fits(true)) {
                (true, true) => MappedLocalTime::Ambiguous(offset(true), offset(false)),
                (true, false) => MappedLocalTime::Single(offset(false)),
                (false, true) => MappedLocalTime::Single(offset(true)),
                (false, false) => MappedLocalTime::None,
            }
        }

        fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(0, 0, 0).unwrap())
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            let (spring, fall) = transitions();
            offset(*utc >= spring && *utc < fall)
        }
    }

    /// Local wall time in [`Cet`] as Unix milliseconds; the earlier of a
    /// repeated time.
    pub fn ms(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        Cet.with_ymd_and_hms(y, m, d, h, min, 0)
            .earliest()
            .expect("a valid local time")
            .timestamp_millis()
    }

    /// `ms` as UTC `YYYY-MM-DD HH:MM`.
    pub fn utc(ms: i64) -> String {
        Utc.timestamp_millis_opt(ms)
            .unwrap()
            .format("%Y-%m-%d %H:%M")
            .to_string()
    }
}

/// How far the clock in `zone` is ahead of UTC at `ms`, in seconds.
pub fn utc_offset_s(ms: i64, zone: &impl TimeZone) -> Option<i32> {
    let at = zone.timestamp_millis_opt(ms).single()?;
    Some(at.offset().fix().local_minus_utc())
}

#[cfg(test)]
mod tests {
    use super::test_zone::{Cet, ms, utc};
    use super::*;

    fn cron(expr: &str) -> Repeat {
        Repeat::Cron { cron: expr.into() }
    }

    fn next(expr: &str, after: i64) -> i64 {
        cron(expr).next_after(0, after, &Cet).unwrap()
    }

    #[test]
    fn weekday_mornings_skip_the_weekend() {
        // 2026-12-18 is a Friday.
        let fri = ms(2026, 12, 18, 9, 0);
        assert_eq!(next("0 9 * * 1-5", fri - 1), fri);
        assert_eq!(next("0 9 * * 1-5", fri), ms(2026, 12, 21, 9, 0));
        assert_eq!(next("0 17 * * FRI", fri), ms(2026, 12, 18, 17, 0));
    }

    #[test]
    fn the_first_of_the_month_and_the_hour() {
        let now = ms(2026, 12, 18, 9, 30);
        assert_eq!(next("0 8 1 * *", now), ms(2027, 1, 1, 8, 0));
        assert_eq!(next("0 * * * *", now), ms(2026, 12, 18, 10, 0));
        assert_eq!(next("@hourly", now), ms(2026, 12, 18, 10, 0));
    }

    #[test]
    fn a_time_the_clock_skips_comes_once_just_after_the_change() {
        // 02:30 doesn't exist on 2026-03-29: the clock goes 02:00 -> 03:00.
        let before = ms(2026, 3, 29, 0, 0);
        let due = next("30 2 * * *", before);
        assert_eq!(utc(due), "2026-03-29 01:00", "03:00 local, summer time");
        assert_eq!(next("30 2 * * *", due), ms(2026, 3, 30, 2, 30));
        // An hourly one just goes from 01:00 to 03:00.
        assert_eq!(
            next("0 * * * *", ms(2026, 3, 29, 1, 0)),
            ms(2026, 3, 29, 3, 0)
        );
        // A wildcard hour's 02:30 comes at 03:00, then 03:30 as usual.
        let at_three = next("30 * * * *", ms(2026, 3, 29, 1, 30));
        assert_eq!(utc(at_three), "2026-03-29 01:00");
        assert_eq!(next("30 * * * *", at_three), ms(2026, 3, 29, 3, 30));
        // Every step in the skipped hour collapses into one at 03:00.
        let steps = next("*/15 2 * * *", ms(2026, 3, 29, 0, 0));
        assert_eq!(utc(steps), "2026-03-29 01:00");
        assert_eq!(next("*/15 2 * * *", steps), ms(2026, 3, 30, 2, 0));
    }

    #[test]
    fn a_list_of_times_keeps_the_rule_of_one() {
        let before = ms(2026, 10, 25, 0, 0);
        let first = next("30 2,13 * * *", before);
        assert_eq!(utc(first), "2026-10-25 00:30");
        assert_eq!(next("30 2,13 * * *", first), ms(2026, 10, 25, 13, 30));
        let spring = next("30 2,13 * * *", ms(2026, 3, 29, 0, 0));
        assert_eq!(utc(spring), "2026-03-29 01:00");
    }

    #[test]
    fn a_time_the_clock_repeats_comes_once() {
        // 02:30 happens twice on 2026-10-25: at 00:30 and 01:30 UTC.
        let before = ms(2026, 10, 25, 0, 0);
        let due = next("30 2 * * *", before);
        assert_eq!(utc(due), "2026-10-25 00:30");
        assert_eq!(next("30 2 * * *", due), ms(2026, 10, 26, 2, 30));
        // So does each time of a wildcard or step in the repeated hour.
        let half = next("*/30 * * * *", ms(2026, 10, 25, 1, 59));
        assert_eq!(utc(half), "2026-10-25 00:00");
        let second = next("*/30 * * * *", half);
        assert_eq!(utc(second), "2026-10-25 00:30");
        assert_eq!(utc(next("*/30 * * * *", second)), "2026-10-25 02:00");
    }

    #[test]
    fn missed_slots_collapse_into_the_next_one_after_now() {
        // Asleep from Friday 8:00 to Tuesday 10:00: one slot, Wednesday's.
        let wake = ms(2026, 12, 22, 10, 0);
        assert_eq!(next("0 9 * * 1-5", wake), ms(2026, 12, 23, 9, 0));
        // An interval counts from its anchor.
        let every = Repeat::Every { every_ms: 600_000 };
        assert_eq!(every.next_after(0, 1_250_000, &Cet), Some(1_800_000));
        assert_eq!(every.next_after(0, -5, &Cet), Some(600_000));
    }

    #[test]
    fn a_time_within_the_second_after_counts_as_past() {
        let at = ms(2026, 12, 18, 9, 0);
        assert_eq!(next("0 9 * * *", at + 500), ms(2026, 12, 19, 9, 0));
    }

    #[test]
    fn bad_and_impossible_expressions_are_refused() {
        assert!(parse_cron("0 9 * * 1-5").is_ok());
        assert!(parse_cron("@daily").is_ok());
        for bad in [
            "",
            "0 9 * *",
            "0 0 9 * * 1-5",
            "61 * * * *",
            "0 0 30 2 *",
            "nope",
        ] {
            assert!(parse_cron(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_cron("0 25 * * *").unwrap_err(),
            "the hour is 0 to 23, not “25”"
        );
        let step = parse_cron("0/15 * * * *").unwrap_err();
        assert!(step.starts_with("the minute can’t be “0/15”: "), "{step}");
        assert_eq!(cron("0 0 30 2 *").next_after(0, 0, &Cet), None);
    }

    #[test]
    fn crons_in_words() {
        let words = |e: &str| cron(e).words();
        assert_eq!(words("0 9 * * 1-5"), "Weekdays at 9:00");
        assert_eq!(words("0 9 * * mon-fri"), "Weekdays at 9:00");
        assert_eq!(words("0 17 * * 5"), "Fridays at 17:00");
        assert_eq!(words("30 8 * * 1,4"), "Mondays and Thursdays at 8:30");
        assert_eq!(words("0 10 * * 0,6"), "Weekends at 10:00");
        assert_eq!(words("0 10 * * 6-7"), "Weekends at 10:00");
        assert_eq!(words("0 9 * * 0-7"), "Every day at 9:00");
        assert_eq!(words("0 9 * * 1-7"), "Every day at 9:00");
        assert_eq!(words("0 9 * * 7"), "Sundays at 9:00");
        assert_eq!(
            words("0 10 * * 5,1,3"),
            "Mondays, Wednesdays and Fridays at 10:00"
        );
        assert_eq!(words("15 */2 * * *"), "Every 2 hours at :15");
        assert_eq!(words("0 */5 * * *"), "0 */5 * * *");
        assert_eq!(words("0 9,17 * * *"), "Every day at 9:00 and 17:00");
        assert_eq!(
            words("30 17,9,12 * * 1-5"),
            "Weekdays at 9:30, 12:30 and 17:30"
        );
        assert_eq!(words("0 1,2,3,4,5 * * *"), "0 1,2,3,4,5 * * *");
        assert_eq!(words("0 8 1 * *"), "On the 1st of each month at 8:00");
        assert_eq!(words("0 8 22 * *"), "On the 22nd of each month at 8:00");
        assert_eq!(words("0 8 12 * *"), "On the 12th of each month at 8:00");
        assert_eq!(words("0 * * * *"), "Every hour on the hour");
        assert_eq!(words("15 * * * *"), "Every hour at :15");
        assert_eq!(words("0 0 * * *"), "Every day at 0:00");
        assert_eq!(words("@weekly"), "Sundays at 0:00");
        // Shapes it doesn't word are shown as written.
        assert_eq!(words("*/15 * * * *"), "Every 15 minutes");
        assert_eq!(words("*/7 * * * *"), "*/7 * * * *");
        assert_eq!(words(" */15 9-17 * * 1-5 "), "*/15 9-17 * * 1-5");
        assert_eq!(words("0 9 1 1 *"), "0 9 1 1 *");
        assert_eq!(words("0 9 1 * 1"), "0 9 1 * 1");
        assert_eq!(cron("0 9 * * 1-5").text(), "weekdays at 9:00 (0 9 * * 1-5)");
        assert_eq!(cron("*/7 * * * *").text(), "cron */7 * * * *");
        assert_eq!(Repeat::Every { every_ms: 600_000 }.text(), "every 10m");
        assert_eq!(
            Repeat::Every { every_ms: 900_000 }.words(),
            "Every 15 minutes"
        );
        assert_eq!(
            Repeat::Every {
                every_ms: 3_600_000
            }
            .words(),
            "Every hour"
        );
        assert_eq!(
            Repeat::Every { every_ms: 60_500 }.words(),
            "Every 60.5 seconds"
        );
    }

    #[test]
    fn a_watch_repeat_reads_inline() {
        let every: Repeat = serde_json::from_str(r#"{"every_ms":900000}"#).unwrap();
        assert_eq!(every, Repeat::Every { every_ms: 900_000 });
        let cron: Repeat = serde_json::from_str(r#"{"cron":"0 9 * * 1-5"}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&cron).unwrap(),
            r#"{"cron":"0 9 * * 1-5"}"#
        );
        for bad in [r#"{}"#, r#"{"every_ms":60000,"cron":"* * * * *"}"#] {
            let e = serde_json::from_str::<Repeat>(bad).unwrap_err().to_string();
            assert!(e.contains("every_ms or cron"), "{e}");
        }
        // A stored heartbeat cadence reads as it always has.
        let stored: HeartbeatCadence =
            serde_json::from_str(r#"{"Every":{"every_ms":60000}}"#).unwrap();
        assert_eq!(stored.repeat(), Some(Repeat::Every { every_ms: 60_000 }));
    }
}
