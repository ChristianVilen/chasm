//! The projects the app's sidebar lists, in the user's order.
//!
//! The list is one table for every profile, since a project belongs to one
//! profile and the lists of two profiles share no project. A move
//! renumbers the whole table, so what two windows move at once is placed
//! against each other's result, not against the list each saw.

use std::collections::HashSet;

use chasm_protocol::{ProjectId, SidebarPlace};
use rusqlite::{Connection, params};

/// The listed projects, in order.
pub(crate) fn list(db: &Connection) -> rusqlite::Result<Vec<ProjectId>> {
    db.prepare(
        "SELECT s.project_id FROM sidebar_projects s \
         JOIN projects p USING (project_id) ORDER BY s.position, s.project_id",
    )?
    .query_map([], |r| Ok(ProjectId(r.get(0)?)))?
    .collect()
}

/// Projects whose next automatic keep needs current managed work.
pub(crate) fn closed<'a>(
    tx: &Connection,
    projects: &'a [ProjectId],
) -> rusqlite::Result<HashSet<&'a ProjectId>> {
    let mut stmt = tx.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE project_id = ?1 AND sidebar_closed)",
    )?;
    let mut closed = HashSet::new();
    for project in projects {
        if stmt.query_row([&project.0], |r| r.get(0))? {
            closed.insert(project);
        }
    }
    Ok(closed)
}

/// Lists each of `projects` that is a project and isn't listed yet, last.
pub(crate) fn keep(tx: &Connection, projects: &[ProjectId]) -> rusqlite::Result<()> {
    for project in projects {
        tx.execute(
            "INSERT OR IGNORE INTO sidebar_projects (project_id, position) \
             SELECT ?1, COALESCE(MAX(position), -1) + 1 FROM sidebar_projects \
             WHERE EXISTS (SELECT 1 FROM projects WHERE project_id = ?1)",
            [&project.0],
        )?;
    }
    Ok(())
}

/// Lists `project` last unless it is listed, even if it was closed;
/// whether it is a project.
pub(crate) fn reopen(tx: &Connection, project: &ProjectId) -> rusqlite::Result<bool> {
    let found = tx.execute(
        "UPDATE projects SET sidebar_closed = 0 WHERE project_id = ?1",
        [&project.0],
    )? > 0;
    if found {
        keep(tx, std::slice::from_ref(project))?;
    }
    Ok(found)
}

/// Moves listed `project` next to listed `to`'s project; whether both
/// were listed.
pub(crate) fn place(
    tx: &Connection,
    project: &ProjectId,
    to: &SidebarPlace,
) -> rusqlite::Result<bool> {
    let mut order = list(tx)?;
    let (SidebarPlace::Before(target) | SidebarPlace::After(target)) = to;
    if project == target || !order.contains(project) || !order.contains(target) {
        return Ok(false);
    }
    order.retain(|p| p != project);
    let at = order.iter().position(|p| p == target).unwrap_or(0);
    let at = match to {
        SidebarPlace::Before(_) => at,
        SidebarPlace::After(_) => at + 1,
    };
    order.insert(at, project.clone());
    for (position, id) in order.iter().enumerate() {
        tx.execute(
            "UPDATE sidebar_projects SET position = ?2 WHERE project_id = ?1",
            params![id.0, position as i64],
        )?;
    }
    Ok(true)
}

/// Stops listing `project`.
pub(crate) fn remove(tx: &Connection, project: &ProjectId) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE projects SET sidebar_closed = 1 WHERE project_id = ?1",
        [&project.0],
    )?;
    tx.execute(
        "DELETE FROM sidebar_projects WHERE project_id = ?1",
        [&project.0],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE projects (project_id TEXT PRIMARY KEY, sidebar_closed INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE sidebar_projects (project_id TEXT PRIMARY KEY, position INTEGER NOT NULL);
             CREATE TRIGGER gone AFTER DELETE ON projects BEGIN
               DELETE FROM sidebar_projects WHERE project_id = old.project_id; END;
             INSERT INTO projects (project_id) VALUES ('a'), ('b'), ('c'), ('d');",
        )
        .unwrap();
        db
    }

    fn id(s: &str) -> ProjectId {
        ProjectId(s.into())
    }

    fn ids(db: &Connection) -> Vec<String> {
        list(db).unwrap().into_iter().map(|p| p.0).collect()
    }

    #[test]
    fn keeps_new_projects_last_and_leaves_the_listed_where_they_are() {
        let db = db();
        keep(&db, &[id("c"), id("a"), id("nope")]).unwrap();
        assert_eq!(ids(&db), ["c", "a"]);
        keep(&db, &[id("a"), id("b")]).unwrap();
        assert_eq!(ids(&db), ["c", "a", "b"]);
    }

    #[test]
    fn moves_a_project_next_to_another() {
        let db = db();
        keep(&db, &[id("a"), id("b"), id("c")]).unwrap();
        assert!(place(&db, &id("c"), &SidebarPlace::Before(id("a"))).unwrap());
        assert_eq!(ids(&db), ["c", "a", "b"]);
        assert!(place(&db, &id("c"), &SidebarPlace::After(id("b"))).unwrap());
        assert_eq!(ids(&db), ["a", "b", "c"]);
        // Not listed, or itself.
        assert!(!place(&db, &id("d"), &SidebarPlace::After(id("a"))).unwrap());
        assert!(!place(&db, &id("a"), &SidebarPlace::After(id("d"))).unwrap());
        assert!(!place(&db, &id("a"), &SidebarPlace::After(id("a"))).unwrap());
        assert_eq!(ids(&db), ["a", "b", "c"]);
    }

    #[test]
    fn reopening_lists_a_closed_project_last_and_keeps_a_listed_one() {
        let db = db();
        keep(&db, &[id("a"), id("b")]).unwrap();
        remove(&db, &id("a")).unwrap();
        assert!(reopen(&db, &id("a")).unwrap());
        assert!(reopen(&db, &id("b")).unwrap());
        assert_eq!(ids(&db), ["b", "a"]);
        assert!(closed(&db, &[id("a")]).unwrap().is_empty());
        assert!(!reopen(&db, &id("nope")).unwrap());
    }

    #[test]
    fn a_removed_or_deleted_project_leaves_the_list() {
        let db = db();
        keep(&db, &[id("a"), id("b"), id("c")]).unwrap();
        remove(&db, &id("a")).unwrap();
        db.execute("DELETE FROM projects WHERE project_id = 'b'", [])
            .unwrap();
        assert_eq!(ids(&db), ["c"]);
        let rows: i64 = db
            .query_row("SELECT COUNT(*) FROM sidebar_projects", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }
}
