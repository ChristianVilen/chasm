//! Where a new project can be made: a new directory chasm creates and
//! sets git up in, or an existing folder it sets git up in. The launcher
//! offers what [`check`] allows, and chasmd checks again before making it.
//!
//! The home directory is never a repository here, even with one at
//! `~/.git`: chasm never sets git up there, and a repository there
//! doesn't hold the directories under it.

use std::path::{Path, PathBuf};

/// What can be made at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// Nothing is there and its parent can hold a new project.
    Create,
    /// A folder outside every repository that git can be set up in.
    Init,
    /// A git repository is there already.
    Repository,
    /// Nothing can be made there, for this reason, which the launcher
    /// shows on a row of its own.
    Unusable(String),
    /// An existing folder git isn't set up in by chasm: the home
    /// directory, one holding repositories, or one that can't be written
    /// to. The launcher offers nothing for it; the reason is for an
    /// explicit request.
    Declined(String),
}

/// Why `name` can't name a new project's directory, if it can't.
pub fn name_problem(name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." {
        return Some("isn't a folder name".into());
    }
    if name.starts_with('.') {
        return Some("starts with '.': hidden folders aren't listed as projects".into());
    }
    if name.starts_with('-') {
        return Some("can't start with '-'".into());
    }
    if name.ends_with("__worktrees") {
        return Some("names ending in __worktrees hold a project's worktrees".into());
    }
    let bad = name
        .chars()
        .find(|c| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-')))?;
    let bad = match bad {
        ' ' => "a space".to_owned(),
        c => format!("'{c}'"),
    };
    Some(format!(
        "{bad} isn't allowed: use letters, digits, '.', '_' and '-'"
    ))
}

/// The repository holding `dir`, `dir` included: the nearest directory
/// with a `.git`, other than `home`.
pub fn repository_holding(dir: &Path, home: Option<&Path>) -> Option<PathBuf> {
    dir.ancestors()
        .filter(|d| Some(*d) != home)
        .find(|d| d.join(".git").exists())
        .map(Path::to_owned)
}

/// `path`, absolute, without `.` or `..` components or a trailing `/`.
pub fn normalize(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                plain.pop();
            }
            std::path::Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}

/// `path`, absolute, as the file system has it: symlinks resolved, of
/// its parent if it doesn't exist.
pub fn resolve(path: &Path) -> PathBuf {
    let path = normalize(path);
    if let Ok(real) = crate::os::canonicalize(&path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => {
            crate::os::canonicalize(parent).map_or_else(|_| path.clone(), |p| p.join(name))
        }
        _ => path,
    }
}

/// What can be made at `path`, absolute, with `home` the home directory,
/// both as [`resolve`] has them. Paths in its reasons are written with
/// `~` for `home`, and a missing path's folder as `path` names it.
pub fn check(path: &Path, home: Option<&Path>) -> Check {
    let typed = normalize(path);
    let typed_parent = typed.parent().unwrap_or(&typed);
    let typed_home = home.map(normalize);
    let resolved = resolve(path);
    let path = resolved.as_path();
    let home = home.map(resolve);
    let home = home.as_deref();
    let show = |p: &Path| tilde(p, home);
    let show_typed = |p: &Path| match p.starts_with(typed_home.as_deref().unwrap_or(p)) {
        true => tilde(p, typed_home.as_deref()),
        false => show(p),
    };
    if path.parent().is_none() {
        return Check::Unusable(format!("{} can't be a project", show(path)));
    }
    if Some(path) == home {
        return Check::Declined("chasm never sets up git in Home".into());
    }
    match path.symlink_metadata() {
        Ok(_) if !path.is_dir() => Check::Unusable("a file is there".into()),
        Ok(_) => match repository_holding(path, home) {
            Some(repo) if repo == path => Check::Repository,
            Some(repo) => Check::Unusable(format!("it's inside the repository {}", show(&repo))),
            None if holds_repositories(path) => {
                Check::Declined(format!("{} holds repositories", show(path)))
            }
            None if !writable(path) => {
                Check::Declined(format!("you can't write to {}", show(path)))
            }
            None => Check::Init,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => {
            let parent = path.parent().unwrap_or(path);
            Check::Unusable(format!("{} isn't a folder", show(parent)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let name = path.file_name().map(|n| n.to_string_lossy());
            if let Some(why) = name_problem(name.as_deref().unwrap_or_default()) {
                return Check::Unusable(why);
            }
            let parent = path.parent().unwrap_or(path);
            if !parent.is_dir() {
                return Check::Unusable(format!("{} doesn't exist", show_typed(typed_parent)));
            }
            if let Some(repo) = repository_holding(parent, home) {
                return Check::Unusable(format!(
                    "it would be inside the repository {}",
                    show(&repo)
                ));
            }
            if !writable(parent) {
                return Check::Unusable(format!(
                    "you can't create folders in {}",
                    show_typed(typed_parent)
                ));
            }
            Check::Create
        }
        Err(e) => Check::Unusable(e.to_string()),
    }
}

/// Whether a directory directly in `dir` is a git repository.
fn holds_repositories(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .any(|e| e.path().join(".git").exists())
    })
}

#[cfg(windows)]
fn writable(dir: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ADD_SUBDIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
    };
    std::fs::File::options()
        .access_mode(FILE_ADD_SUBDIRECTORY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
        .is_ok()
}
#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    use rustix::fs::Access;
    rustix::fs::access(dir, Access::WRITE_OK | Access::EXEC_OK).is_ok()
}

/// `path` with a leading `~` for `home`.
pub fn tilde(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        #[cfg(windows)]
        Some(rest) if path.as_os_str().as_encoded_bytes().contains(&b'\\') => {
            format!(r"~\{}", rest.display())
        }
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::fs;

    use super::*;

    #[test]
    fn a_name_says_what_it_can_t_have() {
        assert_eq!(name_problem("acme-api_2.0"), None);
        assert_eq!(name_problem("café"), None);
        for bad in ["", ".", "..", ".hidden", "-x", "x__worktrees", "a b", "a:b"] {
            assert!(name_problem(bad).is_some(), "{bad}");
        }
        assert_eq!(
            name_problem("a b").as_deref(),
            Some("a space isn't allowed: use letters, digits, '.', '_' and '-'")
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_path_says_what_can_be_made_there() {
        let tmp = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(tmp.path()).unwrap();
        let home = home.as_path();
        let code = home.join("code");
        let repo = code.join("api");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(home.join("sketches")).unwrap();
        fs::write(home.join("notes.md"), "").unwrap();
        let at = |p: &str| check(&home.join(p), Some(home));
        assert_eq!(at("fresh"), Check::Create);
        assert_eq!(at("sketches"), Check::Init);
        assert_eq!(at("code/api"), Check::Repository);
        assert!(matches!(at("code"), Check::Declined(_)));
        assert!(matches!(check(home, Some(home)), Check::Declined(_)));
        assert_eq!(at("notes.md"), Check::Unusable("a file is there".into()));
        assert_eq!(
            at("nowhere/x"),
            Check::Unusable("~/nowhere doesn't exist".into())
        );
        assert_eq!(
            at("code/api/sub"),
            Check::Unusable("it would be inside the repository ~/code/api".into())
        );
        assert!(matches!(at(".dot"), Check::Unusable(_)));
        assert!(matches!(check(Path::new("/"), None), Check::Unusable(_)));
        assert_eq!(
            at("notes.md/x"),
            Check::Unusable("~/notes.md isn't a folder".into())
        );
        // As the file system has it: `..` and symlinks resolved.
        assert_eq!(at("code/api/../fresh"), Check::Create);
        let locked = home.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
        std::os::unix::fs::symlink(&locked, home.join("shut")).unwrap();
        assert_eq!(
            at("shut/x"),
            Check::Unusable("you can't create folders in ~/shut".into())
        );
        std::os::unix::fs::symlink(home, home.join("me")).unwrap();
        assert!(matches!(at("me"), Check::Declined(_)));
        std::os::unix::fs::symlink(&repo, home.join("api")).unwrap();
        assert!(matches!(at("api/sub"), Check::Unusable(_)));
        // A repository at home holds nothing under it.
        fs::create_dir_all(home.join(".git")).unwrap();
        assert_eq!(at("fresh"), Check::Create);
        assert_eq!(at("sketches"), Check::Init);
    }
}
