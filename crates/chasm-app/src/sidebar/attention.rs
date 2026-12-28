//! What automations' runs need the user for: one that waits for an answer,
//! failed, or found something nobody opened. Their chats are in no list of
//! agents, so whatever counts or visits the agents that need the user adds
//! these.

use std::collections::BTreeMap;

use chasm_protocol::{
    AttentionRank, AutomationOutcome, AutomationPause, AutomationRow, AutomationRunRow, ReportKind,
};

use super::automations::{Look, unmerged};
use super::model::{AgentRow, SidebarModel};
use crate::workspace::{AutomationKey, RunKey, Selection};

/// How a run ended, while that needs the user.
pub struct Ended<'a> {
    /// `None` only for an automation that never ran.
    pub run: Option<&'a AutomationRunRow>,
    pub rank: AttentionRank,
    pub at_ms: i64,
    pub cause_id: String,
    /// The user opened it. A failure still counts until a later run works,
    /// and changes until they are merged or removed.
    pub seen: bool,
    /// It did its job, and what it left waits to be merged or removed.
    pub waits: bool,
}

/// What `row` says needs the user, each run once: its latest failure until a
/// run works, or the folder it waits for, changes that keep the next run from
/// starting, and findings nobody opened.
pub fn of_automation<'a>(row: &'a AutomationRow) -> impl Iterator<Item = Ended<'a>> {
    let of = |run: Option<&'a AutomationRunRow>, rank| Ended {
        run,
        rank,
        at_ms: run.map_or(row.created_ms, |r| r.ended_ms.unwrap_or(r.begun_ms)),
        cause_id: format!("automation:{}", run.map_or(&row.id.0, |r| &r.id.0)),
        seen: run.is_some_and(|r| r.seen),
        waits: false,
    };
    let latest = row.latest.as_ref();
    let gone = matches!(row.paused, Some(AutomationPause::FolderGone { .. }));
    let failed = (row.failing.as_ref().and_then(|f| f.run.as_ref()))
        .or(latest.filter(|run| Look::of(run) == Look::Failed && !row.folder_back()));
    let failed = (gone || failed.is_some()).then(|| of(failed.or(latest), AttentionRank::NeedsYou));
    let is = failed.as_ref().and_then(|f| f.run).map(|r| &r.id);
    let waits = unmerged(row).filter(move |run| Some(&run.id) != is);
    let found = (latest.into_iter())
        .filter(|run| unmerged(row).all(|r| r.id != run.id))
        .filter(|run| found(run) || run.left.is_some())
        .chain(&row.finding)
        .filter(|run| !run.seen && Some(&run.id) != is)
        .map(|run| of(Some(run), AttentionRank::FinishedUnread))
        .collect::<Vec<_>>();
    let waits = waits.map(move |run| Ended {
        waits: true,
        ..of(Some(run), AttentionRank::NeedsYou)
    });
    failed.into_iter().chain(waits).chain(found)
}

/// Whether the agent of `run` said that it found something; else it is
/// listed for what it left.
fn found(run: &AutomationRunRow) -> bool {
    matches!(
        run.outcome,
        Some(AutomationOutcome::Reported {
            kind: ReportKind::Attention,
            ..
        })
    )
}

/// A run that needs the user.
pub struct RunAttention<'a> {
    /// The run in its automation.
    pub opens: Selection,
    pub automation: &'a AutomationRow,
    pub rank: AttentionRank,
    pub at_ms: i64,
    /// As [`Ended::waits`].
    pub waits: bool,
    pub why: Why<'a>,
}

pub enum Why<'a> {
    /// Its chat asks something, or answered a reply of the user's.
    Chat(&'a AgentRow),
    /// How it ended.
    Ended(Option<&'a AutomationRunRow>),
}

impl SidebarModel {
    /// The runs that need the user, each once, for what is most pressing.
    pub fn runs_attention<'a>(&'a self) -> Vec<RunAttention<'a>> {
        let mut runs: BTreeMap<Selection, RunAttention<'a>> = BTreeMap::new();
        let mut add = |new: RunAttention<'a>| {
            // Chats are added first: what one asks stands against a result
            // as pressing.
            match runs.get(&new.opens) {
                Some(old) if old.rank >= new.rank => {}
                _ => {
                    runs.insert(new.opens, new);
                }
            }
        };
        for (chat, automation) in self.run_chats() {
            if let Some(cause) = chat.effective.as_ref().filter(|_| chat.needs_attention()) {
                add(RunAttention {
                    opens: self.shown_as(Selection::Agent(chat.id)),
                    automation,
                    rank: cause.rank,
                    at_ms: cause.cause_ms,
                    waits: false,
                    why: Why::Chat(chat),
                });
            }
        }
        for automation in &self.automations {
            let Some(id) = AutomationKey::of(&automation.id) else {
                continue;
            };
            for ended in of_automation(automation) {
                add(RunAttention {
                    opens: Selection::Automation {
                        id,
                        run: ended.run.and_then(|r| RunKey::of(&r.id)),
                    },
                    automation,
                    rank: ended.rank,
                    at_ms: ended.at_ms,
                    waits: ended.waits,
                    why: Why::Ended(ended.run),
                });
            }
        }
        runs.into_values().collect()
    }

    /// [`Self::runs_attention`] without what can't be dealt with while the
    /// machine is away: how its runs ended, or replies to them. What one asks
    /// is still counted, as an agent's request there is.
    pub fn runs_counted(&self) -> impl Iterator<Item = RunAttention<'_>> {
        (self.runs_attention().into_iter())
            .filter(|run| !self.away || matches!(run.why, Why::Chat(chat) if chat.asks_the_user()))
    }

    /// The chats of the runs of automations that are still there.
    pub fn run_chats(&self) -> impl Iterator<Item = (&AgentRow, &AutomationRow)> {
        (self.unlisted.iter()).filter_map(|a| Some((a, self.automation(a.run_of?.0)?)))
    }
}
