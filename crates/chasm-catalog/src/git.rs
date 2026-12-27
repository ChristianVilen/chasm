use crate::git_path;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Instant;

use crate::Tools;

/// A git repository with a main worktree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Project {
    /// Canonical common git dir: the project's identity, the same from every
    /// worktree and subdirectory.
    pub git_dir: PathBuf,
    /// Canonical root of the main worktree, where worktrees are created from.
    pub root: PathBuf,
}

impl Project {
    /// The main worktree's directory name.
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// One record of `git worktree list --porcelain -z`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    /// Canonical when the directory exists; as git reports it otherwise
    /// (for example a prunable worktree whose directory was deleted).
    pub path: PathBuf,
    /// Commit id of HEAD; all zeros on an unborn branch, `None` for bare.
    pub head: Option<String>,
    /// Full ref name, such as `refs/heads/main`.
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    /// `Some("")` when locked without a reason.
    pub locked: Option<String>,
    /// `Some("")` when prunable without a reason.
    pub prunable: Option<String>,
}

impl Worktree {
    /// The branch name without `refs/heads/`.
    pub fn branch_name(&self) -> Option<&str> {
        let branch = self.branch.as_deref()?;
        Some(branch.strip_prefix("refs/heads/").unwrap_or(branch))
    }
}

/// A project and its worktrees, main worktree first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub project: Project,
    pub worktrees: Vec<Worktree>,
}

impl Catalog {
    pub fn checkout_at(&self, cwd: &Path) -> Option<&Worktree> {
        self.worktrees
            .iter()
            .filter(|w| cwd.starts_with(&w.path))
            .max_by_key(|w| w.path.components().count())
    }
    /// Resolves the project containing `path` (a file or directory anywhere
    /// in the repository or one of its linked worktrees) and lists its
    /// worktrees.
    pub fn load(tools: &Tools, path: &Path) -> Result<Self, CatalogError> {
        Self::load_by(tools, path, None)
    }

    /// [`Catalog::load`], its git stopped at `deadline` if given.
    pub fn load_by(
        tools: &Tools,
        path: &Path,
        deadline: Option<Instant>,
    ) -> Result<Self, CatalogError> {
        // A file is resolved from its directory, so a tracked symlink to a
        // file in another repository still belongs to this one.
        path.symlink_metadata().map_err(|source| CatalogError::Io {
            context: format!("resolve {}", path.display()),
            source,
        })?;
        let dir = if path.is_dir() {
            path
        } else {
            match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            }
        };
        let dir = canonicalize(dir)?;
        let common = match git(
            tools,
            &dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            deadline,
        ) {
            Ok(stdout) => stdout,
            Err(CatalogError::Git { stderr, .. }) if stderr.contains("not a git repository") => {
                return Err(CatalogError::NotARepository { path: dir, stderr });
            }
            Err(error) => return Err(error),
        };
        let git_dir = canonicalize(Path::new(&git_path(trim_newline(&common))))?;
        let worktrees = list(tools, &dir, &git_dir, deadline)?;
        let main = worktrees.first().ok_or_else(|| {
            CatalogError::Parse("git worktree list printed no worktrees".to_string())
        })?;
        if main.bare {
            return Err(CatalogError::Bare { git_dir });
        }
        let root = canonicalize(&main.path)?;
        Ok(Self {
            project: Project { git_dir, root },
            worktrees,
        })
    }
}

/// Lists the project's worktrees, main worktree first. An error if git finds
/// no repository at its root, even if another repository holds the root.
pub fn list_worktrees(tools: &Tools, project: &Project) -> Result<Vec<Worktree>, CatalogError> {
    list_worktrees_by(tools, project, None)
}

/// [`list_worktrees`], its git stopped at `deadline` if given.
pub fn list_worktrees_by(
    tools: &Tools,
    project: &Project,
    deadline: Option<Instant>,
) -> Result<Vec<Worktree>, CatalogError> {
    let mut tools = tools.clone();
    // Git passes over a damaged `.git` directory and searches the
    // directories above, whose repository is another project.
    if let Some(above) = project.root.parent() {
        (tools.env).push(("GIT_CEILING_DIRECTORIES".into(), above.into()));
    }
    list(&tools, &project.root, &project.git_dir, deadline)
}

fn list(
    tools: &Tools,
    dir: &Path,
    git_dir: &Path,
    deadline: Option<Instant>,
) -> Result<Vec<Worktree>, CatalogError> {
    let stdout = git(
        tools,
        dir,
        &["worktree", "list", "--porcelain", "-z"],
        deadline,
    )?;
    let mut worktrees = parse_worktree_list(&stdout)?;
    for worktree in &mut worktrees {
        if let Ok(path) = chasm_core::os::canonicalize(&worktree.path) {
            worktree.path = path;
        }
    }
    // When the git dir is not inside the main checkout (a submodule, or
    // `--separate-git-dir`), git reports the git dir as the main worktree's
    // path; the checkout is wherever core.worktree points.
    if let Some(main) = worktrees.first_mut()
        && !main.bare
        && main.path == git_dir
    {
        let top = git(
            tools,
            git_dir,
            &["--git-dir=.", "rev-parse", "--show-toplevel"],
            deadline,
        )?;
        main.path = canonicalize(Path::new(&git_path(trim_newline(&top))))?;
    }
    Ok(worktrees)
}

/// Parses `git worktree list --porcelain -z`: records of NUL-terminated
/// `key[ value]` fields, each record ending with an empty field. Values are
/// not quoted, so paths keep their exact bytes. Unknown keys are ignored.
pub fn parse_worktree_list(bytes: &[u8]) -> Result<Vec<Worktree>, CatalogError> {
    let mut worktrees = Vec::new();
    let mut current: Option<Worktree> = None;
    let mut fields = bytes.split(|&byte| byte == 0);
    // Splitting the NUL-terminated output leaves one empty slice after the
    // final terminator.
    if bytes.last() == Some(&0) {
        fields.next_back();
    } else if !bytes.is_empty() {
        return Err(CatalogError::Parse(
            "worktree list is not NUL-terminated".to_string(),
        ));
    }
    for field in fields {
        if field.is_empty() {
            worktrees.extend(current.take());
            continue;
        }
        let (key, value) = match field.iter().position(|&byte| byte == b' ') {
            Some(space) => (&field[..space], Some(&field[space + 1..])),
            None => (field, None),
        };
        let Some(worktree) = current.as_mut() else {
            let (b"worktree", Some(path @ [_, ..])) = (key, value) else {
                return Err(CatalogError::Parse(format!(
                    "worktree record starts with {:?}",
                    String::from_utf8_lossy(field)
                )));
            };
            current = Some(Worktree {
                path: PathBuf::from(git_path(path).into_owned()),
                head: None,
                branch: None,
                detached: false,
                bare: false,
                locked: None,
                prunable: None,
            });
            continue;
        };
        let text =
            |value: Option<&[u8]>| String::from_utf8_lossy(value.unwrap_or_default()).into_owned();
        match key {
            b"HEAD" => worktree.head = Some(text(value)),
            b"branch" => worktree.branch = Some(text(value)),
            b"detached" => worktree.detached = true,
            b"bare" => worktree.bare = true,
            b"locked" => worktree.locked = Some(text(value)),
            b"prunable" => worktree.prunable = Some(text(value)),
            _ => {}
        }
    }
    if current.is_some() {
        return Err(CatalogError::Parse(
            "worktree list ends inside a record".to_string(),
        ));
    }
    Ok(worktrees)
}

pub(crate) fn git(
    tools: &Tools,
    dir: &Path,
    args: &[&str],
    deadline: Option<Instant>,
) -> Result<Vec<u8>, CatalogError> {
    let mut cmd = tools.command(&tools.git);
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Untranslated messages, so "not a git repository" can be matched.
        .env("LC_ALL", "C");
    let output = match deadline {
        None => chasm_core::spawn::output(&mut cmd).map(Some),
        Some(deadline) => crate::proc::output_by(&mut cmd, deadline),
    }
    .map_err(|source| CatalogError::Io {
        context: format!("run {}", tools.git.display()),
        source,
    })?
    .ok_or_else(|| CatalogError::TimedOut {
        args: args.join(" "),
    })?;
    if !output.status.success() {
        return Err(CatalogError::Git {
            args: args.join(" "),
            status: output.status,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(output.stdout)
}

fn canonicalize(path: &Path) -> Result<PathBuf, CatalogError> {
    chasm_core::os::canonicalize(path).map_err(|source| CatalogError::Io {
        context: format!("resolve {}", path.display()),
        source,
    })
}

fn trim_newline(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\n").unwrap_or(bytes)
}

#[derive(Debug)]
pub enum CatalogError {
    Io {
        context: String,
        source: std::io::Error,
    },
    NotARepository {
        path: PathBuf,
        stderr: String,
    },
    /// Bare repositories have no main worktree to create worktrees from.
    Bare {
        git_dir: PathBuf,
    },
    Git {
        args: String,
        status: ExitStatus,
        stderr: String,
    },
    Parse(String),
    /// git didn't finish by the deadline and was stopped.
    TimedOut {
        args: String,
    },
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::NotARepository { path, stderr } => {
                write!(f, "{} is not in a git repository: {stderr}", path.display())
            }
            Self::Bare { git_dir } => write!(
                f,
                "{} is a bare repository; add its project from a worktree with a main checkout",
                git_dir.display()
            ),
            Self::Git {
                args,
                status,
                stderr,
            } => write!(f, "git {args} failed ({status}): {stderr}"),
            Self::Parse(message) => write!(f, "unexpected git worktree list output: {message}"),
            Self::TimedOut { args } => write!(f, "git {args} took too long"),
        }
    }
}

impl std::error::Error for CatalogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Vec<Worktree> {
        parse_worktree_list(bytes).unwrap()
    }

    #[test]
    fn parses_branch_detached_locked_and_prunable_records() {
        let worktrees = parse(
            b"worktree /r/main\0HEAD abc\0branch refs/heads/main\0\0\
              worktree /r/with space\nand newline\0HEAD def\0detached\0locked\0\0\
              worktree /r/gone\0HEAD 123\0branch refs/heads/feat/x\0locked on usb\0prunable gitdir file points to non-existent location\0future-key 1\0\0",
        );
        assert_eq!(worktrees.len(), 3);
        assert_eq!(worktrees[0].branch_name(), Some("main"));
        assert_eq!(worktrees[0].head.as_deref(), Some("abc"));
        assert!(!worktrees[0].detached);
        assert_eq!(
            worktrees[1].path,
            PathBuf::from("/r/with space\nand newline")
        );
        assert!(worktrees[1].detached);
        assert_eq!(worktrees[1].branch, None);
        assert_eq!(worktrees[1].locked.as_deref(), Some(""));
        assert_eq!(worktrees[2].branch_name(), Some("feat/x"));
        assert_eq!(worktrees[2].locked.as_deref(), Some("on usb"));
        assert_eq!(
            worktrees[2].prunable.as_deref(),
            Some("gitdir file points to non-existent location")
        );
    }

    #[test]
    #[cfg(unix)]
    fn parses_bare_record_and_keeps_non_utf8_paths() {
        let worktrees = parse(b"worktree /r/x.git\0bare\0\0worktree /r/\xff\0HEAD 1\0detached\0\0");
        assert!(worktrees[0].bare);
        assert_eq!(worktrees[0].head, None);
        assert_eq!(worktrees[1].path.as_os_str().as_encoded_bytes(), b"/r/\xff");
    }

    #[test]
    fn rejects_truncated_or_malformed_output() {
        for bytes in [
            &b"worktree /r\0HEAD 1"[..],
            b"worktree /r\0HEAD 1\0",
            b"HEAD 1\0\0",
            b"worktree\0\0",
            b"worktree \0\0",
        ] {
            assert!(
                matches!(parse_worktree_list(bytes), Err(CatalogError::Parse(_))),
                "{bytes:?}"
            );
        }
    }
}
