//! ⌃F Space walks the active profile's sessions that need the user,
//! including folded projects and detached agents.
//!
//! The order is [`Key`]'s. A [`Cursor`] keeps the key of the session last
//! jumped to, so the next press goes on from there even once that
//! session's cause has cleared (as an unread turn does when it is seen),
//! or the session has gone.

use std::cmp::Reverse;

use chasm_model::SessionId;
use chasm_protocol::AttentionRank;

use super::model::AgentRow;
use crate::workspace::Selection;

/// A session's place in the order of what needs the user: those that
/// can't go on without the user, the longest waiting first, then unread
/// turns, the newest first, then by ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    NeedsYou(i64, SessionId),
    Unread(Reverse<i64>, SessionId),
}

impl Key {
    /// `agent`'s key, if it needs the user and isn't snoozed or archived.
    pub fn of(agent: &AgentRow) -> Option<Self> {
        if !agent.needs_attention() {
            return None;
        }
        let cause = agent.effective.as_ref()?;
        Some(match cause.rank {
            AttentionRank::NeedsYou => Self::NeedsYou(cause.cause_ms, agent.id),
            AttentionRank::FinishedUnread => Self::Unread(Reverse(cause.cause_ms), agent.id),
        })
    }

    pub fn session(self) -> SessionId {
        match self {
            Self::NeedsYou(_, id) | Self::Unread(_, id) => id,
        }
    }
}

/// Where the last jump went. Navigation other than ⌃F Space ends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// The key of the session jumped to, as it was then.
    at: Key,
    /// The session jumped to has shown since.
    landed: bool,
}

/// What a press does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing needs the user.
    Empty,
    /// Only the session shown, or on its way, needs the user.
    Stay,
    /// Show this session.
    Go(SessionId),
}

/// Notes what is shown now: once the session jumped to shows, the jump
/// has landed, and showing anything else after that ends the cursor.
pub fn observe(cursor: &mut Option<Cursor>, shown: Option<Selection>) {
    if let Some(c) = cursor {
        if shown == Some(Selection::Agent(c.at.session())) {
            c.landed = true;
        } else if c.landed {
            *cursor = None;
        }
    }
}

/// Ends a jump still on its way, as when chasmd refused it: the next
/// press goes on from what is shown.
pub fn refused(cursor: &mut Option<Cursor>) {
    if cursor.is_some_and(|c| !c.landed) {
        *cursor = None;
    }
}

/// One press of ⌃F Space with `shown` in the main area: the session
/// after the cursor's, or after the shown one if there's no cursor,
/// wrapping. A jump on its way counts as shown.
pub fn step<'a>(
    cursor: &mut Option<Cursor>,
    agents: impl IntoIterator<Item = &'a AgentRow>,
    shown: Option<Selection>,
) -> Step {
    observe(cursor, shown);
    let mut keys: Vec<Key> = agents.into_iter().filter_map(Key::of).collect();
    keys.sort_unstable();
    if keys.is_empty() {
        *cursor = None;
        return Step::Empty;
    }
    let current = match cursor {
        Some(c) if !c.landed => Some(c.at.session()),
        _ => shown.and_then(Selection::agent),
    };
    let anchor = (cursor.map(|c| c.at))
        .or_else(|| keys.iter().copied().find(|k| Some(k.session()) == current));
    let other = |k: &&Key| Some(k.session()) != current;
    let next = anchor
        .and_then(|a| keys.iter().filter(other).find(|k| **k > a))
        .or_else(|| keys.iter().find(other));
    let Some(&next) = next else {
        return Step::Stay;
    };
    *cursor = Some(Cursor {
        at: next,
        landed: false,
    });
    Step::Go(next.session())
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{AttentionReason, Disposition, EffectiveAttention, SessionStatus};

    use super::*;

    fn sid(n: u16) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn row(n: u16, rank: Option<AttentionRank>, cause_ms: i64) -> AgentRow {
        AgentRow {
            id: sid(n),
            harness: chasm_model::Harness::Claude,
            approvals: Default::default(),
            title: format!("agent {n}"),
            titled: true,
            cwd: "/a".into(),
            profile: String::new(),
            elsewhere: None,
            status: SessionStatus::Idle {},
            clock: None,
            open_request: None,
            open_request_ids: Vec::new(),
            unseen: false,
            completed: false,
            last_turn_failed: false,
            needs_you: rank == Some(AttentionRank::NeedsYou),
            effective: rank.map(|rank| EffectiveAttention {
                rank,
                reason: AttentionReason::Question {},
                cause_id: format!("cause-{n}"),
                cause_ms,
            }),
            disposition: None,
            stop: None,
            draft: false,
            draft_preview: None,
            queued: 0,
            setup: None,
            background: None,
            project: None,
            worktree: None,
            created_ms: 0,
            last_activity_ms: 0,
            side_chat_of: None,
            parent: None,
            model: None,
            subagents: Vec::new(),
        }
    }

    fn urgent(n: u16, ms: i64) -> AgentRow {
        row(n, Some(AttentionRank::NeedsYou), ms)
    }

    fn unread(n: u16, ms: i64) -> AgentRow {
        row(n, Some(AttentionRank::FinishedUnread), ms)
    }

    fn agent(n: u16) -> Option<Selection> {
        Some(Selection::Agent(sid(n)))
    }

    /// Presses from `shown`, the jump showing each time, and returns
    /// where each press went.
    fn presses(rows: &[AgentRow], mut shown: Option<Selection>, n: usize) -> Vec<u16> {
        let mut cursor = None;
        let mut went = Vec::new();
        for _ in 0..n {
            match step(&mut cursor, rows, shown) {
                Step::Go(id) => {
                    went.push(rows.iter().position(|r| r.id == id).unwrap() as u16);
                    shown = Some(Selection::Agent(id));
                    observe(&mut cursor, shown);
                }
                other => panic!("{other:?}"),
            }
        }
        went
    }

    #[test]
    fn urgent_oldest_first_then_unread_newest_first_then_by_id() {
        // Indices are positions in `rows`; IDs differ from them.
        let rows = [
            unread(1, 100),
            urgent(2, 50),
            unread(3, 300),
            urgent(4, 10),
            urgent(5, 50),
            unread(6, 300),
            unread(7, i64::MIN),
            urgent(8, i64::MAX),
        ];
        let terminal = Some(Selection::Terminal(
            "01JEB6Q8Z3M4N5P6Q7R8S9T900".parse().unwrap(),
        ));
        // From a terminal, the first press goes to the most pressing.
        assert_eq!(
            presses(&rows, terminal, 9),
            [3, 1, 4, 7, 2, 5, 0, 6, /* wraps */ 3]
        );
    }

    #[test]
    fn snoozed_archived_and_calm_sessions_are_left_out() {
        let mut snoozed = urgent(1, 10);
        snoozed.disposition = Some(Disposition::Snoozed {
            until: chasm_protocol::SnoozeUntil::UntilNeeded {},
            since_ms: 0,
        });
        let mut archived = unread(2, 10);
        archived.disposition = Some(Disposition::Archived { since_ms: 0 });
        let rows = [snoozed, archived, row(3, None, 0)];
        assert_eq!(step(&mut None, &rows, None), Step::Empty);
        let rows = [rows[0].clone(), rows[1].clone(), unread(4, 5)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(4)));
        observe(&mut cursor, agent(4));
        assert_eq!(step(&mut cursor, &rows, agent(4)), Step::Stay);
    }

    #[test]
    fn nothing_needing_you_clears_the_cursor() {
        let mut cursor = None;
        let rows = [urgent(1, 10), urgent(2, 20)];
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        assert_eq!(step(&mut cursor, &[], agent(1)), Step::Empty);
        assert_eq!(cursor, None);
    }

    #[test]
    fn a_shown_session_goes_on_to_the_next() {
        let rows = [urgent(1, 10), urgent(2, 20), urgent(3, 30)];
        assert_eq!(step(&mut None, &rows, agent(2)), Step::Go(sid(3)));
        assert_eq!(step(&mut None, &rows, agent(3)), Step::Go(sid(1)));
        // A shown session that needs nothing starts from the top.
        assert_eq!(step(&mut None, &rows, agent(9)), Step::Go(sid(1)));
    }

    #[test]
    fn the_only_one_shown_stays() {
        let rows = [urgent(1, 10)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Stay);
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        // Pressed again before it shows: it's on its way.
        assert_eq!(step(&mut cursor, &rows, None), Step::Stay);
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Stay);
    }

    #[test]
    fn a_seen_turn_keeps_its_place() {
        let mut rows = vec![urgent(1, 10), unread(2, 500), unread(3, 400)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        observe(&mut cursor, agent(1));
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(2)));
        observe(&mut cursor, agent(2));
        // Seeing it clears its cause.
        rows[1] = row(2, None, 0);
        assert_eq!(step(&mut cursor, &rows, agent(2)), Step::Go(sid(3)));
    }

    #[test]
    fn a_cleared_or_vanished_next_is_skipped() {
        let rows = [urgent(1, 10), urgent(2, 20), urgent(3, 30)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(2)));
        observe(&mut cursor, agent(2));
        // 2's request was answered, then 3 went away.
        let rows = [urgent(1, 10), row(2, None, 0)];
        assert_eq!(step(&mut cursor, &rows, agent(2)), Step::Go(sid(1)));
        let mut cursor = None;
        let rows = [urgent(1, 10), urgent(2, 20), urgent(3, 30)];
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        observe(&mut cursor, agent(1));
        // 2 is gone altogether: the next is 3, not a restart.
        let rows = [urgent(1, 10), urgent(3, 30)];
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(3)));
    }

    #[test]
    fn presses_before_a_jump_shows_go_on() {
        let rows = [urgent(1, 10), urgent(2, 20), urgent(3, 30)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        // Neither jump has shown yet.
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(2)));
        observe(&mut cursor, agent(1));
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(3)));
    }

    #[test]
    fn a_second_press_before_the_first_shows_wraps_back() {
        let rows = [urgent(1, 10), urgent(2, 20)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(2)));
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(1)));
    }

    #[test]
    fn a_refused_jump_is_tried_again() {
        let rows = [urgent(1, 10)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        refused(&mut cursor);
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        // One that showed stays.
        observe(&mut cursor, agent(1));
        refused(&mut cursor);
        assert!(cursor.is_some());
    }

    #[test]
    fn the_cursors_own_session_gone_goes_on_from_its_key() {
        let rows = [unread(1, 30), unread(2, 20), unread(3, 10)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(2)));
        observe(&mut cursor, agent(2));
        // 2 ended and left the list.
        let rows = [unread(1, 30), unread(3, 10)];
        assert_eq!(step(&mut cursor, &rows, agent(2)), Step::Go(sid(3)));
    }

    #[test]
    fn other_navigation_starts_over() {
        let rows = [unread(1, 30), unread(2, 20), unread(3, 10)];
        let mut cursor = None;
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        observe(&mut cursor, agent(1));
        // Seen, then the user went elsewhere and back to where it began.
        let rows = [row(1, None, 0), unread(2, 20), unread(3, 10)];
        observe(&mut cursor, agent(3));
        observe(&mut cursor, None);
        assert_eq!(cursor, None);
        assert_eq!(step(&mut cursor, &rows, agent(3)), Step::Go(sid(2)));
    }

    #[test]
    fn a_shown_session_whose_cause_moved_is_passed_over() {
        let mut cursor = None;
        let rows = [urgent(1, 10), urgent(2, 20)];
        assert_eq!(step(&mut cursor, &rows, None), Step::Go(sid(1)));
        observe(&mut cursor, agent(1));
        // 1 answered, then asked again: its key is now after 2's.
        let rows = [urgent(1, 40), urgent(2, 20)];
        assert_eq!(step(&mut cursor, &rows, agent(1)), Step::Go(sid(2)));
        observe(&mut cursor, agent(2));
        assert_eq!(step(&mut cursor, &rows, agent(2)), Step::Go(sid(1)));
    }
}
