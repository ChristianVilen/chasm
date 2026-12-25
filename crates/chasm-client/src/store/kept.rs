//! What an `Index` view keeps through a restart of chasmd.
//!
//! A chasmd that starts sends its projects before it has read their
//! worktrees and images, and its sessions without the worktrees they are
//! in. The view keeps those it had until chasmd says of the project that
//! they were read. chasmd's words are rewritten before they apply, so the
//! view needs no record of what is kept: every worktree of a project with
//! `worktrees_unread`, and every session in one, is.

use std::collections::{HashMap, HashSet};

use chasm_protocol::{Key, Op, ProjectId, ProjectRow, Row, SessionSummary};

type Rows = HashMap<Key, Row>;

fn project<'a>(rows: &'a Rows, id: &ProjectId) -> Option<&'a ProjectRow> {
    match rows.get(&Key::Project { id: id.clone() })? {
        Row::Project(p) => Some(p),
        _ => None,
    }
}

/// Gives `new` what chasmd has yet to read of it from `old`.
fn keep_project(old: &ProjectRow, new: &mut ProjectRow) {
    if new.worktrees_unread {
        new.former.clone_from(&old.former);
    }
    if new.images_unread {
        new.images.clone_from(&old.images);
    }
}

/// Leaves `new`, in no worktree chasmd knows of, where `old` was if that
/// is in a project `unread`.
fn keep_place(old: &SessionSummary, new: &mut SessionSummary, unread: impl Fn(&ProjectId) -> bool) {
    if new.project.is_none()
        && (&new.cwd, &new.profile) == (&old.cwd, &old.profile)
        && old.project.as_ref().is_some_and(unread)
    {
        new.project.clone_from(&old.project);
        new.worktree.clone_from(&old.worktree);
    }
}

/// Completes `new`, a snapshot's rows, from the view it replaces.
pub(super) fn snapshot(old: &Rows, new: &mut Rows) {
    let mut unread = HashSet::new();
    for row in new.values_mut() {
        let Row::Project(p) = row else { continue };
        if let Some(old) = project(old, &p.id) {
            keep_project(old, p);
        }
        if p.worktrees_unread {
            unread.insert(p.id.clone());
        }
    }
    if unread.is_empty() {
        return;
    }
    for (key, row) in old {
        match row {
            Row::Worktree(w) if unread.contains(&w.project) => {
                new.entry(key.clone()).or_insert_with(|| row.clone());
            }
            Row::Session(old) => {
                if let Some(Row::Session(new)) = new.get_mut(key) {
                    keep_place(old, new, |id| unread.contains(id));
                }
            }
            _ => {}
        }
    }
}

/// A delta's `ops` as they apply to `rows`: with what chasmd has yet to
/// read, and without what was kept of a project it has read now.
pub(super) fn delta(rows: &Rows, mut ops: Vec<Op>) -> Vec<Op> {
    let unread = |id: &ProjectId| project(rows, id).is_some_and(|p| p.worktrees_unread);
    // The projects whose worktrees chasmd now tells, or that are gone.
    let told: HashSet<ProjectId> = (ops.iter())
        .filter_map(|op| match op {
            Op::Upsert(row) => match &**row {
                Row::Project(p) if !p.worktrees_unread => Some(&p.id),
                _ => None,
            },
            Op::Remove(Key::Project { id }) => Some(id),
            _ => None,
        })
        .filter(|id| unread(id))
        .cloned()
        .collect();
    for op in &mut ops {
        let Op::Upsert(row) = op else { continue };
        match &mut **row {
            Row::Project(new) => {
                if let Some(old) = project(rows, &new.id) {
                    keep_project(old, new);
                }
            }
            Row::Session(new) => {
                if let Some(Row::Session(old)) = rows.get(&Key::Session { id: new.id }) {
                    keep_place(old, new, |id| unread(id) && !told.contains(id));
                }
            }
            _ => {}
        }
    }
    if told.is_empty() {
        return ops;
    }
    let named: HashSet<Key> = (ops.iter())
        .filter_map(|op| match op {
            Op::Upsert(row) => Some(row.key()),
            Op::Remove(key) => Some(key.clone()),
            _ => None,
        })
        .collect();
    for (key, row) in rows.iter().filter(|(key, _)| !named.contains(*key)) {
        match row {
            Row::Worktree(w) if told.contains(&w.project) => ops.push(Op::Remove(key.clone())),
            Row::Session(s) if s.project.as_ref().is_some_and(|id| told.contains(id)) => {
                let mut s = s.clone();
                s.project = None;
                s.worktree = None;
                ops.push(Op::Upsert(Box::new(Row::Session(s))));
            }
            _ => {}
        }
    }
    ops
}
