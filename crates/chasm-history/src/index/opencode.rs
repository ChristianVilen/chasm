//! Each session is a virtual file under the database path. Only a
//! successful snapshot can establish which sessions have disappeared.

use super::*;
use crate::opencode::{blocks, open};

const SNAPSHOT_VERSION: u8 = 2;

struct Session {
    id: String,
    cwd: String,
    title: Option<String>,
    updated: i64,
    seq: Option<i64>,
}

fn sessions(db: &Connection) -> Result<Vec<Session>> {
    // Older stores may lack the event cursor. Re-read those sessions.
    let seq = if db.table_exists(None, "event_sequence")? {
        "(SELECT seq FROM event_sequence WHERE aggregate_id=s.id)"
    } else {
        "NULL"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT id,directory,title,time_updated,{seq}
        FROM session_v2 s WHERE parent_id IS NULL ORDER BY time_updated DESC"
    ))?;
    stmt.query_map([], |r| {
        Ok(Session {
            id: r.get(0)?,
            cwd: r.get(1)?,
            title: r.get(2)?,
            updated: r.get(3)?,
            seq: r.get(4)?,
        })
    })?
    .collect()
}

fn parse(db: &Connection, s: &Session) -> Result<Parsed> {
    let mut out = Parsed {
        cwd: Some(crate::canonical_dir(&s.cwd)),
        title: s.title.clone().filter(|t| !t.trim().is_empty()),
        last_ms: Some(s.updated),
        ..Parsed::default()
    };
    blocks(db, &s.id, u64::MAX, usize::MAX, |block| {
        let at = block.at;
        let data = block.data;
        match block.kind.as_str() {
            "user" => {
                if let Some(text) = data["text"].as_str() {
                    out.push(
                        Role::User,
                        Some(at),
                        chasm_model::without_leading_source_lines(text),
                    );
                }
            }
            "text" => {
                if let Some(text) = data["text"].as_str() {
                    out.push(Role::Assistant, Some(at), text)
                }
            }
            "tool" => {
                if let Some(name) = data["name"].as_str() {
                    let state = &data["state"];
                    let (tool, input) = chasm_opencode::tool_fields(
                        name,
                        state["input"].clone(),
                        &state["metadata"],
                    );
                    out.push_tool(Some(at), tool, name, &input);
                }
            }
            _ => {}
        }
    })?;
    out.items.reverse();
    // Item IDs sort by time. Preserve sequence even across clock adjustments.
    let mut last = 0;
    for item in &mut out.items {
        last = last.max(item.at_ms.unwrap_or_default());
        item.at_ms = Some(last);
    }
    Ok(out)
}

impl Index {
    pub(super) fn sync_opencode(&mut self, stats: &mut SyncStats, stop: &AtomicBool) -> Result<()> {
        let Some(adapter) = self.adapter(Harness::OpenCode) else {
            return Ok(());
        };
        let path = adapter.database().map(Path::to_owned);
        let mut stale: HashMap<String, (i64, i64)> = self
            .conn
            .prepare("SELECT path,id,session_id FROM files WHERE harness='opencode'")?
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
            .collect::<Result<_>>()?;
        if let Some(path) = path
            && path.try_exists().unwrap_or(true)
        {
            let snapshot = || {
                let db = open(&path)?;
                db.execute_batch("BEGIN")?;
                let list = sessions(&db)?;
                Ok::<_, rusqlite::Error>((db, list))
            };
            let Ok((db, list)) = snapshot() else {
                stats.failed += 1;
                return Ok(());
            };
            for s in list {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if !chasm_opencode::valid_id(&s.id) || !Path::new(&s.cwd).is_absolute() {
                    continue;
                }
                let source = Source {
                    harness: Harness::OpenCode,
                    path: path.join(&s.id),
                    native_id: Some(s.id.clone()),
                    compressed: false,
                };
                let key = chasm_core::os::path_key(&source.path);
                let old = stale.remove(key.as_ref());
                stats.files += 1;
                let stamp =
                    serde_json::to_string(&(SNAPSHOT_VERSION, s.seq, s.updated, &s.cwd, &s.title))
                        .expect("session revision encodes");
                if s.seq.is_some()
                    && self
                        .known_one(&key)?
                        .is_some_and(|k| k.cursor.head == stamp)
                {
                    stats.unchanged += 1;
                    continue;
                }
                let Ok(parsed) = parse(&db, &s) else {
                    stats.failed += 1;
                    continue;
                };
                if parsed.items.is_empty() {
                    if let Some(old) = old {
                        stale.insert(key.into_owned(), old);
                    }
                    continue;
                }
                let stat = Stat {
                    dev: 0,
                    ino: 0,
                    size: 0,
                    mtime_ns: s.updated.saturating_mul(1_000_000),
                };
                let cursor = Cursor {
                    dev: 0,
                    ino: 0,
                    size: 0,
                    mtime_ns: stat.mtime_ns,
                    offset: 0,
                    head: stamp,
                    tail: String::new(),
                    whole: None,
                    state: Default::default(),
                };
                stats.items += parsed.items.len();
                let tx = self.conn.transaction()?;
                // The projection is authoritative even when a title is cleared.
                if let Some((_, session)) = old
                    && parsed.title.is_none()
                {
                    tx.execute("UPDATE sessions SET named=0 WHERE id=?1", [session])?;
                }
                apply(
                    &tx,
                    &self.texts,
                    &source,
                    &stat,
                    Plan::Replace,
                    parsed,
                    &cursor,
                )?;
                tx.commit()?;
                stats.replaced += 1;
            }
        }
        for (file, session) in stale.into_values() {
            let tx = self.conn.transaction()?;
            remove_file(&tx, &self.texts, file, session)?;
            tx.commit()?;
            stats.removed += 1;
        }
        Ok(())
    }
}
