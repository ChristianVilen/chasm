use super::*;

impl Actor {
    pub(super) fn project(&mut self, mut row: ProjectRow, worktrees: Vec<WorktreeRow>) {
        // The catalog read it before a move or rename it may not see; the
        // profile and custom name stored now are the ones to publish. On a
        // transient reread failure, preserve what is already published so a
        // stale catalog snapshot cannot clobber a newer move or rename.
        match self.setup.db.query_row(
            "SELECT profile_id, renamed FROM projects WHERE project_id = ?1",
            [&row.id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ) {
            Ok((profile, renamed)) => {
                row.profile = profile;
                row.renamed = renamed;
            }
            Err(e) => {
                eprintln!("chasmd: cannot read project {}'s profile: {e}", row.id.0);
                if let Some(existing) = self.index.projects.get(&row.id) {
                    row.profile.clone_from(&existing.profile);
                    row.renamed.clone_from(&existing.renamed);
                }
            }
        }
        if let Some(shared) = self.setup.shared.upgrade()
            && row.kind.is_git()
        {
            let listed: Vec<_> = (worktrees.iter())
                .map(|w| (w.path.clone(), w.branch.clone()))
                .collect();
            if let Err(e) = crate::ci::listed(&shared, &row.id, &listed) {
                eprintln!("chasmd: CI worktrees: {e}")
            }
            crate::merge_removal::listed(&shared, &row.id, listed);
        }
        let old_row = self.index.projects.get(&row.id).cloned();
        let old_paths: BTreeSet<String> = (self.index.worktrees.keys())
            .filter(|(p, _)| *p == row.id)
            .map(|(_, path)| path.clone())
            .collect();
        let mut ops = Vec::new();
        if old_row.as_ref() != Some(&row) {
            self.index.projects.insert(row.id.clone(), row.clone());
            ops.push(Op::Upsert(Box::new(Row::Project(row.clone()))));
        }
        let fresh: BTreeMap<_, _> = worktrees
            .into_iter()
            .map(|w| ((w.project.clone(), w.path.clone()), w))
            .collect();
        let gone: Vec<_> = self
            .index
            .worktrees
            .keys()
            .filter(|(p, _)| *p == row.id)
            .filter(|k| !fresh.contains_key(*k))
            .cloned()
            .collect();
        for key in gone {
            self.index.worktrees.remove(&key);
            ops.push(Op::Remove(Key::Worktree {
                project: key.0,
                path: key.1,
            }));
        }
        // A reload reads no diff stats. The last one stands until the
        // catalog reads the next, unless its worktree or base moved.
        let main_head = |w: &WorktreeRow| (w.main && w.project == row.id).then(|| w.head.clone());
        let same_main =
            fresh.values().find_map(main_head) == self.index.worktrees.values().find_map(main_head);
        let moved_bases: BTreeSet<_> = fresh
            .iter()
            .filter(|(key, w)| {
                self.index
                    .worktrees
                    .get(*key)
                    .is_none_or(|old| old.head != w.head || old.branch != w.branch)
            })
            .filter_map(|(_, w)| w.branch.clone())
            .collect();
        for (key, mut worktree) in fresh {
            let old = self.index.worktrees.get(&key);
            // Nor pull requests: the last stands while the branch does.
            if let Some(old) = old
                && old.branch == worktree.branch
            {
                worktree.pr.clone_from(&old.pr);
            }
            // Nor bases, read with the diffs, while the branch stands.
            if let Some(old) = old
                && old.branch == worktree.branch
                && worktree.base.is_none()
            {
                worktree.base.clone_from(&old.base);
            }
            if worktree.diff.is_none()
                && let Some(old) = old
                && old.branch == worktree.branch
                && old.head == worktree.head
                && old.prunable == worktree.prunable
                && (worktree.main
                    || match &worktree.base {
                        Some(base) => !moved_bases.contains(base),
                        None => same_main,
                    })
            {
                worktree.diff = old.diff;
                worktree.uncommitted = old.uncommitted;
                worktree.commits = old.commits;
                worktree.committed_ms = old.committed_ms;
            }
            if old != Some(&worktree) {
                self.index.worktrees.insert(key, worktree.clone());
                ops.push(Op::Upsert(Box::new(Row::Worktree(worktree))));
            }
        }
        // Sessions in its worktrees now belong to it, in the same delta.
        // Which project holds a session changes only in a worktree that
        // came or went, or in any of them if what its worktrees hold, or
        // whose Home it is, changed: a row read since may have said so.
        let new_paths: BTreeSet<String> = (self.index.worktrees.keys())
            .filter(|(p, _)| *p == row.id)
            .map(|(_, path)| path.clone())
            .collect();
        let old = self
            .listed
            .insert(row.id.clone(), (row.kind, row.profile.clone()));
        let moved: Vec<&String> = match &old {
            Some((kind, profile)) if *kind == row.kind && *profile == row.profile => {
                old_paths.symmetric_difference(&new_paths).collect()
            }
            _ => old_paths.union(&new_paths).collect(),
        };
        let kinds = [Some(row.kind), old.map(|(kind, _)| kind)];
        let mut ids = self.held(kinds.into_iter().flatten(), moved);
        // Their defaults may follow edits of their harness's settings,
        // which aren't watched.
        ids.extend(self.new_sessions());
        ops.extend(ids.into_iter().filter_map(|id| self.summarize(id)));
        self.push(ops);
    }

    /// The sessions a worktree at one of `paths` of a project of one of
    /// `kinds` holds.
    pub(super) fn held<'a>(
        &self,
        kinds: impl Iterator<Item = ProjectKind> + Clone,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> BTreeSet<SessionId> {
        let paths: Vec<&Path> = paths.into_iter().map(Path::new).collect();
        (self.sessions.iter())
            .filter(|(_, e)| {
                (kinds.clone())
                    .any(|kind| (paths.iter()).any(|p| crate::folder::holds(kind, p, &e.real_cwd)))
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// The sessions that haven't run, whose model and settings shown are
    /// their harness's and profile's defaults.
    pub(super) fn new_sessions(&self) -> Vec<SessionId> {
        (self.sessions.iter())
            .filter(|(_, e)| e.facts.status == (SessionStatus::New {}))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Rebuilds the rows of the sessions that haven't run: their defaults
    /// may have changed.
    pub(super) fn republish_new_sessions(&mut self) {
        let ops = (self.new_sessions().into_iter())
            .filter_map(|id| self.summarize(id))
            .collect();
        self.push(ops);
    }

    /// Stores project `row` read again; with the ops of the sessions now
    /// held by another project if what its worktrees hold, or whose Home
    /// it is, changed. None if it is unchanged or unknown.
    pub(super) fn reread_project(&mut self, mut row: ProjectRow) -> Option<Vec<Op>> {
        let known = self.index.projects.get_mut(&row.id)?;
        row.former.clone_from(&known.former);
        if *known == row {
            return None;
        }
        let old = std::mem::replace(known, row.clone());
        let mut ops = vec![Op::Upsert(Box::new(Row::Project(row.clone())))];
        if old.kind != row.kind || old.profile != row.profile {
            self.listed
                .insert(row.id.clone(), (row.kind, row.profile.clone()));
            let paths: Vec<String> = (self.index.worktrees.keys())
                .filter(|(p, _)| *p == row.id)
                .map(|(_, path)| path.clone())
                .collect();
            let ids = self.held([old.kind, row.kind].into_iter(), &paths);
            ops.extend(ids.into_iter().filter_map(|id| self.summarize(id)));
        }
        Some(ops)
    }

    pub(super) fn diffs(&mut self, project: ProjectId, diffs: Vec<WorktreeDiffs>) {
        let mut ops = Vec::new();
        for new in diffs {
            if let Some(worktree) = self.index.worktrees.get_mut(&(project.clone(), new.path))
                && (worktree.diff != new.diff
                    || worktree.uncommitted != new.uncommitted
                    || worktree.commits != new.commits
                    || worktree.committed_ms != new.committed_ms
                    || worktree.base != new.base)
            {
                worktree.diff = new.diff;
                worktree.uncommitted = new.uncommitted;
                worktree.commits = new.commits;
                worktree.committed_ms = new.committed_ms;
                worktree.base = new.base;
                ops.push(Op::Upsert(Box::new(Row::Worktree(worktree.clone()))));
            }
        }
        self.push(ops);
    }

    pub(super) fn prs(
        &mut self,
        project: ProjectId,
        prs: Vec<(String, Option<String>, Option<PullRequest>)>,
    ) {
        let mut ops = Vec::new();
        let shared = self.setup.shared.upgrade();
        for (path, branch, pr) in prs {
            if let Some(worktree) = self.index.worktrees.get_mut(&(project.clone(), path))
                && worktree.branch == branch
            {
                if let (Some(shared), Some(branch), Some(pr), false) =
                    (&shared, &branch, &pr, worktree.main)
                {
                    crate::merge_removal::observed(shared, &project, &worktree.path, branch, pr);
                }
                let mut pr = pr;
                if let Some(p) = &mut pr {
                    p.watch = crate::ci::watcher(&self.setup.db, &p.url);
                }
                if worktree.pr != pr {
                    worktree.pr = pr;
                    ops.push(Op::Upsert(Box::new(Row::Worktree(worktree.clone()))));
                }
            }
        }
        self.push(ops);
    }

    /// Has merge removal see the open pull requests of `worktree.remove_on_merge`'s
    /// projects again, as after it changed.
    pub(super) fn rearm(&mut self) {
        let Some(shared) = self.setup.shared.upgrade() else {
            return;
        };
        for w in self.index.worktrees.values() {
            if let (Some(branch), Some(pr), false) = (&w.branch, &w.pr, w.main) {
                crate::merge_removal::observed(&shared, &w.project, &w.path, branch, pr);
            }
        }
    }

    /// The worktree that holds `cwd`: the longest worktree path it is in,
    /// a folder project's only if `cwd` is its folder. Of each profile's
    /// Home, that of `profile`.
    pub(super) fn worktree_of(&self, cwd: &Path, profile: &str) -> Option<WorktreeRef> {
        let worktrees = (self.index.worktrees.values())
            .filter_map(|w| Some((w, self.index.projects.get(&w.project)?)))
            .filter(|(_, p)| p.kind != ProjectKind::Home || p.profile.as_deref() == Some(profile))
            .map(|(w, p)| (p.kind, Path::new(&w.path), w));
        crate::folder::owner(worktrees, cwd).map(|w| WorktreeRef {
            project: w.project.clone(),
            path: w.path.clone(),
        })
    }
}
