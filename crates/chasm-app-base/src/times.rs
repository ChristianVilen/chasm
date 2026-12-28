//! The clock, and times as the app writes them.

use chrono::{DateTime, Local, TimeZone as _};

/// Now, by Chasm's clock, which a demo can hold still.
pub fn now_ms() -> i64 {
    chasm_core::clock::now_ms()
}

/// When what is told of a machine's agents is from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AsOf {
    #[default]
    Now,
    /// The machine is away, and was last heard at this Unix millisecond. An
    /// agent told of doesn't count as running, and its times stand still.
    Lost(i64),
}

impl AsOf {
    pub fn lost(self) -> bool {
        self != Self::Now
    }

    pub fn ms(self) -> i64 {
        self.at(now_ms())
    }

    /// [`Self::ms`] where now is `now_ms`.
    pub fn at(self, now_ms: i64) -> i64 {
        match self {
            Self::Now => now_ms,
            Self::Lost(ms) => ms,
        }
    }
}

/// [`now_ms`] in the local time zone.
pub fn local_now() -> DateTime<Local> {
    DateTime::from_timestamp_millis(now_ms()).map_or_else(Local::now, |t| t.with_timezone(&Local))
}

/// How long ago `ms` was, briefly: now, 5m, 3h, 2d.
pub fn ago(ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - ms).max(0) / 60_000;
    match minutes {
        0 => "now".to_owned(),
        m if m < 60 => format!("{m}m"),
        m if m < 1440 => format!("{}h", m / 60),
        m => format!("{}d", m / 1440),
    }
}

/// How long ago `ms` was, briefly: 5m, 3h, 6d, 3w, 4mo, 2y.
pub fn age(ms: i64, now_ms: i64) -> String {
    let days = (now_ms - ms).max(0) / 86_400_000;
    match days {
        0..14 => ago(ms, now_ms),
        14..63 => format!("{}w", days / 7),
        63..730 => format!("{}mo", days / 30),
        _ => format!("{}y", days / 365),
    }
}

/// [`age`] in a sentence: "just now", "3d ago".
pub fn ago_in_words(ms: i64, now_ms: i64) -> String {
    match age(ms, now_ms).as_str() {
        "now" => "just now".to_owned(),
        a => format!("{a} ago"),
    }
}

/// `ms` as the local time of day, with the date when it isn't today.
pub fn clock(ms: i64, now: i64) -> String {
    let at = |ms| Local.timestamp_millis_opt(ms).single();
    match (at(ms), at(now)) {
        (Some(t), Some(n)) if t.date_naive() == n.date_naive() => t.format("%H:%M").to_string(),
        (Some(t), _) => t.format("%b %-d %H:%M").to_string(),
        _ => String::new(),
    }
}

/// `ms` in a sentence: "today 9:00", "Sun 22 Nov 9:00".
pub fn when(ms: i64, now_ms: i64) -> String {
    let (day, near) = day(ms, now_ms);
    let day = if near { day.to_lowercase() } else { day };
    format!("{day} {}", time_of_day(ms))
}

/// `ms` at the start of a line: "Today 9:00".
pub fn when_title(ms: i64, now_ms: i64) -> String {
    format!("{} {}", day(ms, now_ms).0, time_of_day(ms))
}

/// When the day of `ms` ends.
pub fn day_after(ms: i64) -> Option<i64> {
    let next = at(ms)?.date_naive().succ_opt()?.and_hms_opt(0, 0, 0)?;
    let next = Local.from_local_datetime(&next).earliest()?;
    Some(next.timestamp_millis())
}

pub fn time_of_day(ms: i64) -> String {
    at(ms).map_or_else(String::new, |t| t.format("%-H:%M").to_string())
}

fn at(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

/// The day of `ms`, and whether it is said by how near it is.
pub fn day(ms: i64, now_ms: i64) -> (String, bool) {
    let (Some(t), Some(now)) = (at(ms), at(now_ms)) else {
        return (String::new(), false);
    };
    match (t.date_naive() - now.date_naive()).num_days() {
        0 => ("Today".into(), true),
        1 => ("Tomorrow".into(), true),
        -1 => ("Yesterday".into(), true),
        _ => (t.format("%a %-d %b").to_string(), false),
    }
}
