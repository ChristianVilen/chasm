//! What chasmd does differently per harness, behind one [`HarnessDriver`]
//! per agent it can run: the agent's command line, the bytes it writes to
//! the agent, the mapper that reads the agent's output back, and what it
//! keeps of a run once it ended. Everything else (the outbox, runs,
//! projection, recovery) is the same for every harness.
//!
//! A session's harness is fixed when it is created ([`session_harness`]).
//! [`driver`] refuses a harness chasmd has no driver for, so no session of
//! one is ever created.

pub(crate) mod claude;

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use chasm_model::{ActionId, AlwaysOffer, Harness, Question, RunMapper, RunSeq, TaskId, TurnCause};
use chasm_protocol::{QuestionAnswer, Rejection};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::Shared;
use crate::resume::Check;
use crate::source::RunSource;

/// One harness's side of chasmd. Implementations hold no state: per-run
/// state lives in the [`RunMapper`] and the database.
pub(crate) trait HarnessDriver: Sync {
    /// The agent's command line for a run whose environment is `env`,
    /// continuing the harness's session `resume` if given.
    fn argv(
        &self,
        env: &BTreeMap<String, String>,
        data_dir: &Path,
        resume: Option<&str>,
    ) -> Result<Vec<String>, String>;

    /// Whether the agent takes `key` from chasmd's environment, besides the
    /// variables every child takes (see [`child_env`](crate::launch::child_env)):
    /// its login, config and API settings.
    fn inherits(&self, key: &str) -> bool;

    /// Substrings of a stdout line that ends a turn (see
    /// [`Intent::sync_markers`](chasm_run::session_dir::Intent::sync_markers)).
    fn sync_markers(&self) -> Vec<String>;

    /// A mapper for run `run`'s evidence.
    fn mapper(&self, run: RunSeq) -> Box<dyn RunMapper>;

    /// Whether `id` can name one of the harness's sessions, to resume.
    fn valid_native_id(&self, id: &str) -> bool;

    /// The write of a prompt, carrying `action`'s message UUID.
    fn prompt(&self, action: ActionId, text: &str) -> Vec<u8>;

    /// The write interrupting the running turn, started by `cause`.
    /// `intent` is the outbox intent that carries it, so writing it again
    /// is the same request.
    fn interrupt(&self, intent: &str, cause: &TurnCause) -> Vec<u8>;

    /// The write stopping background task `task`; `None` if the harness
    /// can't stop one.
    fn stop_task(&self, intent: &str, task: &TaskId) -> Option<Vec<u8>>;

    /// The write asking for the context breakdown after a turn; `None` if
    /// the harness can't tell.
    fn probe_context(&self, intent: &str) -> Option<Vec<u8>>;

    /// The write answering the agent's request `provider` (its own ID)
    /// with `reply`; `None` if `reply` isn't one the request takes, such as
    /// another harness's always-allow offer.
    fn reply(&self, provider: &str, reply: Reply<'_>) -> Option<Vec<u8>>;

    /// Checks that the harness can still resume its session `native`, last
    /// run by `session`, restoring what it needs if it can: the check, a
    /// note on it, and the length of the transcript checked, if any.
    fn resume_check(
        &self,
        shared: &Shared,
        session: &str,
        native: &str,
    ) -> Result<(Check, String, Option<u64>), String>;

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

/// The driver of `harness`.
pub(crate) fn driver(harness: Harness) -> Result<&'static dyn HarnessDriver, Unavailable> {
    match harness {
        Harness::Claude => Ok(&claude::Claude),
        Harness::Pi | Harness::Agy | Harness::Codex => Err(Unavailable {
            harness,
            reason: format!("{harness} driver not built"),
        }),
    }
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
