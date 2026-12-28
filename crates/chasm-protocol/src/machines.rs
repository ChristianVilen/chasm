//! What a command asks of the other machines the app knows, such as
//! `chasm automation add --on`: the command's chasmd passes it to the app,
//! which has the other machine's chasmd answer.
//!
//! ```text
//! chasm ─Ctl Machines→ chasmd ─MachineCall→ app ─Act or Fetch→ other chasmd
//! ```
//!
//! The [`ActionId`] of a call is also that of the action on the other machine.

use std::collections::BTreeMap;

use chasm_model::{ActionId, SessionId};
use serde::{Deserialize, Serialize};

use crate::{
    ActResult, Action, AttentionReason, AutomationRow, FetchBody, FetchError, FetchReq, ProjectRow,
    Row, SessionStatus,
};

/// A call on the machines the app knows ([`ServerMsg::MachineCall`](crate::ServerMsg::MachineCall)).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MachineCall {
    pub id: ActionId,
    pub ask: MachineAsk,
}

/// `machine` is a [`Machine::id`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MachineAsk {
    /// Every machine, with what the app knows of it.
    List {},
    Fetch {
        machine: String,
        what: FetchReq,
    },
    Act {
        machine: String,
        action: Action,
    },
}

impl MachineAsk {
    /// Whether the app passes it on: it does so for automations, and for
    /// what choosing one's settings takes.
    pub fn is_passed_on(&self) -> bool {
        match self {
            Self::List {} => true,
            Self::Fetch { what, .. } => matches!(
                what,
                FetchReq::Automation { .. } | FetchReq::StartModels { .. }
            ),
            Self::Act { action, .. } => matches!(
                action,
                Action::AddAutomation { .. }
                    | Action::ChangeAutomation { .. }
                    | Action::PauseAutomation { .. }
                    | Action::RunAutomation { .. }
                    | Action::DeleteAutomation { .. }
            ),
        }
    }
}

/// What came of a [`MachineAsk`]. A call without an answer has why instead, as a
/// clause without a full stop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MachineAnswer {
    Machines { machines: Vec<Machine> },
    Fetched { body: Result<FetchBody, FetchError> },
    Acted { result: ActResult },
}

/// A machine the app knows, with its automations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    /// Its chasmd's store ID, the same to every app: another app may be the
    /// one connected when the machine is named next.
    pub id: String,
    pub name: String,
    /// Other names that a command may give it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    /// The one whose chasmd asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub here: bool,
    /// Why it can't be asked now, as what follows its name: "isn't
    /// connected". The rest is then as the app last knew it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<String>,
    /// Until when that was known to be so; `None` for one that is away if
    /// nothing was ever known of its automations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_ms: Option<i64>,
    /// Without their images.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automations: Vec<AutomationRow>,
    /// [`asking`]; empty for one that is away.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asking: BTreeMap<SessionId, AttentionReason>,
    /// [`limited`]; empty for one that is away.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limited: BTreeMap<SessionId, i64>,
}

/// The chats of automations' runs among the `Index` rows `rows` that rest
/// until a usage limit resets, and when it does.
pub fn limited<'a>(rows: impl Iterator<Item = &'a Row>) -> BTreeMap<SessionId, i64> {
    rows.filter_map(|row| match row {
        Row::Session(s) if s.run_of.is_some() => {
            let resting = matches!(
                s.status,
                SessionStatus::Idle {}
                    | SessionStatus::Ended {
                        starting: false,
                        ..
                    }
            ) && s.queued == 0
                && s.subagents.is_empty();
            Some((s.id, s.usage_limit.filter(|_| resting)?.resets_at_ms))
        }
        _ => None,
    })
    .collect()
}

/// The chats of automations' runs among the `Index` rows `rows` that wait for
/// the user, and what for.
pub fn asking<'a>(rows: impl Iterator<Item = &'a Row>) -> BTreeMap<SessionId, AttentionReason> {
    rows.filter_map(|row| match row {
        Row::Session(s) if s.run_of.is_some() => {
            let reason = &s.effective_attention.as_ref()?.reason;
            reason.holds_run().then(|| (s.id, reason.clone()))
        }
        _ => None,
    })
    .collect()
}

impl Machine {
    /// The machines among `all` that `name` names, in any case. One whose
    /// name or ID it is goes before those that also go by it.
    pub fn called<'a>(all: &'a [Self], name: &str) -> Vec<&'a Self> {
        let name = name.trim().to_lowercase();
        let is = |n: &String| n.to_lowercase() == name;
        let own: Vec<_> = (all.iter()).filter(|m| is(&m.id) || is(&m.name)).collect();
        if !own.is_empty() {
            return own;
        }
        all.iter().filter(|m| m.also.iter().any(is)).collect()
    }
}
