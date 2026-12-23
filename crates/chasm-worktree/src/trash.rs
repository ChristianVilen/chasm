//! Worktree directories set aside for deleting in the background.
//!
//! Deleting a worktree with hundreds of thousands of files, as a build or
//! dependency directory holds, takes git many seconds. Removal instead
//! renames the directory, then git's own record of it, into the
//! repository's trash, which is instant on one volume, and deletes the
//! trash on one thread at the disk's lowest priority. What a stop of
//! chasmd leaves there is deleted when it starts again ([`sweep`]).

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};

/// The trash of the repository whose common git directory is `git_dir`.
/// Inside it, so on the volume of its worktrees as a rule, and out of the
/// way of every working tree.
pub fn dir(git_dir: &Path) -> PathBuf {
    git_dir.join("chasm-trash")
}

/// Moves the worktree at `path`, of the repository whose common git
/// directory is `git_dir`, into the trash, and git's record of it after,
/// which makes git forget it; then deletes both in the background. A
/// locked worktree is refused, but for the `initializing` lock of a
/// checkout that never finished with `unlock`. On an error the worktree
/// is where it was and git still knows it, unless moving it back failed
/// too, as the error says.
pub fn discard(
    git_dir: &Path,
    path: &Path,
    handle: &str,
    now_ms: i64,
    unlock: bool,
) -> Result<(), String> {
    let admin = admin_dir(git_dir, path)?;
    match fs::read_to_string(admin.join("locked")) {
        Ok(reason) if !(unlock && reason.trim() == "initializing") => {
            return Err(format!("it is locked: {}", reason.trim()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", admin.display())),
    }
    let trash = dir(git_dir);
    if fs::symlink_metadata(&trash).is_ok_and(|m| !m.is_dir()) {
        return Err(format!("{} isn't a directory", trash.display()));
    }
    fs::create_dir_all(&trash).map_err(|e| format!("{}: {e}", trash.display()))?;
    let name = format!("{handle}-{now_ms}-{}", unique());
    let (to, to_admin) = (trash.join(&name), trash.join(format!("{name}.git")));
    // Not swept while it is being moved.
    in_flight().extend([to.clone(), to_admin.clone()]);
    let moved = (|| {
        // Fails across volumes, leaving the worktree as it was.
        fs::rename(path, &to).map_err(|e| format!("cannot move it to {}: {e}", to.display()))?;
        if let Err(e) = fs::rename(&admin, &to_admin) {
            return Err(match fs::rename(&to, path) {
                Ok(()) => format!("{}: {e}", admin.display()),
                Err(b) => format!(
                    "{}: {e}; and moving it back from {} failed: {b}",
                    admin.display(),
                    to.display()
                ),
            });
        }
        Ok(())
    })();
    {
        let mut held = in_flight();
        held.remove(&to);
        held.remove(&to_admin);
    }
    moved?;
    sweep(git_dir);
    Ok(())
}

/// Moves `path`, a directory of a worktree, into the trash of `git_dir` and
/// deletes it in the background, or here and now if it can't be moved.
pub(crate) fn toss(git_dir: &Path, path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    let trash = dir(git_dir);
    let moved = match fs::symlink_metadata(&trash) {
        Ok(m) if !m.is_dir() => Err(io::ErrorKind::NotADirectory.into()),
        _ => fs::create_dir_all(&trash)
            .and_then(|()| fs::rename(path, trash.join(format!("partial-{}", unique())))),
    };
    if moved.is_err() {
        return remove(path);
    }
    sweep(git_dir);
    Ok(())
}

/// Deletes what is in the trash of `git_dir` in the background, one entry
/// after another on one thread of the lowest disk priority. An entry
/// already queued or being moved in is left alone.
pub fn sweep(git_dir: &Path) {
    let trash = dir(git_dir);
    if !fs::symlink_metadata(&trash).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(&trash) else {
        return;
    };
    for entry in entries.flatten() {
        let at = entry.path();
        let fresh = in_flight().insert(at.clone());
        if fresh {
            deleter(at);
        }
    }
}

/// Paths queued for deleting or being moved into a trash.
fn in_flight() -> std::sync::MutexGuard<'static, HashSet<PathBuf>> {
    static HELD: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let held = HELD.get_or_init(Default::default);
    held.lock().unwrap_or_else(|e| e.into_inner())
}

/// Queues `at` for the deleting thread, which starts with the first.
fn deleter(at: PathBuf) {
    static QUEUE: OnceLock<Mutex<Sender<PathBuf>>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (send, receive) = mpsc::channel::<PathBuf>();
        let spawned = std::thread::Builder::new()
            .name("chasm-trash".into())
            .spawn(move || {
                throttle_disk();
                for at in receive {
                    if let Err(e) = remove(&at) {
                        eprintln!("chasm: cannot delete {}: {e}", at.display());
                    }
                    in_flight().remove(&at);
                }
            });
        if let Err(e) = spawned {
            eprintln!("chasm: cannot start deleting the trash: {e}");
        }
        Mutex::new(send)
    });
    let sent = queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(at.clone());
    if sent.is_err() {
        in_flight().remove(&at);
    }
}

/// Deletes `path`, giving its directories write permission if a first try
/// is refused: a module cache keeps its directories read-only.
fn remove(path: &Path) -> io::Result<()> {
    let once = || match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    };
    match once() {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            writable(path);
            once()
        }
        other => other,
    }
}

/// Gives `dir` and the directories in it, not through links, every
/// permission for their owner.
#[cfg(windows)]
fn writable(_: &Path) {}
#[cfg(unix)]
fn writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mut perms = meta.permissions();
    perms.set_mode(perms.mode() | 0o700);
    let _ = fs::set_permissions(dir, perms);
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                writable(&entry.path());
            }
        }
    }
}

/// A name unique to this process and call.
fn unique() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The directory where git keeps the worktree at `path` of `git_dir`,
/// checked to name that worktree back: without it, git forgets the
/// worktree, as `git worktree prune` would.
fn admin_dir(git_dir: &Path, path: &Path) -> Result<PathBuf, String> {
    let dot_git = path.join(".git");
    let text = fs::read_to_string(&dot_git).map_err(|e| format!("{}: {e}", dot_git.display()))?;
    let admin = text
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("gitdir: ")
        .map(PathBuf::from)
        .ok_or_else(|| format!("{} doesn't name a git directory", dot_git.display()))?;
    let admin = path.join(admin);
    let admin =
        chasm_core::os::canonicalize(&admin).map_err(|e| format!("{}: {e}", admin.display()))?;
    let worktrees = chasm_core::os::canonicalize(git_dir.join("worktrees"))
        .map_err(|e| format!("{}: {e}", git_dir.display()))?;
    if admin.parent() != Some(worktrees.as_path()) {
        return Err(format!(
            "{} isn't a worktree of {}",
            path.display(),
            git_dir.display()
        ));
    }
    let back = fs::read_to_string(admin.join("gitdir"))
        .map_err(|e| format!("{}: {e}", admin.display()))?;
    // Relative to the record when git writes relative paths.
    let back = admin.join(back.trim_end_matches(['\r', '\n']));
    let same = match (
        chasm_core::os::canonicalize(&back),
        chasm_core::os::canonicalize(&dot_git),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        return Err(format!("{} belongs to another worktree", admin.display()));
    }
    Ok(admin)
}

/// Puts this thread's disk access at the lowest priority, so deleting
/// doesn't slow what the user is doing.
fn throttle_disk() {
    #[cfg(target_os = "macos")]
    {
        // From <sys/resource.h>.
        const IOPOL_TYPE_DISK: libc::c_int = 0;
        const IOPOL_SCOPE_THREAD: libc::c_int = 1;
        const IOPOL_THROTTLE: libc::c_int = 3;
        unsafe extern "C" {
            fn setiopolicy_np(
                iotype: libc::c_int,
                scope: libc::c_int,
                policy: libc::c_int,
            ) -> libc::c_int;
        }
        // SAFETY: no preconditions; it affects only the calling thread.
        unsafe {
            setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_THROTTLE);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_read_only_directory_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("mod");
        let ro = top.join("pkg");
        fs::create_dir_all(&ro).unwrap();
        fs::write(ro.join("a.go"), "package a").unwrap();
        for d in [&ro, &top] {
            fs::set_permissions(d, fs::Permissions::from_mode(0o555)).unwrap();
        }
        remove(&top).unwrap();
        assert!(!top.exists());
    }

    #[test]
    fn a_symlinked_trash_is_not_swept() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("keep"), "1").unwrap();
        let git_dir = dir.path().join("git");
        fs::create_dir(&git_dir).unwrap();
        std::os::unix::fs::symlink(&elsewhere, super::dir(&git_dir)).unwrap();
        sweep(&git_dir);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(elsewhere.join("keep").exists());
    }
}
