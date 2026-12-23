//! Copying the config's files into a new worktree, as clones that share
//! their blocks with the source where the file system has them.
//!
//! On APFS a directory is cloned by one call for each of its entries, many
//! times faster than file by file. Elsewhere, and where that fails, each
//! file is copied by [`fs::copy`], which clones on btrfs and XFS itself.
//!
//! A copy keeps its source's modification time, but is never newer than the
//! files git wrote: build tools such as Cargo take an artifact newer than a
//! source for one built from it, and the source may differ here.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// How much older than the worktree's `.git` a copy is at least: more than
/// the coarsest times a file system keeps.
const MARGIN: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(crate) enum CopyError {
    /// The caller asked for it.
    Stopped,
    Io(io::Error),
}

impl From<io::Error> for CopyError {
    fn from(e: io::Error) -> Self {
        CopyError::Io(e)
    }
}

pub(crate) struct Copier<'a> {
    stop: &'a AtomicBool,
    /// The common git directory, whose trash takes what was cut short.
    git_dir: &'a Path,
    /// What a copy's modification time is held to.
    newest: Option<SystemTime>,
    started: SystemTime,
    /// Whether to try cloning whole directories.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    clones: bool,
    /// The outermost directory being made, which wasn't there before.
    making: Option<PathBuf>,
    /// Whether files in what is being copied were written meanwhile.
    changing: bool,
    /// What was copied while it changed, by its name in the config.
    pub changed: Vec<String>,
}

impl<'a> Copier<'a> {
    /// For copies into `worktree`, whose `.git` is written before its files.
    pub fn new(worktree: &Path, git_dir: &'a Path, stop: &'a AtomicBool) -> Self {
        let made = worktree
            .join(".git")
            .symlink_metadata()
            .and_then(|m| m.modified());
        Copier {
            stop,
            git_dir,
            newest: made.ok().and_then(|t| t.checked_sub(MARGIN)),
            started: SystemTime::now(),
            clones: true,
            making: None,
            changing: false,
            changed: Vec::new(),
        }
    }

    /// Copies a file, or a directory's contents into `dest`, as workmux does:
    /// the source itself is followed if it is a symlink when `follow`, and a
    /// symlink inside a directory stays a symlink on Unix. Windows copies
    /// linked files and rejects nested directory links. A file or link copied
    /// replaces whatever is at `dest`, never writing through it; a directory
    /// merges into a directory there and replaces anything else. Sockets,
    /// FIFOs and devices are skipped, and so is what disappears from a
    /// directory meanwhile. A directory it made and didn't finish is removed.
    /// `rel` names it in [`Self::changed`].
    pub fn copy(
        &mut self,
        source: &Path,
        dest: &Path,
        rel: &Path,
        follow: bool,
    ) -> Result<(), CopyError> {
        self.started = SystemTime::now();
        self.changing = false;
        self.making = None;
        let copied = self.entry(source, dest, follow, true);
        if let Some(partial) = self.making.take() {
            crate::trash::toss(self.git_dir, &partial)?;
        }
        if copied.is_ok() && self.changing {
            self.changed.push(rel.display().to_string());
        }
        copied
    }

    fn check_stop(&self) -> Result<(), CopyError> {
        match self.stop.load(Ordering::Acquire) {
            true => Err(CopyError::Stopped),
            false => Ok(()),
        }
    }

    fn entry(
        &mut self,
        source: &Path,
        dest: &Path,
        follow: bool,
        top: bool,
    ) -> Result<(), CopyError> {
        self.check_stop()?;
        let meta = if follow {
            source.metadata()?
        } else {
            source.symlink_metadata()?
        };
        let existing = dest.symlink_metadata().ok();
        let kind = meta.file_type();
        if kind.is_symlink() {
            #[cfg(windows)]
            if source.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "cannot follow nested directory links while copying",
                )
                .into());
            }
            remove_any(dest)?;
            #[cfg(windows)]
            fs::copy(source, dest)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(source)?, dest)?;
        } else if kind.is_dir() {
            if existing.as_ref().is_some_and(|m| !m.is_dir()) {
                remove_any(dest)?;
            }
            let outermost = self.making.is_none() && !existing.is_some_and(|m| m.is_dir());
            if outermost {
                self.making = Some(dest.to_path_buf());
            }
            // The one asked for is always gone through, for places to stop.
            #[cfg(target_os = "macos")]
            let whole = !top && self.clone_dir(source, dest)?;
            #[cfg(not(target_os = "macos"))]
            let whole = {
                let _ = top;
                false
            };
            if !whole {
                self.dir(source, dest)?;
            }
            if outermost {
                self.making = None;
            }
        } else if kind.is_file() {
            if existing.is_some() {
                remove_any(dest)?;
            }
            fs::copy(source, dest)?;
            self.date(dest, &meta, cfg!(any(target_os = "macos", windows)));
        }
        Ok(())
    }

    fn dir(&mut self, source: &Path, dest: &Path) -> Result<(), CopyError> {
        let entries = fs::read_dir(source)?;
        fs::create_dir_all(dest)?;
        for entry in entries {
            let entry = entry?;
            let from = entry.path();
            match self.entry(&from, &dest.join(entry.file_name()), false, false) {
                Err(CopyError::Io(e))
                    if e.kind() == io::ErrorKind::NotFound
                        && from
                            .symlink_metadata()
                            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
                {
                    self.changing = true;
                }
                other => other?,
            }
        }
        Ok(())
    }

    /// Gives the copy at `dest` the time of its source `meta`, or the newest
    /// it may have; `kept` if it has its source's already. One that can't be
    /// dated is a copy all the same.
    fn date(&mut self, dest: &Path, meta: &fs::Metadata, kept: bool) {
        let Ok(modified) = meta.modified() else {
            return;
        };
        if modified >= self.started && modified <= SystemTime::now() {
            self.changing = true;
        }
        let wanted = self.newest.map_or(modified, |newest| modified.min(newest));
        if kept && wanted == modified {
            return;
        }
        let file = match cfg!(windows) {
            true => fs::OpenOptions::new().write(true).open(dest),
            false => fs::File::open(dest),
        };
        let _ = file.and_then(|f| f.set_modified(wanted));
    }

    /// Clones the directory `source` to `dest` in one call, if nothing is
    /// there and the file system can.
    #[cfg(target_os = "macos")]
    fn clone_dir(&mut self, source: &Path, dest: &Path) -> Result<bool, CopyError> {
        use std::os::unix::ffi::OsStrExt;
        // From <sys/clonefile.h>.
        const CLONE_NOFOLLOW: u32 = 1;
        if !self.clones || dest.symlink_metadata().is_ok() {
            return Ok(false);
        }
        let path = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
        let (Ok(from), Ok(to)) = (path(source), path(dest)) else {
            return Ok(false);
        };
        // SAFETY: both are NUL-terminated and outlive the call.
        if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) } != 0 {
            // Another volume, or no clones on this one: true of the rest too.
            // Anything else, copying file by file gets past or reports.
            if matches!(
                io::Error::last_os_error().raw_os_error(),
                Some(libc::EXDEV | libc::ENOTSUP)
            ) {
                self.clones = false;
            }
            return Ok(false);
        }
        self.settle(dest)?;
        Ok(true)
    }

    /// Makes the clone at `dir` what copying file by file would have.
    #[cfg(target_os = "macos")]
    fn settle(&mut self, dir: &Path) -> Result<(), CopyError> {
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir)? {
                self.check_stop()?;
                let entry = entry?;
                let meta = entry.metadata()?;
                let kind = meta.file_type();
                if kind.is_dir() {
                    dirs.push(entry.path());
                } else if kind.is_file() {
                    self.date(&entry.path(), &meta, true);
                } else if !kind.is_symlink() {
                    // One in a read-only directory stays, and does no harm.
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn remove_any(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A worktree with a `.git` made a minute ago, and a `src` beside it.
    struct Setup {
        _dir: tempfile::TempDir,
        src: PathBuf,
        dest: PathBuf,
        git_dir: PathBuf,
        made: SystemTime,
        stop: AtomicBool,
    }

    fn date(path: &Path, time: SystemTime) {
        fs::File::open(path).unwrap().set_modified(time).unwrap();
    }

    fn modified(path: &Path) -> SystemTime {
        path.symlink_metadata().unwrap().modified().unwrap()
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["src/tree/sub", "dest", "git"] {
            fs::create_dir_all(at(name)).unwrap();
        }
        let made = SystemTime::now() - Duration::from_secs(60);
        fs::write(at("dest/.git"), "gitdir: x").unwrap();
        date(&at("dest/.git"), made);
        for name in ["src/tree/file", "src/tree/sub/x"] {
            fs::write(at(name), name).unwrap();
            date(&at(name), made - Duration::from_secs(3600));
        }
        Setup {
            src: at("src"),
            dest: at("dest"),
            git_dir: at("git"),
            made,
            stop: AtomicBool::new(false),
            _dir: dir,
        }
    }

    impl Setup {
        fn copier(&self, clones: bool) -> Copier<'_> {
            let mut copier = Copier::new(&self.dest, &self.git_dir, &self.stop);
            copier.clones = clones;
            copier
        }
    }

    #[test]
    fn copying_follows_the_source_and_replaces_what_is_in_the_way() {
        for clones in [true, false] {
            let s = setup();
            let (src, dest) = (&s.src, &s.dest);
            std::os::unix::fs::symlink("file", src.join("tree/link")).unwrap();
            for name in ["tree/fifo", "tree/sub/fifo"] {
                let fifo = src.join(name).into_os_string().into_encoded_bytes();
                let fifo = std::ffi::CString::new(fifo).unwrap();
                assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
            }
            std::os::unix::fs::symlink("tree", src.join("alias")).unwrap();
            // What the destination has where the source has another kind.
            fs::create_dir_all(dest.join("alias/file")).unwrap();
            fs::write(dest.join("alias/sub"), "in the way").unwrap();

            s.copier(clones)
                .copy(
                    &src.join("alias"),
                    &dest.join("alias"),
                    Path::new("alias"),
                    true,
                )
                .unwrap();
            let out = dest.join("alias");
            assert!(!out.symlink_metadata().unwrap().file_type().is_symlink());
            assert_eq!(
                fs::read_to_string(out.join("file")).unwrap(),
                "src/tree/file"
            );
            assert_eq!(
                fs::read_to_string(out.join("sub/x")).unwrap(),
                "src/tree/sub/x"
            );
            assert_eq!(fs::read_link(out.join("link")).unwrap(), Path::new("file"));
            for fifo in ["fifo", "sub/fifo"] {
                assert!(
                    out.join(fifo).symlink_metadata().is_err(),
                    "a FIFO is skipped"
                );
            }
        }
    }

    #[test]
    fn a_copy_is_as_old_as_its_source_and_older_than_the_checkout() {
        for clones in [true, false] {
            let s = setup();
            // Built after the worktree's files were written.
            for name in ["tree/late", "tree/sub/late"] {
                fs::write(s.src.join(name), "late").unwrap();
                date(&s.src.join(name), s.made + Duration::from_secs(30));
            }
            let out = s.dest.join("tree");
            let mut copier = s.copier(clones);
            copier
                .copy(&s.src.join("tree"), &out, Path::new("tree"), true)
                .unwrap();
            assert!(copier.changed.is_empty(), "written before the copy began");
            for name in ["file", "sub/x"] {
                assert_eq!(
                    modified(&out.join(name)),
                    modified(&s.src.join("tree").join(name))
                );
            }
            for name in ["late", "sub/late"] {
                assert!(modified(&out.join(name)) < s.made, "{name}");
                assert!(
                    modified(&s.src.join("tree").join(name)) > s.made,
                    "the source stays"
                );
            }
        }
    }

    #[test]
    fn a_write_during_the_copy_is_told() {
        for clones in [true, false] {
            let s = setup();
            let mut copier = s.copier(clones);
            copier.started = s.made;
            date(&s.src.join("tree/sub/x"), s.made + Duration::from_secs(1));
            copier
                .entry(&s.src.join("tree"), &s.dest.join("tree"), true, true)
                .unwrap();
            assert!(copier.changing);
        }
    }

    #[test]
    fn a_stopped_or_failed_copy_leaves_no_part_of_a_directory() {
        use std::os::unix::fs::PermissionsExt;
        let s = setup();
        s.stop.store(true, Ordering::Release);
        let tree = s.dest.join("tree");
        let stopped = s
            .copier(true)
            .copy(&s.src.join("tree"), &tree, Path::new("tree"), true);
        assert!(matches!(stopped, Err(CopyError::Stopped)));
        assert!(!tree.exists());

        s.stop.store(false, Ordering::Release);
        if unsafe { libc::geteuid() } == 0 {
            return; // Root reads anything.
        }
        let secret = s.src.join("tree/sub/x");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        // One that was there keeps what it had, without the new directory.
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("mine"), "1").unwrap();
        let failed = s
            .copier(false)
            .copy(&s.src.join("tree"), &tree, Path::new("tree"), true);
        assert!(matches!(failed, Err(CopyError::Io(_))));
        assert!(tree.join("mine").exists());
        assert!(!tree.join("sub").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_clone_is_private_to_its_worktree() {
        let s = setup();
        let out = s.dest.join("tree");
        let mut copier = s.copier(true);
        copier
            .copy(&s.src.join("tree"), &out, Path::new("tree"), true)
            .unwrap();
        assert!(copier.clones, "the temporary directory is on APFS");
        fs::write(out.join("sub/x"), "changed").unwrap();
        assert_eq!(
            fs::read_to_string(s.src.join("tree/sub/x")).unwrap(),
            "src/tree/sub/x"
        );
    }
}
