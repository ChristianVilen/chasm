//! Adoption: gives the sessions and terminals of a channel from before
//! layouts their tabs, once.
//!
//! The first chasmd with layouts, once it has recovered every run, appends a
//! tab to its owner's layout for each resource made before it that no
//! layout shows: every session whose current run hasn't ended (one with no
//! run yet included) and every open shell, in order of creation. One made
//! since was placed by the action that made it, or left out of every
//! layout on purpose. A session that has ended
//! stays in no pane; a popup never has one. A session whose directory no
//! registered worktree holds belongs to no layout: it stays in no pane, as
//! a session the Index lists with no project.
//!
//! The selection the app stored in its UI state blob, an agent or a
//! terminal, becomes the restored selection: its worktree is selected, and
//! its pane and tab there, unless chasmd already has a selected worktree.
//! A selected session that has ended gets its tab too.
//!
//! Adoption, its selection and the mark that it is done are one
//! transaction, so it happens whole and only once: a resource out of every
//! layout afterwards was taken out on purpose, or created by an action that
//! placed it nowhere, and the selection is chasmd's own. If git can't list a
//! project, adoption waits for the next start, still taking only what was
//! made before layouts. A tab that doesn't fit its
//! layout, past [`MAX_WINDOWS`](chasm_protocol::layout::MAX_WINDOWS) or the
//! snapshot's budget, is left out, with the rest of its worktree's.

use std::path::PathBuf;

use chasm_model::{SessionId, TerminalId};
use rusqlite::TransactionBehavior;
use serde::Deserialize;

use super::*;

/// Adopts what an earlier version left, unless that is done. Returns
/// whether a layout or the selection changed. Asks git first, outside the
/// transaction.
pub(crate) fn adopt(shared: &Shared) -> Result<bool, String> {
    let done = |db: &Connection| {
        db.query_row(
            "SELECT layouts_adopted_at IS NOT NULL FROM daemon WHERE id = 1",
            [],
            |r| r.get::<_, bool>(0),
        )
    };
    if done(&shared.db()).map_err(|e| e.to_string())? {
        return Ok(false);
    }
    let listed = listed(shared, true)?;
    let mut db = shared.db();
    let stored = (|| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if done(&tx)? {
            return Ok(false);
        }
        let changed = adopt_in(&tx, &listed)?;
        tx.execute(
            "UPDATE daemon SET layouts_adopted_at = ?1 WHERE id = 1",
            [now_ms()],
        )?;
        tx.commit()?;
        Ok(changed)
    })();
    stored.map_err(|e: rusqlite::Error| e.to_string())
}

/// What the UI state blob of an earlier app selected: version 2's agent or
/// terminal, or version 1's agent.
fn legacy_selection(blob: &str) -> Option<Binding> {
    #[derive(Deserialize)]
    struct Version {
        v: u32,
    }
    #[derive(Deserialize)]
    struct V1 {
        #[serde(default)]
        selected: Option<SessionId>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Selected {
        Agent(SessionId),
        Terminal(TerminalId),
    }
    #[derive(Deserialize)]
    struct V2 {
        #[serde(default)]
        selected: Option<Selected>,
    }
    match serde_json::from_str::<Version>(blob).ok()?.v {
        1 => serde_json::from_str::<V1>(blob)
            .ok()?
            .selected
            .map(|session| Binding::Agent { session }),
        2 => serde_json::from_str::<V2>(blob)
            .ok()?
            .selected
            .map(|selected| match selected {
                Selected::Agent(session) => Binding::Agent { session },
                Selected::Terminal(terminal) => Binding::Terminal { terminal },
            }),
        _ => None,
    }
}

/// A resource to adopt: when it was created, its ID, its owner and what a
/// pane showing it binds.
type Candidate = (i64, String, WorktreeRef, Binding);

/// The sessions and open shells made before layouts to adopt, in order of
/// creation, with the session `selected` even if it has ended. `listed`
/// are the worktrees sessions may belong to.
fn candidates(
    tx: &Connection,
    listed: &[(ProjectId, PathBuf)],
    selected: Option<&Binding>,
) -> rusqlite::Result<Vec<Candidate>> {
    let since: i64 = tx.query_row("SELECT layouts_since FROM daemon WHERE id = 1", [], |r| {
        r.get(0)
    })?;
    let mut out = Vec::new();
    let mut stmt = tx.prepare(
        "SELECT session_id, cwd, created_at, current_run IS NULL OR NOT EXISTS \
         (SELECT 1 FROM runs r WHERE r.session_id = s.session_id AND r.run_id = s.current_run) \
         FROM sessions s WHERE created_at < ?1 AND NOT EXISTS \
         (SELECT 1 FROM dispositions d WHERE d.session_id = s.session_id \
          AND d.kind = 'settled')",
    )?;
    let rows = stmt.query_map([since], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, bool>(3)?,
        ))
    })?;
    for row in rows {
        let (id, cwd, created, live) = row?;
        let session: SessionId = id
            .parse()
            .map_err(|e| bad_column(format!("session_id {id:?}: {e}")))?;
        let binding = Binding::Agent { session };
        if !live && selected != Some(&binding) {
            continue;
        }
        if let Some(owner) = owner_in(listed, Path::new(&cwd)) {
            out.push((created, id, owner, binding));
        }
    }
    let mut stmt = tx.prepare(
        "SELECT terminal_id, project_id, worktree, created_at FROM terminals \
         WHERE kind = 'shell' AND one_shot = 0 AND closed_at IS NULL AND created_at < ?1",
    )?;
    let rows = stmt.query_map([since], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    for row in rows {
        let (id, project, path, created) = row?;
        let terminal: TerminalId = id
            .parse()
            .map_err(|e| bad_column(format!("terminal_id {id:?}: {e}")))?;
        let owner = WorktreeRef {
            project: ProjectId(project),
            path,
        };
        out.push((created, id, owner, Binding::Terminal { terminal }));
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    Ok(out)
}

/// Adopts in `tx`, with `listed` the worktrees sessions may belong to.
/// Returns whether a layout or the selection changed.
fn adopt_in(tx: &Connection, listed: &[(ProjectId, PathBuf)]) -> rusqlite::Result<bool> {
    let selected = crate::publish::global::ui_state(tx)?
        .as_deref()
        .and_then(legacy_selection);
    let existing = layouts(tx)?;
    let shown: std::collections::HashSet<Binding> = existing
        .iter()
        .flat_map(|l| l.bindings().into_iter().cloned())
        .collect();
    // Every worktree with a layout or something to adopt, the selection
    // may be in any of them.
    let mut worktrees: Vec<(WorktreeRef, Vec<Binding>)> = existing
        .into_iter()
        .map(|l| (l.worktree, Vec::new()))
        .collect();
    for (_, _, owner, binding) in candidates(tx, listed, selected.as_ref())? {
        if shown.contains(&binding) {
            continue;
        }
        match worktrees.iter_mut().find(|(w, _)| *w == owner) {
            Some((_, bindings)) => bindings.push(binding),
            None => worktrees.push((owner, vec![binding])),
        }
    }
    worktrees.sort_by(|(a, _), (b, _)| (&a.project.0, &a.path).cmp(&(&b.project.0, &b.path)));

    let restore = selection(tx)?.is_none();
    let mut selected_worktree = None;
    let mut changed = false;
    for (worktree, bindings) in worktrees {
        let stored = stored(tx, &worktree)?;
        let before = stored
            .layout
            .unwrap_or_else(|| WorktreeLayout::new(worktree.clone(), LayoutRev(0)));
        let mut layout = before.clone();
        for binding in bindings {
            let mut next = layout.clone();
            let (window, pane) = (
                WindowId(ulid::Ulid::generate()),
                PaneId(ulid::Ulid::generate()),
            );
            let opened = next.open_window(window, pane, binding.clone(), None, false);
            if opened.is_err() || !fits(tx, Change::Layout(&worktree, row_bytes(&next)))? {
                eprintln!(
                    "chasmd: no room to adopt {binding:?} and later resources in {}",
                    worktree.path
                );
                break;
            }
            layout = next;
        }
        let mut holds_selected = false;
        if restore && let Some((window, pane)) = selected.as_ref().and_then(|b| layout.find(b)) {
            layout
                .select_pane(window, pane)
                .expect("a pane found is selectable");
            if before.windows.is_empty() {
                // Its tabs are all new: none was selected before.
                layout.previous = None;
            }
            holds_selected = true;
        }
        if holds_selected {
            selected_worktree = Some(worktree.clone());
        }
        if layout == before {
            continue;
        }
        layout.rev = LayoutRev(stored.rev + 1);
        layout
            .validate()
            .map_err(|e| bad_column(format!("adopted layout of {}: {e:?}", worktree.path)))?;
        let bytes = row_bytes(&layout);
        if !fits(tx, Change::Layout(&worktree, bytes))? {
            eprintln!("chasmd: no room to adopt resources in {}", worktree.path);
            if holds_selected {
                selected_worktree = None;
            }
            continue;
        }
        store(tx, &layout, Some(bytes))?;
        changed = true;
    }
    if let Some(worktree) = selected_worktree {
        let restored = WorkspaceSelection {
            rev: LayoutRev(1),
            worktree: Some(worktree.clone()),
        };
        if fits(tx, Change::Selection(&restored))? {
            tx.execute(
                "INSERT INTO workspace_selection (id, rev, project_id, worktree) \
                 VALUES (1, 1, ?1, ?2)",
                params![worktree.project.0, worktree.path],
            )?;
            changed = true;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Connection) {
        let tmp = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        (tmp, conn)
    }

    fn worktree(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn session(conn: &Connection, cwd: &str, created: i64, run: Option<&str>) -> SessionId {
        let id = SessionId(ulid::Ulid::generate());
        conn.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES (?1, 'default', ?2, ?3, ?4)",
            params![id.to_string(), cwd, run, created],
        )
        .unwrap();
        id
    }

    fn terminal(conn: &Connection, path: &str, kind: &str, created: i64) -> TerminalId {
        let id = TerminalId(ulid::Ulid::generate());
        conn.execute(
            "INSERT INTO terminals (terminal_id, project_id, worktree, kind, current_run, \
             created_at) VALUES (?1, 'p', ?2, ?3, '1', ?4)",
            params![id.to_string(), path, kind, created],
        )
        .unwrap();
        id
    }

    fn end(conn: &Connection, id: &str, run: &str) {
        crate::seal::record_failed(conn, id, run, "gone", 0).unwrap();
    }

    fn ui_state(conn: &Connection, blob: &str) {
        conn.execute("INSERT INTO ui_state (id, blob) VALUES (1, ?1)", [blob])
            .unwrap();
    }

    fn agent(session: SessionId) -> Binding {
        Binding::Agent { session }
    }

    fn shell(terminal: TerminalId) -> Binding {
        Binding::Terminal { terminal }
    }

    /// Each tab's single binding, in tab order.
    fn tabs(layout: &WorktreeLayout) -> Vec<Binding> {
        layout
            .windows
            .iter()
            .map(|w| match &w.root.leaves()[..] {
                [(_, b)] => (*b).clone(),
                other => panic!("not one leaf: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn reads_both_legacy_versions() {
        const ID: &str = "01JEB6Q8Z3M4N5P6Q7R8S9T0VW";
        let id = ID.parse().unwrap();
        assert_eq!(
            legacy_selection(&format!(r#"{{"v":2,"selected":{{"agent":"{ID}"}}}}"#)),
            Some(Binding::Agent { session: id })
        );
        assert_eq!(
            legacy_selection(&format!(r#"{{"v":2,"selected":{{"terminal":"{ID}"}}}}"#)),
            Some(Binding::Terminal {
                terminal: ID.parse().unwrap()
            })
        );
        assert_eq!(
            legacy_selection(&format!(r#"{{"v":1,"selected":"{ID}"}}"#)),
            Some(Binding::Agent { session: id })
        );
        for blob in [
            r#"{"v":2}"#,
            r#"{"v":1}"#,
            r#"{"v":3,"selected":"x"}"#,
            "nope",
        ] {
            assert_eq!(legacy_selection(blob), None, "{blob}");
        }
    }

    #[test]
    fn adopts_open_resources_in_creation_order_and_restores_the_selection() {
        let (tmp, conn) = db();
        let w = tmp.path().join("w");
        let nested = w.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let w = std::fs::canonicalize(w).unwrap();
        let wp = w.to_str().unwrap();
        let listed = [
            (ProjectId("p".into()), w.clone()),
            (ProjectId("q".into()), w.join("nested")),
        ];
        let new = session(&conn, wp, 30, None);
        let running = session(&conn, wp, 10, Some("1"));
        let ended = session(&conn, wp, 5, Some("2"));
        end(&conn, &ended.to_string(), "2");
        let selected_ended = session(&conn, wp, 50, Some("1"));
        end(&conn, &selected_ended.to_string(), "1");
        let loose = session(&conn, "/nowhere", 1, None);
        // Made since layouts: placed, or left out, by what made it.
        let later = session(&conn, wp, i64::MAX, None);
        let inner = session(&conn, nested.to_str().unwrap(), 2, None);
        let open = terminal(&conn, wp, "shell", 20);
        let exited = terminal(&conn, wp, "shell", 40);
        end(&conn, &exited.to_string(), "1");
        terminal(&conn, wp, "popup", 0);
        let closed = terminal(&conn, wp, "shell", 0);
        conn.execute(
            "UPDATE terminals SET closed_at = 1 WHERE terminal_id = ?1",
            [closed.to_string()],
        )
        .unwrap();
        ui_state(
            &conn,
            &format!(r#"{{"v":2,"selected":{{"agent":"{selected_ended}"}}}}"#),
        );

        assert!(adopt_in(&conn, &listed).unwrap());
        let all = layouts(&conn).unwrap();
        assert_eq!(all.len(), 2);
        let main = all.iter().find(|l| l.worktree == worktree(wp)).unwrap();
        assert_eq!(main.rev, LayoutRev(1));
        assert_eq!(
            tabs(main),
            [
                agent(running),
                shell(open),
                agent(new),
                shell(exited),
                agent(selected_ended)
            ]
        );
        let (window, pane) = main.find(&agent(selected_ended)).unwrap();
        assert_eq!(main.active, Some(window));
        assert_eq!(main.previous, None);
        assert_eq!(main.window(window).unwrap().selected, pane);
        let inner_layout = all.iter().find(|l| l.worktree.project.0 == "q").unwrap();
        assert_eq!(tabs(inner_layout), [agent(inner)]);
        let selection = selection(&conn).unwrap().unwrap();
        assert_eq!(selection.rev, LayoutRev(1));
        assert_eq!(selection.worktree, Some(worktree(wp)));
        assert!(all.iter().all(|l| {
            [loose, ended, later]
                .iter()
                .all(|s| l.find(&agent(*s)).is_none())
        }));

        // Again: everything is shown, the selection is chasmd's.
        assert!(!adopt_in(&conn, &listed).unwrap());
        assert_eq!(layouts(&conn).unwrap(), all);
    }

    #[test]
    fn keeps_existing_tabs_and_selects_a_shown_terminal() {
        let (_tmp, conn) = db();
        let (first, second) = (
            terminal(&conn, "/w", "shell", 20),
            terminal(&conn, "/w", "shell", 10),
        );
        place_new(&conn, &worktree("/w"), shell(first))
            .unwrap()
            .unwrap();
        ui_state(
            &conn,
            &format!(r#"{{"v":2,"selected":{{"terminal":"{first}"}}}}"#),
        );
        assert!(adopt_in(&conn, &[]).unwrap());
        let layout = &layouts(&conn).unwrap()[0];
        assert_eq!(layout.rev, LayoutRev(2));
        assert_eq!(tabs(layout), [shell(first), shell(second)]);
        assert_eq!(layout.active, layout.find(&shell(first)).map(|(w, _)| w));
        assert_eq!(
            selection(&conn).unwrap().unwrap().worktree,
            Some(worktree("/w"))
        );
    }

    #[test]
    fn a_full_layout_leaves_the_rest_out() {
        let (_tmp, conn) = db();
        let max = chasm_protocol::layout::MAX_WINDOWS;
        let ids: Vec<_> = (0..max + 2)
            .map(|i| terminal(&conn, "/w", "shell", i as i64))
            .collect();
        assert!(adopt_in(&conn, &[]).unwrap());
        let layout = &layouts(&conn).unwrap()[0];
        assert_eq!(layout.windows.len(), max);
        assert_eq!(
            tabs(layout),
            ids[..max].iter().map(|t| shell(*t)).collect::<Vec<_>>()
        );
    }
}
