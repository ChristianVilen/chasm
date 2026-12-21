//! Watch actions: proposing, revising, confirming, pausing, resuming and
//! stopping a session's watches.
//!
//! An agent, or anyone, proposes a draft, and chasmd resolves it into a
//! revision: the session's profile, each source's program pinned by path
//! and contents ([`crate::watches::pin`]), and the problems that keep it
//! from starting. Only the app starts a draft, at the revision it showed
//! the user, and only while its programs still match their pins and its
//! session is still in the revision's profile. A started watch's proposal
//! is never revised: resuming runs the revision the user confirmed. An
//! agent resumes it only while its programs match their pins; the user
//! resuming it in the app takes its programs as they are now and pins them
//! again, at the same revision. A changed recipe is a new draft that
//! replaces it. A watch is reached only through its own session, so
//! another session's watch ID is `NotFound`.
//!
//! Each action that finds its watch already as asked (pausing a paused
//! one, stopping an ended one, confirming or resuming one already running
//! its revision) is done and changes nothing.

use std::sync::MutexGuard;

use chasm_protocol::{
    Repeat, WatchEnd, WatchExecutable, WatchId, WatchKey, WatchKeyRule, WatchOutput, WatchPause,
    WatchProposal, WatchRev, WatchSource, WatchSpec, WatchTrigger,
};

use super::*;
use crate::watches::{pin, store};

/// The longest title, in characters: every live snapshot lists it.
const TITLE_MAX: usize = 200;
/// The longest brief, in bytes, and what matches, in characters: both go
/// to the checking model within its input budget, with the records.
const BRIEF_MAX: usize = 8 * 1024;
const MATCHES_MAX: usize = 500;
/// The longest model name, in characters: every live snapshot lists it.
const MODEL_MAX: usize = 200;
/// The longest proposal, as JSON: the watch's detail, with its runs and
/// findings, is sent in one frame.
const PROPOSAL_BYTES_MAX: usize = 1 << 20;
// A proposal within its cap can't ignore or seed more items than a watch
// remembers: the shortest entry, `{"source":"","id":""},`, is 23 bytes.
const _: () = assert!(PROPOSAL_BYTES_MAX / 23 < store::MAX_KEYS as usize);
/// The longest interval between checks.
const EVERY_MAX_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// What a watch action looked up before its transaction.
#[derive(Debug)]
pub(super) enum Checked {
    /// A proposal resolved in its session's profile.
    Resolved {
        profile: String,
        executables: Vec<Option<WatchExecutable>>,
        problems: Vec<String>,
    },
    /// A draft's stored spec, its proposal resolved again in its profile
    /// and stored as a new revision if that found other programs or
    /// problems; why, if so.
    Draft {
        spec: String,
        revised: Option<String>,
    },
    /// The stored spec and generation as they were checked, and its
    /// programs pinned as they are now ([`pin::repin`]), or why they can't
    /// be.
    Pins {
        spec: String,
        generation: i64,
        pins: Result<Vec<Option<WatchExecutable>>, String>,
    },
    /// Its session or watch wasn't there; deciding reads again.
    Nothing,
}

/// Resolves a proposal's programs, or checks a stored revision's pins,
/// outside the transaction: `db` is locked only to read, or to store a
/// draft's new revision ([`recheck`]). `judge_bin` is
/// the program run as every checking model, if one is set
/// ([`crate::watches::runner::watch_bin`]). Pins are checked only for
/// what deciding may start: an app's draft or a paused watch.
pub(super) fn prepare<'a>(
    db: impl Fn() -> MutexGuard<'a, Connection>,
    config: &chasm_config::Config,
    judge_bin: Option<std::ffi::OsString>,
    from_app: bool,
    action: &Action,
) -> rusqlite::Result<Result<Checked, Rejection>> {
    Ok(Ok(match action {
        Action::ProposeWatch {
            session, proposal, ..
        }
        | Action::ReviseWatch {
            session, proposal, ..
        } => {
            if let Err(reason) = validate(proposal) {
                return Ok(Err(Rejection::BadWatch { reason }));
            }
            let profile = profile_of(&db(), &session.to_string())?;
            match profile {
                Some(profile) => {
                    let (executables, problems) = resolve(config, judge_bin, &profile, proposal);
                    Checked::Resolved {
                        profile,
                        executables,
                        problems,
                    }
                }
                None => Checked::Nothing,
            }
        }
        Action::ConfirmWatch { session, watch, .. } | Action::ResumeWatch { session, watch } => {
            let row = owned(&db(), &session.to_string(), watch)?;
            let startable = match action {
                Action::ConfirmWatch { .. } => from_app.then_some("draft"),
                _ => Some("paused"),
            };
            match row {
                Some(row) if Some(row.state.as_str()) == startable => {
                    match store::parse_spec(&row.spec) {
                        Ok(spec) if row.state == "draft" => {
                            recheck(&db, watch, row.spec, spec, config, judge_bin)?
                        }
                        parsed => Checked::Pins {
                            pins: parsed.and_then(|spec| pin::repin(&spec)),
                            spec: row.spec,
                            generation: row.generation,
                        },
                    }
                }
                _ => Checked::Nothing,
            }
        }
        _ => Checked::Nothing,
    }))
}

/// Draft `watch`, stored as `text`, resolved again as confirming it would
/// run. Problems fixed or programs changed since its revision was made are
/// stored as a new revision, unless it changed meanwhile, so the user sees
/// and starts what would run, not what was found when it was proposed.
/// Written outside the action's transaction: confirming is then rejected
/// for the new revision, and a rejection keeps nothing it wrote.
fn recheck<'a>(
    db: impl Fn() -> MutexGuard<'a, Connection>,
    watch: &WatchId,
    text: String,
    spec: WatchSpec,
    config: &chasm_config::Config,
    judge_bin: Option<std::ffi::OsString>,
) -> rusqlite::Result<Checked> {
    // Resolved without the database: it reads and hashes programs.
    let (executables, problems) = resolve(config, judge_bin, &spec.profile, &spec.proposal);
    if executables == spec.executables && problems == spec.problems {
        return Ok(Checked::Draft {
            spec: text,
            revised: None,
        });
    }
    let Some(rev) = spec.rev.0.checked_add(1).map(WatchRev) else {
        return Ok(Checked::Draft {
            spec: text,
            revised: Some("it changed and has too many revisions to show it".into()),
        });
    };
    let found = if problems.is_empty() {
        "its programs changed".to_owned()
    } else {
        problems.join("; ")
    };
    let reason = format!("it was checked again as revision {}: {found}", rev.0);
    let new = json(&WatchSpec {
        rev,
        executables,
        problems,
        ..spec
    });
    let wrote = db().execute(
        "UPDATE watches SET spec = ?3 WHERE id = ?1 AND state = 'draft' AND spec = ?2",
        params![watch.0, text, new],
    )? > 0;
    Ok(Checked::Draft {
        spec: if wrote { new } else { text },
        revised: wrote.then_some(reason),
    })
}

/// `proposal`'s programs resolved in `profile`, with what keeps it from
/// starting.
fn resolve(
    config: &chasm_config::Config,
    judge_bin: Option<std::ffi::OsString>,
    profile: &str,
    proposal: &WatchProposal,
) -> (Vec<Option<WatchExecutable>>, Vec<String>) {
    let mut problems = Vec::new();
    if proposal.judged() && proposal.model.is_none() {
        problems.push("choose the model its checks run with".to_owned());
    }
    let env = crate::profile::Profile::resolve(config, profile).and_then(|p| {
        // As a check would find it.
        if let Some(model) = &proposal.model
            && let Err(reason) = crate::watches::runner::judge(&p, model, judge_bin)
        {
            problems.push(reason);
        }
        crate::watches::runner::lookup_env(&p)
    });
    if let Err(reason) = &env {
        problems.push(reason.clone());
    }
    // Sources often share a program: each is read once.
    let mut pinned = std::collections::HashMap::new();
    let executables = proposal
        .sources
        .iter()
        .map(|source| {
            let env = env.as_ref().ok()?;
            let program = &source.argv[0];
            pinned
                .entry(program)
                .or_insert_with(|| pin::resolve(program, env))
                .clone()
                .inspect_err(|reason| problems.push(format!("{}: {reason}", source.source)))
                .ok()
        })
        .collect();
    (executables, problems)
}

pub(super) fn decide(
    env: Env<'_>,
    fx: &mut Effects,
    prepared: Prepared,
    action: &Action,
) -> rusqlite::Result<ActResult> {
    let Env {
        tx, now, action_id, ..
    } = env;
    let from_app = prepared.from_app;
    let checked = match prepared.kind {
        Prep::Watch(checked) => *checked,
        _ => Ok(Checked::Nothing),
    };
    let checked = match checked {
        Ok(checked) => checked,
        Err(reason) => return Ok(rejected(reason)),
    };
    let result = match action {
        Action::ProposeWatch {
            session,
            proposal,
            replaces,
            from,
        } => propose(
            tx,
            *session,
            proposal,
            replaces.as_ref(),
            *from,
            checked,
            action_id,
            now,
        )?,
        Action::ReviseWatch {
            session,
            watch,
            base,
            proposal,
            from,
        } => revise(tx, *session, watch, *base, proposal, *from, checked)?,
        Action::ConfirmWatch {
            session,
            watch,
            rev,
        } => confirm(tx, *session, watch, *rev, from_app, checked, now)?,
        Action::PauseWatch { session, watch } => pause(tx, *session, watch, now)?,
        Action::ResumeWatch { session, watch } => {
            resume(tx, *session, watch, from_app, checked, now)?
        }
        Action::StopWatch { session, watch } => stop(tx, *session, watch, now)?,
        _ => unreachable!("routed to its own domain"),
    };
    // The session's live snapshot lists its watches, and the clock looks
    // again for the next check.
    if let Ok(Change::Changed) = result {
        fx.schedule = true;
    }
    Ok(match result {
        Ok(Change::Changed | Change::Unchanged) => done(),
        Ok(Change::Created(id, rev)) => {
            fx.schedule = true;
            ActResult::Done {
                created: Some(Created::Watch { id, rev }),
                draft_rev: None,
            }
        }
        Err(reason) => rejected(reason),
    })
}

/// What a watch action did.
enum Change {
    Created(WatchId, WatchRev),
    Changed,
    Unchanged,
}

type Decided = rusqlite::Result<Result<Change, Rejection>>;

fn bad(reason: impl Into<String>) -> Rejection {
    Rejection::BadWatch {
        reason: reason.into(),
    }
}

fn changed(rev: WatchRev, reason: impl Into<String>) -> Rejection {
    Rejection::WatchChanged {
        rev,
        reason: reason.into(),
    }
}

/// An agent proposes and revises only its own session's watches.
fn foreign(session: SessionId, from: Option<SessionId>) -> Option<Rejection> {
    from.filter(|from| *from != session)
        .map(|_| bad("an agent proposes watches only for its own session"))
}

#[allow(clippy::too_many_arguments, reason = "one action's fields")]
fn propose(
    tx: &Connection,
    session: SessionId,
    proposal: &WatchProposal,
    replaces: Option<&WatchId>,
    from: Option<SessionId>,
    checked: Checked,
    action_id: ActionId,
    now: i64,
) -> Decided {
    if let Some(reason) = foreign(session, from) {
        return Ok(Err(reason));
    }
    let id = session.to_string();
    let Some(profile) = profile_of(tx, &id)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    if disposition::is_archived(tx, &id)? {
        return Ok(Err(Rejection::Archived {}));
    }
    let Some((executables, problems)) = resolved(checked, &profile) else {
        return Ok(Err(profile_moved()));
    };
    if let Some(old) = replaces {
        match owned(tx, &id, old)?.map(|row| row.state) {
            None => return Ok(Err(Rejection::NotFound {})),
            Some(state) if state == "ended" => {
                return Ok(Err(bad(format!("watch {} has ended", old.0))));
            }
            Some(state) if state == "draft" => {
                return Ok(Err(bad(format!(
                    "watch {} hasn't started: stop it, or revise it instead",
                    old.0
                ))));
            }
            Some(_) => {}
        }
    }
    let spec = WatchSpec {
        rev: WatchRev(1),
        profile,
        proposal: proposal.clone(),
        executables,
        problems,
        replaces: replaces.cloned(),
    };
    let watch = new_id(tx, action_id)?;
    store::insert_draft(tx, &watch, &id, &json(&spec), now)?;
    Ok(Ok(Change::Created(WatchId(watch), spec.rev)))
}

fn revise(
    tx: &Connection,
    session: SessionId,
    watch: &WatchId,
    base: WatchRev,
    proposal: &WatchProposal,
    from: Option<SessionId>,
    checked: Checked,
) -> Decided {
    if let Some(reason) = foreign(session, from) {
        return Ok(Err(reason));
    }
    let id = session.to_string();
    if disposition::is_archived(tx, &id)? {
        return Ok(Err(Rejection::Archived {}));
    }
    let Some(row) = owned(tx, &id, watch)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    let current = spec_of(&row)?;
    match row.state.as_str() {
        "draft" => {}
        "ended" => return Ok(Err(bad("it has ended"))),
        _ => return Ok(Err(bad("it has started: propose a watch to replace it"))),
    }
    if base != current.rev {
        return Ok(Err(changed(current.rev, "it was revised since")));
    }
    let Some(profile) = profile_of(tx, &id)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    let Some((executables, problems)) = resolved(checked, &profile) else {
        return Ok(Err(profile_moved()));
    };
    let Some(rev) = current.rev.0.checked_add(1).map(WatchRev) else {
        return Ok(Err(bad("it has too many revisions")));
    };
    let spec = WatchSpec {
        rev,
        profile,
        proposal: proposal.clone(),
        executables,
        problems,
        replaces: current.replaces,
    };
    tx.execute(
        "UPDATE watches SET spec = ?2 WHERE id = ?1 AND state = 'draft'",
        params![watch.0, json(&spec)],
    )?;
    Ok(Ok(Change::Created(watch.clone(), rev)))
}

fn confirm(
    tx: &Connection,
    session: SessionId,
    watch: &WatchId,
    rev: WatchRev,
    from_app: bool,
    checked: Checked,
    now: i64,
) -> Decided {
    if !from_app {
        return Ok(Err(bad("only the user starts a watch, in the app")));
    }
    let id = session.to_string();
    if disposition::is_archived(tx, &id)? {
        return Ok(Err(Rejection::Archived {}));
    }
    let Some(row) = owned(tx, &id, watch)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    let spec = spec_of(&row)?;
    match row.state.as_str() {
        "draft" => {}
        "ended" => return Ok(Err(bad("it has ended"))),
        "paused" if spec.rev == rev => return Ok(Err(bad("it is paused: resume it"))),
        _ if spec.rev == rev => return Ok(Ok(Change::Unchanged)),
        _ => return Ok(Err(changed(spec.rev, "it started at another revision"))),
    }
    // Its programs and problems as of now ([`recheck`]): what they were
    // when it was proposed may be fixed since, or no longer hold.
    let revised = match checked {
        Checked::Draft {
            spec: seen,
            revised,
        } if seen == row.spec => revised,
        _ => {
            return Ok(Err(changed(
                spec.rev,
                "it changed while its programs were checked",
            )));
        }
    };
    // Never started at a revision made as it was confirmed, even the one
    // named: the user hasn't seen it.
    if let Some(reason) = revised {
        return Ok(Err(changed(spec.rev, reason)));
    }
    if rev != spec.rev {
        return Ok(Err(changed(spec.rev, "it was revised since")));
    }
    if let Some(reason) = moved(tx, &id, &spec)? {
        return Ok(Err(reason));
    }
    if !spec.problems.is_empty() {
        return Ok(Err(bad(spec.problems.join("; "))));
    }
    if let Some(old) = &spec.replaces {
        match owned(tx, &id, old)? {
            Some(old_row) if old_row.state == "ended" => {
                if let Some(WatchEnd::Replaced { by }) = old_row.end()
                    && by != *watch
                {
                    return Ok(Err(bad(format!(
                        "watch {} was already replaced by {}",
                        old.0, by.0
                    ))));
                }
            }
            Some(_) => {
                store::end(tx, &old.0, &WatchEnd::Replaced { by: watch.clone() }, now)?;
            }
            None => {}
        }
    }
    if !store::activate(tx, &watch.0, now)? {
        return Ok(Err(bad("it isn't a draft")));
    }
    Ok(Ok(Change::Changed))
}

fn pause(tx: &Connection, session: SessionId, watch: &WatchId, now: i64) -> Decided {
    let Some(row) = owned(tx, &session.to_string(), watch)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    Ok(match row.state.as_str() {
        "active" => {
            store::pause(tx, &watch.0, &WatchPause::User {}, now)?;
            Ok(Change::Changed)
        }
        // Its own reason, which says more than the user's, stands.
        "paused" => Ok(Change::Unchanged),
        "draft" => Err(bad("it hasn't started")),
        _ => Err(bad("it has ended")),
    })
}

fn resume(
    tx: &Connection,
    session: SessionId,
    watch: &WatchId,
    from_app: bool,
    checked: Checked,
    now: i64,
) -> Decided {
    let id = session.to_string();
    if disposition::is_archived(tx, &id)? {
        return Ok(Err(Rejection::Archived {}));
    }
    let Some(row) = owned(tx, &id, watch)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    match row.state.as_str() {
        "paused" => {}
        "active" => return Ok(Ok(Change::Unchanged)),
        "draft" => return Ok(Err(bad("it hasn't started: the user starts it in the app"))),
        _ => return Ok(Err(bad("it has ended"))),
    }
    let spec = spec_of(&row)?;
    if row.expires_ms.is_some_and(|at| at <= now) {
        return Ok(Err(bad("it has expired")));
    }
    if spec
        .proposal
        .max_runs
        .is_some_and(|max| row.attempts >= max)
    {
        return Ok(Err(bad("it has run all its checks")));
    }
    if let Some(reason) = moved(tx, &id, &spec)? {
        return Ok(Err(reason));
    }
    let executables = match pins(checked, &row, &spec, from_app) {
        Ok(executables) => executables,
        Err(reason) => return Ok(Err(reason)),
    };
    if executables != spec.executables {
        let spec = WatchSpec {
            executables,
            ..spec
        };
        tx.execute(
            "UPDATE watches SET spec = ?2 WHERE id = ?1",
            params![watch.0, json(&spec)],
        )?;
    }
    store::resume(tx, &watch.0, now)?;
    Ok(Ok(Change::Changed))
}

fn stop(tx: &Connection, session: SessionId, watch: &WatchId, now: i64) -> Decided {
    let Some(row) = owned(tx, &session.to_string(), watch)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    let why = match row.state.as_str() {
        "ended" => return Ok(Ok(Change::Unchanged)),
        "draft" => WatchEnd::Discarded {},
        _ => WatchEnd::Stopped {},
    };
    store::end(tx, &watch.0, &why, now)?;
    Ok(Ok(Change::Changed))
}

/// A watch as its session holds it.
struct Owned {
    state: String,
    spec: String,
    generation: i64,
    reason: Option<String>,
    expires_ms: Option<i64>,
    attempts: u32,
}

impl Owned {
    fn end(&self) -> Option<WatchEnd> {
        serde_json::from_str(self.reason.as_deref()?).ok()
    }
}

/// `session`'s watch `watch`, if it is the session's.
fn owned(db: &Connection, session: &str, watch: &WatchId) -> rusqlite::Result<Option<Owned>> {
    db.query_row(
        "SELECT state, spec, reason, expires_ms, attempts, generation FROM watches \
         WHERE id = ?1 AND session = ?2",
        [watch.0.as_str(), session],
        |r| {
            Ok(Owned {
                state: r.get(0)?,
                spec: r.get(1)?,
                reason: r.get(2)?,
                expires_ms: r.get(3)?,
                attempts: r.get(4)?,
                generation: r.get(5)?,
            })
        },
    )
    .optional()
}

fn spec_of(row: &Owned) -> rusqlite::Result<WatchSpec> {
    store::parse_spec(&row.spec).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))
}

/// The profile `session` is in, if it exists.
fn profile_of(db: &Connection, session: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT profile_id FROM sessions WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )
    .optional()
}

/// The programs and problems `checked` resolved, if in `profile`.
fn resolved(
    checked: Checked,
    profile: &str,
) -> Option<(Vec<Option<WatchExecutable>>, Vec<String>)> {
    match checked {
        Checked::Resolved {
            profile: p,
            executables,
            problems,
        } if p == profile => Some((executables, problems)),
        _ => None,
    }
}

/// The session moved to another profile while its proposal was resolved.
/// Not stored, so sending it again resolves it anew.
fn profile_moved() -> Rejection {
    Rejection::Internal {
        message: "the session's profile changed while its watch was resolved; try again".into(),
    }
}

/// Why `spec` can't run for `session` now that the session is in another
/// profile, if it is.
fn moved(tx: &Connection, session: &str, spec: &WatchSpec) -> rusqlite::Result<Option<Rejection>> {
    Ok(match profile_of(tx, session)? {
        Some(profile) if profile == spec.profile => None,
        Some(profile) => Some(changed(
            spec.rev,
            format!(
                "its session moved from the {} profile to {profile}",
                spec.profile
            ),
        )),
        None => Some(Rejection::NotFound {}),
    })
}

/// The programs `spec`, stored as `row`, resumes with on what `checked`
/// found of them: as pinned, or for the user, as they are now.
fn pins(
    checked: Checked,
    row: &Owned,
    spec: &WatchSpec,
    from_app: bool,
) -> Result<Vec<Option<WatchExecutable>>, Rejection> {
    let now = match checked {
        Checked::Pins {
            spec: seen,
            generation,
            pins,
        } if seen == row.spec && generation == row.generation => {
            pins.map_err(|reason| changed(spec.rev, reason))?
        }
        // A pause or resume since, even one that left the spec as it was,
        // makes what was checked stale.
        Checked::Pins { spec: seen, .. } if seen == row.spec => {
            return Err(changed(
                spec.rev,
                "it was paused or resumed meanwhile; try again",
            ));
        }
        _ => {
            return Err(changed(
                spec.rev,
                "it changed while its programs were checked",
            ));
        }
    };
    let moved = spec
        .executables
        .iter()
        .zip(&now)
        .find(|(was, is)| was != is);
    if let Some((Some(exe), _)) = moved
        && !from_app
    {
        return Err(changed(
            spec.rev,
            format!(
                "{} changed since it was reviewed: the user resumes it in the app",
                exe.path
            ),
        ));
    }
    Ok(now)
}

/// A new watch ID: short enough to type, from the random end of a ULID,
/// the action's first.
fn new_id(tx: &Connection, action_id: ActionId) -> rusqlite::Result<String> {
    let short = |u: ulid::Ulid| u.to_string()[20..].to_ascii_lowercase();
    let mut id = short(action_id.0);
    while tx
        .query_row("SELECT 1 FROM watches WHERE id = ?1", [&id], |_| Ok(()))
        .optional()?
        .is_some()
    {
        id = short(ulid::Ulid::generate());
    }
    Ok(id)
}

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("a watch spec encodes")
}

/// Whether `pointer` is a JSON pointer: empty, or `/`-separated tokens
/// whose `~` escapes are `~0` or `~1`.
fn is_pointer(pointer: &str) -> bool {
    (pointer.is_empty() || pointer.starts_with('/'))
        && pointer
            .split('~')
            .skip(1)
            .all(|rest| rest.starts_with(['0', '1']))
}

/// Whether an item key or its part can be read from a scan: what
/// [`crate::watches::observations`] takes.
fn usable_key(key: &str) -> bool {
    !key.trim().is_empty()
        && key.len() <= crate::watches::observations::MAX_KEY
        && !key.chars().any(char::is_control)
}

fn check(ok: bool, reason: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(reason()) }
}

fn text(what: &str, value: &str, max_chars: usize) -> Result<(), String> {
    check(!value.trim().is_empty(), || format!("{what} is empty"))?;
    check(value.chars().count() <= max_chars, || {
        format!("{what} is longer than {max_chars} characters")
    })
}

/// Why chasmd can't take `p` at all, as opposed to the problems a review
/// can fix.
fn validate(p: &WatchProposal) -> Result<(), String> {
    check(
        chasm_protocol::wire::json_len(p).is_ok_and(|n| n <= PROPOSAL_BYTES_MAX),
        || format!("it is longer than {PROPOSAL_BYTES_MAX} bytes"),
    )?;
    text("the title", &p.title, TITLE_MAX)?;
    check(p.brief.len() <= BRIEF_MAX, || {
        format!("the brief is longer than {BRIEF_MAX} bytes")
    })?;
    if p.judged() {
        check(!p.brief.trim().is_empty(), || "the brief is empty".into())?;
        text("what matches", &p.matches, MATCHES_MAX)?;
    } else {
        // Every record qualifies: nothing for a model to judge.
        check(p.model.is_none(), || {
            "a model judges records against what matches: say what matches, or drop the model"
                .into()
        })?;
        check(p.trigger != (WatchTrigger::Crossing {}), || {
            "a crossing needs a model to judge when an item stops and starts qualifying".into()
        })?;
    }
    match &p.repeat {
        Repeat::Every { every_ms } => check((60_000..=EVERY_MAX_MS).contains(every_ms), || {
            "checks are from a minute to 30 days apart".into()
        })?,
        // Five fields name minutes at the finest: never more than one
        // check a minute.
        Repeat::Cron { cron } => {
            chasm_protocol::parse_cron(cron)?;
        }
    }
    check(!p.sources.is_empty(), || "it has no sources".into())?;
    for s in &p.sources {
        check(!s.source.trim().is_empty(), || {
            "a source's name is empty".into()
        })?;
        let name = &s.source;
        check(usable_key(name), || {
            format!("the source name {name:?} is unusable")
        })?;
        let Some(program) = s.argv.first() else {
            return Err(format!("{name} runs no program"));
        };
        check(!s.argv.iter().any(|a| a.contains('\0')), || {
            format!("{name}'s arguments contain a NUL")
        })?;
        check(
            pin::is_bare(program) || std::path::Path::new(program).is_absolute(),
            || format!("{name}'s program {program:?} is neither a name nor an absolute path"),
        )?;
        if s.output == (WatchOutput::Text {}) {
            // Its one record is its whole output, which has no fields.
            check(
                matches!(s.key, WatchKeyRule::Constant { .. })
                    && s.records.is_empty()
                    && s.link.is_none()
                    && s.fields.is_empty(),
                || {
                    format!(
                        "{name} prints text, its one record: give it a constant key and no \
                         records, link or fields"
                    )
                },
            )?;
        }
        let mut pointers = vec![("records", &s.records)];
        if let WatchKeyRule::Pointer { pointer } = &s.key {
            pointers.push(("key", pointer));
        }
        if let WatchKeyRule::Constant { key } = &s.key {
            check(usable_key(key), || {
                format!("{name}'s constant key is unusable")
            })?;
        }
        if let Some(link) = &s.link {
            pointers.push(("link", link));
        }
        // A record's fields, named by their pointers, go to the model.
        let input = crate::watches::observations::INPUT_BYTES;
        check(
            s.fields.iter().map(String::len).sum::<usize>() <= input,
            || format!("{name}'s fields are longer than the model's {input}-byte input"),
        )?;
        pointers.extend(s.fields.iter().map(|f| ("field", f)));
        for (what, pointer) in pointers {
            check(is_pointer(pointer), || {
                format!("{name}'s {what} {pointer:?} is not a JSON pointer")
            })?;
        }
        check(!s.coverage.trim().is_empty(), || {
            format!("{name}'s coverage is empty")
        })?;
    }
    // A constant key is a source's only item. Ignored, it never alerts.
    let constant = |s: &WatchSource| match &s.key {
        WatchKeyRule::Constant { key } => Some(WatchKey {
            source: s.source.clone(),
            id: key.clone(),
        }),
        WatchKeyRule::Pointer { .. } => None,
    };
    check(
        p.sources
            .iter()
            .any(|s| constant(s).is_none_or(|k| !p.ignore.contains(&k))),
        || "every source's constant key is ignored".into(),
    )?;
    // Under `New`, a seeded constant key is never new, nor one a text
    // source has in the first scan, recorded silently unless complete seeds
    // stand for it. Only constant keys, fewer than a watch remembers, so
    // none is forgotten. A JSON source may be empty at first.
    let in_first_scan = |k: &WatchKey| {
        !p.seeds_complete
            && p.sources
                .iter()
                .any(|s| s.output == (WatchOutput::Text {}) && constant(s).as_ref() == Some(k))
    };
    check(
        p.trigger != (WatchTrigger::New {})
            || p.sources.iter().any(|s| {
                constant(s).is_none_or(|k| {
                    !p.ignore.contains(&k)
                        && !p.seeds.iter().any(|seed| seed.key == k)
                        && !in_first_scan(&k)
                })
            }),
        || {
            "under New, no source can bring a new item: each constant key is seeded, or a text \
             source's, seen on the silent first scan; use Changed or FirstQualifying, or drop \
             the seed"
                .into()
        },
    )?;
    // `Changed` compares content without the link, so content that is only
    // the link never changes.
    check(
        p.trigger != (WatchTrigger::Changed {})
            || p.sources.iter().any(|s| {
                s.fields.is_empty() || s.fields.iter().any(|f| Some(f) != s.link.as_ref())
            }),
        || {
            "Changed ignores the link, and every source's fields are only its link: name the \
             fields that change, or omit fields to compare whole records"
                .into()
        },
    )?;
    if let Some(model) = &p.model {
        text("the model", &model.model, MODEL_MAX)?;
    }
    for key in p.ignore.iter().chain(p.seeds.iter().map(|s| &s.key)) {
        check(usable_key(&key.source) && usable_key(&key.id), || {
            format!("the key {}:{} is unusable", key.source, key.id)
        })?;
    }
    let mut seeds = std::collections::HashMap::new();
    for seed in &p.seeds {
        if let Some(last) = seeds.insert(&seed.key, seed.last)
            && last != seed.last
        {
            return Err(format!(
                "{}:{} is seeded twice, differently",
                seed.key.source, seed.key.id
            ));
        }
    }
    check(p.max_runs != Some(0), || "max_runs is 0".into())?;
    // One run is one scan, which alerts only on what earlier knowledge
    // allows: no earlier content for `Changed`, a no for `Crossing` only
    // from a seed, and a silent first scan for `New` unless complete seeds
    // stand for it.
    check(
        p.max_runs != Some(1)
            || match p.trigger {
                WatchTrigger::FirstQualifying {} => true,
                WatchTrigger::New {} => p.seeds_complete,
                WatchTrigger::Crossing {} => p.seeds.iter().any(|s| s.last == Some(false)),
                WatchTrigger::Changed {} => false,
            },
        || {
            "its one run can't alert under this trigger: allow more runs, or use FirstQualifying"
                .into()
        },
    )?;
    check(
        p.expires_in_ms
            .is_none_or(|ms| ms > 0 && i64::try_from(ms).is_ok()),
        || "expires_in_ms is out of range".into(),
    )?;
    let l = &p.limits;
    let within = |what: &str, value: Option<u64>, max: u64| {
        check(value.is_none_or(|v| (1..=max).contains(&v)), || {
            format!("{what} is from 1 to chasmd's {max}")
        })
    };
    within(
        "deadline_ms",
        l.deadline_ms,
        crate::watches::runner::DEADLINE.as_millis() as u64,
    )?;
    within(
        "output_bytes",
        l.output_bytes.map(u64::from),
        crate::watches::runner::OUTPUT_BYTES as u64,
    )?;
    within(
        "input_bytes",
        l.input_bytes.map(u64::from),
        crate::watches::observations::INPUT_BYTES as u64,
    )?;
    within(
        "reply_bytes",
        l.reply_bytes.map(u64::from),
        crate::watches::observations::REPLY_BYTES as u64,
    )?;
    for caveat in &p.caveats {
        check(!caveat.trim().is_empty(), || "a caveat is empty".into())?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::watches::pin::tests::program;
    use chasm_protocol::{
        WatchKey, WatchKeyRule, WatchLifetime, WatchLimits, WatchModel, WatchSeed, WatchSource,
        WatchTrigger,
    };

    struct Fixture {
        _dir: tempfile::TempDir,
        db: std::sync::Mutex<Connection>,
        bin: std::path::PathBuf,
        session: SessionId,
        config: chasm_config::Config,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let session = SessionId(ulid::Ulid::generate());
        insert_session(&db, session, "default", "/", Harness::Claude, false, 0).unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        program(&bin, "feed", "#!/bin/sh\necho '{}'\n");
        Fixture {
            _dir: dir,
            db: std::sync::Mutex::new(db),
            bin,
            session,
            config: chasm_config::Config::default(),
        }
    }

    fn proposal(program: &str) -> WatchProposal {
        WatchProposal {
            title: "Crash reports · cli".into(),
            brief: "Only crashes on startup.".into(),
            matches: "The issue reports a crash".into(),
            trigger: WatchTrigger::New {},
            lifetime: WatchLifetime::Ongoing {},
            repeat: chasm_protocol::Repeat::Every { every_ms: 900_000 },
            sources: vec![WatchSource {
                source: "issues".into(),
                argv: vec![program.into(), "search".into()],
                output: Default::default(),
                records: "/data/results".into(),
                key: WatchKeyRule::Pointer {
                    pointer: "/issue_id".into(),
                },
                link: Some("/url".into()),
                fields: vec![],
                coverage: "newest 30 results".into(),
            }],
            model: Some(WatchModel {
                harness: Harness::Claude,
                model: "haiku".into(),
            }),
            ignore: vec![],
            seeds: vec![],
            seeds_complete: false,
            max_runs: None,
            expires_in_ms: None,
            limits: WatchLimits::default(),
            caveats: vec![],
        }
    }

    impl Fixture {
        fn feed(&self) -> String {
            self.bin.join("feed").display().to_string()
        }

        /// Prepares and decides `action` as chasmd does, from the app or
        /// not.
        fn act(&self, action: Action, from_app: bool) -> ActResult {
            let checked = self.prepare(&action, from_app);
            self.decide(action, from_app, checked)
        }

        /// What chasmd looks up for `action` before deciding it.
        fn prepare(&self, action: &Action, from_app: bool) -> Result<Checked, Rejection> {
            // The fixture's lookup program stands in for the checking model.
            let judge = Some(self.feed().into());
            prepare(
                || self.db.lock().unwrap(),
                &self.config,
                judge,
                from_app,
                action,
            )
            .unwrap()
        }

        /// Decides `action` on what was looked up for it.
        fn decide(
            &self,
            action: Action,
            from_app: bool,
            checked: Result<Checked, Rejection>,
        ) -> ActResult {
            let prepared = Prepared {
                from_app,
                kind: Prep::Watch(Box::new(checked)),
                ..Prepared::default()
            };
            let db = self.db.lock().unwrap();
            super::super::decide(
                &db,
                Ctx {
                    st: &State::default(),
                    worktree_ops: &crate::worktree::Running::default(),
                    steps: &crate::rewind::Steps::default(),
                    close_evidence: None,
                },
                ActionId(ulid::Ulid::generate()),
                &action,
                None,
                prepared,
                &mut Effects::default(),
            )
            .unwrap()
        }

        fn propose(&self, proposal: WatchProposal) -> (WatchId, WatchRev) {
            match self.act(
                Action::ProposeWatch {
                    session: self.session,
                    proposal: Box::new(proposal),
                    replaces: None,
                    from: Some(self.session),
                },
                false,
            ) {
                ActResult::Done {
                    created: Some(Created::Watch { id, rev }),
                    ..
                } => (id, rev),
                other => panic!("{other:?}"),
            }
        }

        fn confirm(&self, watch: &WatchId, rev: WatchRev, from_app: bool) -> ActResult {
            self.act(
                Action::ConfirmWatch {
                    session: self.session,
                    watch: watch.clone(),
                    rev,
                },
                from_app,
            )
        }

        fn state(&self, watch: &WatchId) -> String {
            self.db
                .lock()
                .unwrap()
                .query_row("SELECT state FROM watches WHERE id = ?1", [&watch.0], |r| {
                    r.get(0)
                })
                .unwrap()
        }

        fn spec(&self, watch: &WatchId) -> WatchSpec {
            let text: String = self
                .db
                .lock()
                .unwrap()
                .query_row("SELECT spec FROM watches WHERE id = ?1", [&watch.0], |r| {
                    r.get(0)
                })
                .unwrap();
            store::parse_spec(&text).unwrap()
        }

        /// `action` on `watch` from an agent.
        fn simple(&self, action: fn(SessionId, WatchId) -> Action, watch: &WatchId) -> ActResult {
            self.act(action(self.session, watch.clone()), false)
        }

        /// `action` on `watch` from the app.
        fn by_user(&self, action: fn(SessionId, WatchId) -> Action, watch: &WatchId) -> ActResult {
            self.act(action(self.session, watch.clone()), true)
        }
    }

    fn pause_of(session: SessionId, watch: WatchId) -> Action {
        Action::PauseWatch { session, watch }
    }
    fn resume_of(session: SessionId, watch: WatchId) -> Action {
        Action::ResumeWatch { session, watch }
    }
    fn stop_of(session: SessionId, watch: WatchId) -> Action {
        Action::StopWatch { session, watch }
    }

    fn rejection(result: ActResult) -> Rejection {
        match result {
            ActResult::Rejected { reason } => reason,
            other => panic!("not rejected: {other:?}"),
        }
    }

    #[test]
    fn a_proposal_pins_its_program_in_the_sessions_profile() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        assert_eq!(rev, WatchRev(1));
        assert_eq!(f.state(&watch), "draft");
        let spec = f.spec(&watch);
        assert_eq!(spec.profile, "default");
        assert!(spec.problems.is_empty(), "{:?}", spec.problems);
        let exe = spec.executables[0].as_ref().unwrap();
        assert_eq!(exe.path, f.feed());
        assert_eq!(exe.sha256, pin::hash(&f.bin.join("feed")).unwrap());
        // The proposal is kept as written.
        assert_eq!(spec.proposal.sources[0].argv[0], f.feed());
    }

    #[test]
    fn an_agent_cannot_start_its_own_draft() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        assert!(matches!(
            rejection(f.confirm(&watch, rev, false)),
            Rejection::BadWatch { .. }
        ));
        assert!(matches!(
            rejection(f.simple(resume_of, &watch)),
            Rejection::BadWatch { .. }
        ));
        assert_eq!(f.state(&watch), "draft");
        assert_eq!(f.confirm(&watch, rev, true), done());
        assert_eq!(f.state(&watch), "active");
        // Confirming it again changes nothing.
        assert_eq!(f.confirm(&watch, rev, true), done());
    }

    #[test]
    fn a_changed_program_needs_review_again() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        program(&f.bin, "feed", "#!/bin/sh\necho changed\n");
        // Confirming pins the program as it is now, as a new revision for
        // review, and doesn't start it.
        let reason = rejection(f.confirm(&watch, rev, true));
        assert!(
            matches!(&reason, Rejection::WatchChanged { rev: WatchRev(2), reason } if reason.contains("checked again as revision 2")),
            "{reason:?}"
        );
        assert_eq!(f.state(&watch), "draft");
        let spec = f.spec(&watch);
        assert_eq!(spec.rev, WatchRev(2));
        assert_eq!(
            spec.executables[0].as_ref().unwrap().sha256,
            pin::hash(&f.bin.join("feed")).unwrap()
        );
        // The old revision is no longer the one to confirm.
        assert!(matches!(
            rejection(f.confirm(&watch, rev, true)),
            Rejection::WatchChanged {
                rev: WatchRev(2),
                ..
            }
        ));
        assert_eq!(f.spec(&watch).rev, WatchRev(2));
        let rev2 = WatchRev(2);
        assert_eq!(f.confirm(&watch, rev2, true), done());

        // A program that changes while the watch is paused keeps it paused
        // for an agent; the user resuming it pins it again, at the same
        // revision.
        assert_eq!(f.simple(pause_of, &watch), done());
        program(&f.bin, "feed", "#!/bin/sh\necho again\n");
        let reason = rejection(f.simple(resume_of, &watch));
        assert!(
            matches!(&reason, Rejection::WatchChanged { reason, .. } if reason.contains("the user resumes it")),
            "{reason:?}"
        );
        assert_eq!(f.state(&watch), "paused");
        assert_eq!(f.by_user(resume_of, &watch), done());
        assert_eq!(f.state(&watch), "active");
        let spec = f.spec(&watch);
        assert_eq!(spec.rev, rev2);
        assert_eq!(
            spec.executables[0].as_ref().unwrap().sha256,
            pin::hash(&f.bin.join("feed")).unwrap()
        );
        assert_eq!(pin::repin(&spec), Ok(spec.executables.clone()));
        // A program gone can't be pinned again.
        assert_eq!(f.simple(pause_of, &watch), done());
        std::fs::remove_file(f.bin.join("feed")).unwrap();
        assert!(matches!(
            rejection(f.by_user(resume_of, &watch)),
            Rejection::WatchChanged { .. }
        ));
        assert_eq!(f.state(&watch), "paused");
        program(&f.bin, "feed", "#!/bin/sh\necho again\n");
        // A started watch isn't revised.
        let revised = f.act(
            Action::ReviseWatch {
                session: f.session,
                watch: watch.clone(),
                base: rev2,
                proposal: Box::new(proposal(&f.feed())),
                from: None,
            },
            false,
        );
        assert!(matches!(rejection(revised), Rejection::BadWatch { .. }));
    }

    /// A resume looked up before another resume and a pause doesn't start
    /// the watch the user paused since, even with the same pins.
    #[test]
    fn a_resume_overtaken_by_a_pause_is_refused() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        assert_eq!(f.confirm(&watch, rev, true), done());
        assert_eq!(f.simple(pause_of, &watch), done());
        let stale = resume_of(f.session, watch.clone());
        let checked = f.prepare(&stale, true);
        assert_eq!(f.by_user(resume_of, &watch), done());
        assert_eq!(f.by_user(pause_of, &watch), done());
        let spec = f.spec(&watch);
        let reason = rejection(f.decide(stale, true, checked));
        assert!(
            matches!(&reason, Rejection::WatchChanged { reason, .. } if reason.contains("paused or resumed")),
            "{reason:?}"
        );
        assert_eq!(f.state(&watch), "paused");
        assert_eq!(f.spec(&watch), spec);
        // Looked up again, it resumes.
        assert_eq!(f.by_user(resume_of, &watch), done());
        assert_eq!(f.state(&watch), "active");
    }

    #[test]
    fn a_draft_with_problems_waits_for_review() {
        let f = fixture();
        let mut p = proposal("no-such-lookup");
        p.model = None;
        let (watch, rev) = f.propose(p);
        let spec = f.spec(&watch);
        assert_eq!(spec.executables, vec![None]);
        assert_eq!(spec.problems.len(), 2, "{:?}", spec.problems);
        assert!(matches!(
            rejection(f.confirm(&watch, rev, true)),
            Rejection::BadWatch { .. }
        ));
        assert_eq!(f.state(&watch), "draft");
        // Problems that still hold make no new revision.
        assert_eq!(f.spec(&watch).rev, rev);
    }

    #[test]
    fn a_codex_or_pi_model_checks_too() {
        let f = fixture();
        for harness in [Harness::Codex, Harness::Pi] {
            let mut p = proposal(&f.feed());
            p.model = Some(WatchModel {
                harness,
                model: "gpt-6.3-astra".into(),
            });
            let (watch, _) = f.propose(p);
            assert_eq!(f.spec(&watch).problems, [] as [String; 0], "{harness:?}");
        }
        let mut p = proposal(&f.feed());
        p.model = Some(WatchModel {
            harness: Harness::Agy,
            model: "gemini-4-neon".into(),
        });
        let (watch, _) = f.propose(p);
        assert_eq!(f.spec(&watch).problems.len(), 1);
    }

    /// Naming the revision a confirm is about to make doesn't start it
    /// unseen.
    #[test]
    fn a_revision_made_while_confirming_is_never_started_by_it() {
        let f = fixture();
        let (watch, _) = f.propose(proposal(&f.feed()));
        program(&f.bin, "feed", "#!/bin/sh\necho changed\n");
        assert!(matches!(
            rejection(f.confirm(&watch, WatchRev(2), true)),
            Rejection::WatchChanged {
                rev: WatchRev(2),
                ..
            }
        ));
        assert_eq!(f.state(&watch), "draft");
        assert_eq!(f.confirm(&watch, WatchRev(2), true), done());
    }

    #[test]
    fn a_problem_fixed_since_the_proposal_shows_as_a_new_revision() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.bin.join("later").display().to_string()));
        let spec = f.spec(&watch);
        assert_eq!(spec.problems.len(), 1, "{:?}", spec.problems);
        // The program is installed after the draft was proposed.
        program(&f.bin, "later", "#!/bin/sh\necho '{}'\n");
        let reason = rejection(f.confirm(&watch, rev, true));
        assert!(
            matches!(
                reason,
                Rejection::WatchChanged {
                    rev: WatchRev(2),
                    ..
                }
            ),
            "{reason:?}"
        );
        let spec = f.spec(&watch);
        assert!(spec.problems.is_empty(), "{:?}", spec.problems);
        assert!(spec.executables[0].is_some());
        assert_eq!(f.state(&watch), "draft");
        assert_eq!(f.confirm(&watch, WatchRev(2), true), done());
        assert_eq!(f.state(&watch), "active");
    }

    #[test]
    fn a_problem_found_since_the_proposal_shows_as_a_new_revision() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        std::fs::remove_file(f.bin.join("feed")).unwrap();
        let reason = rejection(f.confirm(&watch, rev, true));
        assert!(
            matches!(&reason, Rejection::WatchChanged { rev: WatchRev(2), reason } if reason.contains("not an executable")),
            "{reason:?}"
        );
        assert!(!f.spec(&watch).problems.is_empty());
        assert!(matches!(
            rejection(f.confirm(&watch, WatchRev(2), true)),
            Rejection::BadWatch { .. }
        ));
        assert_eq!(f.state(&watch), "draft");
    }

    #[test]
    fn another_sessions_agent_or_profile_is_refused() {
        let f = fixture();
        let other = SessionId(ulid::Ulid::generate());
        {
            let db = f.db.lock().unwrap();
            insert_session(&db, other, "default", "/", Harness::Claude, false, 0).unwrap();
        }
        let foreign = f.act(
            Action::ProposeWatch {
                session: f.session,
                proposal: Box::new(proposal(&f.feed())),
                replaces: None,
                from: Some(other),
            },
            false,
        );
        assert!(matches!(rejection(foreign), Rejection::BadWatch { .. }));
        let (watch, rev) = f.propose(proposal(&f.feed()));
        // Through another session, it isn't there.
        for action in [
            Action::ConfirmWatch {
                session: other,
                watch: watch.clone(),
                rev,
            },
            pause_of(other, watch.clone()),
            resume_of(other, watch.clone()),
            stop_of(other, watch.clone()),
        ] {
            assert_eq!(rejection(f.act(action, true)), Rejection::NotFound {});
        }
        assert_eq!(f.state(&watch), "draft");
        // Its session moved to another profile since it was resolved.
        f.db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET profile_id = 'work' WHERE session_id = ?1",
                [f.session.to_string()],
            )
            .unwrap();
        let reason = rejection(f.confirm(&watch, rev, true));
        assert!(
            matches!(&reason, Rejection::WatchChanged { reason, .. } if reason.contains("profile")),
            "{reason:?}"
        );
        assert_eq!(f.state(&watch), "draft");
    }

    #[test]
    fn lifecycle_actions_are_idempotent() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        assert!(matches!(
            rejection(f.simple(pause_of, &watch)),
            Rejection::BadWatch { .. }
        ));
        f.confirm(&watch, rev, true);
        assert_eq!(f.simple(pause_of, &watch), done());
        assert_eq!(f.simple(pause_of, &watch), done());
        assert_eq!(f.state(&watch), "paused");
        // Confirming a paused watch doesn't pass for starting it.
        assert!(matches!(
            rejection(f.confirm(&watch, rev, true)),
            Rejection::BadWatch { .. }
        ));
        // An agent resumes a watch the user paused too.
        assert_eq!(f.simple(resume_of, &watch), done());
        assert_eq!(f.state(&watch), "active");
        assert_eq!(f.simple(pause_of, &watch), done());
        assert_eq!(f.by_user(resume_of, &watch), done());
        assert_eq!(f.by_user(resume_of, &watch), done());
        assert_eq!(f.simple(resume_of, &watch), done());
        assert_eq!(f.state(&watch), "active");
        assert_eq!(f.simple(stop_of, &watch), done());
        assert_eq!(f.simple(stop_of, &watch), done());
        assert_eq!(f.state(&watch), "ended");
        assert!(matches!(
            rejection(f.simple(resume_of, &watch)),
            Rejection::BadWatch { .. }
        ));
        // A stopped draft is discarded.
        let (draft, _) = f.propose(proposal(&f.feed()));
        f.simple(stop_of, &draft);
        let reason: String =
            f.db.lock()
                .unwrap()
                .query_row(
                    "SELECT reason FROM watches WHERE id = ?1",
                    [&draft.0],
                    |r| r.get(0),
                )
                .unwrap();
        assert_eq!(
            serde_json::from_str::<WatchEnd>(&reason).unwrap(),
            WatchEnd::Discarded {}
        );
    }

    #[test]
    fn confirming_a_replacement_ends_the_watch_it_replaces() {
        let f = fixture();
        let (old, rev) = f.propose(proposal(&f.feed()));
        f.confirm(&old, rev, true);
        let created = f.act(
            Action::ProposeWatch {
                session: f.session,
                proposal: Box::new(proposal(&f.feed())),
                replaces: Some(old.clone()),
                from: None,
            },
            false,
        );
        let ActResult::Done {
            created: Some(Created::Watch { id: new, rev }),
            ..
        } = created
        else {
            panic!("{created:?}")
        };
        assert_eq!(f.spec(&new).replaces, Some(old.clone()));
        assert_eq!(f.state(&old), "active");
        assert_eq!(f.confirm(&new, rev, true), done());
        assert_eq!(f.state(&old), "ended");
        assert_eq!(f.state(&new), "active");
        // A second replacement of the same watch can't start as well.
        let other = f.act(
            Action::ProposeWatch {
                session: f.session,
                proposal: Box::new(proposal(&f.feed())),
                replaces: Some(old.clone()),
                from: None,
            },
            false,
        );
        assert!(matches!(rejection(other), Rejection::BadWatch { .. }));
        // Nor is a draft replaced: it would leave what it replaces running.
        let (draft, _) = f.propose(proposal(&f.feed()));
        let chained = f.act(
            Action::ProposeWatch {
                session: f.session,
                proposal: Box::new(proposal(&f.feed())),
                replaces: Some(draft),
                from: None,
            },
            false,
        );
        assert!(matches!(rejection(chained), Rejection::BadWatch { .. }));
    }

    #[test]
    fn a_watch_failing_or_out_of_time_resumes_only_if_it_can_run() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        f.confirm(&watch, rev, true);
        let fail = WatchPause::Failures {
            count: 3,
            last: "exit 1".into(),
        };
        store::pause(&f.db.lock().unwrap(), &watch.0, &fail, 1).unwrap();
        // An agent may retry a watch chasmd paused.
        assert_eq!(f.simple(resume_of, &watch), done());
        store::pause(&f.db.lock().unwrap(), &watch.0, &fail, 1).unwrap();
        f.db.lock()
            .unwrap()
            .execute(
                "UPDATE watches SET expires_ms = 1 WHERE id = ?1",
                [&watch.0],
            )
            .unwrap();
        let reason = rejection(f.by_user(resume_of, &watch));
        assert_eq!(reason, bad("it has expired"));
        assert_eq!(f.state(&watch), "paused");
    }

    #[test]
    fn an_archived_session_takes_no_new_watch() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        {
            let db = f.db.lock().unwrap();
            disposition::archive(
                &db,
                &f.session.to_string(),
                ActionId(ulid::Ulid::generate()),
                1,
            )
            .unwrap();
        }
        assert_eq!(
            rejection(f.confirm(&watch, rev, true)),
            Rejection::Archived {}
        );
        let again = f.act(
            Action::ProposeWatch {
                session: f.session,
                proposal: Box::new(proposal(&f.feed())),
                replaces: None,
                from: None,
            },
            false,
        );
        assert_eq!(rejection(again), Rejection::Archived {});
    }

    #[test]
    fn a_proposal_chasmd_cannot_take_is_refused() {
        let f = fixture();
        type Edit = Box<dyn Fn(&mut WatchProposal)>;
        let cases: Vec<(&str, Edit)> = vec![
            (
                "every",
                Box::new(|p| p.repeat = Repeat::Every { every_ms: 1_000 }),
            ),
            (
                "bad cron",
                Box::new(|p| {
                    p.repeat = Repeat::Cron {
                        cron: "0 0 9 * * 1".into(),
                    }
                }),
            ),
            (
                "cron that never matches",
                Box::new(|p| {
                    p.repeat = Repeat::Cron {
                        cron: "0 9 30 2 *".into(),
                    }
                }),
            ),
            ("no sources", Box::new(|p| p.sources.clear())),
            (
                "constant key",
                Box::new(|p| p.sources[0].key = WatchKeyRule::Constant { key: "a\nb".into() }),
            ),
            (
                "relative",
                Box::new(|p| p.sources[0].argv[0] = "./feed".into()),
            ),
            ("empty argv", Box::new(|p| p.sources[0].argv.clear())),
            (
                "pointer",
                Box::new(|p| p.sources[0].records = "data".into()),
            ),
            ("escape", Box::new(|p| p.sources[0].records = "/a~2".into())),
            ("title", Box::new(|p| p.title = " ".into())),
            ("long title", Box::new(|p| p.title = "t".repeat(201))),
            (
                "long model",
                Box::new(|p| p.model.as_mut().unwrap().model = "m".repeat(201)),
            ),
            (
                "long fields",
                Box::new(|p| p.sources[0].fields = vec![format!("/{}", "f".repeat(40_000))]),
            ),
            (
                "huge",
                Box::new(|p| p.caveats = vec!["c".repeat(1000); 1100]),
            ),
            ("max runs", Box::new(|p| p.max_runs = Some(0))),
            ("blank matches", Box::new(|p| p.matches = " ".into())),
            ("model without matches", Box::new(|p| p.matches.clear())),
            (
                "crossing without a model",
                Box::new(|p| {
                    p.matches.clear();
                    p.model = None;
                    p.trigger = WatchTrigger::Crossing {};
                }),
            ),
            (
                "text by pointer",
                Box::new(|p| {
                    p.sources[0] = text_source(&p.sources[0].argv[0]);
                    p.sources[0].key = WatchKeyRule::Pointer {
                        pointer: "/text".into(),
                    };
                }),
            ),
            (
                "text records",
                Box::new(|p| {
                    p.sources[0] = text_source(&p.sources[0].argv[0]);
                    p.sources[0].records = "/text".into();
                }),
            ),
            (
                "text link",
                Box::new(|p| {
                    p.sources[0] = text_source(&p.sources[0].argv[0]);
                    p.sources[0].link = Some("/text".into());
                }),
            ),
            (
                "text fields",
                Box::new(|p| {
                    p.sources[0] = text_source(&p.sources[0].argv[0]);
                    p.sources[0].fields = vec!["/text".into()];
                }),
            ),
            (
                "deadline",
                Box::new(|p| p.limits.deadline_ms = Some(91_000)),
            ),
            ("input", Box::new(|p| p.limits.input_bytes = Some(0))),
            (
                "seeds",
                Box::new(|p| {
                    let key = WatchKey {
                        source: "issues".into(),
                        id: "1".into(),
                    };
                    p.seeds = vec![
                        WatchSeed {
                            key: key.clone(),
                            last: Some(true),
                        },
                        WatchSeed {
                            key,
                            last: Some(false),
                        },
                    ];
                }),
            ),
        ];
        for (name, edit) in cases {
            let mut p = proposal(&f.feed());
            edit(&mut p);
            let result = f.act(
                Action::ProposeWatch {
                    session: f.session,
                    proposal: Box::new(p),
                    replaces: None,
                    from: None,
                },
                false,
            );
            assert!(
                matches!(rejection(result), Rejection::BadWatch { .. }),
                "{name}"
            );
        }
        assert!(is_pointer("") && is_pointer("/a~0b~1c") && !is_pointer("/a~"));
    }

    #[test]
    fn a_watch_that_can_never_alert_is_refused() {
        let f = fixture();
        let refused = |p: WatchProposal| {
            let result = f.act(
                Action::ProposeWatch {
                    session: f.session,
                    proposal: Box::new(p),
                    replaces: None,
                    from: None,
                },
                false,
            );
            match rejection(result) {
                Rejection::BadWatch { reason } => reason,
                other => panic!("{other:?}"),
            }
        };
        let accepted = |p: WatchProposal| {
            let (watch, _) = f.propose(p);
            assert!(f.spec(&watch).problems.is_empty());
        };
        let unjudged = |trigger| {
            let mut p = proposal(&f.feed());
            p.matches.clear();
            p.model = None;
            p.trigger = trigger;
            p
        };

        // Under New, a text source's one item is in the silent first scan,
        // with or without a model.
        for mut p in [unjudged(WatchTrigger::New {}), proposal(&f.feed())] {
            p.sources = vec![text_source(&f.feed())];
            assert!(refused(p).contains("no source can bring"));
        }
        // Complete seeds stand for the first scan, so its item can be new.
        let mut p = unjudged(WatchTrigger::New {});
        p.sources = vec![text_source(&f.feed())];
        p.seeds_complete = true;
        accepted(p.clone());
        // Unless it is seeded.
        let page = WatchKey {
            source: "status".into(),
            id: "page".into(),
        };
        p.seeds = vec![WatchSeed {
            key: page.clone(),
            last: None,
        }];
        assert!(refused(p).contains("no source can bring"));
        // Another source can still bring new items.
        let mut p = unjudged(WatchTrigger::New {});
        p.sources.push(text_source(&f.feed()));
        accepted(p);
        // A constant-key JSON source may be empty first and have its item
        // later.
        let mut p = unjudged(WatchTrigger::New {});
        p.sources[0].key = WatchKeyRule::Constant { key: "pr".into() };
        accepted(p.clone());
        // Not seeded, nor the key a text source has in the first scan.
        let mut seeded = p.clone();
        seeded.seeds = vec![WatchSeed {
            key: WatchKey {
                source: "issues".into(),
                id: "pr".into(),
            },
            last: None,
        }];
        assert!(refused(seeded).contains("no source can bring"));
        p.sources[0].source = "status".into();
        p.sources[0].key = WatchKeyRule::Constant { key: "page".into() };
        p.sources.push(text_source(&f.feed()));
        assert!(refused(p).contains("no source can bring"));
        // An ignored constant key never alerts, whatever the trigger.
        let mut p = unjudged(WatchTrigger::FirstQualifying {});
        p.sources = vec![text_source(&f.feed())];
        p.ignore = vec![page.clone()];
        assert!(refused(p.clone()).contains("ignored"));
        p.ignore[0].id = "other".into();
        accepted(p);
        // Changed reads text, which has no link.
        let mut p = unjudged(WatchTrigger::Changed {});
        p.sources = vec![text_source(&f.feed())];
        accepted(p);

        // Changed ignores the link, so fields that are only the link never
        // change, with or without a model.
        for mut p in [unjudged(WatchTrigger::Changed {}), proposal(&f.feed())] {
            p.trigger = WatchTrigger::Changed {};
            p.sources[0].fields = vec!["/url".into(), "/url".into()];
            assert!(refused(p).contains("only its link"));
        }
        // Any other field may change.
        let mut p = unjudged(WatchTrigger::Changed {});
        p.sources[0].fields = vec!["/url".into(), "/state".into()];
        accepted(p);
        // As may another source's.
        let mut p = unjudged(WatchTrigger::Changed {});
        p.sources[0].fields = vec!["/url".into()];
        let mut other = p.sources[0].clone();
        other.source = "prs".into();
        other.fields.clear();
        p.sources.push(other);
        accepted(p);
        // Other triggers alert on the link field alone.
        let mut p = unjudged(WatchTrigger::FirstQualifying {});
        p.sources[0].fields = vec!["/url".into()];
        accepted(p);

        // One run is one scan, with nothing earlier to compare.
        for trigger in [
            WatchTrigger::New {},
            WatchTrigger::Changed {},
            WatchTrigger::Crossing {},
        ] {
            let mut p = proposal(&f.feed());
            p.trigger = trigger;
            p.max_runs = Some(1);
            assert!(refused(p.clone()).contains("one run"), "{trigger:?}");
            p.max_runs = Some(2);
            accepted(p);
        }
        // Unless seeds stand for an earlier scan.
        let mut p = proposal(&f.feed());
        p.max_runs = Some(1);
        p.seeds_complete = true;
        accepted(p.clone());
        p.trigger = WatchTrigger::Crossing {};
        p.seeds = vec![WatchSeed {
            key: WatchKey {
                source: "issues".into(),
                id: "1".into(),
            },
            last: Some(false),
        }];
        accepted(p);
        let mut p = unjudged(WatchTrigger::FirstQualifying {});
        p.max_runs = Some(1);
        accepted(p);
    }

    fn text_source(program: &str) -> WatchSource {
        WatchSource {
            source: "status".into(),
            argv: vec![program.into(), "status".into()],
            output: WatchOutput::Text {},
            records: String::new(),
            key: WatchKeyRule::Constant { key: "page".into() },
            link: None,
            fields: vec![],
            coverage: "the status page".into(),
        }
    }

    #[test]
    fn a_model_comes_with_what_matches() {
        let f = fixture();
        // Without matches or a model, every record counts: nothing to
        // choose, and the brief is optional.
        let mut p = proposal(&f.feed());
        p.matches.clear();
        p.brief.clear();
        p.model = None;
        p.trigger = WatchTrigger::Changed {};
        p.sources = vec![text_source(&f.feed())];
        let (watch, _) = f.propose(p);
        let spec = f.spec(&watch);
        assert!(spec.problems.is_empty(), "{:?}", spec.problems);
        // With matches, a model is still to choose.
        let mut p = proposal(&f.feed());
        p.model = None;
        let (watch, _) = f.propose(p);
        assert_eq!(
            f.spec(&watch).problems,
            ["choose the model its checks run with"]
        );
        // With matches, a brief is required.
        let mut p = proposal(&f.feed());
        p.brief.clear();
        let result = f.act(
            Action::ProposeWatch {
                session: f.session,
                proposal: Box::new(p),
                replaces: None,
                from: None,
            },
            false,
        );
        assert!(matches!(rejection(result), Rejection::BadWatch { .. }));
    }

    #[test]
    fn shells_interpreters_and_runners_are_lookup_programs() {
        let f = fixture();
        let python = f.bin.join("python3");
        program(&f.bin, "python3", "#!/bin/sh\n");
        std::os::unix::fs::symlink(&python, f.bin.join("issues")).unwrap();
        let issues = f.bin.join("issues").display().to_string();
        for argv in [
            vec![issues.clone(), "look.py".into()],
            vec![python.display().to_string(), "look.py".into()],
            vec!["/bin/sh".into(), "-c".into(), "echo '{}'".into()],
        ] {
            let mut p = proposal(&argv[0]);
            p.sources[0].argv = argv;
            let (watch, _) = f.propose(p);
            let spec = f.spec(&watch);
            assert!(spec.executables[0].is_some(), "{:?}", spec.problems);
            assert!(spec.problems.is_empty(), "{:?}", spec.problems);
        }
    }

    #[test]
    fn many_sources_arguments_and_fields_are_taken() {
        let f = fixture();
        let mut p = proposal(&f.feed());
        p.sources = vec![p.sources[0].clone(); 12];
        for (i, s) in p.sources.iter_mut().enumerate() {
            s.source = format!("s{i}");
            s.argv.extend((0..100).map(|i| i.to_string()));
            s.fields = (0..40).map(|i| format!("/f{i}")).collect();
        }
        let (watch, _) = f.propose(p);
        let spec = f.spec(&watch);
        assert_eq!(spec.executables.len(), 12);
        assert!(spec.problems.is_empty(), "{:?}", spec.problems);
    }

    #[test]
    fn the_views_show_a_sessions_watches_only() {
        let f = fixture();
        let (watch, rev) = f.propose(proposal(&f.feed()));
        f.confirm(&watch, rev, true);
        let (draft, _) = f.propose(proposal(&f.feed()));
        let db = f.db.lock().unwrap();
        let scope = chasm_protocol::WatchScope::Session { session: f.session };
        let list = crate::watches::view::summaries(&db, &scope).unwrap();
        assert_eq!(
            list.iter().map(|s| &s.id).collect::<Vec<_>>(),
            [&watch, &draft]
        );
        assert_eq!(list[0].confirmed, Some(rev));
        assert!(list[0].next_ms.is_some());
        assert_eq!(list[1].confirmed, None);
        let by_profile = crate::watches::view::summaries(
            &db,
            &chasm_protocol::WatchScope::Profile {
                profile: "default".into(),
            },
        )
        .unwrap();
        assert_eq!(by_profile.len(), 2);
        let detail = crate::watches::view::detail(&db, f.session, &watch)
            .unwrap()
            .unwrap();
        assert_eq!(detail.spec.rev, rev);
        let other = SessionId(ulid::Ulid::generate());
        assert!(
            crate::watches::view::detail(&db, other, &watch)
                .unwrap()
                .is_none()
        );
        assert!(
            crate::watches::view::findings(&db, f.session, Some(&watch), None, 10)
                .unwrap()
                .is_empty()
        );
    }
}
