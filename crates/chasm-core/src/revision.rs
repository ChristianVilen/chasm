//! A file as a commit or tree of a repository has it.

use std::path::Path;
use std::process::Command;

/// Why it can't be given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// git has no such file there, or can't be asked.
    Gone,
    TooLarge,
}

/// The bytes of the file at `path`, relative to the top of the repository
/// at `root`, in `rev`, a hash or `HEAD`, unless they are more than `max`.
/// It reads git's object and checks nothing out.
pub fn read(root: &Path, rev: &str, path: &str, max: u64) -> Result<Vec<u8>, Unread> {
    if rev.is_empty() || !rev.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Unread::Gone);
    }
    let object = format!("{rev}:{path}");
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        command.arg("-C").arg(root).args(args).arg(&object);
        (crate::spawn::output(&mut command).ok())
            .filter(|out| out.status.success())
            .map(|out| out.stdout)
            .ok_or(Unread::Gone)
    };
    let size = git(&["cat-file", "-s"])?;
    let size: u64 = (std::str::from_utf8(&size).ok())
        .and_then(|size| size.trim().parse().ok())
        .ok_or(Unread::Gone)?;
    if size > max {
        return Err(Unread::TooLarge);
    }
    git(&["cat-file", "blob"])
}
