//! The outbox: durable intents to write to a run's stdin.
//!
//! Every effect chasmd has on an agent starts as an outbox row, committed
//! before anything is sent. A row's `intent_id` derives from what triggered
//! it ([`IntentId`]), so evaluating the same trigger twice produces the same
//! ID and [`enqueue`]'s `INSERT OR IGNORE` keeps one row. The wire `req_id`
//! derives from the intent ID, and the shim writes each `req_id` at most
//! once, so a resend after a restart can't reach the child twice.
//!
//! A row targets one run, identified by `(session_id, run_id)`. After that
//! run's process is gone, a pending row is never resent anywhere:
//! [`reconcile`] marks it `uncertain`, or `unsent` if the run never had a
//! child to send it to or its child had already exited.

use std::fmt;

use chasm_model::ActionId;
use chasm_shim_protocol::MAX_WRITE;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

pub use chasm_protocol::ctl::IntentStatus as Status;

/// The status a row's `status` column names.
fn parse_status(s: &str) -> rusqlite::Result<Status> {
    Status::parse(s).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(
            0,
            format!("outbox status {s:?}"),
            rusqlite::types::Type::Text,
        )
    })
}

/// Builds intent IDs from their triggers.
pub struct IntentId;

impl IntentId {
    /// The kind of a [`dispatch`](Self::dispatch) intent.
    pub const DISPATCH: &'static str = "dispatch";
    /// The kind of a [`context`](Self::context) intent.
    pub const CONTEXT: &'static str = "context";

    /// The SQL expression for the intent ID that [`setting`](Self::setting)
    /// builds, from SQL expressions for the session, run and action.
    pub fn setting_sql(setting: &str, session_id: &str, run_id: &str, action: &str) -> String {
        format!("'{setting}:' || {session_id} || ':' || {run_id} || ':' || {action}")
    }

    /// The SQL expression for the part of a [`dispatch`](Self::dispatch)
    /// intent ID before its prompt ID, from SQL expressions for the session
    /// and run.
    pub fn dispatch_prefix_sql(session_id: &str, run_id: &str) -> String {
        format!(
            "'{}:' || {session_id} || ':' || {run_id} || ':'",
            Self::DISPATCH
        )
    }

    /// The SQL `LIKE` pattern, a string literal, that the intent IDs of
    /// `kind` ([`Self::DISPATCH`], [`Self::CONTEXT`]) match.
    pub fn like_sql(kind: &str) -> String {
        format!("'{kind}:%'")
    }

    /// Sending queued prompt `prompt_id` to run `run_id` of `session_id`. A
    /// prompt that has to go to another run is another intent.
    pub fn dispatch(session_id: &str, run_id: &str, prompt_id: &str) -> String {
        format!("dispatch:{session_id}:{run_id}:{prompt_id}")
    }

    /// Manual compactions after `wait_turn`. The scheduler holds prompts
    /// until the write starts a turn, even though no prompt is queued.
    pub fn compact_prefix(session: &str, run: &str, wait_turn: &str) -> String {
        format!("compact:{session}:{run}:{wait_turn}:")
    }

    /// Answering control request `request_id` of a run. Request IDs are
    /// only unique within a run.
    pub fn approve(session_id: &str, run_id: &str, request_id: &str) -> String {
        format!("approve:{session_id}:{run_id}:{request_id}")
    }

    /// Asking run `run_id` of `session_id` for its context breakdown after
    /// its turn `turn` ended.
    pub fn context(session_id: &str, run_id: &str, turn: u32) -> String {
        format!("context:{session_id}:{run_id}:{turn}")
    }

    /// Asking run `run_id` of `session_id` for the commands its prompts
    /// can name.
    pub fn commands(session_id: &str, run_id: &str) -> String {
        format!("commands:{session_id}:{run_id}")
    }

    /// Giving run `run_id` of `session_id` the model, mode or effort
    /// (`setting`) that `action` chose.
    pub fn setting(setting: &str, session_id: &str, run_id: &str, action: &str) -> String {
        format!("{setting}:{session_id}:{run_id}:{action}")
    }

    /// Writing a line given by `chasm ctl send-raw` to run `run_id` of
    /// `session_id`. The caller picks `nonce` once per request, so a retried
    /// request is the same intent.
    pub fn raw(session_id: &str, run_id: &str, nonce: &str) -> String {
        format!("raw:{session_id}:{run_id}:{nonce}")
    }
}

/// The shim `req_id` of an intent: the first 16 bytes of a SHA-256 of the
/// intent ID, so it never changes across builds.
pub fn req_id(intent_id: &str) -> u128 {
    let digest = Sha256::new()
        .chain_update(b"chasm-req-id:")
        .chain_update(intent_id.as_bytes())
        .finalize();
    u128::from_be_bytes(digest[..16].try_into().unwrap())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub intent_id: String,
    pub session_id: String,
    pub run_id: String,
    pub req_id: u128,
    pub kind: String,
    pub payload: Vec<u8>,
    pub status: Status,
    pub created_at: i64,
}

const COLUMNS: &str = "intent_id, session_id, run_id, req_id, kind, payload, status, created_at";

fn req_id_column(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<u128> {
    let req_id: Vec<u8> = r.get(i)?;
    <[u8; 16]>::try_from(req_id.as_slice())
        .map(u128::from_be_bytes)
        .map_err(|_| {
            rusqlite::Error::InvalidColumnType(i, "req_id".into(), rusqlite::types::Type::Blob)
        })
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        intent_id: r.get(0)?,
        session_id: r.get(1)?,
        run_id: r.get(2)?,
        req_id: req_id_column(r, 3)?,
        kind: r.get(4)?,
        payload: r.get(5)?,
        status: parse_status(&r.get::<_, String>(6)?)?,
        created_at: r.get(7)?,
    })
}

#[derive(Debug)]
pub enum EnqueueError {
    Sqlite(rusqlite::Error),
    /// A row with this intent ID exists with a different target or payload.
    Conflict(String),
    /// The payload is larger than a shim accepts in one `Write`.
    TooLarge(usize),
}

impl fmt::Display for EnqueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "{e}"),
            Self::Conflict(id) => write!(f, "intent {id} exists with different content"),
            Self::TooLarge(len) => write!(f, "{len} bytes is over the {MAX_WRITE}-byte limit"),
        }
    }
}

impl std::error::Error for EnqueueError {}

impl From<rusqlite::Error> for EnqueueError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

/// Inserts a pending intent unless one with the same ID exists, and returns
/// the row now stored. Inserting the same intent again is a no-op; one with
/// the same ID but another target, kind or payload is a [`Conflict`]. A
/// payload a shim would refuse is never stored.
///
/// [`Conflict`]: EnqueueError::Conflict
pub fn enqueue(
    conn: &Connection,
    intent_id: &str,
    session_id: &str,
    run_id: &str,
    kind: &str,
    payload: &[u8],
    now_ms: i64,
) -> Result<Row, EnqueueError> {
    enqueue_action(
        conn,
        Intent {
            id: intent_id,
            session: session_id,
            run: run_id,
            kind,
            payload,
            action: None,
        },
        now_ms,
    )
}

/// What [`enqueue_action`] queues for a run's shim to write.
pub struct Intent<'a> {
    pub id: &'a str,
    pub session: &'a str,
    pub run: &'a str,
    pub kind: &'a str,
    pub payload: &'a [u8],
    /// The chasm action it carries out, when it has one.
    pub action: Option<ActionId>,
}

/// [`enqueue`] for an intent that carries out the chasm action `action`:
/// the user message or answer it writes is attributed to the action. An
/// intent stored with another action, or none, is a [`Conflict`].
///
/// [`Conflict`]: EnqueueError::Conflict
pub fn enqueue_action(
    conn: &Connection,
    intent: Intent<'_>,
    now_ms: i64,
) -> Result<Row, EnqueueError> {
    let Intent {
        id: intent_id,
        session: session_id,
        run: run_id,
        kind,
        payload,
        action,
    } = intent;
    let action = action.map(|a| a.to_string());
    if payload.len() > MAX_WRITE {
        return Err(EnqueueError::TooLarge(payload.len()));
    }
    conn.execute(
        "INSERT OR IGNORE INTO outbox (intent_id, session_id, run_id, req_id, kind, payload, \
         status, created_at, seq, action_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7, \
         (SELECT COALESCE(MAX(seq), 0) + 1 FROM outbox), ?8)",
        params![
            intent_id,
            session_id,
            run_id,
            req_id(intent_id).to_be_bytes().as_slice(),
            kind,
            payload,
            now_ms,
            action
        ],
    )?;
    let stored_action: Option<String> = conn.query_row(
        "SELECT action_id FROM outbox WHERE intent_id = ?1",
        [intent_id],
        |r| r.get(0),
    )?;
    if stored_action != action {
        return Err(EnqueueError::Conflict(intent_id.to_owned()));
    }
    let stored = get(conn, intent_id)?.expect("the row was just inserted or already present");
    // A row past pending may have dropped its payload, which is never sent
    // again.
    let released = stored.status != Status::Pending && stored.payload.is_empty();
    if (
        stored.session_id.as_str(),
        stored.run_id.as_str(),
        stored.kind.as_str(),
    ) != (session_id, run_id, kind)
        || (!released && stored.payload != payload)
    {
        return Err(EnqueueError::Conflict(intent_id.to_owned()));
    }
    Ok(stored)
}

/// The chasm action the intent with `req_id` carries out, if any.
pub fn action(conn: &Connection, req_id: u128) -> rusqlite::Result<Option<ActionId>> {
    let action: Option<Option<String>> = conn
        .query_row(
            "SELECT action_id FROM outbox WHERE req_id = ?1",
            [req_id.to_be_bytes().as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(action.flatten().and_then(|a| a.parse().ok()))
}

pub fn get(conn: &Connection, intent_id: &str) -> rusqlite::Result<Option<Row>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM outbox WHERE intent_id = ?1"),
        [intent_id],
        row,
    )
    .optional()
}

/// A row without its payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub intent_id: String,
    pub session_id: String,
    pub run_id: String,
    pub req_id: u128,
    pub status: Status,
}

/// Every row without payloads, oldest first.
pub fn summaries(conn: &Connection) -> rusqlite::Result<Vec<Summary>> {
    let mut stmt = conn.prepare(
        "SELECT intent_id, session_id, run_id, req_id, status FROM outbox \
         ORDER BY seq",
    )?;
    stmt.query_map([], |r| {
        Ok(Summary {
            intent_id: r.get(0)?,
            session_id: r.get(1)?,
            run_id: r.get(2)?,
            req_id: req_id_column(r, 3)?,
            status: parse_status(&r.get::<_, String>(4)?)?,
        })
    })?
    .collect()
}

/// At most `limit` rows without payloads, oldest first, from the one
/// enqueued after `after`; each with its place in the order, which
/// continues the list.
pub fn summaries_after(
    conn: &Connection,
    after: i64,
    limit: usize,
) -> rusqlite::Result<Vec<(i64, Summary)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT intent_id, session_id, run_id, req_id, status, seq FROM outbox \
         WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    stmt.query_map(params![after, limit as i64], |r| {
        Ok((
            r.get(5)?,
            Summary {
                intent_id: r.get(0)?,
                session_id: r.get(1)?,
                run_id: r.get(2)?,
                req_id: req_id_column(r, 3)?,
                status: parse_status(&r.get::<_, String>(4)?)?,
            },
        ))
    })?
    .collect()
}

/// How many rows have each status.
pub fn counts(conn: &Connection) -> rusqlite::Result<Vec<(Status, u64)>> {
    let mut stmt =
        conn.prepare_cached("SELECT status, COUNT(*) FROM outbox GROUP BY status ORDER BY status")?;
    stmt.query_map([], |r| {
        Ok((parse_status(&r.get::<_, String>(0)?)?, r.get(1)?))
    })?
    .collect()
}

/// Pending rows targeting a run, in the order they were enqueued.
pub fn pending_for_run(
    conn: &Connection,
    session_id: &str,
    run_id: &str,
) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM outbox WHERE session_id = ?1 AND run_id = ?2 \
         AND status = 'pending' ORDER BY seq"
    ))?;
    stmt.query_map([session_id, run_id], row)?.collect()
}

/// `(session_id, run_id)` of every run with a pending row.
pub fn pending_runs(conn: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT session_id, run_id FROM outbox WHERE status = 'pending' ORDER BY session_id, run_id",
    )?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// Moves the row with `req_id` from pending to `status`. Returns whether it
/// was pending; a row already resolved keeps its status. A row written
/// drops its payload, which may hold a prompt's images: it is never sent
/// again, and the transcript shows what it became.
pub fn resolve(conn: &Connection, req_id: u128, status: Status) -> rusqlite::Result<bool> {
    // Both updates or neither, inside the caller's transaction if it has one.
    conn.execute_batch("SAVEPOINT outbox_resolve")?;
    match resolve_in(conn, req_id, status) {
        Ok(resolved) => {
            conn.execute_batch("RELEASE outbox_resolve")?;
            Ok(resolved)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK TO outbox_resolve; RELEASE outbox_resolve");
            Err(e)
        }
    }
}

fn resolve_in(conn: &Connection, req_id: u128, status: Status) -> rusqlite::Result<bool> {
    let resolved = conn.execute(
        "UPDATE outbox SET status = ?1, \
         payload = CASE WHEN ?1 = 'written' THEN x'' ELSE payload END \
         WHERE req_id = ?2 AND status = 'pending'",
        params![status.as_str(), req_id.to_be_bytes().as_slice()],
    )? > 0;
    if resolved && matches!(status, Status::Failed | Status::Unsent) {
        // A prompt that didn't reach its agent started no turn; sent again,
        // it is marked again.
        let prefix = IntentId::dispatch_prefix_sql("session_id", "run_id");
        let dispatch = IntentId::like_sql(IntentId::DISPATCH);
        conn.execute(
            &format!(
                "UPDATE turn_checkpoints SET started = 0 WHERE (session_id, action_id) IN \
                 (SELECT session_id, substr(intent_id, length({prefix}) + 1) \
                  FROM outbox WHERE req_id = ?1 AND intent_id LIKE {dispatch})"
            ),
            [req_id.to_be_bytes().as_slice()],
        )?;
    }
    Ok(resolved)
}

/// What `in.log` shows for a `req_id`: its strongest record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Missing,
    Accepted,
    Written,
    Failed,
}

/// What is known about a row's run process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// Its shim is alive and chasmd is its controller.
    Alive,
    /// Its child was recorded and is gone.
    Dead,
    /// No child was ever recorded, and none can be: recovery abandoned the
    /// run, or recorded it as a failed spawn before its directory went.
    NeverStarted,
}

/// What recovery does with a pending row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Mark(Status),
    /// The shim has the write and reports its outcome in a `WriteAck`.
    /// Sending it again asks for that outcome without writing it again.
    AwaitAck,
    /// Send it again; the shim writes each `req_id` at most once.
    Resend,
}

/// The reconciliation table for one pending row, given its `in.log`
/// evidence and its run.
pub fn reconcile(evidence: Evidence, run: Run) -> Action {
    match (evidence, run) {
        (Evidence::Written, _) => Action::Mark(Status::Written),
        (Evidence::Failed, _) => Action::Mark(Status::Failed),
        (Evidence::Accepted, Run::Alive) => Action::AwaitAck,
        (Evidence::Missing, Run::Alive) => Action::Resend,
        (Evidence::Missing, Run::NeverStarted) => Action::Mark(Status::Unsent),
        (Evidence::Accepted | Evidence::Missing, _) => Action::Mark(Status::Uncertain),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Connection) {
        let tmp = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        (tmp, conn)
    }

    #[test]
    fn sql_builders_match_intent_ids() {
        let (_tmp, conn) = db();
        let sql = |expr: String, args: [&str; 3]| -> String {
            conn.query_row(
                &format!("SELECT {expr} FROM (SELECT ?1 AS s, ?2 AS r, ?3 AS a)"),
                args,
                |r| r.get(0),
            )
            .unwrap()
        };
        let args = ["sess", "run", "act"];
        for setting in ["mode", "model", "effort"] {
            assert_eq!(
                sql(IntentId::setting_sql(setting, "s", "r", "a"), args),
                IntentId::setting(setting, "sess", "run", "act"),
            );
        }
        assert_eq!(
            sql(IntentId::dispatch_prefix_sql("s", "r"), args) + "act",
            IntentId::dispatch("sess", "run", "act"),
        );
        let like = |kind: &str, id: &str| -> bool {
            conn.query_row(
                &format!("SELECT ?1 LIKE {}", IntentId::like_sql(kind)),
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert!(like(IntentId::DISPATCH, &IntentId::dispatch("s", "r", "a")));
        assert!(!like(IntentId::DISPATCH, &IntentId::context("s", "r", 1)));
        assert!(like(IntentId::CONTEXT, &IntentId::context("s", "r", 1)));
        assert!(!like(IntentId::CONTEXT, &IntentId::dispatch("s", "r", "a")));
    }

    #[test]
    fn reconciliation_table() {
        use Evidence::*;
        use Run::*;
        let rows = [
            (Written, Alive, Action::Mark(Status::Written)),
            (Written, Dead, Action::Mark(Status::Written)),
            (Failed, Alive, Action::Mark(Status::Failed)),
            (Failed, Dead, Action::Mark(Status::Failed)),
            (Accepted, Alive, Action::AwaitAck),
            (Accepted, Dead, Action::Mark(Status::Uncertain)),
            (Missing, Alive, Action::Resend),
            (Missing, Dead, Action::Mark(Status::Uncertain)),
            (Missing, NeverStarted, Action::Mark(Status::Unsent)),
        ];
        for (evidence, run, action) in rows {
            assert_eq!(reconcile(evidence, run), action, "{evidence:?} {run:?}");
        }
    }

    #[test]
    fn an_intent_keeps_its_action() {
        let (_tmp, conn) = db();
        let action: ActionId = "01JF0000000000000000000000".parse().unwrap();
        let id = IntentId::dispatch("s", "r", "p1");
        let row = enqueue_action(
            &conn,
            Intent {
                id: &id,
                session: "s",
                run: "r",
                kind: "user",
                payload: b"x",
                action: Some(action),
            },
            1,
        )
        .unwrap();
        assert_eq!(super::action(&conn, row.req_id).unwrap(), Some(action));
        assert!(matches!(
            enqueue(&conn, &id, "s", "r", "user", b"x", 1),
            Err(EnqueueError::Conflict(_))
        ));
        let raw = enqueue(&conn, "raw:s:r:n", "s", "r", "raw", b"x", 1).unwrap();
        assert_eq!(super::action(&conn, raw.req_id).unwrap(), None);
        assert_eq!(super::action(&conn, 7).unwrap(), None);
    }

    /// A prompt that didn't reach its agent started no turn; one written
    /// did. A send to an earlier run left pending changes nothing.
    #[test]
    fn a_prompt_not_sent_starts_no_turn() {
        let (_tmp, conn) = db();
        for (action, run) in [("p1", "r0"), ("p1", "r"), ("p2", "r")] {
            crate::checkpoints::started(&conn, "s", action).unwrap();
            let row = enqueue(
                &conn,
                &IntentId::dispatch("s", run, action),
                "s",
                run,
                "user",
                b"x",
                1,
            )
            .unwrap();
            let status = match (action, run) {
                ("p1", "r") => Status::Unsent,
                _ => Status::Written,
            };
            if run == "r" {
                assert!(resolve(&conn, row.req_id, status).unwrap());
            }
        }
        let started: Vec<(String, bool)> = conn
            .prepare("SELECT action_id, started FROM turn_checkpoints ORDER BY action_id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(started, [("p1".to_owned(), false), ("p2".to_owned(), true)]);
    }

    #[test]
    fn rows_are_listed_a_page_at_a_time_and_counted() {
        let (_tmp, conn) = db();
        for p in ["p1", "p2", "p3"] {
            enqueue(
                &conn,
                &IntentId::dispatch("s", "r", p),
                "s",
                "r",
                "user",
                b"x",
                1,
            )
            .unwrap();
        }
        let first = summaries_after(&conn, 0, 2).unwrap();
        let ids = |rows: &[(i64, Summary)]| -> Vec<String> {
            rows.iter().map(|(_, s)| s.intent_id.clone()).collect()
        };
        assert_eq!(
            ids(&first),
            [
                IntentId::dispatch("s", "r", "p1"),
                IntentId::dispatch("s", "r", "p2")
            ]
        );
        let rest = summaries_after(&conn, first[1].0, 2).unwrap();
        assert_eq!(ids(&rest), [IntentId::dispatch("s", "r", "p3")]);
        resolve(&conn, rest[0].1.req_id, Status::Written).unwrap();
        assert_eq!(
            counts(&conn).unwrap(),
            [(Status::Pending, 2), (Status::Written, 1)]
        );
    }

    #[test]
    fn same_trigger_gives_one_row() {
        let (_tmp, conn) = db();
        let id = IntentId::dispatch("s", "r", "p1");
        let a = enqueue(&conn, &id, "s", "r", "user", b"x", 1).unwrap();
        let b = enqueue(&conn, &id, "s", "r", "user", b"x", 2).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.req_id, req_id(&id));
        assert_eq!(summaries(&conn).unwrap().len(), 1);
        assert!(matches!(
            enqueue(&conn, &id, "s", "r", "user", b"y", 3),
            Err(EnqueueError::Conflict(_))
        ));
        let big = vec![b'x'; MAX_WRITE + 1];
        assert!(matches!(
            enqueue(&conn, "big", "s", "r", "user", &big, 4),
            Err(EnqueueError::TooLarge(_))
        ));
        assert_eq!(summaries(&conn).unwrap().len(), 1);
    }

    #[test]
    fn rows_are_in_enqueue_order_whatever_the_clock_says() {
        let (_tmp, conn) = db();
        for (prompt, now_ms) in [("first", 3000), ("second", 1000), ("third", 2000)] {
            enqueue(&conn, prompt, "s", "r", "user", prompt.as_bytes(), now_ms).unwrap();
        }
        // Enqueued again: still one row, in its first place.
        enqueue(&conn, "first", "s", "r", "user", b"first", 4000).unwrap();
        let pending: Vec<String> = pending_for_run(&conn, "s", "r")
            .unwrap()
            .into_iter()
            .map(|r| r.intent_id)
            .collect();
        assert_eq!(pending, ["first", "second", "third"]);
        let listed: Vec<String> = summaries(&conn)
            .unwrap()
            .into_iter()
            .map(|r| r.intent_id)
            .collect();
        assert_eq!(listed, ["first", "second", "third"]);
    }

    #[test]
    fn resolve_only_moves_pending_rows() {
        let (_tmp, conn) = db();
        let row = enqueue(&conn, "approve:s:r:1", "s", "r", "control", b"x", 1).unwrap();
        // Another session's run with the same ID is another run.
        enqueue(&conn, "approve:t:r:1", "t", "r", "control", b"x", 1).unwrap();
        assert_eq!(
            pending_runs(&conn).unwrap(),
            [("s".into(), "r".into()), ("t".into(), "r".into())]
        );
        assert_eq!(
            pending_for_run(&conn, "s", "r").unwrap(),
            std::slice::from_ref(&row)
        );
        assert!(resolve(&conn, row.req_id, Status::Written).unwrap());
        assert!(!resolve(&conn, row.req_id, Status::Uncertain).unwrap());
        assert_eq!(
            get(&conn, "approve:s:r:1").unwrap().unwrap().status,
            Status::Written
        );
        assert!(pending_for_run(&conn, "s", "r").unwrap().is_empty());
        assert_eq!(pending_for_run(&conn, "t", "r").unwrap().len(), 1);
    }

    /// A failed second update leaves the row pending, bare or inside the
    /// caller's transaction.
    #[test]
    fn resolve_changes_both_tables_or_neither() {
        for in_tx in [false, true] {
            let (_tmp, mut conn) = db();
            crate::checkpoints::started(&conn, "s", "p1").unwrap();
            let row = enqueue(
                &conn,
                &IntentId::dispatch("s", "r", "p1"),
                "s",
                "r",
                "user",
                b"x",
                1,
            )
            .unwrap();
            conn.execute_batch("DROP TABLE turn_checkpoints").unwrap();
            if in_tx {
                let tx = conn.transaction().unwrap();
                assert!(resolve(&tx, row.req_id, Status::Unsent).is_err());
            } else {
                assert!(resolve(&conn, row.req_id, Status::Unsent).is_err());
            }
            assert_eq!(
                get(&conn, &IntentId::dispatch("s", "r", "p1"))
                    .unwrap()
                    .unwrap()
                    .status,
                Status::Pending
            );
        }
    }

    #[test]
    fn req_id_is_pinned() {
        // chasmd builds must agree on an intent's req_id across restarts.
        assert_eq!(
            format!("{:032x}", req_id("dispatch:p1")),
            "821ec1fd554fa356d02ecda8a22069a9"
        );
        assert_ne!(req_id("dispatch:p1"), req_id("dispatch:p2"));
    }
}
