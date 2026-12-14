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

/// An installation that can update itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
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
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        Err(NotUpdatable::UnknownLayout {
            path: exe.to_owned(),
            reason: "chasm publishes no release for this platform".into(),
        })
    }

    /// The installation's own path: the bundle or the tree.
    pub fn path(&self) -> &Path {
        match self {
            Self::MacBundle { bundle } => bundle,
            Self::LinuxTree { tree, .. } => tree,
        }
    }

    /// The installed `chasm` CLI.
    pub fn cli(&self) -> PathBuf {
        match self {
            Self::MacBundle { bundle } => bundle.join("Contents/MacOS/chasm"),
            Self::LinuxTree { tree, .. } => tree.join("chasm"),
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

/// Runs `cli ctl upgrade [--start]`, the new build replacing chasmd.
pub fn handover(cli: &Path, start: bool) -> Result<String> {
    let mut command = Command::new(cli);
    command.args(["ctl", "upgrade"]);
    if start {
        command.arg("--start");
    }
    // These name the running build's binaries, not the installed ones.
    for var in ["CHASMD_BIN", "CHASM_SHIM_BIN", "CHASM_CLI_BIN"] {
        command.env_remove(var);
    }
    let output = chasm_core::spawn::output(&mut command).map_err(Error::at("run", cli))?;
    if !output.status.success() {
        return Err(Error::Install(format!(
            "chasm was updated, but restarting chasmd failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
