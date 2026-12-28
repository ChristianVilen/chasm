//! Watch actions: adding, pausing, resuming and stopping a session's
//! watches.
//!
//! An agent, or anyone, adds a watch, which runs from then on. Everything
//! that would keep it from running is looked up first ([`resolve`]), so a
//! watch that can't run is refused with why and nothing is stored. What a
//! watch checks never changes: a new one replaces it. A watch is reached
//! only through its own session, so another session's watch ID is
//! `NotFound`.
//!
//! Each action that finds its watch already as asked (pausing a paused
//! one, resuming a running one, stopping an ended one) is done and changes
//! nothing.

use std::sync::MutexGuard;

use chasm_model::ModelOption;
use chasm_protocol::{
    Repeat, WatchEnd, WatchId, WatchKey, WatchKeyRule, WatchModel, WatchOutput, WatchPause,
    WatchProposal, WatchSource, WatchSpec, WatchTrigger,
};

use super::*;
use crate::profile::Profile;
use crate::watches::{program, runner, store};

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

/// Lists a harness's models in a directory and profile, waiting for the
/// agent if it hasn't listed them yet; none if it can't.
type Models<'a> = &'a dyn Fn(Harness, &str, Profile) -> Vec<ModelOption>;

/// The spec `session` would run `proposal` as: in its profile, with its
/// checking model, and with every program there now. A refusal says all
/// that keeps it from running. Run outside the transaction: `db` is locked
/// only to read. `judge_bin` is the program run as every checking model,
/// if one is set ([`runner::watch_bin`]).
pub(super) fn resolve<'a>(
    db: impl Fn() -> MutexGuard<'a, Connection>,
    config: &chasm_config::Config,
    judge_bin: Option<std::ffi::OsString>,
    models: Models<'_>,
    session: SessionId,
    proposal: &WatchProposal,
) -> rusqlite::Result<Result<WatchSpec, Rejection>> {
    if let Err(reason) = validate(proposal) {
        return Ok(Err(bad(reason)));
    }
    let row: Option<(String, String, String)> = db()
        .query_row(
            "SELECT profile_id, cwd, harness FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((profile_id, cwd, harness)) = row else {
        return Ok(Err(Rejection::NotFound {}));
    };
    let profile = match Profile::resolve(config, &profile_id) {
        Ok(profile) => profile,
        Err(reason) => return Ok(Err(bad(reason))),
    };
    let mut proposal = proposal.clone();
    let mut problems = Vec::new();
    match runner::lookup_env(&profile) {
        Ok(env) => {
            // Sources often share a program: each is named once.
            let programs: std::collections::BTreeSet<&str> = (proposal.sources.iter())
                .map(|s| s.argv[0].as_str())
                .collect();
            problems.extend((programs.into_iter()).filter_map(|p| program::find(p, &env).err()));
        }
        Err(reason) => problems.push(reason),
    }
    if proposal.judged() {
        let models = |harness| models(harness, &cwd, profile.clone());
        let usable = |model: &WatchModel| {
            runner::judge(&profile, model, judge_bin.clone())
                .map(drop)
                .map_err(runner::NoJudge::reason)
        };
        let found = match &proposal.model {
            Some(model) => usable(model)
                .and_then(|()| model.harness.check_model(&model.model))
                .and_then(|()| {
                    let listed = models(model.harness);
                    (model.harness).check_listed(&listed, Some(&model.model), None, None)
                })
                .map(|()| model.clone()),
            None => default_model(harness.parse().ok(), &models, &usable),
        };
        match found {
            Ok(model) => proposal.model = Some(model),
            Err(reason) => problems.push(reason),
        }
    }
    if !problems.is_empty() {
        return Ok(Err(bad(problems.join("; "))));
    }
    Ok(Ok(WatchSpec {
        profile: profile_id,
        proposal,
    }))
}

/// Words in the names of the small models a provider sells for cheap,
/// frequent calls.
const CHEAP: [&str; 7] = ["haiku", "mini", "nano", "flash", "lite", "small", "luna"];

/// The checking model of a watch that names none: a cheap one of the
/// session's own `harness`, whose login the user has, or where that can't
/// check, of the first harness that can here.
fn default_model(
    harness: Option<Harness>,
    models: &dyn Fn(Harness) -> Vec<ModelOption>,
    usable: &dyn Fn(&WatchModel) -> Result<(), String>,
) -> Result<WatchModel, String> {
    let own = harness.filter(|h| runner::can_judge(*h));
    let tried: &[Harness] = match &own {
        Some(own) => std::slice::from_ref(own),
        None => &[Harness::Claude, Harness::Codex, Harness::Pi],
    };
    let mut why = Vec::new();
    for &harness in tried {
        // Whether it can check here doesn't depend on the model.
        let named = |model: String| WatchModel { harness, model };
        if let Err(reason) = usable(&named(String::new())) {
            why.push(reason);
            continue;
        }
        match cheapest(harness, &models(harness)) {
            Some(model) => return Ok(named(model)),
            None => why.push(format!("{harness} listed no model")),
        }
    }
    Err(format!(
        "no model to check with was found ({}); name one in \"model\"",
        why.join("; ")
    ))
}

/// The model of `listed` to check with: one named as cheap, of the
/// default's provider if it has one, else the default. Claude Code takes
/// `haiku` without listing it.
fn cheapest(harness: Harness, listed: &[ModelOption]) -> Option<String> {
    let default = listed.iter().find(|m| m.default);
    let cheap = |m: &&ModelOption| {
        format!("{} {}", m.id, m.name)
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| CHEAP.contains(&word))
    };
    let provider = default.and_then(|d| d.provider.as_ref());
    (listed.iter().filter(cheap))
        .find(|m| provider.is_none() || m.provider.as_ref() == provider)
        .or_else(|| listed.iter().find(cheap))
        .map(|m| m.id.clone())
        .or_else(|| (harness == Harness::Claude).then(|| "haiku".to_owned()))
        .or_else(|| default.map(|m| m.id.clone()))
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
    let result = match action {
        Action::AddWatch {
            session,
            replaces,
            from,
            ..
        } => {
            let Prep::AddWatch(spec) = prepared.kind else {
                unreachable!("prepared before deciding")
            };
            match *spec {
                Ok(_) if schedule::in_run(tx, &session.to_string())? => Err(bad(
                    "a watch isn't available in an automation's run: the automation's \
                     own schedule starts the next one; to wait for something, set a single \
                     wake-up or use `chasm agent ci watch`",
                )),
                Ok(spec) => add(
                    tx,
                    *session,
                    &spec,
                    replaces.as_ref(),
                    *from,
                    action_id,
                    now,
                )?,
                Err(reason) => Err(reason),
            }
        }
        Action::PauseWatch { session, watch } => pause(tx, *session, watch, now)?,
        Action::ResumeWatch { session, watch } => resume(tx, *session, watch, now)?,
        Action::StopWatch { session, watch } => stop(tx, *session, watch, now)?,
        _ => unreachable!("routed to its own domain"),
    };
    // The session's live snapshot lists its watches, and the clock looks
    // again for the next check.
    fx.schedule |= matches!(result, Ok(Change::Created(_) | Change::Changed));
    Ok(match result {
        Ok(Change::Changed | Change::Unchanged) => done(),
        Ok(Change::Created(id)) => ActResult::Done {
            created: Some(Created::Watch { id }),
            draft_rev: None,
        },
        Err(reason) => rejected(reason),
    })
}

/// What a watch action did.
enum Change {
    Created(WatchId),
    Changed,
    Unchanged,
}

type Decided = rusqlite::Result<Result<Change, Rejection>>;

fn bad(reason: impl Into<String>) -> Rejection {
    Rejection::BadWatch {
        reason: reason.into(),
    }
}

fn add(
    tx: &Connection,
    session: SessionId,
    spec: &WatchSpec,
    replaces: Option<&WatchId>,
    from: Option<SessionId>,
    action_id: ActionId,
    now: i64,
) -> Decided {
    if from.is_some_and(|from| from != session) {
        return Ok(Err(bad("an agent adds watches only to its own session")));
    }
    let id = session.to_string();
    let Some(profile) = profile_of(tx, &id)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    if disposition::is_archived(tx, &id)? {
        return Ok(Err(Rejection::Archived {}));
    }
    if profile != spec.profile {
        // Not stored, so sending it again resolves it anew.
        return Ok(Err(Rejection::Internal {
            message: "the session's profile changed while its watch was added; try again".into(),
        }));
    }
    if let Some(old) = replaces {
        match owned(tx, &id, old)? {
            None => return Ok(Err(bad(format!("there is no watch {} to replace", old.0)))),
            Some(row) if row.state == "ended" => {
                return Ok(Err(bad(format!(
                    "watch {} has ended: add this one without replacing it",
                    old.0
                ))));
            }
            Some(_) => {}
        }
    }
    let watch = new_id(tx, action_id)?;
    store::add(tx, &watch, &id, spec, now)?;
    let watch = WatchId(watch);
    if let Some(old) = replaces {
        store::end(tx, &old.0, &WatchEnd::Replaced { by: watch.clone() }, now)?;
    }
    Ok(Ok(Change::Created(watch)))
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
        _ => Err(bad("it has ended")),
    })
}

fn resume(tx: &Connection, session: SessionId, watch: &WatchId, now: i64) -> Decided {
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
        _ => return Ok(Err(bad("it has ended"))),
    }
    let spec = store::parse_spec(&row.spec)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    if row.expires_ms.is_some_and(|at| at <= now) {
        return Ok(Err(bad("it has expired")));
    }
    if (spec.proposal.max_runs).is_some_and(|max| row.attempts >= max) {
        return Ok(Err(bad("it has run all its checks")));
    }
    match profile_of(tx, &id)? {
        Some(profile) if profile == spec.profile => {}
        Some(profile) => {
            return Ok(Err(bad(format!(
                "its session moved from the {} profile to {profile}: add it again there",
                spec.profile
            ))));
        }
        None => return Ok(Err(Rejection::NotFound {})),
    }
    store::resume(tx, &watch.0, now)?;
    Ok(Ok(Change::Changed))
}

fn stop(tx: &Connection, session: SessionId, watch: &WatchId, now: i64) -> Decided {
    let Some(row) = owned(tx, &session.to_string(), watch)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    if row.state == "ended" {
        return Ok(Ok(Change::Unchanged));
    }
    store::end(tx, &watch.0, &WatchEnd::Stopped {}, now)?;
    Ok(Ok(Change::Changed))
}

/// A watch as its session holds it.
struct Owned {
    state: String,
    spec: String,
    expires_ms: Option<i64>,
    attempts: u32,
}

/// `session`'s watch `watch`, if it is the session's.
fn owned(db: &Connection, session: &str, watch: &WatchId) -> rusqlite::Result<Option<Owned>> {
    db.query_row(
        "SELECT state, spec, expires_ms, attempts FROM watches WHERE id = ?1 AND session = ?2",
        [watch.0.as_str(), session],
        |r| {
            Ok(Owned {
                state: r.get(0)?,
                spec: r.get(1)?,
                expires_ms: r.get(2)?,
                attempts: r.get(3)?,
            })
        },
    )
    .optional()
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

/// Why no session could run `p`, whatever is installed.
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
            program::is_bare(program) || std::path::Path::new(program).is_absolute(),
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
    use crate::watches::program::tests::program;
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

        /// What chasmd looks up for `action` before deciding it, its agents
        /// listing `models`.
        fn prepare(&self, action: &Action, models: &[ModelOption]) -> Prep {
            let Action::AddWatch {
                session, proposal, ..
            } = action
            else {
                return Prep::default();
            };
            let resolved = resolve(
                || self.db.lock().unwrap(),
                &self.config,
                // The fixture's lookup program stands in for the checking
                // model.
                Some(self.feed().into()),
                &|_, _, _| models.to_vec(),
                *session,
                proposal,
            );
            Prep::AddWatch(Box::new(resolved.unwrap()))
        }

        /// Decides `action` on what was looked up for it.
        fn decide(&self, action: Action, kind: Prep) -> ActResult {
            let prepared = Prepared {
                kind,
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

        /// Prepares and decides `action` as chasmd does.
        fn act(&self, action: Action) -> ActResult {
            let prep = self.prepare(&action, &[]);
            self.decide(action, prep)
        }

        fn try_add(&self, proposal: WatchProposal, replaces: Option<&WatchId>) -> ActResult {
            self.act(self.adding(proposal, replaces, None))
        }

        fn adding(
            &self,
            proposal: WatchProposal,
            replaces: Option<&WatchId>,
            from: Option<SessionId>,
        ) -> Action {
            Action::AddWatch {
                session: self.session,
                proposal: Box::new(proposal),
                replaces: replaces.cloned(),
                from,
            }
        }

        fn add(&self, proposal: WatchProposal) -> WatchId {
            created(self.try_add(proposal, None))
        }

        /// Why `proposal` is refused, which stores nothing.
        fn refused(&self, proposal: WatchProposal) -> String {
            let count = || -> i64 {
                (self.db.lock().unwrap())
                    .query_row("SELECT count(*) FROM watches", [], |r| r.get(0))
                    .unwrap()
            };
            let before = count();
            let reason = match rejection(self.try_add(proposal, None)) {
                Rejection::BadWatch { reason } => reason,
                other => panic!("{other:?}"),
            };
            assert_eq!(count(), before);
            reason
        }

        /// The model picked for a proposal that names none, `models` being
        /// what the agent lists.
        fn picked(&self, models: &[ModelOption]) -> Result<WatchModel, String> {
            let mut p = proposal(&self.feed());
            p.model = None;
            let Prep::AddWatch(spec) = self.prepare(&self.adding(p, None, None), models) else {
                unreachable!()
            };
            match *spec {
                Ok(spec) => Ok(spec.proposal.model.unwrap()),
                Err(Rejection::BadWatch { reason }) => Err(reason),
                Err(other) => panic!("{other:?}"),
            }
        }

        fn run_as(&self, harness: Harness) {
            (self.db.lock().unwrap())
                .execute("UPDATE sessions SET harness = ?1", [harness.as_str()])
                .unwrap();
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

        fn simple(&self, action: fn(SessionId, WatchId) -> Action, watch: &WatchId) -> ActResult {
            self.act(action(self.session, watch.clone()))
        }
    }

    fn created(result: ActResult) -> WatchId {
        match result {
            ActResult::Done {
                created: Some(Created::Watch { id }),
                ..
            } => id,
            other => panic!("{other:?}"),
        }
    }

    fn listed(id: &str, default: bool) -> ModelOption {
        ModelOption {
            id: id.into(),
            name: id.into(),
            default,
            ..ModelOption::default()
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
    fn an_added_watch_is_active_and_due_at_once() {
        let f = fixture();
        let watch = f.add(proposal(&f.feed()));
        assert_eq!(f.state(&watch), "active");
        let spec = f.spec(&watch);
        assert_eq!(spec.profile, "default");
        // The proposal is kept as written.
        assert_eq!(spec.proposal, proposal(&f.feed()));
        let due = store::next_due(&f.db.lock().unwrap(), &[]).unwrap();
        assert!(due.is_some());
    }

    #[test]
    fn a_watch_that_cannot_run_is_refused_with_all_that_is_wrong() {
        let f = fixture();
        let mut p = proposal("no-such-lookup");
        p.model.as_mut().unwrap().harness = Harness::Agy;
        let reason = f.refused(p);
        assert!(
            reason.contains("no no-such-lookup on the profile's PATH"),
            "{reason}"
        );
        assert!(reason.contains("can't check watches"), "{reason}");
        let later = f.bin.join("later").display().to_string();
        assert!(f.refused(proposal(&later)).contains("not an executable"));
        program(&f.bin, "later", "#!/bin/sh\necho '{}'\n");
        f.add(proposal(&later));
    }

    #[test]
    fn a_named_model_is_one_its_agent_lists() {
        let f = fixture();
        for (harness, model) in [(Harness::Codex, "gpt-6.3-astra"), (Harness::Pi, "a/b")] {
            let mut p = proposal(&f.feed());
            p.model = Some(WatchModel {
                harness,
                model: model.into(),
            });
            f.add(p);
        }
        let action = f.adding(proposal(&f.feed()), None, None);
        let prep = f.prepare(&action, &[listed("sonnet", true), listed("opus", false)]);
        let reason = rejection(f.decide(action, prep));
        assert!(
            matches!(&reason, Rejection::BadWatch { reason } if reason.contains("unknown model \"haiku\"")),
            "{reason:?}"
        );
    }

    #[test]
    fn a_watch_that_names_no_model_gets_a_cheap_one() {
        let f = fixture();
        let model = |harness, model: &str| {
            Ok(WatchModel {
                harness,
                model: model.into(),
            })
        };
        assert_eq!(f.picked(&[]), model(Harness::Claude, "haiku"));
        let claude = [listed("opus", true), listed("haiku", false)];
        assert_eq!(f.picked(&claude), model(Harness::Claude, "haiku"));

        f.run_as(Harness::Codex);
        let codex = [listed("gpt-6.3-astra", true), listed("gpt-6.3-mini", false)];
        assert_eq!(f.picked(&codex), model(Harness::Codex, "gpt-6.3-mini"));
        // Nothing named as cheap: what its sessions start on.
        assert_eq!(
            f.picked(&codex[..1]),
            model(Harness::Codex, "gpt-6.3-astra")
        );
        assert!(f.picked(&[]).unwrap_err().contains("name one"));

        // `gemini` isn't `mini`, and the default's provider, which the
        // user has a login for, goes first.
        f.run_as(Harness::Pi);
        let of = |id: &str, provider: &str, default| ModelOption {
            provider: Some(provider.into()),
            ..listed(id, default)
        };
        let pi = [
            of("google/gemini-4-pro", "google", false),
            of("google/gemini-4-flash", "google", false),
            of("openai/gpt-6.3-astra", "openai", true),
            of("openai/gpt-6.3-mini", "openai", false),
        ];
        assert_eq!(f.picked(&pi), model(Harness::Pi, "openai/gpt-6.3-mini"));

        // An agent that can't check has another do it.
        f.run_as(Harness::Agy);
        assert_eq!(f.picked(&[]), model(Harness::Claude, "haiku"));
    }

    #[test]
    fn another_sessions_agent_or_profile_is_refused() {
        let f = fixture();
        let other = SessionId(ulid::Ulid::generate());
        {
            let db = f.db.lock().unwrap();
            insert_session(&db, other, "default", "/", Harness::Claude, false, 0).unwrap();
        }
        let foreign = f.act(f.adding(proposal(&f.feed()), None, Some(other)));
        assert!(matches!(rejection(foreign), Rejection::BadWatch { .. }));
        let watch = f.add(proposal(&f.feed()));
        // Through another session, it isn't there.
        for action in [pause_of, resume_of, stop_of] {
            let result = f.act(action(other, watch.clone()));
            assert_eq!(rejection(result), Rejection::NotFound {});
        }
        assert_eq!(f.state(&watch), "active");
        assert_eq!(f.simple(pause_of, &watch), done());

        // Its session moves to another profile, before a resume and while a
        // watch is added.
        let adding = f.adding(proposal(&f.feed()), None, None);
        let prep = f.prepare(&adding, &[]);
        f.db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET profile_id = 'work' WHERE session_id = ?1",
                [f.session.to_string()],
            )
            .unwrap();
        assert!(matches!(
            rejection(f.decide(adding, prep)),
            Rejection::Internal { .. }
        ));
        let reason = rejection(f.simple(resume_of, &watch));
        assert!(
            matches!(&reason, Rejection::BadWatch { reason } if reason.contains("profile")),
            "{reason:?}"
        );
        assert_eq!(f.state(&watch), "paused");
    }

    #[test]
    fn lifecycle_actions_are_idempotent() {
        let f = fixture();
        let watch = f.add(proposal(&f.feed()));
        assert_eq!(f.simple(resume_of, &watch), done());
        for _ in 0..2 {
            assert_eq!(f.simple(pause_of, &watch), done());
            assert_eq!(f.state(&watch), "paused");
        }
        for _ in 0..2 {
            assert_eq!(f.simple(resume_of, &watch), done());
            assert_eq!(f.state(&watch), "active");
        }
        for _ in 0..2 {
            assert_eq!(f.simple(stop_of, &watch), done());
            assert_eq!(f.state(&watch), "ended");
        }
        for action in [pause_of, resume_of] {
            assert_eq!(rejection(f.simple(action, &watch)), bad("it has ended"));
        }
    }

    #[test]
    fn a_replacement_ends_the_watch_it_replaces_at_once() {
        let f = fixture();
        let old = f.add(proposal(&f.feed()));
        // One that is refused replaces nothing.
        let refused = f.try_add(proposal("no-such-lookup"), Some(&old));
        assert!(matches!(rejection(refused), Rejection::BadWatch { .. }));
        assert_eq!(f.state(&old), "active");
        let new = created(f.try_add(proposal(&f.feed()), Some(&old)));
        assert_eq!(f.state(&old), "ended");
        assert_eq!(f.state(&new), "active");
        for gone in [old, WatchId("nope".into())] {
            let again = f.try_add(proposal(&f.feed()), Some(&gone));
            assert!(matches!(rejection(again), Rejection::BadWatch { .. }));
        }
        // A paused watch is replaced by a running one.
        assert_eq!(f.simple(pause_of, &new), done());
        let newer = created(f.try_add(proposal(&f.feed()), Some(&new)));
        assert_eq!(f.state(&new), "ended");
        assert_eq!(f.state(&newer), "active");
    }

    #[test]
    fn a_watch_failing_or_out_of_time_resumes_only_if_it_can_run() {
        let f = fixture();
        let watch = f.add(proposal(&f.feed()));
        let fail = WatchPause::Failures {
            count: 3,
            last: "exit 1".into(),
        };
        store::pause(&f.db.lock().unwrap(), &watch.0, &fail, 1).unwrap();
        assert_eq!(f.simple(resume_of, &watch), done());
        store::pause(&f.db.lock().unwrap(), &watch.0, &fail, 1).unwrap();
        f.db.lock()
            .unwrap()
            .execute(
                "UPDATE watches SET expires_ms = 1 WHERE id = ?1",
                [&watch.0],
            )
            .unwrap();
        let reason = rejection(f.simple(resume_of, &watch));
        assert_eq!(reason, bad("it has expired"));
        assert_eq!(f.state(&watch), "paused");
    }

    #[test]
    fn an_archived_session_takes_no_new_watch() {
        let f = fixture();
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
        let result = f.try_add(proposal(&f.feed()), None);
        assert_eq!(rejection(result), Rejection::Archived {});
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
            assert!(!f.refused(p).is_empty(), "{name}");
        }
        assert!(is_pointer("") && is_pointer("/a~0b~1c") && !is_pointer("/a~"));
    }

    #[test]
    fn a_watch_that_can_never_alert_is_refused() {
        let f = fixture();
        let refused = |p: WatchProposal| f.refused(p);
        let accepted = |p: WatchProposal| drop(f.add(p));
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
        let watch = f.add(p);
        assert_eq!(f.spec(&watch).proposal.model, None);
        // With matches, a brief is required.
        let mut p = proposal(&f.feed());
        p.brief.clear();
        assert!(f.refused(p).contains("the brief is empty"));
    }

    #[test]
    fn the_views_show_a_sessions_watches_only() {
        let f = fixture();
        let watch = f.add(proposal(&f.feed()));
        let db = f.db.lock().unwrap();
        let scope = chasm_protocol::WatchScope::Session { session: f.session };
        let list = crate::watches::view::summaries(&db, &scope).unwrap();
        assert_eq!(list.iter().map(|s| &s.id).collect::<Vec<_>>(), [&watch]);
        assert!(list[0].next_ms.is_some());
        let by_profile = crate::watches::view::summaries(
            &db,
            &chasm_protocol::WatchScope::Profile {
                profile: "default".into(),
            },
        )
        .unwrap();
        assert_eq!(by_profile, list);
        let detail = crate::watches::view::detail(&db, f.session, &watch)
            .unwrap()
            .unwrap();
        assert_eq!(detail.spec.proposal, proposal(&f.feed()));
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
