//! Replacing the running `Chasm.app` with a release's.
//!
//! The release is extracted beside the bundle, in a locked
//! `.chasm-update-XXXXXX` directory on the same volume, and checked: its
//! Info.plist names the stable bundle and the release's version and build,
//! its code signature satisfies the release requirement, and each binary's
//! `--version` prints the release version. Then one
//! `renamex_np(RENAME_SWAP)` exchanges it with the installed bundle, so the
//! path is never missing and running processes keep their files. The
//! previous bundle moves to `.chasm-update-previous/`, deleted once the new
//! build runs ([`crate::cleanup`]). The CLI link and the LaunchAgent name
//! the bundle's path, so they follow the swap.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use chasm_core::channel::{BUNDLE_CHANNEL_KEY, plist_string};

use super::{Installed, NotUpdatable, Target, made_by_updater, mark};
use crate::archive;
use crate::error::{Error, Result};
use crate::manifest::Manifest;
use crate::state::StateDir;
use crate::verify::{self, Trust};

/// The stable channel's bundle identifier, the only one a release has.
pub const BUNDLE_ID: &str = "fi.zendit.chasm";
/// The bundle directory in a release archive.
pub const ARCHIVE_ROOT: &str = "Chasm.app";
const STAGING_PREFIX: &str = ".chasm-update-";
/// Where the bundle an update replaced waits to be deleted.
pub const PREVIOUS_DIR: &str = ".chasm-update-previous";
/// The binaries in `Contents/MacOS` whose `--version` must match.
const BINARIES: [&str; 5] = [
    "chasm-app",
    "chasmd",
    "chasm-shim",
    "chasm",
    "chasm-device-shim",
];
/// A staging directory this old that nobody holds was left by a process
/// that exited mid-install.
const STAGING_GRACE: Duration = Duration::from_secs(60);

/// The bundle `exe` runs from, if it may update itself. A link to the
/// executable, as `~/.local/bin/chasm` is, is followed; the directories
/// above the bundle are resolved, but not the bundle itself, so a linked
/// bundle is refused rather than replaced by the swap.
pub fn target(exe: &Path) -> Result<Target, NotUpdatable> {
    let source = || NotUpdatable::SourceBuild {
        exe: exe.to_owned(),
    };
    let exe = follow_links(exe).ok_or_else(source)?;
    let bundle = bundle_of(&exe).ok_or_else(source)?;
    let parent = bundle
        .parent()
        .and_then(|p| fs::canonicalize(p).ok())
        .ok_or_else(source)?;
    let bundle = parent.join(bundle.file_name().ok_or_else(source)?);
    check_bundle(&bundle)?;
    Ok(Target::MacBundle { bundle })
}

/// `path` with its own symbolic links followed, but none of its
/// directories'; `None` if it doesn't exist or links in a loop.
fn follow_links(path: &Path) -> Option<PathBuf> {
    let mut path = path.to_owned();
    for _ in 0..40 {
        if !fs::symlink_metadata(&path).ok()?.is_symlink() {
            return Some(path);
        }
        let target = fs::read_link(&path).ok()?;
        path = path.parent()?.join(target);
    }
    None
}

/// The `.app` whose `Contents/MacOS` holds `exe`.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    chasm_core::channel::bundle_of(exe)
}

/// A string from the bundle's Info.plist: `None` if absent, an error if
/// the plist can't be read or the key holds something else.
fn plist(bundle: &Path, key: &str) -> Result<Option<String>, String> {
    plist_string(&bundle.join("Contents/Info.plist"), key).map_err(|e| e.to_string())
}

/// Whether the bundle may take a release: chasm's stable bundle, from its
/// own Info.plist (not the process's channel, which `CHASM_CHANNEL` may
/// override), in a writable directory, not translocated.
pub fn check_bundle(bundle: &Path) -> Result<(), NotUpdatable> {
    let other = |reason: String| NotUpdatable::OtherBundle {
        bundle: bundle.to_owned(),
        reason,
    };
    let unknown = |reason: &str| NotUpdatable::UnknownLayout {
        path: bundle.to_owned(),
        reason: reason.to_owned(),
    };
    let meta = fs::symlink_metadata(bundle).map_err(|e| unknown(&e.to_string()))?;
    if !meta.is_dir() {
        return Err(unknown("not a bundle directory"));
    }
    match plist(bundle, "CFBundleIdentifier") {
        Ok(Some(id)) if id == BUNDLE_ID => {}
        Ok(id) => {
            return Err(other(format!(
                "its bundle id is {}, releases are {BUNDLE_ID}",
                id.as_deref().unwrap_or("missing")
            )));
        }
        Err(e) => return Err(other(e)),
    }
    match plist(bundle, BUNDLE_CHANNEL_KEY) {
        Ok(None) => {}
        Ok(Some(channel)) if channel == "stable" => {}
        Ok(Some(channel)) => {
            return Err(other(format!(
                "it is on channel {channel}, releases are stable"
            )));
        }
        Err(e) => return Err(other(e)),
    }
    if bundle.to_string_lossy().contains("/AppTranslocation/") {
        return Err(unknown(
            "macOS runs it from a read-only copy; move it to Applications first",
        ));
    }
    let parent = bundle
        .parent()
        .ok_or_else(|| unknown("no parent directory"))?;
    let c_parent =
        CString::new(parent.as_os_str().as_bytes()).map_err(|_| unknown("an invalid path"))?;
    // SAFETY: a NUL-terminated path that outlives the call.
    if unsafe { libc::access(c_parent.as_ptr(), libc::W_OK) } != 0 {
        return Err(unknown(&format!("{} is not writable", parent.display())));
    }
    Ok(())
}

/// The installed bundle's build sequence (`CFBundleVersion`).
pub fn installed_build_seq(bundle: &Path) -> Option<u64> {
    plist(bundle, "CFBundleVersion").ok()??.parse().ok()
}

/// Installs the verified `archive` of `manifest`'s release over `bundle`,
/// unless the bundle already has that build or a newer one.
pub(crate) fn install(
    bundle: &Path,
    archive: fs::File,
    manifest: &Manifest,
    trust: &Trust,
    state: &StateDir,
    cancel: &AtomicBool,
) -> Result<Installed> {
    let target = Target::MacBundle {
        bundle: bundle.to_owned(),
    };
    if installed_build_seq(bundle).is_some_and(|seq| seq >= manifest.build_seq) {
        return Ok(Installed {
            target,
            already: true,
        });
    }
    check_bundle(bundle).map_err(Error::NotUpdatable)?;
    let parent = bundle.parent().expect("check_bundle checked the parent");
    sweep_staging(parent);
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)
        .map_err(Error::at("create a staging directory in", parent))?;
    let _held = lock_dir(staging.path()).map_err(Error::at("lock", staging.path()))?;
    mark(staging.path()).map_err(Error::at("mark", staging.path()))?;
    let staged = archive::extract_from(archive, staging.path(), ARCHIVE_ROOT, cancel)?;
    verify_staged(&staged, manifest, trust)?;
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    rename_swap(&staged, bundle)
        .map_err(|e| Error::Install(format!("cannot swap {} into place: {e}", bundle.display())))?;
    // `staged` now holds the previous bundle. Failing to keep it only
    // means deleting it with the staging directory now.
    if let Some(previous) = keep_previous(&staged, bundle) {
        let _ = state.modify(|s| s.pending_cleanup = Some(previous));
    }
    register(bundle);
    Ok(Installed {
        target,
        already: false,
    })
}

/// Fails unless the staged bundle is the release `manifest` describes.
pub(crate) fn verify_staged(staged: &Path, manifest: &Manifest, trust: &Trust) -> Result<()> {
    verify_release(staged, &manifest.version, manifest.build_seq, trust)
}

/// Fails unless the bundle at `staged` is the stable release `version`,
/// built as `build_seq`, signed to satisfy `trust`'s requirement.
pub(crate) fn verify_release(
    staged: &Path,
    version: &semver::Version,
    build_seq: u64,
    trust: &Trust,
) -> Result<()> {
    let read = |key: &str| {
        plist(staged, key).map_err(|e| Error::Verification(format!("the update's {e}")))
    };
    let expect = |key: &str, want: &str| -> Result<()> {
        match read(key)? {
            Some(got) if got == want => Ok(()),
            got => Err(Error::Verification(format!(
                "the update's {key} is {}, expected {want}",
                got.as_deref().unwrap_or("missing")
            ))),
        }
    };
    expect("CFBundleIdentifier", BUNDLE_ID)?;
    if let Some(channel) = read(BUNDLE_CHANNEL_KEY)?
        && channel != "stable"
    {
        return Err(Error::Verification(format!(
            "the update is for channel {channel}"
        )));
    }
    let version = version.to_string();
    expect("CFBundleShortVersionString", &version)?;
    expect("CFBundleVersion", &build_seq.to_string())?;
    verify::codesign(staged, &trust.codesign_requirement)?;
    for name in BINARIES {
        verify::probe_version(&staged.join("Contents/MacOS").join(name), name, &version)?;
    }
    Ok(())
}

/// Exchanges `a` and `b` in one rename.
pub(crate) fn rename_swap(a: &Path, b: &Path) -> io::Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: NUL-terminated paths that outlive the call.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Moves the previous bundle at `old` to [`PREVIOUS_DIR`] beside
/// `bundle`, replacing an older one the updater kept there, and returns
/// that directory. A [`PREVIOUS_DIR`] the updater didn't make stays, and
/// nothing is kept.
fn keep_previous(old: &Path, bundle: &Path) -> Option<PathBuf> {
    let dir = bundle.parent()?.join(PREVIOUS_DIR);
    if fs::symlink_metadata(&dir).is_ok() {
        if !made_by_updater(&dir) {
            return None;
        }
        fs::remove_dir_all(&dir).ok()?;
    }
    fs::create_dir(&dir).ok()?;
    mark(&dir).ok()?;
    fs::rename(old, dir.join(bundle.file_name()?)).ok()?;
    Some(dir)
}

/// Holds an advisory lock on directory `dir` for as long as the returned
/// file is open.
fn lock_dir(dir: &Path) -> io::Result<fs::File> {
    let file = fs::File::open(dir)?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(file)
}

/// Removes the staging directories beside the bundle that the updater
/// made (they have its marker) and no process holds, left by one that
/// exited mid-install. A directory younger than [`STAGING_GRACE`] may be
/// about to be locked.
fn sweep_staging(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(STAGING_PREFIX) || name == PREVIOUS_DIR {
            continue;
        }
        let path = entry.path();
        let settled = fs::symlink_metadata(&path).is_ok_and(|meta| {
            meta.is_dir()
                && meta
                    .modified()
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age >= STAGING_GRACE)
        });
        if !settled || !made_by_updater(&path) {
            continue;
        }
        if let Ok(_held) = lock_dir(&path) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Refreshes LaunchServices' cached Info.plist of an app in an
/// Applications folder, as `just install` does; a bundle elsewhere, such
/// as a test's, stays unregistered.
fn register(bundle: &Path) {
    if bundle
        .parent()
        .and_then(Path::file_name)
        .is_none_or(|name| name != "Applications")
    {
        return;
    }
    let _ = chasm_core::spawn::output(
        Command::new(
            "/System/Library/Frameworks/CoreServices.framework/Frameworks/\
             LaunchServices.framework/Support/lsregister",
        )
        .arg("-f")
        .arg(bundle),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(dir: &Path, name: &str, id: &str, channel: Option<&str>) -> PathBuf {
        let bundle = dir.join(name);
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        let channel = channel
            .map(|c| format!("<key>ChasmChannel</key><string>{c}</string>"))
            .unwrap_or_default();
        fs::write(
            bundle.join("Contents/Info.plist"),
            format!(
                "<plist><dict><key>CFBundleIdentifier</key><string>{id}</string>\
                 <key>CFBundleVersion</key><string>42</string>{channel}</dict></plist>"
            ),
        )
        .unwrap();
        fs::write(bundle.join("Contents/MacOS/chasm"), "").unwrap();
        bundle
    }

    #[test]
    fn only_the_stable_bundle_updates_itself() {
        let dir = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(dir.path()).unwrap();
        let stable = bundle(&dir, "Chasm.app", BUNDLE_ID, None);
        assert_eq!(
            target(&stable.join("Contents/MacOS/chasm")),
            Ok(Target::MacBundle {
                bundle: stable.clone()
            })
        );
        assert_eq!(installed_build_seq(&stable), Some(42));
        let named = bundle(&dir, "named.app", BUNDLE_ID, Some("stable"));
        assert!(target(&named.join("Contents/MacOS/chasm")).is_ok());
        let preview = bundle(
            &dir,
            "Chasm (preview).app",
            "fi.zendit.chasm.preview",
            Some("preview"),
        );
        assert!(matches!(
            target(&preview.join("Contents/MacOS/chasm")),
            Err(NotUpdatable::OtherBundle { .. })
        ));
        let channel = bundle(&dir, "odd.app", BUNDLE_ID, Some("preview"));
        assert!(matches!(
            target(&channel.join("Contents/MacOS/chasm")),
            Err(NotUpdatable::OtherBundle { .. })
        ));
        let loose = dir.join("chasm");
        fs::write(&loose, "").unwrap();
        assert!(matches!(
            target(&loose),
            Err(NotUpdatable::SourceBuild { .. })
        ));
        // A link to the bundle's CLI, as ~/.local/bin/chasm is.
        let link = dir.join("link");
        std::os::unix::fs::symlink(stable.join("Contents/MacOS/chasm"), &link).unwrap();
        assert_eq!(target(&link), Ok(Target::MacBundle { bundle: stable }));
    }

    #[test]
    fn a_linked_bundle_or_an_unreadable_channel_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(dir.path()).unwrap();
        let real = bundle(&dir.join("real"), "Chasm.app", BUNDLE_ID, None);
        // The bundle directory itself a link: the swap would replace the
        // link, not the bundle.
        let linked = dir.join("Chasm.app");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        assert!(
            matches!(
                target(&linked.join("Contents/MacOS/chasm")),
                Err(NotUpdatable::UnknownLayout { .. })
            ),
            "{:?}",
            target(&linked.join("Contents/MacOS/chasm"))
        );
        // A link to the CLI in the linked bundle is refused too.
        let cli = dir.join("cli");
        std::os::unix::fs::symlink(linked.join("Contents/MacOS/chasm"), &cli).unwrap();
        assert!(target(&cli).is_err());

        let odd = bundle(&dir, "odd.app", BUNDLE_ID, None);
        fs::write(
            odd.join("Contents/Info.plist"),
            format!(
                "<plist><dict><key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>\
                 <key>ChasmChannel</key><integer>1</integer></dict></plist>"
            ),
        )
        .unwrap();
        assert!(
            target(&odd.join("Contents/MacOS/chasm")).is_err(),
            "a ChasmChannel that isn't a string counted as absent"
        );
    }

    #[test]
    fn a_previous_directory_the_updater_didn_t_make_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Chasm.app");
        let foreign = dir.path().join(PREVIOUS_DIR);
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("precious"), "x").unwrap();
        let old = dir.path().join("staged");
        fs::create_dir(&old).unwrap();
        assert_eq!(keep_previous(&old, &bundle), None);
        assert!(foreign.join("precious").exists());
    }

    #[test]
    fn rename_swap_exchanges_directories() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("x"), "a").unwrap();
        fs::write(b.join("x"), "b").unwrap();
        rename_swap(&a, &b).unwrap();
        assert_eq!(fs::read_to_string(a.join("x")).unwrap(), "b");
        assert_eq!(fs::read_to_string(b.join("x")).unwrap(), "a");
    }

    #[test]
    fn only_abandoned_staging_is_swept() {
        let dir = tempfile::tempdir().unwrap();
        let held = dir.path().join(".chasm-update-held");
        let fresh = dir.path().join(".chasm-update-fresh");
        let other = dir.path().join("keep");
        let previous = dir.path().join(PREVIOUS_DIR);
        for d in [&held, &fresh, &other, &previous] {
            fs::create_dir(d).unwrap();
        }
        let old = std::time::SystemTime::now() - 2 * STAGING_GRACE;
        for d in [&held, &other, &previous] {
            fs::File::open(d).unwrap().set_modified(old).unwrap();
        }
        let abandoned = dir.path().join(".chasm-update-abandoned");
        fs::create_dir(&abandoned).unwrap();
        mark(&abandoned).unwrap();
        fs::File::open(&abandoned)
            .unwrap()
            .set_modified(old)
            .unwrap();
        // Someone else's directory that only shares the prefix.
        let unmarked = dir.path().join(".chasm-update-notes");
        fs::create_dir(&unmarked).unwrap();
        fs::File::open(&unmarked)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let _lock = lock_dir(&held).unwrap();
        sweep_staging(dir.path());
        assert!(!abandoned.exists());
        for d in [&held, &fresh, &other, &previous, &unmarked] {
            assert!(d.exists(), "{}", d.display());
        }
    }
}
