//! Terminal marks: a bell or a finished command while the terminal was
//! out of view, judged from its `Index` row alone. Output by itself never
//! marks a terminal.

use chasm_model::RunSeq;

use crate::sidebar::Mark;
use crate::sidebar::model::ShellRow;

/// A terminal's counters as last seen, and the mark they earned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Seen {
    run: RunSeq,
    bell_seq: u64,
    command_seq: u64,
    pub mark: Mark,
}

impl Seen {
    /// A baseline: what `row` shows already happened.
    pub fn new(row: &ShellRow) -> Self {
        Self {
            run: row.run,
            bell_seq: row.bell_seq,
            command_seq: row.command_seq,
            mark: Mark::None,
        }
    }

    /// Follows `row`, a current reading of the terminal. A new run starts
    /// a baseline. A rise of a counter marks the terminal unless it is
    /// `visible`; a visible one is clear. A counter that fell (chasmd
    /// started again) is a new baseline.
    pub fn observe(&mut self, row: &ShellRow, visible: bool) {
        if self.run != row.run {
            *self = Self::new(row);
            return;
        }
        let mark = if row.bell_seq > self.bell_seq {
            Mark::Bell
        } else if row.command_seq > self.command_seq {
            Mark::Command
        } else {
            Mark::None
        };
        self.mark = if visible {
            Mark::None
        } else {
            self.mark.max(mark)
        };
        self.bell_seq = row.bell_seq;
        self.command_seq = row.command_seq;
    }

    /// Takes `row` as a baseline, keeping a mark already earned by its
    /// run: what a fresh snapshot shows may have happened unseen or not.
    pub fn rebase(&mut self, row: &ShellRow) {
        let mark = if self.run == row.run {
            self.mark
        } else {
            Mark::None
        };
        *self = Self {
            mark,
            ..Self::new(row)
        };
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{ProjectId, TerminalLifecycle, WorktreeRef};

    use super::*;

    fn row(run: u32, bell: u64, command: u64) -> ShellRow {
        ShellRow {
            id: "01JEB6Q8Z3M4N5P6Q7R8S9T101".parse().unwrap(),
            worktree: WorktreeRef {
                project: ProjectId("p".into()),
                path: "/a".into(),
            },
            run: RunSeq(run),
            lifecycle: TerminalLifecycle::Running {},
            title: None,
            cwd: None,
            foreground: None,
            last_activity_ms: 0,
            bell_seq: bell,
            command_seq: command,
            created_ms: 0,
        }
    }

    #[test]
    fn a_first_sight_is_a_baseline() {
        let mut seen = Seen::new(&row(1, 4, 9));
        seen.observe(&row(1, 4, 9), false);
        assert_eq!(seen.mark, Mark::None);
    }

    #[test]
    fn output_alone_marks_nothing() {
        let mut seen = Seen::new(&row(1, 0, 0));
        let mut busy = row(1, 0, 0);
        busy.last_activity_ms = 5_000;
        seen.observe(&busy, false);
        assert_eq!(seen.mark, Mark::None);
    }

    #[test]
    fn a_hidden_command_marks_and_a_bell_outranks_it() {
        let mut seen = Seen::new(&row(1, 0, 0));
        seen.observe(&row(1, 0, 1), false);
        assert_eq!(seen.mark, Mark::Command);
        seen.observe(&row(1, 1, 1), false);
        assert_eq!(seen.mark, Mark::Bell);
        // A later command keeps the bell.
        seen.observe(&row(1, 1, 2), false);
        assert_eq!(seen.mark, Mark::Bell);
        // Both at once is a bell.
        let mut both = Seen::new(&row(1, 0, 0));
        both.observe(&row(1, 1, 1), false);
        assert_eq!(both.mark, Mark::Bell);
    }

    #[test]
    fn viewing_clears_and_a_later_rise_marks_again() {
        let mut seen = Seen::new(&row(1, 0, 0));
        seen.observe(&row(1, 1, 0), false);
        seen.observe(&row(1, 1, 0), true);
        assert_eq!(seen.mark, Mark::None);
        // A bell while in view is seen as it rings.
        seen.observe(&row(1, 2, 0), true);
        assert_eq!(seen.mark, Mark::None);
        seen.observe(&row(1, 2, 1), false);
        assert_eq!(seen.mark, Mark::Command);
    }

    #[test]
    fn a_new_run_or_a_fallen_counter_is_a_baseline() {
        let mut seen = Seen::new(&row(1, 3, 3));
        seen.observe(&row(1, 4, 3), false);
        seen.observe(&row(2, 9, 9), false);
        assert_eq!(seen.mark, Mark::None);
        // chasmd started again and counts commands from 0.
        seen.observe(&row(2, 9, 0), false);
        assert_eq!(seen.mark, Mark::None);
        seen.observe(&row(2, 9, 1), false);
        assert_eq!(seen.mark, Mark::Command);
    }

    #[test]
    fn a_fresh_snapshot_is_a_baseline_that_keeps_an_earned_mark() {
        let mut seen = Seen::new(&row(1, 0, 0));
        seen.observe(&row(1, 1, 0), false);
        // Reconnected: the snapshot's counters rose while away.
        seen.rebase(&row(1, 3, 5));
        assert_eq!(seen.mark, Mark::Bell);
        seen.observe(&row(1, 3, 5), false);
        assert_eq!(seen.mark, Mark::Bell);
        let mut quiet = Seen::new(&row(1, 0, 0));
        quiet.rebase(&row(1, 3, 5));
        quiet.observe(&row(1, 3, 5), false);
        assert_eq!(quiet.mark, Mark::None);
        // Another run's mark doesn't carry over.
        seen.rebase(&row(2, 0, 0));
        assert_eq!(seen.mark, Mark::None);
    }
}
