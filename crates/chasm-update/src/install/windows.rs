//! Windows lets a running image be renamed but keeps it mapped until exit.
//! Keep the shortcut and PATH stable while old shims finish their sessions.
use std::fs::{self, File};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use semver::Version;

use super::{Installed, NotUpdatable, Target};
use crate::error::{Error, Result};
use crate::manifest::Manifest;
use crate::{archive, verify};

pub const ARCHIVE_ROOT: &str = "chasm-windows";
const STAGE: &str = ".chasm-stage-";
const FILES: [&str; 7] = [
    "LICENSE",
    "THIRD_PARTY_LICENSES",
    "chasm-shim.exe",
    "chasmd.exe",
    "chasm-app.exe",
    "chasm.exe",
    ".chasm-windows",
];

fn version(tree: &Path) -> Option<Version> {
    let marker = fs::read_to_string(tree.join(".chasm-windows")).ok()?;
    Version::parse(marker.trim().strip_prefix("chasm-windows ")?).ok()
}

pub fn target(exe: &Path) -> Result<Target, NotUpdatable> {
    let tree = exe
        .parent()
        .ok_or_else(|| NotUpdatable::SourceBuild { exe: exe.into() })?;
    if version(tree).is_none() {
        return Err(NotUpdatable::SourceBuild { exe: exe.into() });
    }
    for file in FILES {
        if !fs::symlink_metadata(tree.join(file)).is_ok_and(|m| m.is_file()) {
            return Err(NotUpdatable::UnknownLayout {
                path: tree.into(),
                reason: format!("missing or invalid {file}"),
            });
        }
    }
    cleanup(tree);
    Ok(Target::WindowsTree { tree: tree.into() })
}

/// A mapped binary may outlive the update and the next app launch.
/// Only a completed swap marks its backup as disposable. Never touch a
/// staging directory needed for rollback, or files outside the release.
fn cleanup(tree: &Path) {
    let Ok(entries) = fs::read_dir(tree) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !entry.file_name().to_string_lossy().starts_with(STAGE) || !super::made_by_updater(&dir)
        {
            continue;
        }
        let mut busy = false;
        for file in FILES {
            if let Err(e) = fs::remove_file(dir.join(file)) {
                busy |= e.kind() != std::io::ErrorKind::NotFound;
            }
        }
        if !busy {
            let _ = fs::remove_file(dir.join(super::OWNER_MARKER));
            let _ = fs::remove_dir(dir);
        }
    }
}

pub(super) fn verify_tree(tree: &Path, expected: &Version) -> Result<()> {
    if version(tree).as_ref() != Some(expected)
        || fs::read_dir(tree).map_err(Error::at("read", tree))?.count() != FILES.len()
        || target(&tree.join("chasm.exe")).is_err()
    {
        return Err(Error::Verification(format!(
            "expected a complete Windows release {expected}"
        )));
    }
    for file in FILES {
        if let Some(name) = file.strip_suffix(".exe") {
            verify::probe_version(&tree.join(file), name, &expected.to_string())?;
        }
    }
    Ok(())
}

pub(crate) fn install(
    tree: &Path,
    file: File,
    manifest: &Manifest,
    cancel: &AtomicBool,
) -> Result<Installed> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(tree.join(".chasm-install.lock"))
        .map_err(Error::at("open install lock in", tree))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Err(Error::Busy),
        Err(fs::TryLockError::Error(e)) => return Err(Error::io("locking installation")(e)),
    }
    let target = target(&tree.join("chasm.exe")).map_err(Error::NotUpdatable)?;
    if version(tree).is_some_and(|v| v >= manifest.version) {
        return Ok(Installed {
            target,
            already: true,
        });
    }
    let stage = tempfile::Builder::new()
        .prefix(STAGE)
        .tempdir_in(tree)
        .map_err(Error::at("stage update in", tree))?;
    let root = archive::extract_from(file, stage.path(), ARCHIVE_ROOT, cancel)?;
    verify_tree(&root, &manifest.version)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    if let Err(e) = replace(tree, &root, stage.path()) {
        if matches!(e, Error::Install(_)) {
            let _ = stage.keep();
        }
        return Err(e);
    }
    let backup = stage.keep();
    let _ = fs::remove_dir(root);
    if super::mark(&backup).is_ok() {
        cleanup(tree);
    }
    Ok(Installed {
        target,
        already: false,
    })
}

fn replace(tree: &Path, root: &Path, backup: &Path) -> Result<()> {
    let mut moved = Vec::new();
    for file in FILES {
        let dest = tree.join(file);
        let old = backup.join(file);
        let result = fs::rename(&dest, &old).and_then(|()| {
            moved.push(file);
            fs::rename(root.join(file), &dest)
        });
        if let Err(error) = result {
            let restore = || -> std::io::Result<()> {
                for name in moved.into_iter().rev() {
                    let path = tree.join(name);
                    if path.exists() {
                        fs::rename(&path, root.join(name))?;
                    }
                    fs::rename(backup.join(name), &path)?;
                }
                Ok(())
            };
            if let Err(rollback) = restore() {
                return Err(Error::Install(format!(
                    "cannot replace {file}: {error}; rollback failed: {rollback}. Recover files from {}",
                    backup.display()
                )));
            }
            return Err(Error::at("replace", &dest)(error));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_preserves_unfinished_rollbacks_and_unknown_files() {
        let tree = tempfile::tempdir().unwrap();
        let backup = tree.path().join(".chasm-stage-test");
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("chasm.exe"), "old").unwrap();
        fs::write(backup.join("other"), "keep").unwrap();
        cleanup(tree.path());
        assert!(backup.join("chasm.exe").exists());
        super::super::mark(&backup).unwrap();
        cleanup(tree.path());
        assert!(!backup.join("chasm.exe").exists());
        assert!(backup.join("other").exists());
    }

    #[test]
    fn failed_replacement_restores_all_files() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path();
        let stage = tempfile::tempdir_in(tree).unwrap();
        let root = stage.path().join(ARCHIVE_ROOT);
        fs::create_dir(&root).unwrap();
        for file in FILES {
            fs::write(tree.join(file), "old").unwrap();
            if file != "chasm.exe" {
                fs::write(root.join(file), "new").unwrap();
            }
        }
        assert!(replace(tree, &root, stage.path()).is_err());
        for file in FILES {
            assert_eq!(fs::read_to_string(tree.join(file)).unwrap(), "old");
        }
    }
}
