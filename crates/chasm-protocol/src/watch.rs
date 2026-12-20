//! Watches: reviewed local lookups chasm runs on a clock for a session,
//! whose results a fresh, tool-less agent judges against a brief. A match
//! shows in the session as a finding card; nothing else of a check does.
//!
//! An agent proposes a watch as a draft. chasmd resolves it into a
//! revision ([`WatchSpec`]), and only the user, in the app, confirms a
//! revision to start it. Its proposal is fixed from then on; the user
//! resuming it may pin its programs again, at the same revision. The
//! model's reply schema, item memory and claim generations are chasmd's
//! own and never on the wire.

use chasm_model::{Harness, SessionId};
use serde::{Deserialize, Serialize};

/// Names a watch for good.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WatchId(pub String);

/// A revision of a watch's spec, from 1, growing by one with each. A
/// revision's proposal never changes once made; the user resuming a
/// started watch may pin its programs again at the same revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WatchRev(pub u32);

/// A check of a watch. Grows across all watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WatchRunId(pub i64);

/// A finding batch: one card. Grows across all watches and sessions, so it
/// orders a session's findings, pages them and marks them seen; always
/// read scoped by the owning session.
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

/// What makes an item a match.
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

/// One reviewed lookup: a program run with literal arguments, no implicit
/// shell, that prints JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchSource {
    /// The namespace of its keys, such as `tori`. Sources may share one,
    /// which merges their records by key.
    pub source: String,
    /// The program and its arguments, as proposed. chasmd resolves the
    /// program, a name on the profile's `PATH` or an absolute path, when it
    /// makes a revision, and a check runs the pinned program
    /// ([`WatchSpec::executables`]) with the rest of these arguments.
    pub argv: Vec<String>,
    /// A JSON pointer to the array of records, or to the one record, an
    /// object, of a source with a single target.
    pub records: String,
    pub key: WatchKeyRule,
    /// A JSON pointer within a record to its HTTP(S) link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// JSON pointers within a record to what the checking agent is given;
    /// empty for the whole record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// What one scan covers, as shown in review, such as "newest 30
    /// results".
    pub coverage: String,
}

/// The program a source runs, as resolved and pinned in a revision. A
/// check whose program no longer matches pauses the watch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchExecutable {
    /// Absolute.
    pub path: String,
    /// Hex SHA-256 of its contents.
    pub sha256: String,
}

/// The agent that judges a check's records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchModel {
    pub harness: Harness,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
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

/// A watch as proposed, by an agent or the user, before chasmd resolves
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchProposal {
    pub title: String,
    /// What the checking agent judges each record against: the relevant
    /// corrections, exclusions and how to tell results apart.
    pub brief: String,
    /// What counts as a match, as one sentence shown in review.
    pub matches: String,
    pub trigger: WatchTrigger,
    pub lifetime: WatchLifetime,
    /// Between checks; at least a minute.
    pub every_ms: u64,
    pub sources: Vec<WatchSource>,
    /// None asks for one in review; a revision without one can't start.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    /// It ends this long after it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "WatchLimits::is_default")]
    pub limits: WatchLimits,
    /// What its sources can't establish, shown in review.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
}

/// One revision of a watch: its proposal as chasmd resolved it, which is
/// exactly what confirming it starts. Its proposal never changes; the
/// user resuming a started watch may pin its `executables` again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchSpec {
    pub rev: WatchRev,
    /// The profile its checks run with: its session's.
    pub profile: String,
    pub proposal: WatchProposal,
    /// The program of each of `proposal.sources`, in order; `None` for
    /// one not found, which `problems` says.
    pub executables: Vec<Option<WatchExecutable>>,
    /// Why it can't start as it is, such as a missing model or a program
    /// not found; empty when it can.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// The watch of the same session that starting this one ends, as
    /// `Replaced`. Every revision of a draft keeps its first's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<WatchId>,
}

/// Why a watch is paused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchPause {
    /// The user paused it.
    User {},
    /// `count` checks in a row failed; `last` says how the latest did,
    /// bounded.
    Failures { count: u32, last: String },
    /// `count` complete scans in a row found only uncertain candidates;
    /// failed checks between them don't break the run.
    Inconclusive { count: u32 },
    /// A source needs a sign-in or refused the request. Bounded.
    Blocked { detail: String },
    /// A source or its output isn't one chasm can use. Bounded.
    Unsupported { detail: String },
    /// A source's program no longer matches its pinned identity.
    ExecutableChanged { path: String },
    /// The checking agent asked for a permission or a tool.
    PermissionRequested { detail: String },
    /// The checking agent's model or harness isn't available.
    ModelUnavailable { detail: String },
    /// It remembers as many items as a watch may.
    KeyLimit { limit: u32 },
    /// Bounded.
    Other { detail: String },
}

/// Why a watch ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchEnd {
    /// The user or its agent stopped it.
    Stopped {},
    /// A draft was cancelled before it started.
    Discarded {},
    /// A once-watch found its match.
    Matched { finding: FindingId },
    /// Its `expires_in_ms` passed.
    Expired {},
    /// It ran `max_runs` checks.
    MaxRuns {},
    /// Its session was archived.
    Archived {},
    /// Another watch took its place.
    Replaced { by: WatchId },
    /// Bounded.
    Other { detail: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchState {
    /// Waiting for the user to confirm a revision.
    Draft {},
    Active {},
    Paused {
        reason: WatchPause,
        since_ms: i64,
    },
    Ended {
        reason: WatchEnd,
        at_ms: i64,
    },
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
    pub rev: WatchRev,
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
    /// Its latest revision.
    pub rev: WatchRev,
    /// The revision the user started, once one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<WatchRev>,
    pub trigger: WatchTrigger,
    pub lifetime: WatchLifetime,
    pub every_ms: u64,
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
    /// Checks started, failed ones too.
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

/// A finding batch: what one check reported, shown as one card.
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
    /// The watch ended with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

/// Whose watches `FetchReq::Watches` lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchScope {
    /// A session's: drafts, active and paused ones, then the latest ended.
    Session { session: SessionId },
    /// The drafts, active and paused watches of a profile's sessions.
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
            title: "Pikler triangles · Tori".into(),
            brief: "Only in Uusimaa. Exclude sold listings.".into(),
            matches: "New listings from now on".into(),
            trigger: WatchTrigger::New {},
            lifetime: WatchLifetime::Ongoing {},
            every_ms: 900_000,
            sources: vec![WatchSource {
                source: "tori".into(),
                argv: vec!["flea".into(), "--format".into(), "json".into()],
                records: "/data/results".into(),
                key: WatchKeyRule::Pointer {
                    pointer: "/listing_id".into(),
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
    fn a_minimal_proposal_omits_its_defaults() {
        let json = round_trip(&proposal());
        let obj = json.as_object().unwrap();
        for absent in [
            "model",
            "ignore",
            "seeds",
            "seeds_complete",
            "max_runs",
            "expires_in_ms",
            "limits",
            "caveats",
        ] {
            assert!(!obj.contains_key(absent), "{absent} written");
        }
        assert_eq!(json["trigger"], serde_json::json!({ "New": {} }));
    }

    #[test]
    fn a_spec_round_trips_with_its_pins() {
        let mut proposal = proposal();
        proposal.model = Some(WatchModel {
            harness: Harness::Claude,
            model: "haiku".into(),
            effort: None,
        });
        proposal.seeds = vec![WatchSeed {
            key: WatchKey {
                source: "tori".into(),
                id: "123".into(),
            },
            last: Some(false),
        }];
        proposal.limits.deadline_ms = Some(90_000);
        round_trip(&WatchSpec {
            rev: WatchRev(2),
            profile: "default".into(),
            proposal,
            executables: vec![Some(WatchExecutable {
                path: "/usr/local/bin/flea".into(),
                sha256: "ab".repeat(32),
            })],
            problems: vec![],
            replaces: None,
        });
    }

    #[test]
    fn a_summary_reads_with_only_its_required_fields() {
        let json = serde_json::json!({
            "id": "w1",
            "session": "01JEB6Q8Z3M4N5P6Q7R8S9T0VW",
            "profile": "default",
            "title": "Tori",
            "state": { "Paused": { "reason": { "Failures": { "count": 3, "last": "exit 1" } }, "since_ms": 5 } },
            "rev": 1,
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

    #[test]
    fn a_finding_round_trips() {
        let json = round_trip(&WatchFinding {
            id: FindingId(7),
            watch: WatchId("w1".into()),
            run: WatchRunId(40),
            at_ms: 1_700_000_000_000,
            title: "Tori".into(),
            items: vec![FindingItem {
                key: WatchKey {
                    source: "tori".into(),
                    id: "123".into(),
                },
                summary: "€70 · Vantaa".into(),
                reason: "Listed as available.".into(),
                link: Some("https://www.tori.fi/123".into()),
            }],
            more: 0,
            ended: false,
        });
        assert!(json.get("more").is_none() && json.get("ended").is_none());
        assert_eq!(json["id"], 7);
    }

    #[test]
    fn a_finding_ranks_as_an_unread_completion() {
        let reason = crate::AttentionReason::WatchFound {
            watch: WatchId("w1".into()),
            finding: FindingId(7),
            title: "Tori".into(),
            preview: "€70 · Vantaa".into(),
            items: 1,
        };
        assert_eq!(reason.rank(), crate::AttentionRank::FinishedUnread);
    }

    #[test]
    fn run_outcomes_round_trip() {
        for outcome in [
            WatchRunOutcome::Ok {
                records: 30,
                yes: 1,
                no: 28,
                unknown: 1,
                alerts: 1,
                finding: Some(FindingId(7)),
                baseline: false,
            },
            WatchRunOutcome::Inconclusive {
                records: 2,
                unknown: 2,
            },
            WatchRunOutcome::Blocked {
                reason: "sign in".into(),
            },
            WatchRunOutcome::Failed {
                stage: WatchStage::Parse {},
                reason: "invalid JSON".into(),
            },
            WatchRunOutcome::TimedOut {
                stage: WatchStage::Lookup {},
            },
            WatchRunOutcome::Cancelled {},
            WatchRunOutcome::Interrupted {},
        ] {
            round_trip(&WatchRun {
                id: WatchRunId(1),
                rev: WatchRev(1),
                started_ms: 1,
                ended_ms: Some(2),
                outcome: Some(outcome),
            });
        }
    }
}
