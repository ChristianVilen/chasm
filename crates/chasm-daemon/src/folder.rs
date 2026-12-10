//! Folder projects: a directory outside every repository registered as a
//! project, and Home, the home directory, which each profile has its own
//! of.
//!
//! A folder project has one worktree, the folder itself, with no branch.
//! It owns only that exact directory: a session, shell or process in a
//! directory under it is not its, so Home doesn't take everything under
//! `~`. It has no common git dir, so nothing that works on a repository's
//! git directory (its trash, its worktrees, pull requests) reaches it.
//!
//! Only an explicit open (`OpenProject`, `chasm ctl project add`) or a
//! created project registers one: a session starting in a plain directory
//! never does.

use std::path::{Path, PathBuf};

use chasm_protocol::ProjectKind;

/// The home directory, symlinks resolved.
pub(crate) fn home() -> Option<PathBuf> {
    chasm_history::home().map(|h| crate::profile::canonical(&h))
}

/// Whether `dir`, canonical, is the home directory.
pub(crate) fn is_home(dir: &Path) -> bool {
    home().is_some_and(|h| h == dir)
}

/// Whether a worktree at `worktree` of a project of `kind` holds `dir`:
/// a git worktree holds every directory under it, a folder project's
/// only itself.
pub(crate) fn holds(kind: ProjectKind, worktree: &Path, dir: &Path) -> bool {
    match kind {
        ProjectKind::Git => dir.starts_with(worktree),
        ProjectKind::Folder | ProjectKind::Home => dir == worktree,
    }
}

/// Of `worktrees`, each its project's kind, its path and what names it,
/// the deepest that [`holds`] `dir`, as worktrees nest.
pub(crate) fn owner<'a, T>(
    worktrees: impl IntoIterator<Item = (ProjectKind, &'a Path, T)>,
    dir: &Path,
) -> Option<T> {
    worktrees
        .into_iter()
        .filter(|(kind, worktree, _)| holds(*kind, worktree, dir))
        .max_by_key(|(_, worktree, _)| worktree.components().count())
        .map(|(_, _, owner)| owner)
}

/// `projects.kind`'s text for `kind`.
pub(crate) fn kind_text(kind: ProjectKind) -> &'static str {
    match kind {
        ProjectKind::Git => "git",
        ProjectKind::Folder => "folder",
        ProjectKind::Home => "home",
    }
}

/// The kind `projects.kind` stores as `text`.
pub(crate) fn kind_of(text: &str) -> ProjectKind {
    match text {
        "folder" => ProjectKind::Folder,
        "home" => ProjectKind::Home,
        _ => ProjectKind::Git,
    }
}

/// Why folder project `name` of `kind` can't do what needs git.
pub(crate) fn no_git(name: &str, kind: ProjectKind) -> String {
    match kind {
        ProjectKind::Home => {
            "Home is a folder, not a git repository: chasm never sets up git there".into()
        }
        _ => format!("{name} is a folder, not a git repository: worktrees need git"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_project_holds_only_its_own_directory() {
        let at = Path::new("/u/me");
        for kind in [ProjectKind::Folder, ProjectKind::Home] {
            assert!(holds(kind, at, at));
            assert!(!holds(kind, at, Path::new("/u/me/Downloads")));
        }
        assert!(holds(ProjectKind::Git, at, Path::new("/u/me/Downloads")));
        assert!(!holds(ProjectKind::Git, at, Path::new("/u/meow")));
    }

    #[test]
    fn kinds_round_trip_through_their_text() {
        for kind in [ProjectKind::Git, ProjectKind::Folder, ProjectKind::Home] {
            assert_eq!(kind_of(kind_text(kind)), kind);
        }
    }
}
