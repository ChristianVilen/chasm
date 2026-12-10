//! Starting the app again from where it is installed, so an app that a
//! newer Chasm replaced on disk runs the new build.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail};

use crate::dev_control;

/// Starts a new process of the app at this one's path, which after an
/// install holds the new build, and returns once it runs. A bundle opens
/// through LaunchServices as a new instance (`open -n`), which returns
/// once the app has launched; a bare executable, as `cargo run` starts,
/// runs again with this process's arguments and environment.
pub fn spawn() -> Result<()> {
    let exe = std::env::current_exe().context("find this app's executable")?;
    match bundle_of(&exe) {
        Some(bundle) => {
            let mut open = Command::new("/usr/bin/open");
            open.arg("-n");
            // LaunchServices doesn't pass this process's environment on: a
            // controlled app's new process stays controlled, off screen.
            if dev_control::enabled() {
                for (name, value) in forwarded() {
                    let mut pair = OsString::from(name);
                    pair.push("=");
                    pair.push(value);
                    open.arg("--env").arg(pair);
                }
            }
            let status = open
                .arg(&bundle)
                .stdin(Stdio::null())
                .status()
                .with_context(|| format!("run open for {}", bundle.display()))?;
            if !status.success() {
                bail!("open {} failed: {status}", bundle.display());
            }
        }
        None => {
            Command::new(&exe)
                .args(std::env::args_os().skip(1))
                .stdin(Stdio::null())
                .spawn()
                .with_context(|| format!("start {}", exe.display()))?;
        }
    }
    Ok(())
}

/// The variables a controlled app's new process needs to stay controlled
/// on the same channel.
fn forwarded() -> impl Iterator<Item = (&'static str, OsString)> {
    [
        dev_control::ENV,
        dev_control::UNTHROTTLED,
        "CHASM_CHANNEL",
        "HOME",
    ]
    .into_iter()
    .filter_map(|name| Some((name, std::env::var_os(name)?)))
}

/// The `.app` bundle whose `Contents/MacOS` holds `exe`.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_is_found_only_around_its_executable() {
        assert_eq!(
            bundle_of(Path::new("/Apps/Chasm (x).app/Contents/MacOS/chasm-app")),
            Some(PathBuf::from("/Apps/Chasm (x).app"))
        );
        assert_eq!(bundle_of(Path::new("/repo/target/debug/chasm-app")), None);
        assert_eq!(
            bundle_of(Path::new("/x.app/Contents/Resources/chasm-app")),
            None
        );
    }
}
