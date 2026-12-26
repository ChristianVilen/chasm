//! Finishes that are other agents' to act on, and so draw no attention.
//!
//! A completed turn that only other agents prompted ([`Turn::agents_only`])
//! is reported to them ([`crate::report`]), and they carry on by
//! themselves: the user has nothing to do about it. Such a finish is quiet
//! from the turn's end, while its report is held or on its way, and stays
//! so once the report arrived. Anything else about the agent, such as an
//! approval, a question or a failure, draws attention as ever, and so does
//! a finish nobody may act on: one whose report is refused, or is dropped
//! after it was queued, is unread from then on. In doubt a finish alerts.
//!
//! `reported_finishes` holds one row per session, for its latest such turn,
//! written in the transaction that queues the report ([`sent`]). A turn
//! without a row is quiet only while its session's actor has offered its
//! report ([`Control::finish_due`]). The index row is the one place that
//! tells ([`crate::publish::SessionFacts`]), so banners, sounds, the unread
//! mark and every count agree.
//!
//! A queued report can still be lost: its receiver is archived or deleted,
//! its prompt removed, or its agent can't run. The reports thread follows
//! each one ([`Watch`]) until a turn of the receiver has it: it looks when
//! the scheduler is told to look at the receiver, and every so often.
//!
//! [`Turn::agents_only`]: crate::report::Turn::agents_only
//! [`Control::finish_due`]: crate::command::Control::finish_due

use std::collections::BTreeMap;
use std::time::Duration;

use chasm_model::{ActionId, ItemId, LiveState, RunSeq, RunState, SessionId, TurnId, TurnState};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;
use crate::source::parse_run;

/// How often reports on their way are looked at with nothing heard of
/// their receivers.
const LOOK_EVERY: Duration = Duration::from_secs(30);

/// How often while a receiver seems unable to take one.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// How long a receiver whose run ended may take to start another for the
/// report before it counts as lost: a restart ends the run first.
const RESTART_GRACE: Duration = Duration::from_secs(10);

/// What became of a finish that is other agents' to act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    /// Its report is queued.
    Sent,
    /// Every agent it was reported to has it.
    Taken,
    /// Its report didn't reach an agent.
    Failed,
    /// The user marked it unread.
    Unread,
}

impl Finish {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Taken => "taken",
            Self::Failed => "failed",
            Self::Unread => "unread",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "sent" => Self::Sent,
            "taken" => Self::Taken,
            "unread" => Self::Unread,
            _ => Self::Failed,
        }
    }

    /// Whether it draws no attention.
    pub fn quiet(self) -> bool {
        matches!(self, Self::Sent | Self::Taken)
    }
}

/// `run`, `turn` and `state` of `row`, from column `at` on.
pub(crate) fn finish_at(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<(TurnId, Finish)> {
    let turn = TurnId {
        run: RunSeq(row.get(at)?),
        n: row.get(at + 1)?,
    };
    Ok((turn, Finish::parse(&row.get::<_, String>(at + 2)?)))
}

/// The latest finish recorded of `session`.
pub(crate) fn read(db: &Connection, session: &str) -> rusqlite::Result<Option<(TurnId, Finish)>> {
    db.prepare_cached("SELECT run, turn, state FROM reported_finishes WHERE session_id = ?1")?
        .query_row([session], |r| finish_at(r, 0))
        .optional()
}

/// Records that the report of `turn` of `session` was queued as the prompt
/// `action` of `to`. One that failed or was marked unread stays so.
pub(crate) fn sent(
    tx: &Connection,
    session: SessionId,
    turn: TurnId,
    action: ActionId,
    to: SessionId,
) -> rusqlite::Result<()> {
    let id = session.to_string();
    let mut prompts = match read(tx, &id)? {
        Some((at, finish)) if at == turn => {
            if !finish.quiet() {
                return Ok(());
            }
            prompts(tx, &id)?
        }
        _ => Vec::new(),
    };
    prompts.push((action, to));
    write(tx, &id, turn, Finish::Sent, &prompts)
}

/// Records `finish` of `turn` of `session`, over anything but a later
/// turn's; whether that changed it.
pub(crate) fn set(
    tx: &Connection,
    session: &str,
    turn: TurnId,
    finish: Finish,
) -> rusqlite::Result<bool> {
    let now = read(tx, session)?;
    if now.is_some_and(|(at, is)| at > turn || (at == turn && is == finish)) {
        return Ok(false);
    }
    // What the user marked unread already alerts.
    if finish == Finish::Failed && now == Some((turn, Finish::Unread)) {
        return Ok(false);
    }
    write(tx, session, turn, finish, &[])?;
    Ok(true)
}

fn write(
    tx: &Connection,
    session: &str,
    turn: TurnId,
    finish: Finish,
    prompts: &[(ActionId, SessionId)],
) -> rusqlite::Result<()> {
    let prompts = serde_json::to_string(prompts).expect("IDs encode");
    tx.execute(
        "INSERT OR REPLACE INTO reported_finishes (session_id, run, turn, state, prompts) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![session, turn.run.0, turn.n, finish.as_str(), prompts],
    )?;
    Ok(())
}

/// The prompts that carry the report of `session`'s finish.
fn prompts(db: &Connection, session: &str) -> rusqlite::Result<Vec<(ActionId, SessionId)>> {
    let json: Option<String> = db
        .query_row(
            "SELECT prompts FROM reported_finishes WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    Ok(json
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default())
}

/// Whether `session` can take no report: it is archived or gone.
pub(crate) fn unreachable(db: &Connection, session: SessionId) -> rusqlite::Result<bool> {
    let id = session.to_string();
    let stored: bool = db
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM sessions WHERE session_id = ?1)")?
        .query_row([&id], |r| r.get(0))?;
    Ok(!stored || crate::disposition::is_archived(db, &id)?)
}

/// How a report on its way fares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Waits,
    /// It is lost unless its receiver runs again shortly.
    Ailing,
    Taken,
    Lost,
}

/// The prompt that carries a report, as stored.
#[derive(Clone, Debug, Default)]
struct Carrier {
    /// The run it was written to; `None` while it is queued.
    run: Option<RunSeq>,
    /// It asks for its session to be resumed.
    resumes: bool,
    /// The turn it was written after; `None` for one steered into a turn.
    wait_turn: Option<String>,
    /// The status of its write.
    write: Option<String>,
}

/// The agent a report went to.
struct Receiver<'a> {
    live: &'a LiveState,
    /// It is archived or gone.
    unreachable: bool,
    /// The run chasmd last launched for it.
    current_run: Option<RunSeq>,
    /// The turn of the report in its transcript, once it shows there.
    shown: Option<TurnId>,
    /// Its turn refused the report, which is queued again.
    missed: bool,
}

/// How the report `carrier` carries to `to` fares; `None` for a prompt no
/// longer stored.
fn fate(carrier: Option<&Carrier>, to: &Receiver<'_>) -> Fate {
    let Some(carrier) = carrier else {
        return Fate::Lost;
    };
    let ended = match &to.live.run {
        RunState::Ended { run, cut_turn, .. } => Some((*run, cut_turn.is_some())),
        _ => None,
    };
    let Some(run) = carrier.run else {
        if to.unreachable {
            return Fate::Lost;
        }
        return match ended {
            Some((run, _)) if !carrier.resumes && to.current_run <= Some(run) => Fate::Ailing,
            _ => Fate::Waits,
        };
    };
    match carrier.write.as_deref() {
        Some("written") => {}
        Some("pending") if !to.unreachable => return Fate::Waits,
        _ => return Fate::Lost,
    }
    let up = matches!(to.live.run, RunState::Running { run: now } if now == run);
    let taken = match &carrier.wait_turn {
        // A turn started since.
        Some(after) => {
            to.live.last_turn.is_some() && crate::command::turn_key(to.live.last_turn) != *after
        }
        // The turn it was steered into is over, and wasn't cut short.
        None if to.missed => false,
        None => to.shown.is_some_and(|shown| {
            let over = !matches!(to.live.turn, TurnState::Running { .. })
                || to.live.last_turn.is_some_and(|last| last > shown);
            over && !matches!(ended, Some((end, true)) if end == run)
        }),
    };
    match (taken, up) {
        (true, _) => Fate::Taken,
        (false, _) if to.unreachable => Fate::Lost,
        (false, true) => Fate::Waits,
        (false, false) => Fate::Ailing,
    }
}

/// The reports on their way, by the session whose finish they tell of,
/// each with the sessions it went to.
#[derive(Default)]
pub(crate) struct Watch {
    /// The rows stored when chasmd started were read.
    loaded: bool,
    sent: BTreeMap<SessionId, Vec<SessionId>>,
    /// Since when a report's receiver has seemed unable to take it.
    ailing: BTreeMap<SessionId, i64>,
    next_ms: Option<i64>,
}

impl Watch {
    /// Follows the report of `session`'s finish, if it is on its way.
    pub fn follow(&mut self, shared: &Shared, session: SessionId) {
        let id = session.to_string();
        let to = {
            let db = shared.db();
            match read(&db, &id) {
                Ok(Some((_, Finish::Sent))) => prompts(&db, &id),
                Ok(_) => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        };
        match to {
            Ok(to) if to.is_empty() => {
                self.sent.remove(&session);
            }
            Ok(to) => {
                self.sent
                    .insert(session, to.into_iter().map(|(_, to)| to).collect());
                self.within(LOOK_EVERY);
            }
            Err(e) => eprintln!("chasmd: session {session}: cannot read its report: {e}"),
        }
    }

    fn within(&mut self, wait: Duration) {
        let at = crate::now_ms().saturating_add(wait.as_millis() as i64);
        self.next_ms = Some(self.next_ms.map_or(at, |next| next.min(at)));
    }

    /// When to look at them all.
    pub fn next(&self) -> Option<i64> {
        match self.loaded {
            true => self.next_ms.filter(|_| !self.sent.is_empty()),
            false => Some(self.next_ms.unwrap_or(0)),
        }
    }

    /// Looks at the reports sent to `to`, of which something changed.
    pub fn heard(&mut self, shared: &Shared, to: SessionId) {
        let about: Vec<_> = (self.sent.iter())
            .filter(|(_, receivers)| receivers.contains(&to))
            .map(|(session, _)| *session)
            .collect();
        for session in about {
            self.look(shared, session);
        }
    }

    /// Looks at every report on its way, if that is due.
    pub fn pass(&mut self, shared: &Shared) {
        if self.next().is_none_or(|at| crate::now_ms() < at) {
            return;
        }
        self.next_ms = None;
        if !self.loaded {
            // Until then the receivers' states aren't known.
            if shared.recovered_at().is_none() {
                self.within(LOOK_AGAIN);
                return;
            }
            match stored(&shared.db()) {
                Ok(sent) => {
                    for (session, to) in sent {
                        self.sent.entry(session).or_insert(to);
                    }
                    self.loaded = true;
                }
                Err(e) => {
                    eprintln!("chasmd: cannot read the reports on their way: {e}");
                    self.within(LOOK_EVERY);
                    return;
                }
            }
        }
        for session in self.sent.keys().copied().collect::<Vec<_>>() {
            self.look(shared, session);
        }
        if !self.sent.is_empty() {
            self.within(LOOK_EVERY);
        }
    }

    /// Settles the report of `session`'s finish if it arrived or is lost.
    fn look(&mut self, shared: &Shared, session: SessionId) {
        let id = session.to_string();
        let now_is = read(&shared.db(), &id);
        if matches!(now_is, Ok(finish) if finish.is_none_or(|(_, f)| f != Finish::Sent)) {
            // Marked unread, or its session is gone.
            self.sent.remove(&session);
            self.ailing.remove(&session);
            return;
        }
        let fate = fate_of(shared, session).unwrap_or_else(|e| {
            eprintln!("chasmd: session {session}: cannot follow its report: {e}");
            Fate::Ailing
        });
        let now = crate::now_ms();
        let finish = match fate {
            Fate::Waits => {
                self.ailing.remove(&session);
                return;
            }
            Fate::Ailing => {
                let since = *self.ailing.entry(session).or_insert(now);
                if now.saturating_sub(since) < RESTART_GRACE.as_millis() as i64 {
                    self.within(LOOK_AGAIN);
                    return;
                }
                Finish::Failed
            }
            Fate::Lost => Finish::Failed,
            Fate::Taken => Finish::Taken,
        };
        let settled = shared.db().execute(
            "UPDATE reported_finishes SET state = ?2, prompts = '[]' \
             WHERE session_id = ?1 AND state = 'sent'",
            params![id, finish.as_str()],
        );
        if let Err(e) = settled {
            eprintln!("chasmd: session {session}: cannot settle its report: {e}");
            self.within(LOOK_AGAIN);
            return;
        }
        self.sent.remove(&session);
        self.ailing.remove(&session);
        if finish == Finish::Failed {
            eprintln!("chasmd: session {session}: its report was lost, so its finish is unread");
        }
        shared.engine().control_changed(&id);
    }
}

/// Every finish whose report is on its way, with the sessions it went to.
fn stored(db: &Connection) -> rusqlite::Result<Vec<(SessionId, Vec<SessionId>)>> {
    let mut stmt =
        db.prepare("SELECT session_id, prompts FROM reported_finishes WHERE state = 'sent'")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut sent = Vec::new();
    for row in rows {
        let (session, prompts) = row?;
        let Ok(session) = session.parse() else {
            continue;
        };
        let prompts: Vec<(ActionId, SessionId)> =
            serde_json::from_str(&prompts).unwrap_or_default();
        sent.push((session, prompts.into_iter().map(|(_, to)| to).collect()));
    }
    Ok(sent)
}

/// How the report of `session`'s finish fares: as the worst of those sent.
fn fate_of(shared: &Shared, session: SessionId) -> Result<Fate, String> {
    let prompts = prompts(&shared.db(), &session.to_string()).map_err(|e| e.to_string())?;
    let mut fates = Vec::new();
    for (action, to) in &prompts {
        fates.push(fate_at(shared, *action, *to)?);
    }
    let any = |fate| fates.contains(&fate);
    Ok(if fates.is_empty() || any(Fate::Lost) {
        Fate::Lost
    } else if any(Fate::Ailing) {
        Fate::Ailing
    } else if any(Fate::Waits) {
        Fate::Waits
    } else {
        Fate::Taken
    })
}

/// How the report sent to `to` as the prompt `action` fares.
fn fate_at(shared: &Shared, action: ActionId, to: SessionId) -> Result<Fate, String> {
    let id = to.to_string();
    let (carrier, unreachable, current_run) = {
        let db = shared.db();
        (|| {
            let carrier = db
                .query_row(
                    "SELECT p.status, p.run, p.resume_from IS NOT NULL, p.wait_turn, o.status \
                     FROM prompts p LEFT JOIN outbox o ON o.intent_id = p.intent_id \
                     WHERE p.session_id = ?1 AND p.action_id = ?2",
                    [&id, &action.to_string()],
                    |r| {
                        let queued = r.get::<_, String>(0)? == "queued";
                        let run: Option<String> = r.get(1)?;
                        Ok(Carrier {
                            run: (!queued)
                                .then(|| run.as_deref().and_then(parse_run).unwrap_or(RunSeq(0))),
                            resumes: r.get(2)?,
                            wait_turn: r.get(3)?,
                            write: r.get(4)?,
                        })
                    },
                )
                .optional()?;
            let current: Option<String> = db
                .query_row(
                    "SELECT current_run FROM sessions WHERE session_id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            Ok::<_, rusqlite::Error>((
                carrier,
                unreachable(&db, to)?,
                current.as_deref().and_then(parse_run),
            ))
        })()
        .map_err(|e| e.to_string())?
    };
    if carrier.is_none() {
        return Ok(Fate::Lost);
    }
    let now = shared.engine().snapshot(&id)?;
    let shown = (shared.engine().item(&id, ItemId::for_action(action))?).and_then(|i| i.turn);
    let fate = fate(
        carrier.as_ref(),
        &Receiver {
            live: &now.live,
            unreachable,
            current_run,
            shown,
            missed: now.missed_steers.contains(&action),
        },
    );
    Ok(match fate {
        Fate::Ailing if shared.resuming(&id) => Fate::Waits,
        fate => fate,
    })
}

#[cfg(test)]
mod tests {
    use chasm_model::RunOutcome;

    use super::*;

    const RUN: RunSeq = RunSeq(2);

    fn turn(n: u32) -> TurnId {
        TurnId { run: RUN, n }
    }

    fn id(n: u8) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T0V{n}").parse().unwrap()
    }

    fn action(n: u8) -> ActionId {
        format!("01JF00000000000000000000{n:02}").parse().unwrap()
    }

    /// An agent whose turn 3 was its latest, running or over.
    fn up(busy: bool) -> LiveState {
        LiveState {
            run: RunState::Running { run: RUN },
            last_turn: Some(turn(3)),
            turn: match busy {
                true => TurnState::Running {
                    turn: turn(3),
                    cause: chasm_model::TurnCause::Steer { action: None },
                    since_ms: 1,
                    work: chasm_model::WorkClock::start(1),
                },
                false => TurnState::Idle {},
            },
            ..LiveState::default()
        }
    }

    fn down(cut: bool) -> LiveState {
        LiveState {
            run: RunState::Ended {
                run: RUN,
                outcome: RunOutcome::Exited {
                    status: Some(0),
                    signal: None,
                },
                at_ms: 1,
                cut_turn: cut.then(|| turn(3)),
                cut_tasks: false,
            },
            ..up(false)
        }
    }

    fn to(live: &LiveState) -> Receiver<'_> {
        Receiver {
            live,
            unreachable: false,
            current_run: Some(RUN),
            shown: None,
            missed: false,
        }
    }

    #[test]
    fn a_queued_report_waits_while_its_receiver_may_still_take_it() {
        let queued = Carrier::default();
        let resumes = Carrier {
            resumes: true,
            ..Carrier::default()
        };
        let (busy, over) = (up(true), down(false));
        assert_eq!(fate(None, &to(&busy)), Fate::Lost);
        assert_eq!(fate(Some(&queued), &to(&busy)), Fate::Waits);
        assert_eq!(fate(Some(&resumes), &to(&over)), Fate::Waits);
        // Nothing starts a run for it, unless one was just launched.
        assert_eq!(fate(Some(&queued), &to(&over)), Fate::Ailing);
        let launched = Receiver {
            current_run: Some(RunSeq(3)),
            ..to(&over)
        };
        assert_eq!(fate(Some(&queued), &launched), Fate::Waits);
        let archived = Receiver {
            unreachable: true,
            ..to(&busy)
        };
        assert_eq!(fate(Some(&queued), &archived), Fate::Lost);
    }

    #[test]
    fn a_written_report_is_taken_by_the_turn_it_starts() {
        let written = |after: u32, status: &str| Carrier {
            run: Some(RUN),
            wait_turn: Some(format!("2.{after}")),
            write: Some(status.into()),
            ..Carrier::default()
        };
        let idle = up(false);
        assert_eq!(fate(Some(&written(2, "written")), &to(&idle)), Fate::Taken);
        assert_eq!(fate(Some(&written(3, "written")), &to(&idle)), Fate::Waits);
        assert_eq!(fate(Some(&written(3, "pending")), &to(&idle)), Fate::Waits);
        for lost in ["failed", "unsent", "uncertain"] {
            assert_eq!(fate(Some(&written(3, lost)), &to(&idle)), Fate::Lost);
        }
        let over = down(false);
        assert_eq!(fate(Some(&written(3, "written")), &to(&over)), Fate::Ailing);
        // Archived once its turn had it, the receiver acted on it.
        let archived = Receiver {
            unreachable: true,
            ..to(&over)
        };
        assert_eq!(fate(Some(&written(2, "written")), &archived), Fate::Taken);
        assert_eq!(fate(Some(&written(3, "written")), &archived), Fate::Lost);
    }

    #[test]
    fn a_steered_report_is_taken_once_its_turn_is_over() {
        let steered = Carrier {
            run: Some(RUN),
            write: Some("written".into()),
            ..Carrier::default()
        };
        let shown = |live| Receiver {
            shown: Some(turn(3)),
            ..to(live)
        };
        let (busy, idle, cut, over) = (up(true), up(false), down(true), down(false));
        assert_eq!(fate(Some(&steered), &shown(&busy)), Fate::Waits);
        assert_eq!(fate(Some(&steered), &shown(&idle)), Fate::Taken);
        assert_eq!(fate(Some(&steered), &shown(&over)), Fate::Taken);
        // The agent died in the turn, or never showed the report.
        assert_eq!(fate(Some(&steered), &shown(&cut)), Fate::Ailing);
        assert_eq!(fate(Some(&steered), &to(&idle)), Fate::Waits);
        assert_eq!(fate(Some(&steered), &to(&over)), Fate::Ailing);
        let missed = Receiver {
            missed: true,
            ..shown(&idle)
        };
        assert_eq!(fate(Some(&steered), &missed), Fate::Waits);
    }

    /// A finish that failed for one agent, or that the user marked unread,
    /// isn't quieted by a report that goes out; a later turn's stands alone.
    #[test]
    fn a_failed_or_unread_finish_stays_so_for_its_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let worker = id(1);
        let key = worker.to_string();
        let now = |db: &Connection| read(db, &key).unwrap();
        sent(&db, worker, turn(1), action(1), id(2)).unwrap();
        sent(&db, worker, turn(1), action(2), id(3)).unwrap();
        assert_eq!(now(&db), Some((turn(1), Finish::Sent)));
        assert_eq!(stored(&db).unwrap(), [(worker, vec![id(2), id(3)])]);
        for finish in [Finish::Failed, Finish::Unread] {
            assert!(set(&db, &key, turn(1), finish).unwrap());
            assert!(!set(&db, &key, turn(1), finish).unwrap());
            sent(&db, worker, turn(1), action(3), id(2)).unwrap();
            assert_eq!(now(&db), Some((turn(1), finish)));
        }
        assert!(!set(&db, &key, turn(1), Finish::Failed).unwrap());
        assert_eq!(stored(&db).unwrap(), []);
        sent(&db, worker, turn(2), action(4), id(2)).unwrap();
        assert_eq!(now(&db), Some((turn(2), Finish::Sent)));
        assert!(!set(&db, &key, turn(1), Finish::Failed).unwrap());
        assert_eq!(now(&db), Some((turn(2), Finish::Sent)));
    }
}
