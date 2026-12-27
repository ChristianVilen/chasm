//! When the sidebar's line of a session being archived, or of a terminal
//! being closed, goes.
//!
//! chasmd takes such a session out of its tab and archives its `Index` row
//! in two updates, and answers in a third. Its line stays as it was until
//! the first of them tells that it went, and goes then: with its pane, and
//! before a line without a tab could show in its place. Until then nothing
//! about it changes, so a refusal finds it where it was.
//!
//! The lines of sessions archived together go together, once the first of
//! them does. One chasmd then refuses comes back.
//!
//! The line of a blank session another was started from goes as that one's
//! comes, without waiting for chasmd: the new session stands for it.

use std::collections::{BTreeSet, HashMap, HashSet};

use chasm_client::View;
use chasm_model::{ActionId, SessionId, TerminalId};
use chasm_protocol::{Disposition, Key, Row};
use gpui::Context;

use super::Shell;
use crate::sidebar::focus::Gone;
use crate::workspace::{self, Selection};

#[derive(Debug)]
struct Asked {
    batch: Option<ActionId>,
    /// A tab showed it when it was asked for.
    placed: bool,
}

/// The sessions being archived, and which of their lines are gone.
#[derive(Debug, Default)]
pub(super) struct Leaving {
    asked: HashMap<SessionId, Asked>,
    /// The batches a line of went.
    begun: HashSet<ActionId>,
}

impl Leaving {
    /// Takes in the archives on their way, each with its batch, and
    /// answers the sessions whose lines are gone. `placed` tells whether a
    /// tab shows a session, `listed` whether the `Index` still has it
    /// unarchived.
    fn update(
        &mut self,
        archiving: &[(SessionId, Option<ActionId>)],
        placed: impl Fn(SessionId) -> bool,
        listed: impl Fn(SessionId) -> bool,
    ) -> BTreeSet<SessionId> {
        for &(id, batch) in archiving {
            self.asked.entry(id).or_insert_with(|| Asked {
                batch,
                placed: placed(id),
            });
        }
        let went = |id: SessionId, asked: &Asked| !listed(id) || (asked.placed && !placed(id));
        // Those answered since too: the answer can come with the updates.
        self.begun.extend(
            (self.asked.iter())
                .filter(|(id, asked)| went(**id, asked))
                .filter_map(|(_, asked)| asked.batch),
        );
        self.asked
            .retain(|id, _| archiving.iter().any(|(a, _)| a == id));
        self.begun
            .retain(|b| archiving.iter().any(|(_, batch)| *batch == Some(*b)));
        (self.asked.iter())
            .filter(|(id, asked)| {
                went(**id, asked) || asked.batch.is_some_and(|b| self.begun.contains(&b))
            })
            .map(|(id, _)| *id)
            .collect()
    }
}

impl Shell {
    /// Finds which lines are gone from the actions on their way and what
    /// chasmd told last.
    pub(super) fn update_leaving(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let view = match hub.view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        let rows = match hub.view(&self.index) {
            Some((View::Index(rows), _)) => Some(rows),
            _ => None,
        };
        let placed = |shows: Selection| view.is_some_and(|v| workspace::find(v, shows).is_some());
        let mut sessions = self.leaving.update(
            self.actions_shown.sidebar.archiving(),
            |id| placed(Selection::Agent(id)),
            |id| {
                rows.is_none_or(|rows| match rows.get(&Key::Session { id }) {
                    Some(Row::Session(s)) => {
                        !matches!(s.disposition, Some(Disposition::Archived { .. }))
                    }
                    _ => false,
                })
            },
        );
        sessions.extend(self.actions_shown.sidebar.retiring());
        let terminals: BTreeSet<TerminalId> = (self.closing.values().copied())
            .filter(|&id| rows.is_some_and(|rows| !rows.contains_key(&Key::Terminal { id })))
            .collect();
        let gone = Gone {
            sessions,
            terminals,
        };
        if gone != self.gone {
            self.gone = gone;
            self.sidebar_rev += 1;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::model::tests::id;

    #[test]
    fn a_line_goes_with_the_first_word_of_it() {
        let mut leaving = Leaving::default();
        let one = [(id(1), None)];
        let gone = |ids: &[u8]| ids.iter().map(|n| id(*n)).collect::<BTreeSet<_>>();
        assert_eq!(leaving.update(&one, |_| true, |_| true), gone(&[]));
        // Out of its tab first.
        assert_eq!(leaving.update(&one, |_| false, |_| true), gone(&[1]));
        // Archived, its line is no longer this one's to hide.
        assert_eq!(leaving.update(&[], |_| false, |_| false), gone(&[]));
        // One in no tab waits for the row.
        assert_eq!(leaving.update(&one, |_| false, |_| true), gone(&[]));
        assert_eq!(leaving.update(&one, |_| false, |_| false), gone(&[1]));
    }

    #[test]
    fn a_batch_goes_together_and_a_refused_one_comes_back() {
        let batch = Some("01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap());
        let mut leaving = Leaving::default();
        let both = [(id(1), batch), (id(2), batch)];
        assert!(leaving.update(&both, |_| true, |_| true).is_empty());
        // The first is answered along with its updates.
        let second = |s: SessionId| s == id(2);
        let gone = leaving.update(&both[1..], second, second);
        assert_eq!(gone, BTreeSet::from([id(2)]));
        assert!(leaving.update(&[], second, second).is_empty());
        // Asked again alone, it stays until it goes.
        let again = [(id(2), None)];
        assert!(leaving.update(&again, second, second).is_empty());
    }
}
