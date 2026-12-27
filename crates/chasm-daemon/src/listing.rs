//! Asking registered projects for their worktrees, all at once and each for
//! [`limit`] at most, and looking at directories that may be on a drive that
//! doesn't answer. See [`crate::asks`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use chasm_catalog::{CatalogError, Project, Tools, Worktree};
use chasm_protocol::ProjectId;

use crate::asks::{Asked, Asks, limit};
use crate::cleanup::Unread;

/// The projects and directories being asked about.
#[derive(Default)]
pub(crate) struct Listing {
    projects: Asks<Project, Result<Vec<Worktree>, Failed>>,
    /// Where each project's worktrees were when it last answered.
    last: Mutex<HashMap<Project, Vec<PathBuf>>>,
    pub(crate) catalogs: Asks<ProjectId, Result<chasm_catalog::Catalog, Unread>>,
    dirs: Asks<PathBuf, Dir>,
    claims: Asks<PathBuf, Vec<Claim>>,
    pub(crate) trash: Asks<PathBuf, ()>,
}

/// Why git can't list a project's worktrees.
#[derive(Clone)]
struct Failed {
    why: String,
    /// Its git directory isn't there.
    gone: bool,
}

/// Why a project's worktrees aren't known.
pub(crate) enum Unlisted {
    /// Git can't list them. `gone` if its git directory isn't there.
    Damaged { message: String, gone: bool },
    /// It didn't answer in time. Its worktrees were at `last`, as far as
    /// is known.
    Silent { message: String, last: Vec<PathBuf> },
}

impl Unlisted {
    /// Why, naming the project.
    pub(crate) fn message(self) -> String {
        match self {
            Unlisted::Damaged { message, .. } | Unlisted::Silent { message, .. } => message,
        }
    }
}

/// What a directory is.
#[derive(Clone)]
pub(crate) struct Dir {
    /// It with symlinks resolved, if it is there.
    pub canonical: Option<PathBuf>,
    pub is_dir: bool,
}

/// A directory with a `.git`, and the git directories that may name.
#[derive(Clone)]
pub(crate) struct Claim {
    pub dir: PathBuf,
    pub git_dirs: Vec<PathBuf>,
}

impl Listing {
    /// Each of `projects`' worktrees, as git lists them.
    pub(crate) fn worktrees(
        &self,
        tools: &Tools,
        projects: &[Project],
        until: Instant,
    ) -> Vec<Result<Vec<Worktree>, Unlisted>> {
        let asked: Vec<_> = (projects.iter())
            .map(|project| {
                let (tools, of) = (tools.clone(), project.clone());
                (self.projects).begin(project.clone(), until, move |deadline| {
                    list(&tools, &of, deadline)
                })
            })
            .collect();
        (projects.iter().zip(asked))
            .map(|(project, asked)| self.listed(project, self.projects.wait(asked)))
            .collect()
    }

    fn listed(
        &self,
        project: &Project,
        answer: Option<Result<Vec<Worktree>, Failed>>,
    ) -> Result<Vec<Worktree>, Unlisted> {
        let cannot = |why: &str| {
            format!(
                "cannot list the worktrees of {}: {why}",
                project.root.display()
            )
        };
        let mut last = self.last.lock().unwrap();
        match answer {
            Some(Ok(worktrees)) => {
                let paths = worktrees.iter().map(|w| w.path.clone()).collect();
                last.insert(project.clone(), paths);
                Ok(worktrees)
            }
            Some(Err(Failed { why, gone })) => Err(Unlisted::Damaged {
                message: cannot(&why),
                gone,
            }),
            None => Err(Unlisted::Silent {
                message: cannot(
                    "git didn't answer in time; its disk may be disconnected or very slow",
                ),
                last: last.get(project).cloned().unwrap_or_default(),
            }),
        }
    }

    /// Starts looking at `path`, for [`Listing::looked`].
    pub(crate) fn look(&self, path: &Path, until: Instant) -> Asked<PathBuf> {
        let of = path.to_owned();
        self.dirs.begin(path.to_owned(), until, move |_| Dir {
            canonical: chasm_core::os::canonicalize(&of).ok(),
            is_dir: of.is_dir(),
        })
    }

    /// What is there, or `None` if its drive doesn't answer.
    pub(crate) fn looked(&self, asked: Asked<PathBuf>) -> Option<Dir> {
        self.dirs.wait(asked)
    }

    /// [`Listing::look`] and [`Listing::looked`], or an error naming `path`.
    pub(crate) fn dir(&self, path: &Path) -> Result<Dir, String> {
        self.looked(self.look(path, Instant::now() + limit()))
            .ok_or_else(|| silent(path))
    }

    /// Of `dir`, canonical, and the directories above it, those with a `.git`,
    /// deepest first. Empty if its drive doesn't answer.
    pub(crate) fn claims(&self, dir: &Path, until: Instant) -> Vec<Claim> {
        let of = dir.to_owned();
        (self.claims)
            .ask(dir.to_owned(), until, move |_| {
                of.ancestors().filter_map(claim).collect()
            })
            .unwrap_or_default()
    }
}

/// That `path` can't be looked at.
pub(crate) fn silent(path: &Path) -> String {
    format!(
        "{} doesn't answer; its disk may be disconnected or very slow",
        path.display()
    )
}

fn list(tools: &Tools, project: &Project, deadline: Instant) -> Result<Vec<Worktree>, Failed> {
    chasm_catalog::list_worktrees_by(tools, project, Some(deadline)).map_err(|e| Failed {
        // One that timed out isn't answered in time either.
        gone: !matches!(e, CatalogError::TimedOut { .. })
            && matches!(
                std::fs::metadata(&project.git_dir),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            ),
        why: e.to_string(),
    })
}

fn claim(dir: &Path) -> Option<Claim> {
    let link = dir.join(".git");
    link.symlink_metadata().ok()?;
    let mut git_dirs = Vec::new();
    match std::fs::read_to_string(&link) {
        // A linked worktree's names `<git dir>/worktrees/<name>`, which may
        // itself be missing. A submodule's is elsewhere in the git directory.
        Ok(text) => {
            let named = text.strip_prefix("gitdir: ")?;
            let named = dir.join(named.trim_end_matches(['\r', '\n']));
            let above = (named.parent())
                .filter(|p| p.file_name().is_some_and(|n| n == "worktrees"))
                .and_then(Path::parent)
                .map(Path::to_owned);
            git_dirs.push(named);
            git_dirs.extend(above);
        }
        Err(_) => git_dirs.push(link),
    }
    Some(Claim {
        dir: dir.to_owned(),
        git_dirs,
    })
}
