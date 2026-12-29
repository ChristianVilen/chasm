//! Automations: a saved prompt with a schedule, each run of which is a new
//! chat ([`SessionRole::AutomationRun`](crate::SessionRole::AutomationRun)).

use chasm_model::{ActionId, AgentMode, Harness, SessionId};
use serde::{Deserialize, Serialize};

use crate::{ProjectId, Repeat};

/// Names an automation for good: a ULID, the ID of the action that added it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AutomationId(pub String);

/// Names one run of an automation for good: a ULID, so runs order by it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AutomationRunId(pub String);

/// One run of one automation.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AutomationRunRef {
    pub automation: AutomationId,
    pub run: AutomationRunId,
}

/// Where an automation's runs work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationPlace {
    /// The project's main checkout, its folder, or Home.
    #[default]
    Checkout,
    /// A new worktree for each run.
    Worktree,
}

/// An automation to add. chasmd fills in what is left out as for a new chat
/// in the project and saves it: later changes of those defaults leave the
/// automation as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAutomation {
    pub name: String,
    pub prompt: String,
    pub project: ProjectId,
    #[serde(default)]
    pub place: AutomationPlace,
    pub repeat: Repeat,
    pub harness: Harness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<AgentMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// It starts out paused by the user, as one moved here may be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// The chat it is made in, which shows a card of it
    /// ([`LiveSnapshot::automations`](crate::LiveSnapshot::automations)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_in: Option<SessionId>,
}

/// An automation made in a chat, which shows a card of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationCard {
    pub id: AutomationId,
    /// Its name, for once the `Index` has it no longer.
    pub name: String,
    pub made_ms: i64,
    /// It was deleted; undone, it is there again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// What to change of an automation; what is `None` stays. A new `repeat`
/// counts from now. Another `harness` takes its own defaults for the mode,
/// model and effort not given with it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<AutomationPlace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<AgentMode>,
    /// An empty one gives the harness its own default back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// An empty one gives the model its own default back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl AutomationChange {
    /// All of `row`, whose prompt is `prompt`, with this change made to it.
    pub fn applied(self, row: &AutomationRow, prompt: &str) -> NewAutomation {
        let harness = self.harness.unwrap_or(row.harness);
        // Another agent has modes, models and efforts of its own.
        let kept = Some(row).filter(|row| row.harness == harness);
        let chosen = |new: Option<String>, old: Option<&String>| {
            new.or(old.cloned()).filter(|chosen| !chosen.is_empty())
        };
        // One without modes has one stored that it doesn't take.
        let has_modes = !harness.modes().is_empty();
        NewAutomation {
            name: self.name.unwrap_or_else(|| row.name.clone()),
            prompt: self.prompt.unwrap_or_else(|| prompt.to_owned()),
            project: self.project.unwrap_or_else(|| row.project.clone()),
            place: self.place.unwrap_or(row.place),
            repeat: self.repeat.unwrap_or_else(|| row.repeat.clone()),
            harness,
            mode: (self.mode.or(kept.map(|row| row.mode))).filter(|_| has_modes),
            model: chosen(self.model, kept.and_then(|row| row.model.as_ref())),
            effort: chosen(self.effort, kept.and_then(|row| row.effort.as_ref())),
            paused: matches!(row.paused, Some(AutomationPause::User {})),
            made_in: None,
        }
    }
}

/// Why an automation starts no run by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationPause {
    /// The user or an agent paused it.
    User {},
    /// The project's folder, `path`, is gone.
    FolderGone { path: String },
}

/// What a run's agent says came of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReportKind {
    /// It did the job, and nothing needs the user.
    Quiet,
    /// It did the job, and the user should know what came of it.
    Attention,
    /// It couldn't do the job.
    Unable,
}

impl ReportKind {
    pub const ALL: [Self; 3] = [Self::Quiet, Self::Attention, Self::Unable];

    /// Its name in the database and in `chasm automation report`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Attention => "attention",
            Self::Unable => "unable",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationOutcome {
    /// Its agent reported `text`; `Unable` counts as a failed run.
    Reported { kind: ReportKind, text: String },
    /// It couldn't start or broke off. `code` is the same for the same
    /// failure, whatever `message` says of it.
    Failed { code: String, message: String },
    /// The user stopped it.
    Stopped {},
}

impl AutomationOutcome {
    /// The stable code of a failed run; `None` for one that did its job or
    /// was stopped.
    pub fn failure(&self) -> Option<&str> {
        match self {
            Self::Failed { code, .. } => Some(code),
            Self::Reported {
                kind: ReportKind::Unable,
                ..
            } => Some(ReportKind::Unable.as_str()),
            Self::Reported { .. } | Self::Stopped {} => None,
        }
    }
}

/// Why a run started later than it was due.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationLate {
    /// The machine was asleep.
    Asleep,
    /// chasm wasn't running.
    Down,
}

/// What a run left in its worktree that is in no main branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationLeft {
    /// Files changed, deleted or new, and commits.
    Changes { files: u32, commits: u32 },
    /// Whether it left any can't be told, for `reason`: it counts as if it
    /// had.
    Unknown { reason: String },
}

/// Why no other run of an automation starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationHold {
    /// The run goes on.
    Going {},
    /// The run is over, and what it left in `worktree` waits to be merged or
    /// removed.
    Changes {
        worktree: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        left: AutomationLeft,
    },
}

/// One run of an automation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRunRow {
    pub id: AutomationRunId,
    /// Which run of its automation it is, from 1.
    pub n: u32,
    /// When it was due; `None` for one asked for with
    /// [`Action::RunAutomation`](crate::Action::RunAutomation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<i64>,
    /// When it began: chasmd then makes its chat.
    pub begun_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub late: Option<AutomationLate>,
    /// Its chat; `None` while it starts, and for one that couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// That chat was deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_deleted: bool,
    /// How many due times passed while it held up the next run.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: u32,
    /// The first of those that came while it was still running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrun_ms: Option<i64>,
    /// How it ended; `None` while it goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AutomationOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<i64>,
    /// The worktree made for it, there or gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The branch last checked out there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// What it left there, merged since or not. Such a run asks for the
    /// user's attention, whatever its agent reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<AutomationLeft>,
    /// It is over, and what it left holds up the next run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
    /// What it left was merged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merged: bool,
    /// Its worktree is gone: a reply brings it back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// That went before chasm looked at what was left there: the user
    /// removed it while the run went on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// Its worktree is there because a reply brought it back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub back: bool,
    /// The user opened it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seen: bool,
}

/// What an [`AutomationNotice`] tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationNoticeKind {
    /// The run's agent found something for the user.
    Finding,
    /// The run failed, for another reason than the one before it.
    Failed,
    /// The run left changes in its worktree.
    Changes,
    /// The run couldn't start and its automation paused, for the project's
    /// folder is gone.
    Paused,
    /// The run waits for the user's answer.
    Asks,
    /// The run was still going when the next was due.
    Overrun,
}

impl AutomationNoticeKind {
    pub const ALL: [Self; 6] = [
        Self::Finding,
        Self::Failed,
        Self::Changes,
        Self::Paused,
        Self::Asks,
        Self::Overrun,
    ];

    /// Its name in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Finding => "finding",
            Self::Failed => "failed",
            Self::Changes => "changes",
            Self::Paused => "paused",
            Self::Asks => "asks",
            Self::Overrun => "overrun",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Something of a run that the user wasn't told yet. The app tells it and
/// says so with
/// [`Action::MarkAutomationNoticesTold`](crate::Action::MarkAutomationNoticesTold).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationNotice {
    /// Higher for a later one of the same chasmd.
    pub seq: i64,
    pub kind: AutomationNoticeKind,
    pub run: AutomationRunRow,
    /// How many earlier ones of its kind it stands for.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub earlier: u32,
}

/// The failure an automation's latest runs share.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationFailing {
    pub code: String,
    /// When the first of them ended.
    pub since_ms: i64,
    /// The latest of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<AutomationRunRow>,
    /// How many of them there are.
    pub times: u32,
    /// The user opened a run of this failure.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seen: bool,
}

/// An automation with its latest state: a row of the `Index` topic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRow {
    pub id: AutomationId,
    pub name: String,
    pub project: ProjectId,
    /// The project's profile, as [`ProjectRow::profile`](crate::ProjectRow::profile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default)]
    pub place: AutomationPlace,
    pub repeat: Repeat,
    pub harness: Harness,
    pub mode: AgentMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_ms: i64,
    /// The action that last wrote its name, prompt, schedule, place or
    /// agent. Pausing it and its runs leave this as it is.
    pub rev: ActionId,
    /// When it next falls due; `None` while paused, or for a cron
    /// expression with no time left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<i64>,
    /// How far its machine's clock is ahead of UTC at `next_ms`, or now
    /// without one: the schedule is in that time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc_offset_s: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<AutomationPause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing: Option<AutomationFailing>,
    /// Its latest run, going or ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<AutomationRunRow>,
    /// The runs before `latest` whose changes hold up the next too, newest
    /// first: the user restored their worktrees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<AutomationRunRow>,
    /// Grows with every change of one of its runs, also of those not here.
    #[serde(default)]
    pub runs_rev: u64,
    /// The latest run that asks for attention or left changes and wasn't
    /// opened, if that isn't `latest` or `waiting`. A failure is in `failing`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding: Option<AutomationRunRow>,
    /// What the user wasn't told yet: the latest of each kind, oldest
    /// first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<AutomationNotice>,
}

/// The code of a run that failed as its project's folder was gone
/// ([`AutomationOutcome::Failed`]).
pub const FOLDER_GONE: &str = "folder_gone";

impl AutomationRow {
    /// The runs that are over and hold up the next, newest first.
    pub fn waiting_runs(&self) -> impl Iterator<Item = &AutomationRunRow> {
        (self.latest.iter().filter(|run| run.waits)).chain(&self.waiting)
    }

    /// Why it can't move to another project or machine now.
    pub fn stays_while(&self) -> Option<&'static str> {
        match &self.latest {
            Some(run) if run.outcome.is_none() => Some("a run is going"),
            _ => {
                (self.waiting_runs().next()).map(|_| "a run's changes wait to be merged or removed")
            }
        }
    }

    /// Whether the latest run failed for want of its project's folder, which
    /// is there again.
    pub fn folder_back(&self) -> bool {
        let latest = self.latest.as_ref().and_then(|run| run.outcome.as_ref());
        self.failing.is_none() && latest.and_then(|o| o.failure()) == Some(FOLDER_GONE)
    }

    /// Whether the clock of its machine shows what this one's does when it
    /// next runs, or `now_ms` if that isn't known.
    pub fn runs_in_local_time(&self, now_ms: i64) -> bool {
        matches!(self.repeat, Repeat::Every { .. })
            || self.utc_offset_s.is_none()
            || self.utc_offset_s
                == crate::utc_offset_s(self.next_ms.unwrap_or(now_ms), &chrono::Local)
    }
}

/// An automation's prompt and runs
/// ([`FetchReq::Automation`](crate::FetchReq::Automation)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationDetail {
    pub row: AutomationRow,
    pub prompt: String,
    /// Newest first.
    pub runs: Vec<AutomationRunRow>,
    /// Older ones remain: ask again with `before` the last one's ID.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}
