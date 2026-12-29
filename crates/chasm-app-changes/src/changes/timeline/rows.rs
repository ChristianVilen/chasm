//! What the timeline lists, from a worktree's history, and what of it the
//! scope shown takes in.
//!
//! A place in the branch counts from its newest end: 0 is what is
//! uncommitted, and `n + 1` the `n`th of its commits, newest first.

use std::collections::HashSet;

use chasm_model::{Harness, SessionId};
use chasm_protocol::{ChangeScope, HistoryCommit, StoppedRebase, WorktreeHistory};

/// A row of the timeline. The numbers are places in the lists of the
/// history it is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::changes) enum Row {
    /// Everything since the base.
    All,
    /// The latest turn of the agent the panel is for.
    Last,
    /// What is uncommitted, or that nothing is.
    Work,
    /// The heading of the commits from the second on that were made in the
    /// turn, or in none.
    Turn(Option<u32>, usize),
    Commit(usize),
    /// A commit a stopped rebase has yet to do.
    Todo(usize),
    /// What a rebase stopped at: a commit, or a place between two.
    Stopped,
    /// How many of the branch's commits aren't listed.
    Unlisted(u32),
    Base,
    /// A commit the base has and the branch lacks.
    New(usize),
    NewUnlisted(u32),
    /// What follows is from before the branch.
    Before,
    Earlier(usize),
}

impl Row {
    /// Its height in design pixels.
    pub(in crate::changes) fn height(self) -> f32 {
        match self {
            Row::All => super::TOP,
            Row::Base => super::BASE,
            Row::Before | Row::Unlisted(_) | Row::NewUnlisted(_) => 24.,
            _ => 26.,
        }
    }
}

/// What the scope shown is in the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::changes) enum Chosen {
    All,
    Last,
    /// The places from the first, the newer, to the second.
    Span(usize, usize),
    /// A turn, by its index in the history's.
    Turn(u32),
    /// A commit that isn't one of the branch's.
    Other(Row),
    /// Nothing listed, such as a commit of another branch.
    Elsewhere,
}

impl Chosen {
    /// Its name for dev control, counting commits as their rows do.
    pub(in crate::changes) fn id(self) -> String {
        match self {
            Chosen::All => "all".to_owned(),
            Chosen::Last => "last".to_owned(),
            Chosen::Span(0, 0) => "uncommitted".to_owned(),
            Chosen::Span(new, old) if new == old => format!("commit-{}", new - 1),
            Chosen::Span(0, old) => format!("uncommitted-to-{}", old - 1),
            Chosen::Span(new, old) => format!("commits-{}-to-{}", new - 1, old - 1),
            Chosen::Turn(turn) => format!("turn-{turn}"),
            Chosen::Other(Row::Todo(at)) => format!("todo-{at}"),
            Chosen::Other(Row::New(at)) => format!("new-{at}"),
            Chosen::Other(Row::Earlier(at)) => format!("earlier-{at}"),
            Chosen::Other(_) => "stopped".to_owned(),
            Chosen::Elsewhere => "elsewhere".to_owned(),
        }
    }
}

/// A history as the timeline shows it.
#[derive(Clone, Copy)]
pub(in crate::changes) struct Shown<'a> {
    pub(in crate::changes) history: &'a WorktreeHistory,
    pub(in crate::changes) scope: &'a ChangeScope,
    /// The scope's turn was picked as the last one.
    pub(in crate::changes) last: bool,
    /// The agent the panel is for.
    pub(in crate::changes) session: Option<SessionId>,
    pub(in crate::changes) by_turn: bool,
    /// The list shows; closed, only what it always has can be stepped to.
    pub(in crate::changes) open: bool,
    pub(in crate::changes) base_open: bool,
}

/// The branch's own commits, newest first: those past its base, or without
/// one, the latest it has.
pub(in crate::changes) fn own(history: &WorktreeHistory) -> &[HistoryCommit] {
    match history.base {
        Some(_) => &history.commits,
        None => &history.earlier,
    }
}

/// How many commits [`own`] has, listed or not.
pub(in crate::changes) fn own_total(history: &WorktreeHistory) -> usize {
    match history.base {
        Some(_) => (history.total as usize).max(history.commits.len()),
        None => history.earlier.len(),
    }
}

pub(in crate::changes) fn dirty(history: &WorktreeHistory) -> bool {
    history.uncommitted.is_some_and(|u| u.files > 0)
}

/// HEAD is on no branch, and no rebase put it there.
pub(in crate::changes) fn detached(history: &WorktreeHistory) -> bool {
    history.branch.is_none() && history.rebase.is_none() && history.head.is_some()
}

/// The commit of `rebase` that waits to be finished.
fn stopped_at(rebase: &StoppedRebase) -> Option<&HistoryCommit> {
    rebase.commit.as_ref().filter(|_| !rebase.applied)
}

/// The scope of commit `oid` alone.
pub(in crate::changes) fn alone(oid: &str) -> ChangeScope {
    ChangeScope::Commits {
        first: oid.to_owned(),
        last: oid.to_owned(),
    }
}

/// Where the commit `was` had as `oid` is in `now`: itself, or the one it
/// was rewritten as, which keeps its author and when it was made. None if
/// it is gone or that can't be told.
pub(in crate::changes) fn successor(
    was: Option<&WorktreeHistory>,
    now: &WorktreeHistory,
    oid: &str,
) -> Option<String> {
    if find(now, oid).is_some() {
        return Some(oid.to_owned());
    }
    let (_, old) = find(was?, oid)?;
    let alike: Vec<&HistoryCommit> = (own(now).iter())
        .filter(|c| c.authored_ms == old.authored_ms && c.author == old.author)
        .collect();
    let one = match alike[..] {
        [one] => one,
        _ => {
            let mut same = alike.into_iter().filter(|c| c.subject == old.subject);
            let one = same.next()?;
            if same.next().is_some() {
                return None;
            }
            one
        }
    };
    Some(one.oid.clone())
}

/// The commit `oid` where `history` lists it.
pub(in crate::changes) fn find<'a>(
    history: &'a WorktreeHistory,
    oid: &str,
) -> Option<(Row, &'a HistoryCommit)> {
    fn of<'a>(
        list: &'a [HistoryCommit],
        oid: &str,
        row: fn(usize) -> Row,
    ) -> Option<(Row, &'a HistoryCommit)> {
        let at = list.iter().position(|c| c.oid == oid)?;
        Some((row(at), &list[at]))
    }
    let rebase = history.rebase.as_ref();
    of(own(history), oid, Row::Commit)
        .or_else(|| {
            let stopped = rebase.and_then(stopped_at).filter(|c| c.oid == oid)?;
            Some((Row::Stopped, stopped))
        })
        .or_else(|| of(&rebase?.todo, oid, Row::Todo))
        .or_else(|| of(&history.base.as_ref()?.new, oid, Row::New))
        .or_else(|| of(&history.earlier, oid, Row::Earlier))
}

impl<'a> Shown<'a> {
    pub(in crate::changes) fn own(&self) -> &'a [HistoryCommit] {
        own(self.history)
    }

    pub(in crate::changes) fn dirty(&self) -> bool {
        dirty(self.history)
    }

    pub(in crate::changes) fn rebase(&self) -> Option<&'a StoppedRebase> {
        self.history.rebase.as_ref()
    }

    fn turn_of(&self, at: usize) -> Option<u32> {
        (self.own()[at].turn).filter(|t| (*t as usize) < self.history.turns.len())
    }

    /// Whether the commits can be grouped by turn: one was made in one.
    pub(in crate::changes) fn has_turns(&self) -> bool {
        (0..self.own().len()).any(|at| self.turn_of(at).is_some())
    }

    fn grouped(&self) -> bool {
        self.by_turn && self.has_turns()
    }

    /// There is a branch to look at whole.
    fn has_all(&self) -> bool {
        self.history.base.is_some() && (!self.own().is_empty() || self.dirty())
    }

    /// The latest turn, where the timeline lists it.
    fn last_turn(&self) -> Option<&'a chasm_protocol::LastTurn> {
        let listed = self.rebase().is_none()
            && !detached(self.history)
            && (!self.own().is_empty() || self.dirty());
        (self.history.last_turn.as_ref()).filter(|_| listed)
    }

    /// Whether the latest turn has changes to show. One whose changes can't
    /// be told is taken to have some, and says why when shown.
    pub(in crate::changes) fn last_changed(&self) -> bool {
        self.last_turn()
            .is_some_and(|t| t.unavailable.is_some() || t.changed.is_some_and(|c| c.files > 0))
    }

    /// The rows, from the top.
    pub(in crate::changes) fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if self.has_all() {
            rows.push(Row::All);
        }
        if self.last_turn().is_some() {
            rows.push(Row::Last);
        }
        match self.rebase() {
            // What is uncommitted then belongs to the commit it stopped at.
            Some(rebase) => {
                rows.extend((0..rebase.todo.len()).map(Row::Todo));
                rows.extend((!rebase.applied).then_some(Row::Stopped));
            }
            None => rows.push(Row::Work),
        }
        let mut turn = None;
        for at in 0..self.own().len() {
            let of = self.turn_of(at);
            if self.grouped() && turn.replace(of) != Some(of) {
                rows.push(Row::Turn(of, at));
            }
            rows.push(Row::Commit(at));
        }
        let unlisted = own_total(self.history) - self.own().len();
        if unlisted > 0 {
            rows.push(Row::Unlisted(unlisted as u32));
        }
        let Some(base) = &self.history.base else {
            return rows;
        };
        rows.push(Row::Base);
        if !self.base_open {
            return rows;
        }
        rows.extend((0..base.new.len()).map(Row::New));
        let unlisted = (base.new_total as usize).saturating_sub(base.new.len());
        if unlisted > 0 {
            rows.push(Row::NewUnlisted(unlisted as u32));
        }
        if !base.new.is_empty() && !self.history.earlier.is_empty() {
            rows.push(Row::Before);
        }
        rows.extend((0..self.history.earlier.len()).map(Row::Earlier));
        rows
    }

    /// The scope a row shows; none for one that only says something.
    pub(in crate::changes) fn scope_of(&self, row: Row) -> Option<ChangeScope> {
        let base = self.history.base.as_ref();
        let commit = |list: &[HistoryCommit], at: usize| Some(alone(&list.get(at)?.oid));
        match row {
            Row::All => Some(ChangeScope::Branch {}),
            Row::Last => {
                let turn = self.last_turn().filter(|_| self.last_changed())?;
                Some(ChangeScope::Turn {
                    session: self.session?,
                    prompt: turn.prompt,
                })
            }
            Row::Work => self.dirty().then_some(ChangeScope::Uncommitted {}),
            Row::Turn(turn, _) => {
                let turn = self.history.turns.get(turn? as usize)?;
                Some(ChangeScope::Turn {
                    session: turn.session,
                    prompt: turn.prompt,
                })
            }
            Row::Commit(at) => commit(self.own(), at),
            Row::Todo(at) => commit(&self.rebase()?.todo, at),
            Row::Stopped => Some(ChangeScope::Stopped {}),
            Row::New(at) => commit(&base?.new, at),
            Row::Earlier(at) => commit(&self.history.earlier, at),
            Row::Unlisted(_) | Row::NewUnlisted(_) | Row::Base | Row::Before => None,
        }
    }

    /// The commit a row is of.
    pub(in crate::changes) fn commit_of(&self, row: Row) -> Option<&'a HistoryCommit> {
        match row {
            Row::Commit(at) => self.own().get(at),
            Row::Todo(at) => self.rebase()?.todo.get(at),
            Row::Stopped => stopped_at(self.rebase()?),
            Row::New(at) => self.history.base.as_ref()?.new.get(at),
            Row::Earlier(at) => self.history.earlier.get(at),
            _ => None,
        }
    }

    /// The scope from one place in the branch to another, either first.
    pub(in crate::changes) fn between(&self, a: usize, b: usize) -> Option<ChangeScope> {
        let (new, old) = (a.min(b), a.max(b));
        let oid = |place: usize| Some(self.own().get(place.checked_sub(1)?)?.oid.clone());
        Some(match (new, old) {
            (0, 0) => ChangeScope::Uncommitted {},
            (0, _) => ChangeScope::Since { first: oid(old)? },
            _ => ChangeScope::Commits {
                first: oid(old)?,
                last: oid(new)?,
            },
        })
    }

    /// The place in the branch of a row that has one.
    pub(in crate::changes) fn place_of(&self, row: Row) -> Option<usize> {
        match row {
            Row::Work => self.dirty().then_some(0),
            Row::Commit(at) => Some(at + 1),
            _ => None,
        }
    }

    /// The row of a place in the branch.
    fn row_at(place: usize) -> Row {
        match place.checked_sub(1) {
            None => Row::Work,
            Some(at) => Row::Commit(at),
        }
    }

    /// The place of commit `oid` in the branch.
    fn place(&self, oid: &str) -> Option<usize> {
        Some(self.own().iter().position(|c| c.oid == oid)? + 1)
    }

    pub(in crate::changes) fn chosen(&self) -> Chosen {
        let place = |oid: &str| self.place(oid);
        match self.scope {
            ChangeScope::Branch {} if self.history.base.is_none() => Chosen::Span(0, 0),
            ChangeScope::Branch {} => Chosen::All,
            ChangeScope::Uncommitted {} => Chosen::Span(0, 0),
            ChangeScope::Commits { first, last } => match (place(last), place(first)) {
                (Some(new), Some(old)) if new <= old => Chosen::Span(new, old),
                _ => (find(self.history, last).filter(|_| first == last))
                    .map_or(Chosen::Elsewhere, |(row, _)| Chosen::Other(row)),
            },
            ChangeScope::Since { first } => {
                place(first).map_or(Chosen::Elsewhere, |old| Chosen::Span(0, old))
            }
            ChangeScope::From { .. } => Chosen::Elsewhere,
            // Stopped to be edited, the commit is the branch's latest.
            ChangeScope::Stopped {} if self.rebase().is_some_and(|r| r.applied) => {
                Chosen::Span(1, 1)
            }
            ChangeScope::Stopped {} => Chosen::Other(Row::Stopped),
            ChangeScope::Turn { session, prompt } => {
                let last = self.last
                    && self.session == Some(*session)
                    && (self.last_turn()).is_some_and(|t| t.prompt == *prompt);
                if last {
                    return Chosen::Last;
                }
                (self.history.turns.iter())
                    .position(|t| t.prompt == *prompt && t.session == *session)
                    .map_or(Chosen::Elsewhere, |at| Chosen::Turn(at as u32))
            }
        }
    }

    /// The turn of the history the scope shows, if its commits have it.
    fn chosen_turn(&self) -> Option<u32> {
        let ChangeScope::Turn { session, prompt } = self.scope else {
            return None;
        };
        (self.history.turns.iter())
            .position(|t| t.prompt == *prompt && t.session == *session)
            .map(|at| at as u32)
    }

    /// The scope's turn is the latest, so what is uncommitted may be its.
    fn latest_shown(&self) -> bool {
        matches!((self.scope, self.last_turn()), (ChangeScope::Turn { prompt, .. }, Some(last))
            if last.prompt == *prompt)
    }

    /// The scope takes in the branch at `place`.
    pub(in crate::changes) fn lit(&self, place: usize) -> bool {
        match self.chosen() {
            Chosen::All => true,
            Chosen::Span(new, old) => (new..=old).contains(&place),
            Chosen::Last | Chosen::Turn(_) => match place.checked_sub(1) {
                None => self.latest_shown() && self.dirty(),
                Some(at) => {
                    let turn = self.chosen_turn();
                    turn.is_some() && self.turn_of(at) == turn
                }
            },
            Chosen::Other(_) | Chosen::Elsewhere => false,
        }
    }

    /// The first and last places the scope takes in, if it is part of the
    /// branch.
    pub(in crate::changes) fn span(&self) -> Option<(usize, usize)> {
        match self.chosen() {
            Chosen::Span(new, old) => Some((new, old)),
            Chosen::Last | Chosen::Turn(_) => {
                let mut lit = (0..=self.own().len()).filter(|p| self.lit(*p));
                let first = lit.next()?;
                Some((first, lit.next_back().unwrap_or(first)))
            }
            _ => None,
        }
    }

    /// The scope is one commit of the branch: its place in the list.
    pub(in crate::changes) fn single(&self) -> Option<usize> {
        match self.chosen() {
            Chosen::Span(new, old) if new == old => new.checked_sub(1),
            _ => None,
        }
    }

    /// The number of the commit at `at`, the branch's first being 1.
    pub(in crate::changes) fn number(&self, at: usize) -> usize {
        own_total(self.history) - at
    }

    /// The rows that can be stepped to, from the top.
    pub(super) fn stops(&self) -> Vec<Row> {
        let mut rows = self.rows();
        if !self.open {
            rows.retain(|row| !matches!(row, Row::Turn(..) | Row::New(_) | Row::Earlier(_)));
        }
        rows.retain(|row| self.scope_of(*row).is_some());
        rows
    }

    /// The row the keys are on: of a range, the end away from `from`, the
    /// place it was begun at.
    pub(in crate::changes) fn cursor(&self, from: Option<usize>) -> Option<Row> {
        match self.chosen() {
            Chosen::All => Some(Row::All),
            Chosen::Last => Some(Row::Last),
            Chosen::Span(new, old) => Some(Self::row_at(match from {
                Some(from) if from == new => old,
                _ => new,
            })),
            Chosen::Turn(turn) if self.grouped() => (self.rows().into_iter())
                .find(|row| matches!(row, Row::Turn(Some(of), _) if *of == turn)),
            Chosen::Turn(_) | Chosen::Elsewhere => None,
            Chosen::Other(row) => Some(row),
        }
    }

    /// The row a step goes to, towards the older end or the newer; with
    /// `extend`, only along the branch. From everything the newer one is
    /// the branch's first commit.
    pub(in crate::changes) fn step(
        &self,
        older: bool,
        extend: bool,
        from: Option<usize>,
    ) -> Option<Row> {
        let stops = self.stops();
        let cursor = self.cursor(from);
        if !older && !extend && cursor == Some(Row::All) {
            return self.own().len().checked_sub(1).map(Row::Commit);
        }
        let at = cursor.and_then(|row| stops.iter().position(|s| *s == row));
        // What has no row of its own is left from its near end.
        let at = at.or_else(|| {
            let (new, old) = self.span()?;
            let near = Self::row_at(if older { old } else { new });
            stops.iter().position(|s| *s == near)
        });
        let next = |at: usize| match older {
            true => at + 1,
            false => at.wrapping_sub(1),
        };
        let mut to = match at {
            Some(at) => next(at),
            // Nothing is uncommitted: the commits come next.
            None if older => match self.chosen() {
                Chosen::Span(0, 0) => 0,
                _ => return None,
            },
            None => stops.len().wrapping_sub(1),
        };
        if extend {
            while matches!(stops.get(to), Some(Row::Turn(..))) {
                to = next(to);
            }
        }
        let row = *stops.get(to)?;
        (!extend || self.place_of(row).is_some()).then_some(row)
    }

    /// The agents that made the branch's commits, and none for one made
    /// outside any turn.
    pub(super) fn makers(&self) -> HashSet<Option<Harness>> {
        (0..self.own().len()).map(|at| self.maker(at)).collect()
    }

    pub(super) fn maker(&self, at: usize) -> Option<Harness> {
        Some(self.history.turns[self.turn_of(at)? as usize].agent)
    }
}
