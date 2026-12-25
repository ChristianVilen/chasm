//! Pictures of pages that agents asked for with `chasm browser screenshot`.
//! The app writes one to a new file in the temporary directory
//! ([`new_png`]). For an agent on a server it first puts the picture in
//! the server's `pictures/`, in the channel's data directory, named by the
//! lowercase hex SHA-256 of its content; the agent's own `chasm browser`
//! takes it from there. Pictures nobody took are deleted as others pass
//! through.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{env, fs};

use crate::attachments;
use crate::channel::ChannelPaths;

/// How long a picture waits to be taken, far longer than a call lasts.
/// Taking it leaves it, as another call may have taken the same picture.
const KEPT: Duration = Duration::from_secs(10 * 60);
/// How long a server keeps the temporary files made of them.
const TEMPORARY_KEPT: Duration = Duration::from_secs(24 * 60 * 60);

fn dir(paths: &ChannelPaths) -> PathBuf {
    paths.data_dir.join("pictures")
}

/// Puts the picture `bytes` there and returns its name.
pub fn put(paths: &ChannelPaths, bytes: &[u8]) -> io::Result<String> {
    let dir = dir(paths);
    sweep(&dir, KEPT, |_| true);
    attachments::store_in(&dir, &[bytes])
}

/// The picture named `id`.
pub fn take(paths: &ChannelPaths, id: &str) -> io::Result<Vec<u8>> {
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if id.len() != 64 || !id.bytes().all(hex) {
        return Err(io::Error::other("the picture has no proper name"));
    }
    let dir = dir(paths);
    let bytes = fs::read(dir.join(id))?;
    sweep(&dir, KEPT, |_| true);
    if attachments::id_of(&bytes) != id {
        return Err(io::Error::other("the picture isn't whole"));
    }
    Ok(bytes)
}

/// Writes `bytes` to a new file of the user's alone in the temporary
/// directory.
pub fn new_png(bytes: &[u8]) -> io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dir = env::temp_dir();
    for n in 0.. {
        let path = dir.join(format!("chasm-page-{stamp}-{n}.png"));
        let file = crate::os::private_file()
            .write(true)
            .create_new(true)
            .open(&path);
        match file {
            Ok(mut file) => {
                return match file.write_all(bytes) {
                    Ok(()) => Ok(path),
                    Err(e) => {
                        let _ = fs::remove_file(&path);
                        Err(e)
                    }
                };
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("some name is free")
}

/// Deletes the files that [`new_png`] made more than a day ago. A server
/// may run for months without its temporary directory being emptied.
pub fn sweep_temporary() {
    sweep(&env::temp_dir(), TEMPORARY_KEPT, is_temporary);
}

/// Whether [`new_png`] gives a file this name.
fn is_temporary(name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix("chasm-page-")
        .and_then(|rest| rest.strip_suffix(".png"))
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(stamp, n)| number(stamp) && number(n))
}

/// Deletes the files right in `dir` whose name `ours` accepts and that
/// were written more than `age` ago, as far as it can.
fn sweep(dir: &Path, age: Duration, ours: impl Fn(&str) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let old = || {
            let meta = entry.metadata().ok()?;
            Some(meta.is_file() && meta.modified().ok()?.elapsed().ok()? > age)
        };
        if entry.file_name().to_str().is_some_and(&ours) && old() == Some(true) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::Channel;

    fn age(path: &Path, by: Duration) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - by).unwrap();
    }

    #[test]
    fn a_picture_is_taken_by_its_name_and_goes_once_it_is_old() {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("dev-x").unwrap(), home.path(), 501);
        let first = put(&paths, b"first").unwrap();
        assert_eq!(take(&paths, &first).unwrap(), b"first");
        assert_eq!(take(&paths, &first).unwrap(), b"first", "by a second call");
        age(&dir(&paths).join(&first), KEPT * 2);
        let second = put(&paths, b"second").unwrap();
        assert!(take(&paths, &first).is_err());
        assert_eq!(take(&paths, &second).unwrap(), b"second");
        assert!(!attachments::dir(&paths).exists());

        fs::write(dir(&paths).join(&second), b"sec").unwrap();
        assert!(take(&paths, &second).is_err(), "cut short");
        for id in ["", "../chasm.sqlite", &"A".repeat(64)] {
            assert!(take(&paths, id).is_err(), "{id}");
        }
    }

    #[test]
    fn only_old_pictures_leave_the_temporary_directory() {
        let dir = tempfile::tempdir().unwrap();
        let old = [
            "chasm-page-17-0.png",
            "chasm-page-mine.png",
            "chasm-page-1-0.png.txt",
        ];
        for name in old {
            fs::write(dir.path().join(name), b"x").unwrap();
            age(&dir.path().join(name), TEMPORARY_KEPT * 2);
        }
        fs::write(dir.path().join("chasm-page-18-0.png"), b"x").unwrap();
        sweep(dir.path(), TEMPORARY_KEPT, is_temporary);
        let mut left: Vec<_> = (fs::read_dir(dir.path()).unwrap())
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "chasm-page-1-0.png.txt",
                "chasm-page-18-0.png",
                "chasm-page-mine.png"
            ]
        );
    }
}
