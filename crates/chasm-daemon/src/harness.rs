//! What chasmd does differently per harness, behind one [`HarnessDriver`]
//! per agent it can run: the agent's command line, the bytes it writes to
//! the agent, the mapper that reads the agent's output back, and what it
//! keeps of a run once it ended. Everything else (the outbox, runs,
//! projection, recovery) is the same for every harness.
//!
//! A session's harness is fixed once it first runs ([`session_harness`]).
//! [`startable`] refuses a harness chasmd can't start agents of, so no
//! session of one is created, and none of one gets a new run.

pub(crate) mod agy;
pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod defaults;
pub(crate) mod demo_agy;
pub(crate) mod pi;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use chasm_model::PromptContent;
use chasm_model::{
    ActionId, AlwaysOffer, Harness, LiveState, Question, Request, RunMapper, RunSeq, TaskId,
    TurnCause,
};
use chasm_protocol::{Availability, QuestionAnswer, Rejection};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::Shared;
use crate::profile::Profile;
use crate::resume::Check;
use crate::source::RunSource;
use std::sync::Arc;

/// One harness's side of chasmd. Implementations hold no state: per-run
/// state lives in the [`RunMapper`] and the database.
pub(crate) trait HarnessDriver: Sync {
    /// The agent's command line for a run whose environment is `env`,
    /// started as `launch` says.
    fn argv(
        &self,
        env: &BTreeMap<String, String>,
        data_dir: &Path,
        launch: Launch<'_>,
    ) -> Result<Vec<String>, String>;

    /// Variables every run of the agent gets, over chasmd's own.
    fn env(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Why a new session of the harness can't run on this machine, if it
    /// can't: its agent isn't installed, say. `env` is chasmd's
    /// environment as a run gets it.
    fn unavailable(&self, _env: &BTreeMap<String, String>) -> Option<String> {
        None
    }

    /// Whether the agent takes `key` from chasmd's environment, besides the
    /// variables every child takes (see [`child_env`](crate::launch::child_env)):
    /// its login, config and API settings.
    fn inherits(&self, key: &str) -> bool;

    /// Substrings of a stdout line that ends a turn (see
    /// [`Intent::sync_markers`](chasm_run::session_dir::Intent::sync_markers)).
    fn sync_markers(&self) -> Vec<String>;

    /// Stdout lines the shim cuts down before it spools them (see
    /// [`Intent::redact`](chasm_run::session_dir::Intent::redact)).
    fn redactions(&self) -> Vec<chasm_run::session_dir::Redaction> {
        Vec::new()
    }

    /// A mapper for run `run`'s evidence.
    fn mapper(&self, run: RunSeq) -> Box<dyn RunMapper>;

    /// The whole output of tool call `id`, if `line`, a line of a run's
    /// stdout, carries it: the line a tool result's
    /// [`full`](chasm_model::ToolResult::full) points at.
    fn tool_output(&self, line: &[u8], id: &str) -> Option<String>;

    /// Whether `id` can name one of the harness's sessions, to resume.
    fn valid_native_id(&self, id: &str) -> bool;

    /// What run `run` has to write before it takes prompts, given what
    /// its evidence shows so far (`live`).
    fn handshake(&self, _run: &RunCtx<'_>, _live: &LiveState) -> Next {
        Next::Ready
    }

    /// The command of a side question's fork, which speaks the harness's
    /// protocol as a run does. The fork continues the conversation as
    /// `launch` says in a session of its own that the agent keeps nowhere
    /// but in `launch.dir`, so the session it forks and the harness's
    /// session directories stay as they are. Its tools are read-only
    /// ones; nothing it does waits for the user.
    fn aside_argv(
        &self,
        _env: &BTreeMap<String, String>,
        _launch: AsideLaunch<'_>,
    ) -> Result<Vec<String>, String> {
        Err("this agent can't answer side questions".to_owned())
    }

    /// Whether a run opens the agent's session itself, so a session whose
    /// agent never named one can go on in a run that opens a new one.
    fn opens_sessions(&self) -> bool {
        false
    }

    /// Whether chasmd refuses the agent's requests it doesn't support by
    /// itself, rather than leaving them to the user to deny.
    fn refuses_unsupported(&self) -> bool {
        false
    }

    /// The write of a prompt of `content` (see [`crate::attach::content`])
    /// as outbox intent `intent`, carrying `action`; `session` is the
    /// agent's session the run opened, if its handshake names one. `None`
    /// if the run can't take one yet.
    fn prompt(
        &self,
        intent: &str,
        action: ActionId,
        content: &[PromptContent],
        session: Option<&str>,
        harness_env: &BTreeMap<String, String>,
    ) -> Option<Vec<u8>>;

    /// The write of a prompt joining the running turn, which the agent
    /// named `turn` if it did; as [`HarnessDriver::prompt`] otherwise.
    /// `None` while it can't go yet.
    fn steer(
        &self,
        intent: &str,
        action: ActionId,
        content: &[PromptContent],
        session: Option<&str>,
        _turn: Option<&str>,
        harness_env: &BTreeMap<String, String>,
    ) -> Option<Vec<u8>> {
        self.prompt(intent, action, content, session, harness_env)
    }

    /// The write interrupting the running turn, started by `cause`, in the
    /// agent's session `session` as for [`HarnessDriver::prompt`]; `turn`
    /// is the agent's own ID of it, once it named it. `intent` is the
    /// outbox intent that carries it, so writing it again is the same
    /// request. `None` if the run can't take one.
    fn interrupt(
        &self,
        intent: &str,
        cause: &TurnCause,
        session: Option<&str>,
        turn: Option<&str>,
    ) -> Option<Vec<u8>>;

    /// Whether an interrupt leaves the agent waiting on the requests it
    /// has open, so chasm refuses them in the same write: an agent waiting
    /// on one can't stop.
    fn interrupt_refuses_requests(&self) -> bool {
        false
    }

    /// The write stopping background task `task`; `None` if the harness
    /// can't stop one.
    fn stop_task(&self, intent: &str, task: &TaskId) -> Option<Vec<u8>>;

    /// The write asking for the context breakdown after a turn; `None` if
    /// the harness can't tell.
    fn probe_context(&self, intent: &str) -> Option<Vec<u8>>;

    /// The write asking a running agent for the slash commands, skills
    /// and agents a prompt can name, for a harness that reports them only
    /// when asked; `None` otherwise.
    fn list_commands(&self, _intent: &str) -> Option<Vec<u8>> {
        None
    }

    /// Whether [`Self::command_probe`] lists commands, or the models
    /// sessions can start on.
    fn lists_commands(&self) -> bool {
        false
    }

    /// How chasmd lists the commands a prompt can name in `cwd` without a
    /// run of a session, by starting the agent only to ask it; `env` is
    /// the agent's as a run gets it. `None` if the harness can't be asked
    /// so.
    fn command_probe(
        &self,
        _env: &BTreeMap<String, String>,
        _data_dir: &Path,
        _cwd: &Path,
    ) -> Option<crate::slash::Probe> {
        None
    }

    /// The files and directories whose change can change what
    /// [`HarnessDriver::command_probe`] lists in `cwd`.
    fn command_sources(&self, _env: &BTreeMap<String, String>, _cwd: &Path) -> Vec<PathBuf> {
        Vec::new()
    }

    /// Whether the agent answers each [`choose`](Self::choose) write, and
    /// may still be applying one as it takes later writes: chasm then gives
    /// it one choice at a time and holds its prompts until it answered
    /// ([`LiveState::choices_answered`](chasm_model::LiveState)).
    fn answers_choices(&self) -> bool {
        false
    }

    /// The write giving the agent `choice` for its next turn, in the
    /// agent's session `session` as for [`HarnessDriver::prompt`]; `None`
    /// if chasm can't give it one, or not yet.
    fn choose(
        &self,
        _intent: &str,
        _choice: Choice<'_>,
        _session: Option<&str>,
    ) -> Option<Vec<u8>> {
        None
    }

    /// Whether approving a call of `tool` takes the agent out of plan
    /// mode.
    fn ends_plan(&self, _tool: &str) -> bool {
        false
    }

    /// The write answering the agent's request `req`, `provider` by its
    /// own ID, with `reply`; `None` if `reply` isn't one the request
    /// takes, such as another harness's always-allow offer.
    fn reply(&self, provider: &str, req: &Request, reply: Reply<'_>) -> Option<Vec<u8>>;

    /// Checks that the harness can still resume its session `native`, last
    /// run by `session`, restoring what it needs if it can: the check, a
    /// note on it, and the length of the transcript checked, if any.
    fn resume_check(
        &self,
        shared: &Shared,
        session: &str,
        native: &str,
    ) -> Result<(Check, String, Option<u64>), String>;

    /// Whether a new run in `profile` can fork the agent's session
    /// `native` of chasm session `session` (empty for one chasm never ran)
    /// at `at`, the profile's harness files holding it; restores what the
    /// fork needs if it can. `Err` says why not. A harness that can't fork
    /// there refuses.
    fn fork_check(
        &self,
        _shared: &Shared,
        _profile: &crate::profile::Profile,
        _session: &str,
        _native: &str,
        at: ForkAt<'_>,
    ) -> Result<(), String> {
        Err(match at {
            ForkAt::Reply(_) => "the agent can't continue from a reply".to_owned(),
            ForkAt::Whole => "the agent can't fork its sessions".to_owned(),
        })
    }

    /// Whether a new run can fork one of the agent's sessions whole
    /// ([`ForkAt::Whole`]), as History's Fork does.
    fn forks_whole(&self) -> bool {
        false
    }

    /// Where a new run continues the agent's session `native` of chasm
    /// session `session` to have the conversation before `prompt` and
    /// nothing after: a position for a fork as [`HarnessDriver::fork_check`]
    /// takes, or `None` to start afresh where the prompt was the first.
    /// `Err` says why it can't.
    fn rewind_point(
        &self,
        _shared: &Shared,
        _session: &str,
        _native: &str,
        _prompt: &Prompt<'_>,
    ) -> Result<Option<String>, String> {
        Err("the agent can't go back to an earlier prompt".to_owned())
    }

    /// Whether a rewind starts the agent afresh, with no way into its
    /// session at an earlier point: the next prompt then carries the
    /// conversation kept, as context ([`crate::carry`]).
    fn rewinds_afresh(&self) -> bool {
        false
    }

    /// Keeps what a resume of the ended `run` needs, once; `provider` is
    /// the harness session it reported, if any.
    fn capture(
        &self,
        db: &Connection,
        source: &dyn RunSource,
        session: &str,
        run: RunSeq,
        provider: Option<&str>,
    ) -> Result<(), String>;

    /// Whether [`HarnessDriver::capture`] is done for `run`.
    fn captured(&self, db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool>;

    /// What reads the agent's own files beside `session`'s evidence, which
    /// `source` reads, for a harness that keeps something there its runs'
    /// output doesn't say: in the directories of the session's `profile`.
    fn observer(
        &self,
        _source: &Arc<dyn RunSource>,
        _session: &str,
        _profile: &crate::profile::Profile,
    ) -> Option<Box<dyn Observer>> {
        None
    }
}

/// Reads what an agent keeps of its session in its own files: facts chasmd
/// shows beside the live state the evidence gives, which the projection
/// never holds. One per session actor.
pub(crate) trait Observer: Send {
    /// Reads what changed of the agent's session `provider`. Returns
    /// whether what [`Observer::apply`] adds changed. Cheap when nothing
    /// did, as it runs whenever the actor publishes.
    fn refresh(&mut self, provider: &str) -> bool;

    /// Adds what it read to `live`.
    fn apply(&self, live: &mut LiveState);
}

/// Where a fork continues the agent's session it forks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForkAt<'a> {
    /// At a reply: its [`resume_at`].
    ///
    /// [`resume_at`]: chasm_model::ItemBody::AssistantText
    Reply(&'a str),
    /// All of it, as the agent last left it.
    Whole,
}

impl<'a> ForkAt<'a> {
    /// The fork point `session_forks.resume_at` holds: empty for the
    /// whole session.
    pub fn stored(at: &'a str) -> Self {
        match at {
            "" => Self::Whole,
            at => Self::Reply(at),
        }
    }

    /// As `session_forks.resume_at` holds it.
    pub fn to_stored(self) -> &'a str {
        match self {
            Self::Reply(at) => at,
            Self::Whole => "",
        }
    }
}

/// How a side question's fork starts ([`HarnessDriver::aside_argv`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct AsideLaunch<'a> {
    /// The agent session it forks, if the session has one.
    pub provider: Option<&'a str>,
    /// Where in it, for a harness that forks at a reply: a reply's
    /// [`resume_at`](chasm_model::ItemBody::AssistantText).
    pub at: Option<&'a str>,
    /// The session's turn was running: a harness that can only fork all
    /// of a session leaves that turn out itself.
    pub mid_turn: bool,
    /// The model of the session, as its harness names it.
    pub model: Option<&'a str>,
    /// A directory of the fork's own, which holds what its agent writes
    /// and is removed with it.
    pub dir: &'a Path,
}

/// A prompt chasm sent, as a rewind goes back to it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Prompt<'a> {
    pub action: ActionId,
    /// The run it was written to.
    pub run: RunSeq,
    /// The outbox intent that wrote it ([`rpc_id`] for a JSON-RPC agent).
    pub intent: &'a str,
}

/// How a run starts.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Launch<'a> {
    /// The harness's session it continues.
    pub resume: Option<&'a str>,
    /// Where in `resume` it continues from, as a new session forked
    /// there: a [`HarnessDriver::fork_check`]ed position.
    pub fork_at: Option<ForkAt<'a>>,
    /// The session asks the user before the agent runs a tool, for a
    /// harness that can run tools without asking.
    pub ask_approvals: bool,
    /// The rules the user allowed calls by in the session's earlier runs,
    /// which the run starts with.
    pub allow_rules: &'a [chasm_model::PermissionRule],
}

/// A run of a session, as the scheduler looks at it.
pub(crate) struct RunCtx<'a> {
    pub session: &'a str,
    pub run: RunSeq,
    pub cwd: &'a str,
    /// The harness's session the run continues, if any.
    pub resume: Option<&'a str>,
    /// Where the run forks `resume`, for a harness that forks in its
    /// handshake: the session is a fork, or was rewound, and its agent
    /// hasn't named a session of its own since.
    pub fork_at: Option<ForkAt<'a>>,
    /// The channel's data directory, which holds the guide bundles.
    pub data_dir: &'a std::path::Path,
    /// The approvals mode the run was launched with.
    pub ask_approvals: bool,
    /// Where the session's profile keeps the agent's files
    /// ([`crate::profile::Profile::harness_env`]).
    pub harness_env: &'a BTreeMap<String, String>,
}

/// What a run's handshake needs next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Nothing: the run takes prompts.
    Ready,
    /// Write `payload` as outbox intent `intent`, unless it is written
    /// already, and wait for the agent's answer. A step that couldn't be
    /// written stops the run as `Failed` does.
    Write { intent: String, payload: Vec<u8> },
    /// The handshake failed: the run can't take prompts and is stopped.
    Failed,
}

/// What the user chose for a session's next turns, as a run is given it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice<'a> {
    /// One of the harness's [`models`](chasm_model::Harness::models).
    Model(&'a str),
    /// One of its [`modes`](chasm_model::Harness::modes).
    Mode(chasm_model::AgentMode),
    /// One of its [`efforts`](chasm_model::Harness::efforts).
    Effort(&'a str),
}

/// An answer to an agent's blocking request.
pub(crate) enum Reply<'a> {
    Approve {
        input: &'a Value,
    },
    /// Approves, and takes the request's offer to allow calls like it.
    ApproveAlways {
        input: &'a Value,
        offer: &'a AlwaysOffer,
    },
    Deny {
        message: Option<&'a str>,
    },
    Answer {
        questions: &'a [Question],
        answers: &'a [QuestionAnswer],
    },
    /// Refuses a request chasm doesn't support.
    Refuse,
}

/// A harness chasmd can't run sessions of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unavailable {
    pub harness: Harness,
    pub reason: String,
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl From<Unavailable> for Rejection {
    fn from(u: Unavailable) -> Self {
        Rejection::HarnessUnavailable {
            harness: u.harness,
            reason: u.reason,
        }
    }
}

/// The driver of `harness`, which projects its runs and speaks to its
/// agents. chasmd may still be unable to start new ones ([`startable`]).
pub(crate) fn driver(harness: Harness) -> Result<&'static dyn HarnessDriver, Unavailable> {
    match harness {
        Harness::Claude => Ok(&claude::Claude),
        Harness::Agy if demo_agy::availability().is_some() => Ok(&demo_agy::DemoAgy),
        Harness::Agy => Ok(&agy::Agy),
        Harness::Pi => Ok(&pi::Pi),
        Harness::Codex => Ok(&codex::Codex),
    }
}

/// The driver of `harness`, if a new session of it can run on this
/// machine in `profile`: its agent is installed, say, and the profile
/// has what it needs.
pub(crate) fn startable(
    harness: Harness,
    profile: &Profile,
) -> Result<&'static dyn HarnessDriver, Unavailable> {
    let driver = driver(harness)?;
    if let Some(reason) = profile.unavailable(harness) {
        return Err(Unavailable { harness, reason });
    }
    let env = crate::launch::child_env(profile, None, std::env::vars_os(), |k| driver.inherits(k))
        .map_err(|reason| Unavailable { harness, reason })?;
    match driver.unavailable(&env) {
        None => Ok(driver),
        Some(reason) => Err(Unavailable { harness, reason }),
    }
}

/// Whether chasmd can start `harness`'s agents in `profile`, for clients
/// to say.
pub(crate) fn availability(harness: Harness, profile: &Profile) -> Availability {
    if driver(harness).is_err() {
        return Availability::NotBuilt {};
    }
    if let Some(reason) = profile.unavailable(harness) {
        return Availability::Unavailable { reason };
    }
    if harness == Harness::Agy
        && let Some(demo) = demo_agy::availability()
    {
        return demo;
    }
    match startable(harness, profile) {
        Ok(_) => Availability::Ready {},
        Err(_) => Availability::Missing {},
    }
}

/// The driver of the harness `session` runs, if chasmd can start its
/// agents now, with the session's profile, which they start in.
pub(crate) fn session_launcher(
    db: &Connection,
    config: &chasm_config::Config,
    session: &str,
) -> Result<(&'static dyn HarnessDriver, Profile), String> {
    let harness = session_harness(db, session).map_err(|e| e.to_string())?;
    let profile = crate::profile::of_session(db, config, session)
        .map_err(|e| format!("session {session}: {e}"))?;
    let driver = startable(harness, &profile).map_err(|e| format!("session {session}: {e}"))?;
    Ok((driver, profile))
}

/// The harness `session` runs. A session without a row, which chasmd
/// didn't create, is taken as Claude's.
pub(crate) fn session_harness(db: &Connection, session: &str) -> rusqlite::Result<Harness> {
    db.query_row(
        "SELECT harness FROM sessions WHERE session_id = ?1",
        [session],
        |r| column(r, 0),
    )
    .optional()
    .map(|harness| harness.unwrap_or(Harness::Claude))
}

/// Column `idx` of `row`, a `sessions.harness`.
pub(crate) fn column(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Harness> {
    let name: String = row.get(idx)?;
    Harness::parse(&name).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            idx,
            rusqlite::types::Type::Text,
            format!("unknown harness {name:?}").into(),
        )
    })
}

/// The driver of the harness `session` runs.
pub(crate) fn session_driver(
    db: &Connection,
    session: &str,
) -> Result<&'static dyn HarnessDriver, String> {
    let harness = session_harness(db, session).map_err(|e| e.to_string())?;
    driver(harness).map_err(|e| format!("session {session}: {e}"))
}

/// Whether `driver`'s write of a prompt of `content` takes at most `max`
/// bytes, in an agent session with the longest ID chasm takes.
pub(crate) fn prompt_fits(
    driver: &dyn HarnessDriver,
    action: ActionId,
    content: &[PromptContent],
    max: usize,
    harness_env: &BTreeMap<String, String>,
) -> bool {
    let longest = "0".repeat(agy::MAX_SESSION_ID);
    driver
        .prompt("", action, content, Some(&longest), harness_env)
        .is_some_and(|w| w.len() <= max)
}

/// The JSON-RPC ID of a request chasm writes as outbox intent `intent`: the
/// intent's `req_id`, so writing the intent again is the same request.
pub(crate) fn rpc_id(intent: &str) -> String {
    format!("chasm-{:032x}", crate::outbox::req_id(intent))
}

/// The first absolute-path `name` on `env`'s `PATH`, or `override_bin`
/// resolved against chasmd's directory if given; executable, as UTF-8.
pub(crate) fn find_bin(
    name: &str,
    override_bin: Option<&std::ffi::OsStr>,
    env: &BTreeMap<String, String>,
) -> Result<String, String> {
    use crate::launch::is_executable;
    let program = match override_bin {
        Some(bin) => {
            let bin = std::path::absolute(bin)
                .map_err(|e| format!("{}: {e}", Path::new(bin).display()))?;
            if !is_executable(&bin) {
                return Err(format!("{} is not an executable", bin.display()));
            }
            bin
        }
        None => {
            let path = env.get("PATH").map_or("", String::as_str);
            std::env::split_paths(path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(name))
                .find(|bin| is_executable(bin))
                .ok_or_else(|| format!("no {name} on PATH {path:?}"))?
        }
    };
    program
        .into_os_string()
        .into_string()
        .map_err(|p| format!("{p:?} is not UTF-8"))
}
