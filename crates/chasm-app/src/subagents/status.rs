//! What a session is doing when its lead and its subagents are counted
//! together: "Sonnet 5.5 working" with a quieter "Fable 5.2 idle",
//! "Fable 5.2 and Sonnet 5.5 working", "3 agents working", "Sonnet 5.5
//! needs approval", "2 agents need approval". With no subagent at work there is nothing to say, and
//! the session reads as it would without any.

use chasm_model::{Harness, LiveState, TaskId, TurnState};
use chasm_protocol::{SessionStatus, SessionSummary, SubagentSummary, TurnClock};

use super::display_name;

/// The members `subagents` of a session of `harness` make, in the order
/// they are listed: the order they started.
fn members(subagents: &[SubagentSummary], harness: Harness) -> Vec<Member> {
    let items = harness.caps().subagent_items;
    (subagents.iter())
        .map(|s| Member {
            task: s.task.clone(),
            name: display_name(s.model.as_deref()),
            model: s.model.clone(),
            needs_approval: s.needs_approval,
            openable: items && s.item.is_some(),
        })
        .collect()
}

/// A subagent at work, as the status counts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub task: TaskId,
    /// Its model as people say it, else [`super::FALLBACK_NAME`].
    pub name: String,
    /// Its model as the harness gave it, which `name` says.
    pub model: Option<String>,
    pub needs_approval: bool,
    /// It has a transcript of its own to open.
    pub openable: bool,
}

/// The lead and the subagents at work in one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crew {
    /// The lead's name: its model as people say it.
    pub lead: String,
    /// The lead's turn runs.
    pub lead_busy: bool,
    /// The subagents at work, in the order they started.
    pub members: Vec<Member>,
}

/// The colour a [`Status`] is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// The run colour: someone works.
    Run,
    /// The wait colour: a subagent waits on the user.
    Wait,
}

/// What the session says it is doing, counting its subagents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// Who is at work, first: "Sonnet 5.5 working".
    pub text: String,
    /// Said after it, quieter: "Fable 5.2 idle", "2 more working".
    pub also: Option<String>,
    pub tone: Tone,
    /// The subagent a click on it opens, where one is named and can be.
    pub opens: Option<TaskId>,
}

impl Crew {
    /// The crew of an open session of `harness`, from its live state;
    /// `lead` names the lead as the chat's header does.
    pub fn of_live(live: &LiveState, lead: &str, harness: Harness) -> Self {
        Self {
            lead: lead.to_owned(),
            lead_busy: matches!(live.turn, TurnState::Running { .. }),
            members: members(&SubagentSummary::all(live), harness),
        }
    }

    /// The crew of any session, from its row in the `Index` alone.
    #[allow(dead_code)]
    pub fn of_summary(summary: &SessionSummary) -> Self {
        Self::of_parts(
            lead_name(summary.model.as_deref(), summary.harness),
            lead_busy(&summary.status, summary.clock.as_ref()),
            &summary.subagents,
            summary.harness,
        )
    }

    /// The crew of a session of `harness` whose lead is `lead`, busy or
    /// not, with `subagents` at work.
    pub fn of_parts(
        lead: String,
        lead_busy: bool,
        subagents: &[SubagentSummary],
        harness: Harness,
    ) -> Self {
        Self {
            lead,
            lead_busy,
            members: members(subagents, harness),
        }
    }

    /// The crew with its members' models named as a session of `harness`,
    /// whose models are `options`, names them ([`super::model_name_in`]).
    pub fn named_in(mut self, harness: Harness, options: &[chasm_model::ModelOption]) -> Self {
        for member in &mut self.members {
            if let Some(model) = &member.model {
                member.name = super::model_name_in(model, harness, options);
            }
        }
        self
    }

    /// What it says, or `None` with no subagent at work: the session then
    /// reads as it would without subagents.
    pub fn status(&self) -> Option<Status> {
        let first = self.members.first()?;
        let asking = self.members.iter().filter(|m| m.needs_approval).count();
        if let Some(named) = self.members.iter().find(|m| m.needs_approval) {
            let working = self.members.len() - asking;
            let (text, opens) = match asking {
                1 => (format!("{} needs approval", self.name(named)), Some(named)),
                n => (format!("{n} agents need approval"), None),
            };
            return Some(Status {
                text,
                also: (working > 0).then(|| format!("{working} more working")),
                tone: Tone::Wait,
                opens: opens.filter(|m| m.openable).map(|m| m.task.clone()),
            });
        }
        let (who, named) = match self.members.len() {
            1 => (self.name(first).to_owned(), Some(first)),
            n => (format!("{n} agents"), None),
        };
        Some(if self.lead_busy {
            Status {
                text: format!("{} and {who} working", self.lead),
                also: None,
                tone: Tone::Run,
                opens: None,
            }
        } else {
            Status {
                text: format!("{who} working"),
                also: Some(format!("{} idle", self.lead)),
                tone: Tone::Run,
                opens: named.filter(|m| m.openable).map(|m| m.task.clone()),
            }
        })
    }

    /// What `member` is called beside the lead: its name, or "1 agent"
    /// where that is the lead's too, as it is for a subagent that runs on
    /// the lead's model.
    fn name<'a>(&self, member: &'a Member) -> &'a str {
        match member.name == self.lead {
            true => "1 agent",
            false => &member.name,
        }
    }

    /// Whether the session's glyph shows it at work: its lead or a
    /// subagent is.
    #[allow(dead_code)]
    pub fn running(&self) -> bool {
        self.lead_busy || !self.members.is_empty()
    }

    /// Whether a subagent waits on the user's approval.
    #[allow(dead_code)]
    pub fn needs_approval(&self) -> bool {
        self.members.iter().any(|m| m.needs_approval)
    }
}

/// What the lead of a session is called from its row alone: `model`, the
/// model chosen for it, else its harness. A session's row doesn't say
/// which model its agent last ran on; an open chat's header does.
pub fn lead_name(model: Option<&str>, harness: Harness) -> String {
    match model.map(str::trim) {
        Some(model) if !model.is_empty() => chasm_model::model_short_name(model),
        _ => harness.display_name().to_owned(),
    }
}

/// Whether the lead's turn runs, from a session's `status` and `clock`
/// alone: it works, or a request waits on the user in the middle of its
/// turn.
pub fn lead_busy(status: &SessionStatus, clock: Option<&TurnClock>) -> bool {
    matches!(
        (status, clock),
        (SessionStatus::Working {}, _)
            | (SessionStatus::Blocked {}, Some(TurnClock::Working { .. }))
            | (
                SessionStatus::Blocked {},
                Some(TurnClock::Waiting {
                    worked_ms: Some(_),
                    ..
                })
            )
    )
}
