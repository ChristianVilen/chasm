//! The merges the Index shows: where each is while it waits its turn and
//! runs, and how it ended. Rows change and are published under one lock,
//! so they go out in the order they changed. They live in memory alone, as
//! the merges they tell of do.

use std::collections::BTreeMap;

use chasm_model::TurnId;
use chasm_protocol::{
    MergeFailed, MergeFailure, MergeHook, MergeState, WorktreeMergeRow, WorktreeRef,
};
use chasm_worktree::land::Progress as Step;

use super::*;

/// How long a landed merge's row stays once no other merge into its
/// target waits or runs.
const LANDED_HOLD: Duration = Duration::from_secs(30);
/// The hook output a failed merge's row keeps, and the most characters of
/// a line in any row.
const FAILED_LINES: usize = 3;
const LINE_CHARS: usize = 300;
/// How many of a target's latest merges tell how long one usually takes,
/// and how many it takes to tell.
const TIMED: usize = 20;
const TIMED_LEAST: usize = 3;

#[derive(Default)]
pub(super) struct Board {
    rows: BTreeMap<ActionId, Entry>,
    /// How long the latest landed merges into each target ran.
    ran: HashMap<MergeTarget, VecDeque<i64>>,
}

struct Entry {
    row: WorktreeMergeRow,
    target: MergeTarget,
    /// The turn that asked for it, if one did.
    turn: Option<TurnId>,
    /// The last lines the hook running now printed.
    printed: VecDeque<String>,
    /// It changed since it was published.
    dirty: bool,
}

/// A merge joining its target's queue.
pub(super) struct Asked<'a> {
    pub id: ActionId,
    pub worktree: &'a WorktreeRef,
    pub branch: &'a str,
    pub from: Option<SessionId>,
    pub turn: Option<TurnId>,
}

/// How a merge ended, as its row tells it.
pub(super) enum Ended {
    Landed {
        head: Option<String>,
        commits: Option<u64>,
    },
    /// The target had every commit already.
    Nothing,
    Conflict(Vec<String>),
    Failed {
        message: String,
        exit_code: Option<i32>,
        timed_out: bool,
    },
}

impl Ended {
    /// `head` is the target's commit after a merge done.
    pub(super) fn of(result: &ActResult, head: Option<&str>) -> Self {
        match result {
            ActResult::Done {
                created:
                    Some(Created::Merged {
                        moved: true,
                        commits,
                        ..
                    }),
                ..
            } => Self::Landed {
                head: head.map(str::to_owned),
                commits: *commits,
            },
            ActResult::Done { .. } => Self::Nothing,
            ActResult::Rejected {
                reason: Rejection::MergeConflict { conflicts, .. },
            } => Self::Conflict(conflicts.clone()),
            ActResult::Rejected { reason } => {
                let failure = match reason {
                    Rejection::WorktreeFailed(f) => Some(f),
                    _ => None,
                };
                Self::Failed {
                    message: crate::report::refusal(reason),
                    exit_code: failure.and_then(|f| f.exit_code),
                    timed_out: failure.is_some_and(|f| f.stage == WorktreeStage::Timeout),
                }
            }
        }
    }
}

/// `line` as a row shows it: without terminal escapes or the spaces around
/// it, and cut short; `None` if nothing is left.
fn shown(line: &str) -> Option<String> {
    // What a carriage return left on screen is what follows the last.
    let line = line.trim_end().rsplit('\r').next().unwrap_or_default();
    let mut text = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                // A control sequence ends with a byte from @ to ~.
                Some('[') => {
                    chars.by_ref().find(|c| ('@'..='~').contains(c));
                }
                // A command to the terminal, such as a link's address or a
                // progress bar's, ends with a bell or an escape and \\.
                Some(']')
                    if chars.by_ref().find(|c| matches!(c, '\u{7}' | '\u{1b}'))
                        == Some('\u{1b}') =>
                {
                    chars.next();
                }
                _ => {}
            }
        } else if c == '\t' {
            text.push(' ');
        } else if !c.is_control() {
            text.push(c);
        }
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(match text.char_indices().nth(LINE_CHARS) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    })
}

/// The median of `ran`, once there are enough to tell.
fn usual(ran: &VecDeque<i64>) -> Option<i64> {
    if ran.len() < TIMED_LEAST {
        return None;
    }
    let mut sorted: Vec<_> = ran.iter().copied().collect();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    Some(match sorted.len() % 2 {
        0 => sorted[mid - 1].midpoint(sorted[mid]),
        _ => sorted[mid],
    })
}

impl Board {
    fn publish(&mut self, shared: &Shared, id: ActionId) {
        if let Some(entry) = self.rows.get_mut(&id) {
            entry.dirty = false;
            let row = Some(Box::new(entry.row.clone()));
            shared.publish(GlobalMsg::WorktreeMerge { id, row });
        }
    }

    fn remove(&mut self, shared: &Shared, id: ActionId) -> Option<Entry> {
        let entry = self.rows.remove(&id)?;
        shared.publish(GlobalMsg::WorktreeMerge { id, row: None });
        Some(entry)
    }

    fn ids(&self, mut of: impl FnMut(&Entry) -> bool) -> Vec<ActionId> {
        (self.rows.iter())
            .filter(|(_, e)| of(e))
            .map(|(id, _)| *id)
            .collect()
    }

    fn running(&self, target: &MergeTarget) -> MergeState {
        MergeState::Running {
            started_ms: now_ms(),
            rebased: false,
            checks_ms: None,
            hook: None,
            usual_ms: self.ran.get(target).and_then(usual),
        }
    }

    /// Tells the merges waiting in `queue` which go before them.
    fn requeue(&mut self, shared: &Shared, queue: &[ActionId]) {
        let mut before = Vec::new();
        for id in queue {
            let Some(entry) = self.rows.get_mut(id) else {
                continue;
            };
            let branch = entry.row.branch.clone();
            if let MergeState::Queued { ahead } = &mut entry.row.state
                && *ahead != before
            {
                ahead.clone_from(&before);
                self.publish(shared, *id);
            }
            before.push(branch);
        }
    }

    /// When the landed rows of `target` go, or `None` while they stay.
    fn hold(&mut self, shared: &Shared, target: &MergeTarget, until: Option<i64>) {
        for id in self.ids(|e| e.target == *target) {
            if let Some(entry) = self.rows.get_mut(&id)
                && let MergeState::Landed { until_ms, .. } = &mut entry.row.state
                && *until_ms != until
            {
                *until_ms = until;
                self.publish(shared, id);
            }
        }
    }
    /// Removes prior failed rows of `asked`'s worktree for this target (or
    /// an earlier branch there) and returns the next attempt number and last
    /// failure.
    fn take_failed(
        &mut self,
        shared: &Shared,
        target: &MergeTarget,
        asked: &Asked<'_>,
    ) -> (u32, Option<MergeFailure>) {
        let mut last = None;
        let mut attempt = 1;
        let failed = self.ids(|e| {
            e.row.worktree == *asked.worktree
                && matches!(e.row.state, MergeState::Failed(_))
                && (e.target == *target || e.row.branch != asked.branch)
        });
        for id in failed {
            if let Some(Entry { row, .. }) = self.remove(shared, id)
                && let MergeState::Failed(failure) = row.state
                && row.branch == asked.branch
            {
                attempt = row.attempt + 1;
                last = Some(failure);
            }
        }
        (attempt, last)
    }
}

fn board(shared: &Shared) -> std::sync::MutexGuard<'_, Board> {
    // Also taken as a panicking merge lets go of its checkouts.
    (shared.worktree_ops.board.lock()).unwrap_or_else(|e| e.into_inner())
}

/// Records an immediate conflict refusal before joining `target`'s queue.
pub(super) fn refused_conflict(
    shared: &Shared,
    target: &MergeTarget,
    asked: Asked<'_>,
    files: Vec<String>,
) {
    let mut board = board(shared);
    let (attempt, _) = board.take_failed(shared, target, &asked);
    if asked.from.is_none() {
        return;
    }
    let now = now_ms();
    let row = WorktreeMergeRow {
        id: asked.id,
        worktree: asked.worktree.clone(),
        branch: asked.branch.to_owned(),
        into: target.1.clone(),
        from: asked.from,
        asked_ms: now,
        attempt,
        state: MergeState::Failed(MergeFailure {
            at_ms: now,
            ran_ms: 0,
            turn_over: false,
            why: MergeFailed::Conflict { files },
        }),
        last: None,
    };
    let entry = Entry {
        row,
        target: target.clone(),
        turn: asked.turn,
        printed: VecDeque::new(),
        dirty: false,
    };
    board.rows.insert(asked.id, entry);
    board.publish(shared, asked.id);
}

/// Shows a merge that joined the end of `queue`, in place of the last try
/// at it. A failed merge of its worktree into another branch still stands;
/// one of a branch it has no more doesn't.
pub(super) fn asked(shared: &Shared, target: &MergeTarget, queue: &[ActionId], asked: Asked<'_>) {
    let mut board = board(shared);
    let (attempt, last) = board.take_failed(shared, target, &asked);
    let state = match queue.len() {
        1 => board.running(target),
        _ => MergeState::Queued { ahead: Vec::new() },
    };
    let row = WorktreeMergeRow {
        id: asked.id,
        worktree: asked.worktree.clone(),
        branch: asked.branch.to_owned(),
        into: target.1.clone(),
        from: asked.from,
        asked_ms: now_ms(),
        attempt,
        state,
        last,
    };
    let entry = Entry {
        row,
        target: target.clone(),
        turn: asked.turn,
        printed: VecDeque::new(),
        dirty: false,
    };
    board.rows.insert(asked.id, entry);
    board.hold(shared, target, None);
    if queue.len() == 1 {
        board.publish(shared, asked.id);
    } else {
        board.requeue(shared, queue);
    }
}

/// The turn of the waiting merge `id` came.
pub(super) fn started(shared: &Shared, id: ActionId) {
    let mut board = board(shared);
    let Some(target) = board.rows.get(&id).map(|e| e.target.clone()) else {
        return;
    };
    let running = board.running(&target);
    if let Some(entry) = board.rows.get_mut(&id) {
        entry.printed.clear();
        entry.row.state = running;
    }
    board.publish(shared, id);
}

/// Transitions every merge in `ids` to `Running` so the UI shows they are
/// being checked together, and updates the `ahead` lists of remaining rows.
pub(super) fn started_batch(
    shared: &Shared,
    target: &MergeTarget,
    ids: &[ActionId],
    queue: &[ActionId],
) {
    let mut board = board(shared);
    let running = board.running(target);
    for &id in ids {
        if let Some(entry) = board.rows.get_mut(&id) {
            entry.printed.clear();
            entry.row.state = running.clone();
            board.publish(shared, id);
        }
    }
    board.requeue(shared, queue);
}

/// Moves `ids` back to `Queued` (e.g. while another half of a split train
/// runs or after falling back to serial) and updates `ahead` lists.
pub(super) fn requeue_members(shared: &Shared, ids: &[ActionId], queue: &[ActionId]) {
    let mut board = board(shared);
    for &id in ids {
        if let Some(entry) = board.rows.get_mut(&id) {
            entry.printed.clear();
            entry.row.state = MergeState::Queued { ahead: Vec::new() };
        }
    }
    board.requeue(shared, queue);
}

/// The merge `id` left `queue`, having `ended` so; `None` if it was given
/// up or cut short, which leaves the try before it the last.
pub(super) fn ended(
    shared: &Arc<Shared>,
    target: &MergeTarget,
    id: ActionId,
    ended: Option<Ended>,
    queue: &[ActionId],
    record_time: bool,
) {
    let mut board = board(shared);
    let now = now_ms();
    let state = (board.rows.get(&id)).and_then(|e| concluded(e, ended, now));
    match state {
        Some(state) => {
            if record_time
                && matches!(state, MergeState::Landed { .. })
                && let Some(entry) = board.rows.get(&id)
                && let MergeState::Running { started_ms, .. } = entry.row.state
            {
                let ran = board.ran.entry(target.clone()).or_default();
                ran.push_back((now - started_ms).max(0));
                if ran.len() > TIMED {
                    ran.pop_front();
                }
            }
            if let Some(entry) = board.rows.get_mut(&id) {
                let last = entry.row.last.take();
                if matches!(&state, MergeState::Failed(f) if last.as_ref() == Some(f)) {
                    entry.row.attempt -= 1;
                }
                entry.row.state = state;
            }
            board.publish(shared, id);
        }
        None => {
            board.remove(shared, id);
        }
    }
    board.requeue(shared, queue);
    if !queue.is_empty() {
        return;
    }
    let landed = board
        .ids(|e| e.target == *target && matches!(e.row.state, MergeState::Landed { .. }))
        .len();
    if landed == 0 {
        return;
    }
    let until = now + LANDED_HOLD.as_millis() as i64;
    board.hold(shared, target, Some(until));
    drop(board);
    let (weak, target) = (Arc::downgrade(shared), target.clone());
    let _ = thread::Builder::new()
        .name("chasmd-merge-board".into())
        .spawn(move || {
            thread::sleep(LANDED_HOLD);
            if let Some(shared) = weak.upgrade() {
                expire_landed(&shared, &target, until);
            }
        });
}

/// Takes down the rows of `target` that were to go at `until`, unless
/// another merge into it held them since.
fn expire_landed(shared: &Shared, target: &MergeTarget, until: i64) {
    let mut board = board(shared);
    let due = board.ids(|e| {
        e.target == *target
            && matches!(e.row.state, MergeState::Landed { until_ms: Some(at), .. } if at <= until)
    });
    for id in due {
        board.remove(shared, id);
    }
}

/// What the row of `entry` says once its merge `ended`; `None` if it goes.
fn concluded(entry: &Entry, ended: Option<Ended>, now: i64) -> Option<MergeState> {
    let row = &entry.row;
    let last = || row.last.clone().map(MergeState::Failed);
    let Some(ended) = ended else { return last() };
    let (ran_ms, hook) = match &row.state {
        MergeState::Running {
            started_ms, hook, ..
        } => ((now - started_ms).max(0), hook.as_ref()),
        MergeState::Queued { .. } => (0, None),
        _ => return last(),
    };
    let why = match ended {
        Ended::Landed { head, commits } => {
            return Some(MergeState::Landed {
                head,
                commits,
                removed: false,
                until_ms: None,
            });
        }
        Ended::Nothing => return None,
        Ended::Conflict(files) => MergeFailed::Conflict { files },
        Ended::Failed {
            message,
            exit_code,
            timed_out,
        } => match hook {
            Some(hook) => {
                let mut output = Vec::from(entry.printed.clone());
                // It never started, or a signal ended it.
                if exit_code.is_none() && !timed_out {
                    output.extend(shown(&message));
                }
                MergeFailed::Hook {
                    command: hook.command.clone(),
                    exit_code,
                    timed_out,
                    output,
                }
            }
            None => MergeFailed::Refused { message },
        },
    };
    // A person who asked has the answer in front of them.
    row.from?;
    Some(MergeState::Failed(MergeFailure {
        at_ms: now,
        ran_ms,
        turn_over: false,
        why,
    }))
}

/// Tells the failed merges `session` asked for whose turn is over that it
/// is.
pub(crate) fn settle(shared: &Shared, session: SessionId) {
    let open = |board: &Board| {
        board.ids(|e| {
            e.row.from == Some(session)
                && matches!(&e.row.state, MergeState::Failed(f) if !f.turn_over)
        })
    };
    if open(&board(shared)).is_empty() {
        return;
    }
    let turn = crate::report::turn(shared, session);
    let mut board = board(shared);
    for id in open(&board) {
        if let Some(entry) = board.rows.get_mut(&id)
            && (entry.turn.is_none() || entry.turn != turn)
            && let MergeState::Failed(failure) = &mut entry.row.state
        {
            failure.turn_over = true;
            board.publish(shared, id);
        }
    }
}

/// The worktree at `path` was removed: its failed merges are moot, and
/// what waits or landed isn't of a later worktree there. A merge that
/// waits is refused once its turn comes.
pub(super) fn gone(shared: &Shared, path: &Path) {
    let mut board = board(shared);
    for id in board.ids(|e| Path::new(&e.row.worktree.path) == path) {
        match &mut board.rows.get_mut(&id).expect("listed").row.state {
            MergeState::Failed(_) | MergeState::Queued { .. } => {
                board.remove(shared, id);
            }
            MergeState::Landed { removed, .. } => {
                *removed = true;
                board.publish(shared, id);
            }
            MergeState::Running { .. } => {}
        }
    }
}

/// The row (or rows, for a merge train) of a merge at work.
pub(super) struct Running<'a> {
    shared: &'a Shared,
    ids: Vec<ActionId>,
}

impl<'a> Running<'a> {
    pub(super) fn new(shared: &'a Shared, id: ActionId) -> Self {
        Self {
            shared,
            ids: vec![id],
        }
    }

    pub(super) fn batch(shared: &'a Shared, ids: Vec<ActionId>) -> Self {
        Self { shared, ids }
    }

    /// Notes its hook's latest line, published by [`Self::publishing`].
    pub(super) fn line(&self, text: &str) {
        let Some(text) = shown(text) else { return };
        let mut board = board(self.shared);
        for &id in &self.ids {
            if let Some(entry) = board.rows.get_mut(&id)
                && let MergeState::Running {
                    hook: Some(hook), ..
                } = &mut entry.row.state
            {
                hook.line = Some(text.clone());
                entry.printed.push_back(text.clone());
                if entry.printed.len() > FAILED_LINES {
                    entry.printed.pop_front();
                }
                entry.dirty = true;
            }
        }
    }

    /// Publishes a step it took, at once.
    pub(super) fn step(&self, step: Step<'_>) {
        let mut board = board(self.shared);
        let now = now_ms();
        for &id in &self.ids {
            if let Some(entry) = board.rows.get_mut(&id)
                && let MergeState::Running {
                    rebased,
                    checks_ms,
                    hook,
                    ..
                } = &mut entry.row.state
            {
                match step {
                    Step::Rebased => *rebased = true,
                    Step::Hook {
                        command,
                        index,
                        count,
                    } => {
                        checks_ms.get_or_insert(now);
                        entry.printed.clear();
                        *hook = Some(MergeHook {
                            command: shown(command).unwrap_or_default(),
                            index: index as u32,
                            count: count as u32,
                            started_ms: now,
                            line: None,
                        });
                    }
                    Step::HookPassed => *hook = None,
                }
                board.publish(self.shared, id);
            }
        }
    }

    /// Runs `work`, publishing the lines it notes at most every
    /// [`PUBLISH_INTERVAL`].
    pub(super) fn publishing<T>(&self, work: impl FnOnce() -> T) -> T {
        let (done, ended) = mpsc::channel::<()>();
        thread::scope(|scope| {
            scope.spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    ended.recv_timeout(PUBLISH_INTERVAL)
                {
                    let mut board = board(self.shared);
                    for &id in &self.ids {
                        if board.rows.get(&id).is_some_and(|e| e.dirty) {
                            board.publish(self.shared, id);
                        }
                    }
                }
            });
            // Dropped as `work` ends or panics, which ends the thread.
            let _done = done;
            work()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_loses_its_escapes_and_its_overwritten_part() {
        assert_eq!(
            shown("\u{1b}[1;32m✓\u{1b}[0m\tclippy  ").as_deref(),
            Some("✓ clippy")
        );
        assert_eq!(shown("10%\r 55%\r").as_deref(), Some("55%"));
        assert_eq!(shown(" \u{1b}[0m "), None);
        assert_eq!(
            shown("\u{1b}]8;;https://a.b\u{1b}\\a link\u{1b}]8;;\u{7} \u{1b}]9;4;1;50\u{7}on")
                .as_deref(),
            Some("a link on")
        );
        let cut = shown(&"é".repeat(LINE_CHARS + 1)).unwrap();
        assert_eq!(cut.chars().count(), LINE_CHARS + 1);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn a_try_given_up_leaves_the_one_before_it() {
        let failure = MergeFailure {
            at_ms: 1,
            ran_ms: 1,
            turn_over: true,
            why: MergeFailed::Conflict { files: Vec::new() },
        };
        let mut entry = Entry {
            row: WorktreeMergeRow {
                id: chasm_client::new_action_id(),
                worktree: WorktreeRef {
                    project: chasm_protocol::ProjectId("p".into()),
                    path: "/w".into(),
                },
                branch: "b".into(),
                into: "main".into(),
                from: None,
                asked_ms: 0,
                attempt: 2,
                state: Board::default().running(&("/r".into(), "main".into())),
                last: Some(failure.clone()),
            },
            target: ("/r".into(), "main".into()),
            turn: None,
            printed: VecDeque::new(),
            dirty: false,
        };
        assert_eq!(
            concluded(&entry, None, 5),
            Some(MergeState::Failed(failure))
        );
        entry.row.last = None;
        assert_eq!(concluded(&entry, None, 5), None);
    }
}
