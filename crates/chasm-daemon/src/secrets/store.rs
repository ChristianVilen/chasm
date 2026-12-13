//! All descent below the checked runtime directory is relative to open
//! directory descriptors. The two generated name spaces bound the sweep.
use chasm_core::channel::ChannelPaths;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::{
    fs::File,
    io::{self, Write},
    os::fd::OwnedFd,
    path::PathBuf,
};

const DIRECTORY: OFlags = OFlags::DIRECTORY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const PRIVATE: Mode = Mode::RWXU;

fn checked(fd: OwnedFd, uid: u32) -> io::Result<OwnedFd> {
    let stat = fs::fstat(&fd)?;
    if stat.st_uid != uid || stat.st_mode & 0o7777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(fd)
}

fn root(paths: &ChannelPaths) -> io::Result<OwnedFd> {
    let runtime = checked(
        fs::open(paths.ensure_runtime_dir()?, DIRECTORY, Mode::empty())?,
        paths.uid(),
    )?;
    match fs::mkdirat(&runtime, "secrets", PRIVATE) {
        Ok(()) | Err(Errno::EXIST) => (),
        Err(e) => return Err(e.into()),
    }
    checked(
        fs::openat(runtime, "secrets", DIRECTORY, Mode::empty())?,
        paths.uid(),
    )
}

fn generated(dir: &OwnedFd, prefix: &str) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().to_str()
            && let Some(suffix) = name.strip_prefix(prefix)
            && suffix
                .parse::<ulid::Ulid>()
                .is_ok_and(|id| id.to_string() == suffix)
        {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

fn remove_dir(root: &OwnedFd, name: &str) -> io::Result<()> {
    match fs::unlinkat(root, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT | Errno::NOTEMPTY) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn sweep(paths: &ChannelPaths) -> io::Result<()> {
    let root = root(paths)?;
    let mut result = Ok(());
    for name in generated(&root, "session-")? {
        let mut clean = || -> io::Result<()> {
            let dir = checked(
                fs::openat(&root, &name, DIRECTORY, Mode::empty())?,
                paths.uid(),
            )?;
            for file in generated(&dir, "value-")? {
                let stat = fs::statat(&dir, &file, AtFlags::SYMLINK_NOFOLLOW)?;
                if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
                    || stat.st_uid != paths.uid()
                {
                    result = Err(io::ErrorKind::PermissionDenied.into());
                    continue;
                }
                fs::unlinkat(&dir, &file, AtFlags::empty())?;
            }
            remove_dir(&root, &name)
        };
        if let Err(e) = clean() {
            result = Err(e);
        }
    }
    result
}

pub(super) struct Stored {
    root: OwnedFd,
    folder: String,
    dir: OwnedFd,
    name: String,
    pub path: PathBuf,
}

impl Stored {
    pub fn create(paths: &ChannelPaths) -> io::Result<(Self, File)> {
        let root = root(paths)?;
        let folder = format!("session-{}", ulid::Ulid::generate());
        fs::mkdirat(&root, &folder, PRIVATE)?;
        let name = format!("value-{}", ulid::Ulid::generate());
        let path = paths.runtime_dir.join("secrets").join(&folder).join(&name);
        let create = || -> io::Result<_> {
            let dir = checked(
                fs::openat(&root, &folder, DIRECTORY, Mode::empty())?,
                paths.uid(),
            )?;
            let file = fs::openat(
                &dir,
                &name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?;
            Ok((dir, file))
        };
        let (dir, file) = create().inspect_err(|_| {
            let _ = remove_dir(&root, &folder);
        })?;
        Ok((
            Self {
                root,
                folder,
                dir,
                name,
                path,
            },
            file.into(),
        ))
    }

    pub fn write(mut file: File, bytes: &[u8]) -> io::Result<()> {
        if fs::fstat(&file)?.st_mode & 0o7777 != 0o600 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        file.write_all(bytes)?;
        file.flush()
    }

    pub fn remove(&self) -> io::Result<()> {
        match fs::unlinkat(&self.dir, &self.name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => remove_dir(&self.root, &self.folder),
            Err(e) => Err(e.into()),
        }
    }
}
