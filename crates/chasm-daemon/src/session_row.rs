//! What single columns of a session's row in `chasm.sqlite` say. A session
//! without a row is [`rusqlite::Error::QueryReturnedNoRows`], for the caller
//! to fail on or to take as none.

use rusqlite::{Connection, types::FromSql};

/// The run `session` started last; `None` before its first.
pub(crate) fn current_run(db: &Connection, session: &str) -> rusqlite::Result<Option<String>> {
    column(db, "current_run", session)
}

/// The directory `session` works in.
pub(crate) fn cwd(db: &Connection, session: &str) -> rusqlite::Result<String> {
    column(db, "cwd", session)
}

fn column<T: FromSql>(db: &Connection, name: &str, session: &str) -> rusqlite::Result<T> {
    let sql = format!("SELECT {name} FROM sessions WHERE session_id = ?1");
    db.query_row(&sql, [session], |r| r.get(0))
}
