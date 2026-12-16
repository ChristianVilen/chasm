//! What a worktree's checkout takes on disk: its allocated blocks, walked
//! on one file system without following symlinks, a hard-linked file
//! counted once per walk. A top-level symlink resolving outside the
//! checkout is a linked folder, measured apart: removing the checkout
//! deletes the link, never what it points to.

use std::collections::HashSet;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How much one walk may read before it stops, partial.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub entries: u64,
    pub time: Duration,
}

impl Budget {
    pub const DEFAULT: Budget = Budget {
        entries: 200_000,
        time: Duration::from_secs(10),
    };
}

/// Bytes counted, and whether the walk stopped before counting them all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Count {
    pub bytes: u64,
    pub partial: bool,
}

/// Where top-level symlinks of the checkout resolve outside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    /// The links resolving here, relative to the checkout.
    pub links: Vec<PathBuf>,
    /// Where they resolve to.
    pub target: PathBuf,
    pub size: Count,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Size {
    pub checkout: Count,
    pub linked: Vec<Linked>,
}

/// At most this many linked folders are measured.
const MAX_LINKED: usize = 32;

/// Measures the checkout at `path`, never entering `skip` (the
/// repository's own git directory, whose objects and trash no checkout
/// owns). A count is partial when its budget ran out or part of it
/// couldn't be read. The checkout gets `budget`, and its linked folders
/// share another; this thread's disk access is throttled meanwhile.
pub fn measure(path: &Path, skip: &Path, budget: Budget) -> Result<Size, String> {
    let _throttled = Throttle::start();
    let root =
        chasm_core::os::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let skip = chasm_core::os::canonicalize(skip).unwrap_or_else(|_| skip.to_path_buf());
    let checkout = Walk::new(&[&skip], budget).count(&root)?;
    // A linked folder never counts the checkout again, nor git's own.
    let avoid: [&Path; 2] = [&skip, &root];
    let mut linked: Vec<Linked> = Vec::new();
    let entries = fs::read_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let mut links: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_symlink()))
        .map(|e| e.path())
        .collect();
    links.sort();
    let mut walk = Walk::new(&avoid, budget);
    for link in links {
        let Ok(target) = chasm_core::os::canonicalize(&link) else {
            continue;
        };
        if target.starts_with(&root) || target.starts_with(&skip) {
            continue;
        }
        let name = link.strip_prefix(&root).unwrap_or(&link).to_path_buf();
        if let Some(known) = linked.iter_mut().find(|l| l.target == target) {
            known.links.push(name);
            continue;
        }
        if linked.len() == MAX_LINKED {
            break;
        }
        // Each folder's hard links once, apart from the others'.
        walk.inodes.clear();
        let size = walk.count(&target).unwrap_or(Count {
            bytes: 0,
            partial: true,
        });
        linked.push(Linked {
            links: vec![name],
            target,
            size,
        });
    }
    Ok(Size { checkout, linked })
}

struct Walk<'a> {
    skip: &'a [&'a Path],
    entries: u64,
    budget: Budget,
    until: Instant,
    /// Hard-linked inodes already counted.
    inodes: HashSet<(u64, u64)>,
}

impl<'a> Walk<'a> {
    fn new(skip: &'a [&'a Path], budget: Budget) -> Self {
        Walk {
            skip,
            entries: 0,
            budget,
            until: Instant::now() + budget.time,
            inodes: HashSet::new(),
        }
    }

    fn spent(&self) -> bool {
        self.entries >= self.budget.entries || Instant::now() >= self.until
    }

    /// The allocated bytes under `top`, on `top`'s file system, outside
    /// what the walk skips.
    fn count(&mut self, top: &Path) -> Result<Count, String> {
        let meta = fs::symlink_metadata(top).map_err(|e| format!("{}: {e}", top.display()))?;
        #[cfg(unix)]
        let dev = meta.dev();
        let mut count = Count::default();
        if self.spent() {
            count.partial = true;
            return Ok(count);
        }
        count.bytes += self.blocks(&meta);
        let mut stack = vec![top.to_path_buf()];
        if !meta.is_dir() {
            return Ok(count);
        }
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                count.partial = true;
                continue;
            };
            for entry in entries {
                if self.spent() {
                    count.partial = true;
                    return Ok(count);
                }
                self.entries += 1;
                let Ok(entry) = entry else {
                    count.partial = true;
                    continue;
                };
                let path = entry.path();
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    // Gone meanwhile: nothing to count.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => {
                        count.partial = true;
                        continue;
                    }
                };
                #[cfg(unix)]
                let other_device = meta.dev() != dev;
                #[cfg(windows)]
                let other_device = false;
                if other_device || self.skip.iter().any(|s| path == *s) {
                    continue;
                }
                count.bytes += self.blocks(&meta);
                if meta.is_dir() {
                    stack.push(path);
                }
            }
        }
        Ok(count)
    }

    #[cfg(windows)]
    fn blocks(&mut self, meta: &fs::Metadata) -> u64 {
        meta.len()
    }
    #[cfg(unix)]
    fn blocks(&mut self, meta: &fs::Metadata) -> u64 {
        if !meta.is_dir() && meta.nlink() > 1 && !self.inodes.insert((meta.dev(), meta.ino())) {
            return 0;
        }
        meta.blocks() * 512
    }
}

/// This thread's disk access at the throttled tier while it lives, so a
/// walk doesn't slow what the user is doing; the tier before after.
struct Throttle {
    #[cfg(target_os = "macos")]
    before: libc::c_int,
}

#[cfg(target_os = "macos")]
mod iopolicy {
    // From <sys/resource.h>.
    pub const IOPOL_TYPE_DISK: libc::c_int = 0;
    pub const IOPOL_SCOPE_THREAD: libc::c_int = 1;
    pub const IOPOL_THROTTLE: libc::c_int = 3;
    unsafe extern "C" {
        pub fn setiopolicy_np(
            iotype: libc::c_int,
            scope: libc::c_int,
            policy: libc::c_int,
        ) -> libc::c_int;
        pub fn getiopolicy_np(iotype: libc::c_int, scope: libc::c_int) -> libc::c_int;
    }
}

impl Throttle {
    fn start() -> Self {
        #[cfg(target_os = "macos")]
        {
            use iopolicy::*;
            // SAFETY: no preconditions; they affect only the calling thread.
            let before = unsafe { getiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD) };
            unsafe { setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_THROTTLE) };
            Throttle { before }
        }
        #[cfg(not(target_os = "macos"))]
        Throttle {}
    }
}

impl Drop for Throttle {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if self.before >= 0 {
            use iopolicy::*;
            // SAFETY: as in `start`.
            unsafe { setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, self.before) };
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn file(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7u8; bytes]).unwrap();
    }

    #[test]
    fn counts_blocks_once_and_links_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let (wt, outside, git) = (
            tmp.path().join("wt"),
            tmp.path().join("cache"),
            tmp.path().join("repo"),
        );
        file(&wt.join("src/a"), 100_000);
        fs::hard_link(wt.join("src/a"), wt.join("src/b")).unwrap();
        file(&git.join("chasm-trash/old/big"), 500_000);
        file(&outside.join("t"), 300_000);
        symlink(&outside, wt.join("target")).unwrap();
        symlink(&outside, wt.join("target2")).unwrap();
        symlink(wt.join("src"), wt.join("inside")).unwrap();
        // Neither git's directory nor the checkout again, through a link.
        symlink(git.join("chasm-trash"), wt.join("trash")).unwrap();
        symlink(tmp.path(), wt.join("up")).unwrap();
        let size = measure(&wt, &git, Budget::DEFAULT).unwrap();
        let a = fs::metadata(wt.join("src/a")).unwrap().blocks() * 512;
        assert!(!size.checkout.partial);
        assert!(
            size.checkout.bytes >= a && size.checkout.bytes < a + 64 * 1024,
            "{size:?}"
        );
        assert_eq!(size.linked.len(), 2, "{size:?}");
        let (cache, up) = (&size.linked[0], &size.linked[1]);
        assert_eq!(cache.links, [Path::new("target"), Path::new("target2")]);
        assert!(cache.size.bytes >= 300_000, "{size:?}");
        assert_eq!(up.links, [Path::new("up")]);
        assert!(up.size.bytes < cache.size.bytes + 64 * 1024, "{size:?}");
    }

    #[test]
    fn stops_partial_over_budget() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..20 {
            file(&tmp.path().join(format!("d/{i}")), 10);
        }
        let budget = Budget {
            entries: 5,
            time: Duration::from_secs(10),
        };
        let size = measure(tmp.path(), &tmp.path().join(".git"), budget).unwrap();
        assert!(size.checkout.partial);
        assert!(size.checkout.bytes > 0);
    }
}
