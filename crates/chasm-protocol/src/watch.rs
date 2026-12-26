//! Watches: local lookups chasm runs on a clock for a session, whose
//! results a fresh one-shot agent may judge against a brief. A match shows
//! in the session as a finding card and wakes its agent; nothing else of a
//! check does.
//!
//! An agent adds a watch, which runs from then on. What it checks
//! ([`WatchSpec`]) never changes: another watch takes its place instead.
//! The model's reply schema, item memory and claim generations are chasmd's
//! own and never on the wire.

use chasm_model::{Harness, SessionId};
use serde::{Deserialize, Serialize};

use crate::Repeat;

/// Names a watch for good.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WatchId(pub String);

/// A check of a watch. Grows across all watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WatchRunId(pub i64);

/// A finding batch: one card. Grows across all watches and sessions, so it
/// orders a session's findings, pages them and bounds what a prompt
/// carries; always read scoped by the owning session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FindingId(pub i64);

/// An item's identity: its source's namespace and the key read from its
/// record, as text.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WatchKey {
    pub source: String,
    pub id: String,
}

/// What makes an item a match. "Once per item" and "first seen" hold
/// while the watch remembers the item: past its memory cap it forgets the
/// least recently seen, and one that returns after that is unknown again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchTrigger {
    /// An item first seen after the first complete scan, which is recorded
    /// silently, that qualifies; once per item.
    New {},
    /// An item that qualifies, current ones included; once per item.
    FirstQualifying {},
    /// An item going from a definite no to yes. The first scan is
    /// recorded silently.
    Crossing {},
    /// A known item whose content (its source's `fields`, or the whole
    /// record) differs from the last scan's, and that qualifies. The first
    /// scan and an item's first sighting are recorded silently.
    Changed {},
}

/// When a watch ends by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchLifetime {
    /// Until stopped, expired or out of runs.
    Ongoing {},
    /// With its first finding, in the same commit.
    Once {},
}

/// Where a source's records keep their identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchKeyRule {
    /// A JSON pointer within each record.
    Pointer { pointer: String },
    /// One key for a source with a single target.
    Constant { key: String },
}

/// What a source prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchOutput {
    /// JSON, its records where `records` points.
    Json {},
    /// Plain text: all of it, trimmed, is the one record of a single
    /// target, `{"text": "..."}`, under a constant key. Such a source names
    /// no records, link or fields.
    Text {},
}

impl Default for WatchOutput {
    fn default() -> Self {
        WatchOutput::Json {}
    }
}

impl WatchOutput {
    fn is_json(&self) -> bool {
        *self == WatchOutput::Json {}
    }
}

/// One lookup: a program run with literal arguments, no implicit
/// shell, that prints JSON or plain text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchSource {
    /// The namespace of its keys, such as `cli-issues`. Sources may share one,
    /// which merges their records by key.
    pub source: String,
    /// The program, a name on the profile's `PATH` or an absolute path,
    /// and its arguments. Each check looks the program up again, so an
    /// upgraded one just runs.
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "WatchOutput::is_json")]
    pub output: WatchOutput,
    /// A JSON pointer to the array of records, or to the one record, an
    /// object, of a source with a single target. Empty, the whole output.
    #[serde(default)]
    pub records: String,
    pub key: WatchKeyRule,
    /// A JSON pointer within a record to its HTTP(S) link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// JSON pointers within a record to what the checking agent is given
    /// and what a [`WatchTrigger::Changed`] compares; empty for the whole
    /// record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// What one scan covers, as the watch's card says it, such as "newest
    /// 30 results".
    pub coverage: String,
}

/// The agent that judges a check's records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchModel {
    pub harness: Harness,
    pub model: String,
}

/// An item known before the watch starts. It never counts as reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchSeed {
    pub key: WatchKey,
    /// Its last definite verdict, if known, which a crossing starts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<bool>,
}

/// Limits of one check, where they differ from chasmd's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchLimits {
    /// For the whole check, lookups included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    /// The lookups' combined output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u32>,
    /// What the checking agent is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_bytes: Option<u32>,
    /// The checking agent's reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_bytes: Option<u32>,
}

impl WatchLimits {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// What a watch checks, how often and what it reports, as an agent or the
/// user writes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchProposal {
    pub title: String,
    /// What the checking agent judges each record against: the relevant
    /// corrections, exclusions and how to tell results apart.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// What makes one record qualify, as one sentence.
    /// The checking agent judges each scan on its own, so it states the
    /// condition only: `trigger` decides what is new. Empty for a watch
    /// with no checking agent, where every record qualifies and `trigger`
    /// alone decides what is reported.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub matches: String,
    pub trigger: WatchTrigger,
    pub lifetime: WatchLifetime,
    /// When it checks, inline: `every_ms` between checks (at least a
    /// minute), or a 5-field `cron` expression in local time.
    #[serde(flatten)]
    pub repeat: Repeat,
    pub sources: Vec<WatchSource>,
    /// The checking agent of a watch with `matches`; a watch without
    /// `matches` has none. Left out where there are `matches`, chasmd picks
    /// a cheap one of those the session's agent lists as it adds the watch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<WatchModel>,
    /// Items never reported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<WatchKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seeds: Vec<WatchSeed>,
    /// `seeds` are every item of a complete earlier scan, which stands for
    /// the first scan: what the first check finds beyond them is new.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seeds_complete: bool,
    /// It ends after this many complete checks; failed ones don't count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    /// It ends this long after it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "WatchLimits::is_default")]
    pub limits: WatchLimits,
    /// What its sources can't establish, shown on its card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
}

impl WatchProposal {
    /// Whether a checking agent judges its records: it says what matches.
    pub fn judged(&self) -> bool {
        !self.matches.is_empty()
    }
}

/// A watch as it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchSpec {
    /// The profile its checks run with: its session's when it was added.
    pub profile: String,
    /// Its `model` is set if it needs one.
    pub proposal: WatchProposal,
}

/// Why a watch is paused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchPause {
    /// The user paused it.
    User {},
    /// `count` checks failed with no complete one between them, for
    /// reasons that don't pass by themselves; `last` says how the latest
    /// did, bounded.
    Failures { count: u32, last: String },
    /// `count` complete scans in a row found only uncertain candidates;
    /// failed checks between them don't break the run.
    Inconclusive { count: u32 },
    /// A source needs a sign-in or refused the request. Bounded.
    Blocked { detail: String },
    /// The checking agent's model or harness isn't available.
    ModelUnavailable { detail: String },
    /// Bounded.
    Other { detail: String },
}

impl WatchPause {
    /// Why it is paused, as a sentence without its full stop.
    pub fn text(&self) -> String {
        match self {
            WatchPause::User {} => "Paused".into(),
            WatchPause::Failures { count, last } => {
                format!("Paused after {count} failed checks: {last}")
            }
            WatchPause::Inconclusive { count } => {
                format!("Paused after {count} checks found only uncertain results")
            }
            WatchPause::Blocked { detail } => format!("Paused: a source is blocked ({detail})"),
            WatchPause::ModelUnavailable { detail } => {
                format!("Paused: the checking model isn't available ({detail})")
            }
            WatchPause::Other { detail } => format!("Paused: {detail}"),
        }
    }
}

/// Why a watch ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchEnd {
    /// The user or its agent stopped it.
    Stopped {},
    /// A once-watch found its match.
    Matched { finding: FindingId },
    /// Its `expires_in_ms` passed.
    Expired {},
    /// It completed `max_runs` checks.
    MaxRuns {},
    /// Its session was archived. Restoring it brings back what that archive
    /// ended.
    Archived {},
    /// Its session was restored from the archive, but its folder was gone.
    FolderGone {},
    /// Another watch took its place.
    Replaced { by: WatchId },
    /// Bounded.
    Other { detail: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchState {
    Active {},
    Paused { reason: WatchPause, since_ms: i64 },
    Ended { reason: WatchEnd, at_ms: i64 },
}

/// The step of a check that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchStage {
    /// Running a source.
    Lookup {},
    /// Reading records and keys from a source's output.
    Parse {},
    /// Running the checking agent.
    Model {},
    /// Checking the agent's reply.
    Validate {},
    /// Recording the result.
    Commit {},
}

/// How a check ended. A check that didn't complete changes no item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchRunOutcome {
    /// A complete scan of `records` items: their verdicts, and how many
    /// were reported in `finding`. `baseline` marks the first complete
    /// scan of a trigger that records it silently.
    Ok {
        records: u32,
        yes: u32,
        no: u32,
        unknown: u32,
        alerts: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finding: Option<FindingId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        baseline: bool,
    },
    /// Only uncertain candidates.
    Inconclusive {
        records: u32,
        unknown: u32,
    },
    /// A source needs a sign-in or refused the request. Bounded.
    Blocked {
        reason: String,
    },
    /// Bounded.
    Failed {
        stage: WatchStage,
        reason: String,
    },
    TimedOut {
        stage: WatchStage,
    },
    /// Paused, stopped or replaced while it ran.
    Cancelled {},
    /// chasmd stopped while it ran.
    Interrupted {},
}

/// One check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchRun {
    pub id: WatchRunId,
    pub started_ms: i64,
    /// With `outcome`, once it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<WatchRunOutcome>,
}

/// A watch, for lists, the session header and the palette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchSummary {
    pub id: WatchId,
    pub session: SessionId,
    pub profile: String,
    pub title: String,
    pub state: WatchState,
    pub trigger: WatchTrigger,
    pub lifetime: WatchLifetime,
    #[serde(flatten)]
    pub repeat: Repeat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<WatchModel>,
    pub created_ms: i64,
    /// The next check, while it is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_ms: Option<i64>,
    /// The latest complete scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok_ms: Option<i64>,
    /// Complete scans so far, inconclusive ones too: what `max_runs` counts.
    /// Failed checks don't count.
    #[serde(default)]
    pub attempts: u32,
    /// Checks in a row that failed.
    #[serde(default)]
    pub failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<i64>,
    /// Finding batches so far.
    #[serde(default)]
    pub findings: u32,
    /// Whether its first complete scan is recorded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub baselined: bool,
}

/// A watch with its spec and recent checks, as `FetchReq::Watch` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchDetail {
    pub summary: WatchSummary,
    pub spec: WatchSpec,
    /// Newest first, as many as chasmd keeps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<WatchRun>,
}

/// One reported item of a finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingItem {
    pub key: WatchKey,
    /// Plain text, bounded.
    pub summary: String,
    /// The evidence for the match, plain text, bounded.
    pub reason: String,
    /// Read from the item's record, never from the checking agent; HTTP(S)
    /// only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A finding batch: what one check reported, or that it paused the watch,
/// shown as one card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchFinding {
    pub id: FindingId,
    pub watch: WatchId,
    pub run: WatchRunId,
    pub at_ms: i64,
    /// The watch's title when it was found.
    pub title: String,
    /// Newest first. Every item in a fetched finding; in a
    /// [`LiveSnapshot`](crate::LiveSnapshot) card, the first few, and
    /// `more` counts the rest.
    pub items: Vec<FindingItem>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: u32,
    /// Its items changed ([`WatchTrigger::Changed`]) rather than newly
    /// matched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed: bool,
    /// The watch ended with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
    /// The check paused the watch for this instead of finding anything:
    /// `items` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<WatchPause>,
}

/// Whose watches `FetchReq::Watches` lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchScope {
    /// A session's: active and paused ones, then the latest ended.
    Session { session: SessionId },
    /// The active and paused watches of a profile's sessions.
    Profile { profile: String },
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
        value: &T,
    ) -> serde_json::Value {
        let json = serde_json::to_value(value).unwrap();
        let back: T = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(&back, value);
        json
    }

    fn proposal() -> WatchProposal {
        WatchProposal {
            title: "Crash reports · cli".into(),
            brief: "Only crashes on startup. Skip duplicates.".into(),
            matches: "The issue reports a crash".into(),
            trigger: WatchTrigger::New {},
            lifetime: WatchLifetime::Ongoing {},
            repeat: Repeat::Every { every_ms: 900_000 },
            sources: vec![WatchSource {
                source: "cli-issues".into(),
                argv: vec!["gh".into(), "issue".into(), "list".into()],
                output: WatchOutput::Json {},
                records: "".into(),
                key: WatchKeyRule::Pointer {
                    pointer: "/number".into(),
                },
                link: Some("/url".into()),
                fields: vec![],
                coverage: "newest 30 results".into(),
            }],
            model: None,
            ignore: vec![],
            seeds: vec![],
            seeds_complete: false,
            max_runs: None,
            expires_in_ms: None,
            limits: WatchLimits::default(),
            caveats: vec![],
        }
    }

    #[test]
    fn a_text_source_without_a_model_omits_its_condition() {
        let mut p = proposal();
        p.brief.clear();
        p.matches.clear();
        p.trigger = WatchTrigger::Changed {};
        p.sources[0] = WatchSource {
            source: "status".into(),
            argv: vec![
                "curl".into(),
                "-s".into(),
                "https://example.com/status".into(),
            ],
            output: WatchOutput::Text {},
            records: String::new(),
            key: WatchKeyRule::Constant { key: "page".into() },
            link: None,
            fields: vec![],
            coverage: "the status page".into(),
        };
        assert!(!p.judged());
        let json = round_trip(&p);
        for absent in ["brief", "matches", "model"] {
            assert!(json.get(absent).is_none(), "{absent} written");
        }
        assert_eq!(
            json["sources"][0]["output"],
            serde_json::json!({ "Text": {} })
        );
        assert_eq!(json["trigger"], serde_json::json!({ "Changed": {} }));
        // A JSON source writes no output, and one read without it is JSON.
        let mut json = round_trip(&proposal());
        assert!(json["sources"][0].get("output").is_none());
        json["sources"][0]
            .as_object_mut()
            .unwrap()
            .remove("records");
        let read: WatchProposal = serde_json::from_value(json).unwrap();
        assert_eq!(read.sources[0].output, WatchOutput::Json {});
        assert_eq!(read.sources[0].records, "");
        assert!(read.judged());
    }

    #[test]
    fn a_summary_reads_with_only_its_required_fields() {
        let json = serde_json::json!({
            "id": "w1",
            "session": "01JEB6Q8Z3M4N5P6Q7R8S9T0VW",
            "profile": "default",
            "title": "Crash reports",
            "state": { "Paused": { "reason": { "Failures": { "count": 3, "last": "exit 1" } }, "since_ms": 5 } },
            "trigger": { "Crossing": {} },
            "lifetime": { "Once": {} },
            "every_ms": 60000,
            "created_ms": 1,
            "unknown_later_field": true
        });
        let summary: WatchSummary = serde_json::from_value(json).unwrap();
        assert_eq!(summary.attempts, 0);
        assert!(!summary.baselined);
        round_trip(&summary);
    }
}
