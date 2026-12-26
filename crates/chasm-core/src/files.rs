//! The files of a worktree or folder, as the app completes `@` mentions
//! from: listed by the app here, and by `chasm bridge --read` on a server.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The most paths a list holds.
pub const CAP: usize = 200_000;

/// A file changed in the worktree.
#[derive(Clone, Debug, PartialEq)]
pub struct Changed {
    pub path: String,
    /// New to git, rather than modified.
    pub added: bool,
    pub modified: Option<SystemTime>,
}

/// The paths under `root`: git's tracked and not ignored files where it
/// is a checkout, else every file not hidden, with their directories.
pub fn list(root: &Path) -> Vec<String> {
    let files = git_files(root).unwrap_or_else(|| walk(root));
    let mut dirs = BTreeSet::new();
    for file in &files {
        let mut end = 0;
        while let Some(i) = file[end..].find('/') {
            end += i + 1;
            dirs.insert(&file[..end]);
        }
    }
    let mut out: Vec<String> = dirs.into_iter().take(CAP).map(str::to_owned).collect();
    out.extend(files.into_iter().take(CAP - out.len()));
    out
}

/// Git's tracked and untracked, not ignored files, less those deleted
/// from the worktree.
fn git_files(root: &Path) -> Option<Vec<String>> {
    let mut command = std::process::Command::new("git");
    command.arg("-C").arg(root).args([
        "ls-files",
        "-z",
        "-t",
        "--cached",
        "--others",
        "--exclude-standard",
        "--deleted",
    ]);
    let out = crate::spawn::output(&mut command).ok()?;
    if !out.status.success() {
        return None;
    }
    // A deleted path occurs twice, once in the index and once tagged R.
    // Collect the deletions before applying the limit to the surviving paths.
    let records = out.stdout.split(|b| *b == 0);
    let deleted: BTreeSet<_> = records
        .clone()
        .filter_map(|p| p.strip_prefix(b"R "))
        .collect();
    let mut files: Vec<String> = records
        .filter_map(|p| p.get(2..))
        .filter(|p| !deleted.contains(p))
        .filter_map(|p| std::str::from_utf8(p).ok())
        .take(CAP)
        .map(str::to_owned)
        .collect();
    files.sort_unstable();
    files.dedup();
    Some(files)
}

/// The files git sees changed in the checkout at `root`, still there, the
/// latest changed first; none outside a checkout.
pub fn changed(root: &Path) -> Vec<Changed> {
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(root).args(args);
        crate::spawn::output(&mut command)
            .ok()
            .filter(|out| out.status.success())
    };
    // Status names paths from the repository's top, which `root` may be
    // below.
    let Some(prefix) = git(&["rev-parse", "--show-prefix"]) else {
        return Vec::new();
    };
    let prefix = String::from_utf8_lossy(&prefix.stdout)
        .trim_end()
        .to_owned();
    let Some(out) = git(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--",
        ".",
    ]) else {
        return Vec::new();
    };
    let mut fields = out.stdout.split(|b| *b == 0);
    let mut found = Vec::new();
    while let Some(entry) = fields.next() {
        let (Some(code), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        // A rename or copy names where it came from next.
        if code.contains(&b'R') || code.contains(&b'C') {
            fields.next();
        }
        let Some(path) = std::str::from_utf8(path)
            .ok()
            .and_then(|p| p.strip_prefix(prefix.as_str()))
        else {
            continue;
        };
        if code.contains(&b'D') || path.ends_with('/') {
            continue;
        }
        let Ok(meta) = std::fs::metadata(root.join(path)) else {
            continue;
        };
        found.push(Changed {
            path: path.to_owned(),
            added: code == b"??" || code.contains(&b'A'),
            modified: meta.modified().ok(),
        });
        if found.len() >= CAP {
            break;
        }
    }
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    found
}

/// Files under `root`, skipping hidden entries and symlinked directories.
fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = rel.join(name);
            if kind.is_dir() {
                stack.push(path);
            } else if let Some(p) = path.to_str() {
                #[cfg(windows)]
                out.push(p.replace('\\', "/"));
                #[cfg(not(windows))]
                out.push(p.to_owned());
                if out.len() >= CAP {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_checkout_lists_what_git_doesnt_ignore() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        for f in [
            "src/main.rs",
            "src/deep/a b.rs",
            "target/out",
            ".gitignore",
            "new.txt",
            "R keep.txt",
        ] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        git(root, &["add", "src/main.rs"]);
        // Tracked, then deleted without staging it.
        std::fs::write(root.join("gone.rs"), "x").unwrap();
        git(root, &["add", "gone.rs"]);
        std::fs::remove_file(root.join("gone.rs")).unwrap();
        assert_eq!(
            list(root),
            [
                "src/",
                "src/deep/",
                ".gitignore",
                "R keep.txt",
                "new.txt",
                "src/deep/a b.rs",
                "src/main.rs"
            ]
        );
    }

    #[test]
    fn changes_are_git_statuses_latest_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        for f in ["kept.rs", "edited.rs", "gone.rs"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "x",
            ],
        );
        std::fs::write(root.join("edited.rs"), "y").unwrap();
        std::fs::remove_file(root.join("gone.rs")).unwrap();
        std::fs::create_dir_all(root.join("new")).unwrap();
        std::fs::write(root.join("new/file.rs"), "x").unwrap();
        let old = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(root.join("edited.rs"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let found = changed(root);
        let got: Vec<_> = found.iter().map(|c| (c.path.as_str(), c.added)).collect();
        assert_eq!(got, [("new/file.rs", true), ("edited.rs", false)]);
        // Below the repository's top, paths are the directory's own.
        let below: Vec<_> = changed(&root.join("new"))
            .into_iter()
            .map(|c| c.path)
            .collect();
        assert_eq!(below, ["file.rs"]);
        assert!(changed(&root.join("missing")).is_empty());
    }

    #[test]
    fn a_plain_directory_lists_what_isnt_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/.hidden")).unwrap();
        for f in ["a/x", "a/.hidden/y", ".z", "b"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        assert_eq!(list(root), ["a/", "a/x", "b"]);
    }
}
