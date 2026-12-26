//! Where an update goes and how it gets there.
//!
//! An installation updates itself only in the layouts chasm installs: on
//! macOS a stable-channel `Chasm.app` (the release signature covers its
//! Info.plist, so a bundle of another channel can't take the release's
//! bytes), on Linux a tree `install-linux` made. Anything else gets
//! [`NotUpdatable`], whose message says what to do instead.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{Error, Result};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

/// The file the updater writes into each directory it creates beside an
/// installation, so cleanup removes only those.
pub(crate) const OWNER_MARKER: &str = ".chasm-update-owner";
pub(crate) const OWNER_TEXT: &str = "made by chasm's updater; safe to delete\n";

/// Whether `dir` is a real directory, not a link, that the updater made:
/// its marker file is there with the updater's text.
pub(crate) fn made_by_updater(dir: &Path) -> bool {
    use std::fs;
    let real_dir = fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir());
    let marker = dir.join(OWNER_MARKER);
    real_dir
        && fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file())
        && fs::read_to_string(&marker).is_ok_and(|text| text == OWNER_TEXT)
}

/// Marks `dir`, a directory the updater just made, as its own.
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn mark(dir: &Path) -> std::io::Result<()> {
    std::fs::write(dir.join(OWNER_MARKER), OWNER_TEXT)
}

/// Checks the release archive at `archive` for this platform as an
/// install does before it changes anything: extracts it into a private
/// directory, then verifies the tree it holds is `version`, built as
/// `build_seq`. On macOS that includes the code signature against
/// `trust`'s requirement. The release workflow runs it on the archives it
/// publishes.
pub fn verify_archive(
    archive: &Path,
    version: &semver::Version,
    build_seq: u64,
    trust: &crate::verify::Trust,
) -> Result<()> {
    let staging = tempfile::tempdir().map_err(Error::io("create a staging directory"))?;
    let file = std::fs::File::open(archive).map_err(Error::at("open", archive))?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    #[cfg(windows)]
    {
        let _ = (build_seq, trust);
        let root =
            crate::archive::extract_from(file, staging.path(), windows::ARCHIVE_ROOT, &cancel)?;
        windows::verify_tree(&root, version)
    }
    #[cfg(target_os = "macos")]
    {
        let staged =
            crate::archive::extract_from(file, staging.path(), macos::ARCHIVE_ROOT, &cancel)?;
        macos::verify_release(&staged, version, build_seq, trust)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (build_seq, trust);
        let root =
            crate::archive::extract_from(file, staging.path(), linux::ARCHIVE_ROOT, &cancel)?;
        linux::verify_tree(&root, version, &linux::BINARIES)
    }
}

/// Checks a Linux headless release archive as [`verify_archive`] checks a
/// desktop one: its `SHA256SUMS` and the `--version` of `chasm`, `chasmd`
/// and `chasm-shim`, and that it holds no desktop app.
#[cfg(target_os = "linux")]
pub fn verify_headless_archive(archive: &Path, version: &semver::Version) -> Result<()> {
    let staging = tempfile::tempdir().map_err(Error::io("create a staging directory"))?;
    let file = std::fs::File::open(archive).map_err(Error::at("open", archive))?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let root = crate::archive::extract_from(file, staging.path(), linux::ARCHIVE_ROOT, &cancel)?;
    if root.join("chasm-app").exists() {
        return Err(Error::Verification(
            "a headless archive holds chasm-app".into(),
        ));
    }
    linux::verify_tree(&root, version, &linux::HEADLESS_BINARIES)
}

/// An installation that can update itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    #[cfg(windows)]
    WindowsTree { tree: PathBuf },
    /// A stable-channel `Chasm.app`.
    MacBundle { bundle: PathBuf },
    /// A tree `install-linux` installed, with the options that installed
    /// it.
    LinuxTree {
        tree: PathBuf,
        channel: String,
        dest: PathBuf,
        bin_dir: PathBuf,
        data_home: PathBuf,
    },
}

impl Target {
    /// The installation running this process.
    pub fn running() -> Result<Self, NotUpdatable> {
        let exe = chasm_core::executable().map_err(|e| NotUpdatable::UnknownLayout {
            path: PathBuf::new(),
            reason: format!("cannot locate this executable: {e}"),
        })?;
        Self::of_executable(&exe)
    }

    /// The installation `exe` belongs to.
    pub fn of_executable(exe: &Path) -> Result<Self, NotUpdatable> {
        #[cfg(target_os = "macos")]
        return macos::target(exe);
        #[cfg(target_os = "linux")]
        return linux::target(exe);
        #[cfg(windows)]
        return windows::target(exe);
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        Err(NotUpdatable::UnknownLayout {
            path: exe.to_owned(),
            reason: "self-update unsupported on this platform".into(),
        })
    }

    /// The installation's own path: the bundle or the tree.
    pub fn path(&self) -> &Path {
        match self {
            Self::MacBundle { bundle } => bundle,
            Self::LinuxTree { tree, .. } => tree,
            #[cfg(windows)]
            Self::WindowsTree { tree } => tree,
        }
    }

    /// The installed `chasm` CLI.
    pub fn cli(&self) -> PathBuf {
        match self {
            Self::MacBundle { bundle } => bundle.join("Contents/MacOS/chasm"),
            Self::LinuxTree { tree, .. } => tree.join("chasm"),
            #[cfg(windows)]
            Self::WindowsTree { tree } => tree.join("chasm.exe"),
        }
    }
}

/// Why this installation can't update itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotUpdatable {
    /// Not in an installed layout: a cargo build, say.
    SourceBuild { exe: PathBuf },
    /// A macOS bundle of another channel than stable, or another app.
    OtherBundle { bundle: PathBuf, reason: String },
    /// Something that looks installed but that the updater can't vouch
    /// for: a translocated or read-only bundle, a modified Linux tree.
    UnknownLayout { path: PathBuf, reason: String },
}

impl fmt::Display for NotUpdatable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceBuild { exe } => write!(
                f,
                "{} isn't an installed chasm; update a source checkout with \
                 `git pull` and `just install`",
                exe.display()
            ),
            Self::OtherBundle { bundle, reason } => write!(
                f,
                "{} can't update itself ({reason}); install the release archive \
                 by hand, or update from a checkout with `just install`",
                bundle.display()
            ),
            Self::UnknownLayout { path, reason } => write!(
                f,
                "{} can't update itself ({reason}); install the release archive by hand",
                path.display()
            ),
        }
    }
}

/// An installed update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub target: Target,
    /// The installation already had this release or a newer one, so
    /// nothing changed.
    pub already: bool,
}

impl Installed {
    /// Has the installed build's `chasm ctl upgrade` replace a chasmd of an
    /// older build, waiting until the new one serves; with `start`, also
    /// starts one if none runs. Shims keep running. Returns its output.
    pub fn handover(&self, start: bool) -> Result<String> {
        handover(&self.target.cli(), start)
    }
}

/// Runs `cli ctl upgrade [--start]`, the new build replacing chasmd. The
/// installation has changed by then, so a failure is
/// [`Error::AfterSwap`].
pub fn handover(cli: &Path, start: bool) -> Result<String> {
    let mut command = Command::new(cli);
    command.args(["ctl", "upgrade"]);
    if start {
        command.arg("--start");
    }
    // These name the running build's binaries, not the installed ones.
    for var in [
        "CHASMD_BIN",
        "CHASM_SHIM_BIN",
        "CHASM_DEVICE_SHIM_BIN",
        "CHASM_CLI_BIN",
    ] {
        command.env_remove(var);
    }
    let output = chasm_core::spawn::output(&mut command)
        .map_err(|e| Error::AfterSwap(format!("cannot run {}: {e}", cli.display())))?;
    if !output.status.success() {
        return Err(Error::AfterSwap(format!(
            "restarting chasmd failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
