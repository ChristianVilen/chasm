//! The global actor's terminal state: the open terminals' rows as folded
//! from their lifecycle and metadata, and their throttled publication.
//!
//! Terminal rows come from the `terminals` table, whose open terminals
//! they are: reread on `GlobalMsg::Terminal`, which an action that
//! creates, advances or closes one sends before its `Ack`, or, for an
//! action that closes panes, dropped on `GlobalMsg::ClosedTerminals`. Their
//! lifecycle follows the states recovery and the launch path give their
//! current run, and their display metadata the `Meta` chasmd's controller
//! connection reports, both keyed by terminal and run, so what an earlier
//! run reports late changes nothing. Metadata waits in a [`MetaInbox`],
//! folded per run, so a flood of it queues one message per run here, and
//! it reaches subscribers at most
//! once per [`META_INTERVAL`] per terminal, activity alone once per
//! [`ACTIVITY_STEP_MS`]. Bells and command ends are counts within the run,
//! never replayed: a chasmd that starts again starts from what the shim
//! reports, and a snapshot is a baseline.
//!
//! A terminal row's directory is the last its current run reported, as
//! recorded in `terminal_runs`, so it outlives the run and chasmd. A
//! reported directory reaches the row once recorded, which happens at most
//! once per [`META_INTERVAL`] per terminal and only when it changed, and
//! at once when the run ends or is superseded. A closed terminal's
//! directories aren't recorded. Its last activity is recorded there each
//! time a row with a newer one is published, so a chasmd that starts again
//! orders terminals as before.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chasm_model::{RunSeq, TerminalId};
use chasm_protocol::{
    CommandEnd, Key, Op, ProjectId, Row, ServerMsg, TerminalCommand, TerminalKind,
    TerminalLifecycle, TerminalRow, WorktreeRef,
};
use chasm_shim_protocol::Meta;
use rusqlite::{Connection, OptionalExtension};

use crate::ctl::RunState;
use crate::recovery::InterruptReason;
use crate::source::parse_run;
use crate::{now_ms, seal};

/// The metadata chasmd's controller connections to PTY runs reported that
/// the actor hasn't taken yet, folded per run.
#[derive(Default)]
pub struct MetaInbox(Mutex<HashMap<(String, String), PendingMeta>>);

#[derive(Default)]
struct PendingMeta {
    title: Option<String>,
    cwd: Option<String>,
    foreground: Option<String>,
    activity: bool,
    bell_seq: u64,
    /// How many commands ended, and the last one's status.
    commands: u64,
    status: Option<i32>,
    /// The last notification a program asked for: its title and body.
    notice: Option<(String, String)>,
}

impl MetaInbox {
    /// Folds in `meta` of run `run` of `terminal`. Returns whether the run
    /// had nothing waiting, so the actor is to be sent
    /// [`GlobalMsg::TerminalMeta`].
    pub fn push(&self, terminal: &str, run: &str, meta: Meta) -> bool {
        self.fold(terminal, run, |pending| match meta {
            Meta::Title(title) => pending.title = Some(title),
            Meta::Cwd(cwd) if crate::terminal::valid_cwd(&cwd) => pending.cwd = Some(cwd),
            Meta::Cwd(_) => {}
            Meta::Fg { name } => pending.foreground = Some(name),
            Meta::Activity { .. } => pending.activity = true,
            Meta::Bell { seq } => pending.bell_seq = pending.bell_seq.max(seq),
            Meta::CommandFinished { status } => {
                pending.commands += 1;
                pending.status = status;
            }
        })
    }

    /// Folds in a notification a program in run `run` of `terminal` asked
    /// for, replacing one still waiting. Returns what [`Self::push`] does.
    pub fn push_notice(&self, terminal: &str, run: &str, title: String, body: String) -> bool {
        self.fold(terminal, run, |pending| {
            pending.notice = Some((title, body));
        })
    }

    fn fold(&self, terminal: &str, run: &str, f: impl FnOnce(&mut PendingMeta)) -> bool {
        let mut inbox = self.0.lock().unwrap();
        let key = (terminal.to_owned(), run.to_owned());
        let first = !inbox.contains_key(&key);
        f(inbox.entry(key).or_default());
        first
    }

    fn take(&self, terminal: &str, run: &str) -> Option<PendingMeta> {
        let key = (terminal.to_owned(), run.to_owned());
        self.0.lock().unwrap().remove(&key)
    }
}

struct TerminalEntry {
    row: TerminalRow,
    /// `row` has changes waiting for [`META_INTERVAL`] to pass.
    dirty: bool,
    published: Option<Instant>,
    /// A directory the run reported that differs from `row.cwd` and isn't
    /// recorded yet: `row.cwd` is always recorded.
    pending_cwd: Option<String>,
    /// When the run's directory was last recorded, or recording it failed.
    cwd_written: Option<Instant>,
}

/// The least time between two metadata changes of one terminal reaching
/// subscribers; lifecycle changes go at once.
pub(super) const META_INTERVAL: Duration = Duration::from_millis(250);
/// The least rise of a terminal's activity time worth publishing alone.
const ACTIVITY_STEP_MS: i64 = 5_000;

/// The terminal rows the Index topic last published, by terminal. The
/// tracker updates them as it publishes.
pub(super) type Published = BTreeMap<TerminalId, TerminalRow>;

/// What folding a run's waiting metadata leaves to publish.
pub(super) struct Folded {
    /// A notification a program asked for, to go to every connection before
    /// the row update.
    pub notice: Option<ServerMsg>,
    /// The row update, if the row is due to be published now.
    pub op: Option<Op>,
}

/// The open terminals, as folded from their lifecycle and metadata, ahead
/// of the rows published. Every method that publishes returns the op for
/// the actor to send, having put the row in `published`.
#[derive(Default)]
pub(super) struct Terminals {
    entries: BTreeMap<TerminalId, TerminalEntry>,
}

impl Terminals {
    /// Starts from every open terminal in the registry, published as they
    /// are.
    pub fn load(&mut self, db: &Connection, published: &mut Published) {
        match open_terminals(db) {
            Ok(rows) => {
                for row in rows {
                    published.insert(row.id, row.clone());
                    self.entries.insert(row.id, TerminalEntry::new(row));
                }
            }
            Err(e) => eprintln!("chasmd: cannot list terminals: {e}"),
        }
    }

    /// The open terminal `session` is, if `run` is its current run.
    fn current(&self, session: &str, run: &str) -> Option<TerminalId> {
        let id = session.parse::<TerminalId>().ok()?;
        let run = parse_run(run)?;
        (self.entries.get(&id)?.row.run == run).then_some(id)
    }

    /// Reads terminal `id` again: drops its row if it is closed, and starts
    /// it afresh if it is new or has a new run.
    pub fn reload(
        &mut self,
        db: &Connection,
        published: &mut Published,
        id: TerminalId,
    ) -> Option<Op> {
        let row = match terminal_row(db, &id.to_string()) {
            Ok(row) => row,
            Err(e) => {
                eprintln!("chasmd: cannot read terminal {id}: {e}");
                return None;
            }
        };
        let Some(mut row) = row else {
            self.entries.remove(&id);
            return published
                .remove(&id)
                .map(|_| Op::Remove(Key::Terminal { id }));
        };
        if let Some(entry) = self.entries.get(&id) {
            if entry.row.run == row.run {
                return None;
            }
            // What the run it had last reported is recorded before it goes.
            self.record_cwd(db, id, true, Instant::now());
            // A new run starts now.
            row.last_activity_ms = row.last_activity_ms.max(now_ms());
        }
        self.entries.insert(id, TerminalEntry::new(row));
        self.publish(db, published, id, Instant::now())
    }

    /// Drops the terminals the registry no longer lists as open.
    pub fn drop_closed(&mut self, db: &Connection, published: &mut Published) -> Vec<Op> {
        let open = match open_terminal_ids(db) {
            Ok(open) => open,
            Err(e) => {
                eprintln!("chasmd: cannot list the open terminals: {e}");
                return Vec::new();
            }
        };
        let closed: Vec<TerminalId> = self
            .entries
            .keys()
            .filter(|id| !open.contains(id))
            .copied()
            .collect();
        let mut ops = Vec::new();
        for id in closed {
            self.entries.remove(&id);
            if published.remove(&id).is_some() {
                ops.push(Op::Remove(Key::Terminal { id }));
            }
        }
        ops
    }

    /// Records the directory run `run` of terminal `terminal` last
    /// reported, if it is the current run, without waiting out
    /// [`META_INTERVAL`]. Whether nothing is left unrecorded.
    pub fn record_now(&mut self, db: &Connection, terminal: TerminalId, run: RunSeq) -> bool {
        let current = |t: &Self| t.entries.get(&terminal).is_some_and(|e| e.row.run == run);
        if current(self) {
            self.record_cwd(db, terminal, true, Instant::now());
        }
        !current(self) || self.entries[&terminal].pending_cwd.is_none()
    }

    /// Folds in the lifecycle run state `state` gives the shell of run
    /// `run` of terminal `session`, if that run is current.
    pub fn state(
        &mut self,
        db: &Connection,
        published: &mut Published,
        session: &str,
        run: &str,
        state: &RunState,
        detail: &str,
    ) -> Option<Op> {
        let id = self.current(session, run)?;
        let entry = self.entries.get_mut(&id).expect("current");
        let lifecycle = lifecycle(state, detail)?;
        let ended = |l: &TerminalLifecycle| {
            matches!(
                l,
                TerminalLifecycle::Exited { .. } | TerminalLifecycle::Failed { .. }
            )
        };
        // How a run ended is decided once.
        if entry.row.lifecycle == lifecycle || ended(&entry.row.lifecycle) {
            return None;
        }
        if ended(&lifecycle) {
            entry.row.last_activity_ms = entry.row.last_activity_ms.max(now_ms());
        }
        entry.row.lifecycle = lifecycle;
        let now = Instant::now();
        if ended(&entry.row.lifecycle) {
            self.record_cwd(db, id, true, now);
        }
        self.publish(db, published, id, now)
    }

    /// Folds in the metadata waiting in `inbox` for run `run` of
    /// `terminal`, and publishes the row unless [`META_INTERVAL`] hasn't
    /// passed since it last was, by `now`.
    pub fn meta(
        &mut self,
        db: &Connection,
        published: &mut Published,
        inbox: &MetaInbox,
        terminal: &str,
        run: &str,
        now: Instant,
    ) -> Folded {
        let none = Folded {
            notice: None,
            op: None,
        };
        let Some(meta) = inbox.take(terminal, run) else {
            return none;
        };
        let Some(id) = self.current(terminal, run) else {
            // A run that ended or was superseded still reported it.
            if let Some(cwd) = meta.cwd
                && let Err(e) = crate::terminal::record_cwd(db, terminal, run, &cwd)
            {
                eprintln!("chasmd: cannot record the directory of terminal {terminal}: {e}");
            }
            return none;
        };
        let notice = meta.notice.map(|(title, body)| ServerMsg::TerminalNotice {
            terminal: id,
            title,
            body,
        });
        let entry = self.entries.get_mut(&id).expect("current");
        if let Some(cwd) = meta.cwd {
            entry.pending_cwd = (entry.row.cwd.as_ref() != Some(&cwd)).then_some(cwd);
        }
        self.record_cwd(db, id, false, now);
        let entry = self.entries.get_mut(&id).expect("current");
        let row = &mut entry.row;
        let set = |field: &mut Option<String>, value: Option<String>| {
            if let Some(value) = value {
                *field = Some(value).filter(|v| !v.is_empty());
            }
        };
        set(&mut row.title, meta.title);
        set(&mut row.foreground, meta.foreground);
        if meta.activity {
            row.last_activity_ms = row.last_activity_ms.max(now_ms());
        }
        row.bell_seq = row.bell_seq.max(meta.bell_seq);
        if meta.commands > 0 {
            let seq = row.last_command.map_or(0, |c| c.seq) + meta.commands;
            row.last_command = Some(CommandEnd {
                seq,
                status: meta.status,
            });
        }
        let Some(last) = published.get(&id) else {
            let op = self.publish(db, published, id, now);
            return Folded { notice, op };
        };
        let activity_only = TerminalRow {
            last_activity_ms: last.last_activity_ms,
            ..row.clone()
        } == *last;
        // Activity alone waits for a step, even if other changes waited
        // and were undone.
        entry.dirty =
            !activity_only || row.last_activity_ms >= last.last_activity_ms + ACTIVITY_STEP_MS;
        let due = entry.dirty && entry.published.is_none_or(|at| now >= at + META_INTERVAL);
        let op = if due {
            self.publish(db, published, id, now)
        } else {
            None
        };
        Folded { notice, op }
    }

    /// When the next waiting terminal change is due.
    pub fn next_flush(&self) -> Option<Instant> {
        let publish = self
            .entries
            .values()
            .filter(|e| e.dirty)
            .filter_map(|e| e.published.map(|at| at + META_INTERVAL));
        let record = self
            .entries
            .values()
            .filter(|e| e.pending_cwd.is_some())
            .filter_map(|e| e.cwd_written.map(|at| at + META_INTERVAL));
        publish.chain(record).min()
    }

    /// The terminal changes whose wait is over by `now`, one op for each.
    pub fn flush(&mut self, db: &Connection, published: &mut Published, now: Instant) -> Vec<Op> {
        let ids: Vec<TerminalId> = self.entries.keys().copied().collect();
        for id in ids {
            self.record_cwd(db, id, false, now);
        }
        let due: Vec<TerminalId> = self
            .entries
            .iter()
            .filter(|(_, e)| e.dirty && e.published.is_none_or(|at| now >= at + META_INTERVAL))
            .map(|(id, _)| *id)
            .collect();
        due.into_iter()
            .filter_map(|id| self.publish(db, published, id, now))
            .collect()
    }

    /// Records the directory terminal `id`'s run reported last and hasn't
    /// recorded, if [`META_INTERVAL`] passed by `now` since it last recorded
    /// one or `force`, and puts it in the row, to be published.
    fn record_cwd(&mut self, db: &Connection, id: TerminalId, force: bool, now: Instant) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        let Some(cwd) = entry.pending_cwd.as_deref() else {
            return;
        };
        if !force && entry.cwd_written.is_some_and(|at| now < at + META_INTERVAL) {
            return;
        }
        entry.cwd_written = Some(now);
        let (terminal, run) = (id.to_string(), entry.row.run.to_string());
        if let Err(e) = crate::terminal::record_cwd(db, &terminal, &run, cwd) {
            // Kept, to be tried again.
            return eprintln!("chasmd: cannot record the directory of terminal {id}: {e}");
        }
        entry.row.cwd = entry.pending_cwd.take();
        entry.dirty = true;
    }

    /// Publishes terminal `id`'s row as folded, if it changed, at `now`.
    fn publish(
        &mut self,
        db: &Connection,
        published: &mut Published,
        id: TerminalId,
        now: Instant,
    ) -> Option<Op> {
        let entry = self.entries.get_mut(&id)?;
        entry.dirty = false;
        if published.get(&id) == Some(&entry.row) {
            return None;
        }
        entry.published = Some(now);
        let row = entry.row.clone();
        let activity = published.get(&id).map(|r| (r.run, r.last_activity_ms));
        if activity != Some((row.run, row.last_activity_ms)) {
            let (terminal, run) = (id.to_string(), row.run.to_string());
            if let Err(e) =
                crate::terminal::record_activity(db, &terminal, &run, row.last_activity_ms)
            {
                eprintln!("chasmd: cannot record the activity of terminal {id}: {e}");
            }
        }
        published.insert(id, row.clone());
        Some(Op::Upsert(Box::new(Row::Terminal(row))))
    }
}

impl TerminalEntry {
    fn new(row: TerminalRow) -> Self {
        Self {
            row,
            dirty: false,
            published: None,
            pending_cwd: None,
            cwd_written: None,
        }
    }
}

/// The lifecycle a run state shows; `None` for a state that says nothing
/// about the shell.
pub(crate) fn lifecycle(state: &RunState, detail: &str) -> Option<TerminalLifecycle> {
    let failed = |fallback: &str| TerminalLifecycle::Failed {
        message: if detail.is_empty() {
            fallback.to_owned()
        } else {
            detail.to_owned()
        },
    };
    Some(match state {
        RunState::Starting => TerminalLifecycle::Starting {},
        RunState::Attached { .. } => TerminalLifecycle::Running {},
        RunState::Exited { status, signal } => TerminalLifecycle::Exited {
            status: *status,
            signal: *signal,
        },
        RunState::SpawnFailed => failed("the shell never started"),
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => failed("the terminal's PTY shim died"),
        RunState::Interrupted {
            reason: InterruptReason::HostRestart,
        } => failed("the host restarted"),
        RunState::Blocked => TerminalLifecycle::Blocked {
            message: if detail.is_empty() {
                "chasmd can't reach the shell".to_owned()
            } else {
                detail.to_owned()
            },
        },
        RunState::Missing => return None,
    })
}

const TERMINAL_COLUMNS: &str = "t.terminal_id, t.project_id, t.worktree, \
     CASE WHEN t.one_shot THEN 'command-popup' ELSE t.kind END, t.current_run, \
     t.created_at, r.reported_cwd, r.command, r.command_name, r.last_activity_at, t.profile, \
     EXISTS (SELECT 1 FROM held_terminals h WHERE h.terminal_id = t.terminal_id) \
     FROM terminals t \
     LEFT JOIN terminal_runs r \
     ON r.terminal_id = t.terminal_id AND r.run_id = t.current_run WHERE t.closed_at IS NULL";

/// Every open terminal's row as its registry and its current run's
/// recorded end show it.
fn open_terminals(db: &Connection) -> rusqlite::Result<Vec<TerminalRow>> {
    let mut stmt = db.prepare(&format!("SELECT {TERMINAL_COLUMNS} ORDER BY t.created_at"))?;
    let rows = stmt
        .query_map([], read_terminal)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .flatten()
        .map(|row| with_end(db, row))
        .collect()
}

fn open_terminal_ids(db: &Connection) -> rusqlite::Result<std::collections::HashSet<TerminalId>> {
    let mut stmt =
        db.prepare_cached("SELECT terminal_id FROM terminals WHERE closed_at IS NULL")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids.iter().filter_map(|id| id.parse().ok()).collect())
}

/// Open terminal `id`'s row, as [`open_terminals`] reads it.
pub(crate) fn terminal_row(db: &Connection, id: &str) -> rusqlite::Result<Option<TerminalRow>> {
    db.query_row(
        &format!("SELECT {TERMINAL_COLUMNS} AND t.terminal_id = ?1"),
        [id],
        read_terminal,
    )
    .optional()
    .map(Option::flatten)?
    .map(|row| with_end(db, row))
    .transpose()
}

/// A `terminals` row's terminal row, starting or waiting to, with the directory its
/// current run last reported and the command it runs; `None` for a row
/// chasmd didn't write.
fn read_terminal(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<TerminalRow>> {
    let id: String = r.get(0)?;
    let kind: String = r.get(3)?;
    let run: String = r.get(4)?;
    let created_ms: i64 = r.get(5)?;
    let profile: Option<String> = r.get(10)?;
    let (Ok(id), Some(run)) = (id.parse::<TerminalId>(), parse_run(&run)) else {
        return Ok(None);
    };
    Ok(Some(TerminalRow {
        id,
        worktree: WorktreeRef {
            project: ProjectId(r.get(1)?),
            path: r.get(2)?,
        },
        kind: match kind.as_str() {
            "popup" if profile.is_some() => TerminalKind::GlobalPopup,
            "popup" => TerminalKind::Popup,
            "command-popup" => TerminalKind::CommandPopup,
            _ => TerminalKind::Shell,
        },
        profile,
        run,
        lifecycle: match r.get(11)? {
            true => TerminalLifecycle::Waiting {},
            false => TerminalLifecycle::Starting {},
        },
        title: None,
        cwd: r.get(6)?,
        foreground: None,
        created_ms,
        last_activity_ms: r
            .get::<_, Option<i64>>(9)?
            .map_or(created_ms, |at| at.max(created_ms)),
        bell_seq: 0,
        last_command: None,
        command: r
            .get::<_, Option<String>>(7)?
            .map(|command| -> rusqlite::Result<_> {
                Ok(TerminalCommand {
                    command,
                    name: r.get(8)?,
                })
            })
            .transpose()?,
    }))
}

/// `row` with its current run's recorded end, if it has one.
fn with_end(db: &Connection, mut row: TerminalRow) -> rusqlite::Result<TerminalRow> {
    let (id, run) = (row.id.to_string(), row.run.to_string());
    if let Some(end) = seal::ended(db, &id, &run)? {
        let detail = seal::detail(db, &id, &run)?.unwrap_or_default();
        row.lifecycle = lifecycle(&end.into(), &detail).unwrap_or(row.lifecycle);
        let ended_ms: i64 = db.query_row(
            "SELECT ended_at FROM runs WHERE session_id = ?1 AND run_id = ?2",
            [&id, &run],
            |r| r.get(0),
        )?;
        row.last_activity_ms = row.last_activity_ms.max(ended_ms);
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inbox_folds_a_runs_metadata_behind_one_message() {
        let inbox = MetaInbox::default();
        assert!(inbox.push("t", "1", Meta::Title("a".into())));
        assert!(!inbox.push("t", "1", Meta::Title("b".into())));
        assert!(!inbox.push("t", "1", Meta::Bell { seq: 3 }));
        assert!(!inbox.push("t", "1", Meta::Bell { seq: 2 }));
        assert!(!inbox.push("t", "1", Meta::CommandFinished { status: Some(1) }));
        assert!(!inbox.push("t", "1", Meta::CommandFinished { status: None }));
        assert!(inbox.push("t", "2", Meta::Activity { out_offset: 9 }));
        let one = inbox.take("t", "1").unwrap();
        assert_eq!(one.title.as_deref(), Some("b"));
        assert_eq!((one.bell_seq, one.commands, one.status), (3, 2, None));
        assert!(!one.activity);
        assert!(inbox.take("t", "1").is_none());
        assert!(inbox.take("t", "2").unwrap().activity);
        // Taken, the run's next metadata needs a message again.
        assert!(inbox.push("t", "1", Meta::Bell { seq: 4 }));
    }

    /// A terminal's metadata reaches subscribers at once, then at most once
    /// per [`META_INTERVAL`], its last change by the flush that ends the
    /// wait, and nothing twice.
    #[test]
    fn metadata_is_published_at_most_once_per_interval() {
        struct Clocked {
            db: Connection,
            terminals: Terminals,
            published: Published,
            inbox: MetaInbox,
            id: TerminalId,
            start: Instant,
        }
        impl Clocked {
            fn at(&self, ms: u64) -> Instant {
                self.start + Duration::from_millis(ms)
            }
            fn meta(&mut self, meta: Meta, ms: u64) -> Option<(Option<String>, u64)> {
                let (terminal, now) = (self.id.to_string(), self.at(ms));
                self.inbox.push(&terminal, "1", meta);
                let (db, published, inbox) = (&self.db, &mut self.published, &self.inbox);
                (self.terminals)
                    .meta(db, published, inbox, &terminal, "1", now)
                    .op
                    .map(shown)
            }
            fn flush(&mut self, ms: u64) -> Vec<(Option<String>, u64)> {
                let now = self.at(ms);
                (self.terminals)
                    .flush(&self.db, &mut self.published, now)
                    .into_iter()
                    .map(shown)
                    .collect()
            }
        }
        fn shown(op: Op) -> (Option<String>, u64) {
            match op {
                Op::Upsert(row) => match *row {
                    Row::Terminal(t) => (t.title, t.bell_seq),
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let id: TerminalId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let row = TerminalRow {
            id,
            worktree: WorktreeRef {
                project: ProjectId("p".into()),
                path: "/w".into(),
            },
            kind: TerminalKind::Shell,
            profile: None,
            run: RunSeq(1),
            lifecycle: TerminalLifecycle::Running {},
            title: None,
            cwd: None,
            foreground: None,
            created_ms: 1,
            last_activity_ms: 1,
            bell_seq: 0,
            last_command: None,
            command: None,
        };
        let mut t = Clocked {
            db: crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap(),
            terminals: Terminals::default(),
            published: Published::from([(id, row.clone())]),
            inbox: MetaInbox::default(),
            id,
            start: Instant::now(),
        };
        t.terminals.entries.insert(id, TerminalEntry::new(row));
        let title = |s: &str, bells| Some((Some(s.to_owned()), bells));

        assert_eq!(t.meta(Meta::Title("a".into()), 0), title("a", 0), "at once");
        assert_eq!(t.meta(Meta::Title("b".into()), 100), None);
        assert_eq!(t.meta(Meta::Title("c".into()), 249), None, "just before");
        assert_eq!(t.terminals.next_flush(), Some(t.at(250)));
        assert_eq!(t.flush(249), []);
        assert_eq!(t.flush(250), [title("c", 0).unwrap()], "the last change");
        assert_eq!(t.terminals.next_flush(), None);
        assert_eq!(t.flush(1000), [], "nothing twice");

        // Once the interval is over, a change goes as it comes.
        assert_eq!(t.meta(Meta::Bell { seq: 1 }, 400), None);
        assert_eq!(t.meta(Meta::Bell { seq: 2 }, 500), title("c", 2));
        assert_eq!(t.flush(1000), []);
        // The same title again changes nothing.
        assert_eq!(t.meta(Meta::Title("c".into()), 2000), None);
        assert_eq!(t.terminals.next_flush(), None);
    }
}
