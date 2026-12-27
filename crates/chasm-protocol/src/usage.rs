//! What agents used, for the usage page.

use chasm_model::{Harness, SessionId};
use serde::{Deserialize, Serialize};

use crate::ChatUsage;

/// What a [`FetchReq::Usage`](crate::FetchReq::Usage) asks about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageQuery {
    /// Only this profile's sessions; `None` without profiles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Only this harness's sessions; `None` for every one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    pub range: UsageRange,
    /// When each day started where the user is, in Unix milliseconds,
    /// oldest first, today's last. A day before the first is part of none.
    pub midnights: Vec<i64>,
    /// When each bar of the chart starts, oldest first, where it is longer
    /// than a day: the weeks or months, as the user's calendar has them. May
    /// go back further than the range.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bars: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsageRange {
    /// Since the harness's weekly limit last reset; the last seven days
    /// while that isn't known.
    LimitWeek {},
    /// The week that ended with that reset, if [`UsageReport::last_week`];
    /// else the last seven days.
    LastLimitWeek {},
    /// Today and the days before it, this many together.
    Days { days: u32 },
    /// All that is known.
    All {},
}

/// What sessions used in a range of time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageReport {
    /// For all time, when the first of it was used.
    pub from_ms: i64,
    pub to_ms: i64,
    /// When each day in the range starts, or each of [`UsageQuery::bars`]
    /// where it has some, the first with the range.
    pub days: Vec<i64>,
    /// The models [`UsageUse::model`] points into; '' for calls whose model
    /// isn't known.
    pub models: Vec<String>,
    /// Those that used the most, each with the ones it started, then the
    /// others added up ([`UsageChat::together`]).
    pub chats: Vec<UsageChat>,
    /// At most one for each chat, model and day.
    pub uses: Vec<UsageUse>,
    /// No session ever used anything, as far as is known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nothing: bool,
    /// The weekly limit of the range, when the range is a week of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<UsageWeek>,
    /// [`UsageRange::LastLimitWeek`] can be asked for: the week before the
    /// current one, or the one that just ended, is known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_week: bool,
    /// Older sessions are still being read, so figures grow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<UsageReading>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageWeek {
    /// The highest share of it reported used in the range, in percent.
    pub used_pct: u16,
    pub resets_at_ms: i64,
}

/// How many of the sessions and logs to read are read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReading {
    pub done: u32,
    pub total: u32,
}

/// A session that used something in the range, or several of one harness
/// and project together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageChat {
    pub harness: Harness,
    /// The chasm session; `None` for what ran outside chasm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// The harness's ID of a session that ran outside chasm, as the history
    /// finds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
    /// Set for sessions that aren't listed by themselves: how many these
    /// are. They have neither ID nor title, and used less than those listed
    /// that no other started or, with a `lead`, than its others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub together: Option<u32>,
    /// Empty when none is known, and for a deleted session.
    #[serde(default)]
    pub title: String,
    /// The user deleted it in chasm.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// It can't be opened: it was deleted, or its log is gone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// Where it ran; empty when unknown.
    #[serde(default)]
    pub cwd: String,
    /// The chat in [`UsageReport::chats`] that started this one as a worker
    /// or side chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<u32>,
    /// When it last used something in the range.
    pub last_ms: i64,
    /// All the session used, when part of it is outside the range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole: Option<ChatUsage>,
}

impl UsageChat {
    /// One of `harness` of which nothing else is known.
    pub fn new(harness: Harness) -> Self {
        Self {
            harness,
            session: None,
            native_id: None,
            together: None,
            title: String::new(),
            deleted: false,
            gone: false,
            cwd: String::new(),
            lead: None,
            last_ms: 0,
            whole: None,
        }
    }
}

/// What a chat used of a model on a day, or in a bar of the chart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageUse {
    pub chat: u32,
    pub model: u32,
    pub day: u32,
    /// Input that wasn't read from the cache.
    pub input: u64,
    /// Input read from it.
    pub cached: u64,
    pub output: u64,
    /// The cost at API prices, as far as it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// Some of the cost is worked out from a list of prices, as the agent
    /// doesn't say what it cost.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cost_listed: bool,
    /// The cost of some of it isn't known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cost_partial: bool,
    /// Its estimated part of [`UsageWeek::used_pct`], in points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
}
