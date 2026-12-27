//! Which files a server gives an app elsewhere: those in its projects'
//! folders and the images its agents were shown, wherever links and `..` in
//! a path lead.

use std::fs::{File, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Why there is no file to give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Nothing is at the path, in a project's folder.
    Missing,
    /// The path is outside the projects' folders, or leads there.
    Outside,
}

/// The projects' folders.
pub struct Folders {
    /// Without links.
    real: Vec<PathBuf>,
    /// What the sessions' folders are in, each with its images in `images`.
    sessions: Option<PathBuf>,
    home: Option<PathBuf>,
}

impl Folders {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        let real = (folders.iter())
            .filter_map(|folder| crate::os::canonicalize(folder).ok())
            .collect();
        Self {
            real,
            sessions: None,
            home: crate::os::home_dir(),
        }
    }

    /// These and the folders of images of the sessions in `sessions`.
    pub fn with_images(mut self, sessions: &Path) -> Self {
        self.sessions = crate::os::canonicalize(sessions).ok();
        self
    }

    /// Whether `path`, without links, is one of the folders or in one.
    fn hold(&self, path: &Path) -> bool {
        let image = || {
            let within = path.strip_prefix(self.sessions.as_ref()?).ok()?;
            Some(within.components().nth(1)? == Component::Normal("images".as_ref()))
        };
        self.real.iter().any(|f| path.starts_with(f)) || image() == Some(true)
    }

    /// Where `path`, absolute or starting with `~/`, really is, if that is
    /// one of the folders or in one. The result has no links in it.
    pub fn locate(&self, path: &str) -> Result<PathBuf, Refused> {
        let path = match (path.strip_prefix("~/"), &self.home) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => PathBuf::from(path),
        };
        if !path.is_absolute() {
            return Err(Refused::Outside);
        }
        match crate::os::canonicalize(&path) {
            Ok(found) if self.hold(&found) => Ok(found),
            Ok(_) => Err(Refused::Outside),
            // Says nothing of what is or isn't outside.
            Err(_) => {
                let plain = !path.components().any(|c| c == Component::ParentDir);
                let above =
                    (path.ancestors().skip(1)).find_map(|p| crate::os::canonicalize(p).ok());
                match plain && above.is_some_and(|above| self.hold(&above)) {
                    true => Err(Refused::Missing),
                    false => Err(Refused::Outside),
                }
            }
        }
    }
}

/// Opens the regular file at `path`, which [`Folders::locate`] gave. It follows no
/// link put in the file's place since, nor waits for a pipe.
pub fn open(path: &Path) -> io::Result<(File, Metadata)> {
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.read(true).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("it isn't a file"));
    }
    Ok((file, meta))
}

/// When a file was last written, in milliseconds since 1970.
pub fn modified_ms(meta: &Metadata) -> i64 {
    (meta.modified().ok())
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn only_files_in_the_folders_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let (project, beside) = (top.join("app"), top.join("app-secrets"));
        fs::create_dir_all(project.join("src")).unwrap();
        fs::create_dir_all(&beside).unwrap();
        fs::write(project.join("src/a.rs"), "a").unwrap();
        fs::write(beside.join("key"), "k").unwrap();
        symlink(&beside, project.join("dir")).unwrap();
        symlink(beside.join("key"), project.join("link")).unwrap();
        symlink("src/a.rs", project.join("inner")).unwrap();
        symlink(&project, top.join("alias")).unwrap();

        let folders = |named: &[PathBuf]| Folders {
            home: Some(top.clone()),
            ..Folders::new(named.to_vec())
        };
        let of_project = folders(&[project.clone(), top.join("gone")]);
        let at = |path: &str| of_project.locate(&path.replace("TOP", top.to_str().unwrap()));
        let file = project.join("src/a.rs");
        for path in [
            "TOP/app/src/a.rs",
            "TOP/app/src/../src/a.rs",
            "TOP/app/inner",
            "TOP/alias/src/a.rs",
            "~/app/src/a.rs",
        ] {
            assert_eq!(at(path), Ok(file.clone()), "{path}");
        }
        assert_eq!(at("TOP/app"), Ok(project.clone()));
        assert_eq!(at("TOP/app/none"), Err(Refused::Missing));
        for path in [
            "TOP/app-secrets/key",
            "TOP/app/../app-secrets/key",
            "TOP/app/../app-secrets/none",
            "TOP/app/dir/key",
            "TOP/app/dir/none",
            "TOP/app/link",
            "TOP/none",
            "~/app-secrets/key",
            "app/src/a.rs",
            "",
        ] {
            assert_eq!(at(path), Err(Refused::Outside), "{path}");
        }
        // A folder that is a link holds what it leads to.
        let linked = folders(&[top.join("alias")]);
        assert_eq!(linked.locate(file.to_str().unwrap()), Ok(file.clone()));
    }

    #[test]
    fn of_the_sessions_only_images_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let session = top.join("sessions/s1");
        let shot = session.join("images/kept/a/shot.png");
        fs::create_dir_all(shot.parent().unwrap()).unwrap();
        fs::write(&shot, "png").unwrap();
        fs::write(session.join("out"), "o").unwrap();
        symlink(session.join("out"), session.join("images/link")).unwrap();
        let folders = Folders::new(Vec::new()).with_images(&top.join("sessions"));
        let at = |path: &Path| folders.locate(path.to_str().unwrap());
        assert_eq!(at(&shot), Ok(shot.clone()));
        assert_eq!(at(&session.join("images/none")), Err(Refused::Missing));
        for path in ["out", "images/link", "images/../out", "none"] {
            assert_eq!(at(&session.join(path)), Err(Refused::Outside), "{path}");
        }
        assert_eq!(at(&top.join("sessions")), Err(Refused::Outside));
    }

    #[test]
    fn only_regular_files_open() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), "abc").unwrap();
        symlink("a", dir.path().join("link")).unwrap();
        assert_eq!(open(&dir.path().join("a")).unwrap().1.len(), 3);
        assert!(open(&dir.path().join("link")).is_err());
        assert!(open(dir.path()).is_err());
    }
}
