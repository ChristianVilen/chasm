//! Claude's own session transcript (`<config>/projects/<dir>/<sid>.jsonl`):
//! copied into a run's directory when the run ends, and checked against
//! that copy before a resume continues the provider session.
//!
//! chasm never renders a session from this file; the copy is what a resume
//! compares the live file with, and what restores it if Claude's cleanup
//! removed it.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use chasm_model::RunSeq;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::now_ms;
use crate::source::RunSource;

/// Where a run's copy goes, under its directory.
pub const COPY_DIR: &str = "claude";

/// A run's recorded transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    pub run: String,
    pub provider_session: String,
    /// Where Claude keeps it.
    pub source_path: PathBuf,
    pub copy_path: PathBuf,
    pub len: u64,
    pub sha256: Vec<u8>,
}

/// Whether the transcript of `run` has been recorded, copied or not.
pub fn is_recorded(db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT 1 FROM run_jsonl WHERE session_id = ?1 AND run_id = ?2",
        [session, run],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

/// Copies the transcript of `provider_session` as it is now into the
/// directory of `run`, which has ended, and records it. A run recorded
/// already is left alone, so the copy is always what the run left.
pub fn capture(
    db: &Connection,
    source: &dyn RunSource,
    session: &str,
    run: RunSeq,
    provider_session: Option<&str>,
) -> Result<(), String> {
    let run_id = run.to_string();
    if is_recorded(db, session, &run_id).map_err(|e| e.to_string())? {
        return Ok(());
    }
    let record = |state: &str, found: Option<(&Path, &Path, u64, &[u8])>| {
        db.execute(
            "INSERT OR IGNORE INTO run_jsonl (session_id, run_id, provider_session_id, state, \
             source_path, copy_path, len, sha256, recorded_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                session,
                run_id,
                provider_session,
                state,
                found.map(|f| f.0.to_string_lossy().into_owned()),
                found.map(|f| f.1.to_string_lossy().into_owned()),
                found.map(|f| f.2 as i64),
                found.map(|f| f.3),
                now_ms()
            ],
        )
        .map(drop)
        .map_err(|e| format!("cannot record the transcript of run {run}: {e}"))
    };
    let Some(sid) = provider_session else {
        return record("none", None);
    };
    // It names files: one path component, as Claude's session UUIDs are.
    if !is_file_name(sid) {
        return record("missing", None);
    }
    let intent = source
        .intent(session, run)
        .map_err(|e| format!("cannot read the intent of run {run}: {e}"))?;
    let env = intent.map(|i| i.env).unwrap_or_default();
    let Some(found) = config_dir(env.get("CLAUDE_CONFIG_DIR"), env.get("HOME"))
        .and_then(|config| find(&config, sid))
    else {
        return record("missing", None);
    };
    let dir = source.dir(session, run).join(COPY_DIR);
    let copy = dir.join(format!("{sid}.jsonl"));
    let (len, sha) = copy_file(&found, &copy)
        .map_err(|e| format!("cannot copy {} to {}: {e}", found.display(), copy.display()))?;
    record("copied", Some((&found, &copy, len, &sha)))
}

/// The copy of `provider_session`'s transcript the session's last run
/// with it left, if that run's was copied. An earlier run's copy lacks what
/// the later run added, so it never stands in.
pub fn latest(
    db: &Connection,
    session: &str,
    provider_session: &str,
) -> rusqlite::Result<Option<Recorded>> {
    db.query_row(
        "SELECT run_id, state, source_path, copy_path, len, sha256 FROM run_jsonl \
         WHERE session_id = ?1 AND provider_session_id = ?2 \
         ORDER BY CAST(run_id AS INTEGER) DESC LIMIT 1",
        [session, provider_session],
        |r| {
            if r.get::<_, String>(1)? != "copied" {
                return Ok(None);
            }
            Ok(Some(Recorded {
                run: r.get(0)?,
                provider_session: provider_session.to_owned(),
                source_path: PathBuf::from(r.get::<_, String>(2)?),
                copy_path: PathBuf::from(r.get::<_, String>(3)?),
                len: r.get::<_, i64>(4)? as u64,
                sha256: r.get(5)?,
            }))
        },
    )
    .optional()
    .map(Option::flatten)
}

fn is_file_name(sid: &str) -> bool {
    !sid.is_empty() && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Claude's configuration directory: `CLAUDE_CONFIG_DIR`, or `~/.claude`.
pub(crate) fn config_dir(config: Option<&String>, home: Option<&String>) -> Option<PathBuf> {
    match config {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => home.map(|home| Path::new(home).join(".claude")),
    }
}

/// The transcript of `sid` under `config`. Found by its name, a UUID,
/// rather than by rebuilding the project directory's name from the cwd.
pub(crate) fn find(config: &Path, sid: &str) -> Option<PathBuf> {
    if !is_file_name(sid) {
        return None;
    }
    let name = format!("{sid}.jsonl");
    fs::read_dir(config.join("projects"))
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(&name))
        .find(|path| path.is_file())
}

/// Length and SHA-256 of the file at `path`, `None` if there is none.
pub fn digest(path: &Path) -> io::Result<Option<(u64, Vec<u8>)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut hash = Sha256::new();
    let mut len = 0;
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(Some((len, hash.finalize().to_vec())));
        }
        hash.update(&buf[..n]);
        len += n as u64;
    }
}

/// Copies `from` to `to` through a temporary file, synced and renamed into
/// place, and returns the length and SHA-256 of the bytes copied.
pub fn copy_file(from: &Path, to: &Path) -> io::Result<(u64, Vec<u8>)> {
    let dir = to.parent().ok_or_else(|| io::Error::other("no parent"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = to.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let copied = copy_to(from, &tmp);
    if copied.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    let copied = copied?;
    fs::rename(&tmp, to)?;
    File::open(dir)?.sync_all()?;
    Ok(copied)
}

fn copy_to(from: &Path, tmp: &Path) -> io::Result<(u64, Vec<u8>)> {
    let mut src = File::open(from)?;
    let mut dst = File::options().write(true).create_new(true).open(tmp)?;
    let mut hash = Sha256::new();
    let mut len = 0;
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        dst.write_all(&buf[..n])?;
        len += n as u64;
    }
    dst.sync_all()?;
    Ok((len, hash.finalize().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_session_names_one_file() {
        assert!(is_file_name("3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915"));
        for bad in ["", "..", "a/b", "/abs", "a.b"] {
            assert!(!is_file_name(bad), "{bad}");
        }
    }

    #[test]
    fn only_the_last_run_with_the_provider_session_is_checked_against() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let row = |run: &str, state: &str| {
            let copied = state == "copied";
            db.execute(
                "INSERT INTO run_jsonl (session_id, run_id, provider_session_id, state, \
                 source_path, copy_path, len, sha256, recorded_at) \
                 VALUES ('S', ?1, 'p', ?2, ?3, ?3, ?4, ?5, 0)",
                params![
                    run,
                    state,
                    copied.then_some("/x"),
                    copied.then_some(1),
                    copied.then_some(vec![0u8])
                ],
            )
            .unwrap();
        };
        row("1", "copied");
        assert_eq!(latest(&db, "S", "p").unwrap().unwrap().run, "1");
        row("2", "missing");
        assert_eq!(latest(&db, "S", "p").unwrap(), None);
        row("10", "copied");
        assert_eq!(latest(&db, "S", "p").unwrap().unwrap().run, "10");
        assert_eq!(latest(&db, "S", "other").unwrap(), None);
    }

    #[test]
    fn config_dir_prefers_claude_config_dir() {
        let (c, h) = ("/c".to_owned(), "/h".to_owned());
        assert_eq!(config_dir(Some(&c), Some(&h)), Some(PathBuf::from("/c")));
        assert_eq!(
            config_dir(Some(&String::new()), Some(&h)),
            Some(PathBuf::from("/h/.claude"))
        );
        assert_eq!(config_dir(None, None), None);
    }

    #[test]
    fn found_by_name_copied_and_digested() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("projects/-private-tmp-p");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("sid.jsonl"), b"{\"a\":1}\n").unwrap();
        assert_eq!(find(tmp.path(), "other"), None);
        let found = find(tmp.path(), "sid").unwrap();
        let to = tmp.path().join("run/claude/sid.jsonl");
        let (len, sha) = copy_file(&found, &to).unwrap();
        assert_eq!(len, 8);
        assert_eq!(digest(&to).unwrap(), Some((len, sha)));
        assert_eq!(digest(&tmp.path().join("none")).unwrap(), None);
    }
}
