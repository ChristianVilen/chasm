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
    let exe = chasm_core::executable().context("find this app's executable")?;
    match bundle_of(&exe) {
        Some(bundle) => {
            let mut open = Command::new("/usr/bin/open");
            open.arg("-n");
            // LaunchServices doesn't pass this process's environment on: a
            // controlled app's new process stays controlled, off screen,
            // and in the background, so it never takes the keyboard from
            // the user's frontmost app.
            if dev_control::enabled() {
                open.arg("-g");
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
/// on the same channel, with the same config and update feed.
fn forwarded() -> impl Iterator<Item = (&'static str, OsString)> {
    [
        dev_control::ENV,
        dev_control::UNTHROTTLED,
        "CHASM_CHANNEL",
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "CHASM_NO_UPDATE_CHECK",
        chasm_update::feed::FEED_ENV,
    ]
    .into_iter()
    // Only builds with the update-test feature read the trust overrides,
    // and a release build must not even name them: the release check
    // looks for these names in every binary.
    .chain(
        #[cfg(feature = "update-test")]
        [
            chasm_update::verify::PUBLIC_KEY_ENV,
            chasm_update::verify::CODESIGN_REQUIREMENT_ENV,
        ],
        #[cfg(not(feature = "update-test"))]
        [],
    )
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

    #[cfg(target_os = "linux")]
    #[test]
    fn restart_after_linux_tree_replacement() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        // Run this test in a disposable copy so /proc/self/exe really
        // follows the old tree through rename and removal.
        let exe = std::env::current_exe().unwrap();
        if std::env::var_os("CHASM_TEST_RELAUNCH_COPY").as_deref() == Some(exe.as_os_str()) {
            let dir = exe.parent().unwrap();
            let old = dir.with_file_name(".chasm-stage-test");
            let late = std::env::var_os("CHASM_TEST_LATE").is_some();
            if !late {
                chasm_core::channel::Channel::current().unwrap();
            }
            fs::rename(dir, &old).unwrap();
            fs::remove_file(old.join("chasm-app")).unwrap();
            fs::remove_dir(old).unwrap();
            if late {
                assert!(chasm_core::channel::Channel::current().is_err());
                return;
            }
            fs::create_dir(dir).unwrap();
            fs::write(&exe, "#!/bin/sh\necho restarted\n").unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(chasm_core::daemon::chasmd_bin().unwrap(), dir.join("chasmd"));
            spawn().unwrap();
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("install");
        fs::create_dir(&dir).unwrap();
        let copy = dir.join("chasm-app");
        fs::copy(exe, &copy).unwrap();
        let mut cmd = Command::new(&copy);
        cmd.env_clear()
            .env("CHASM_TEST_RELAUNCH_COPY", &copy)
            .env("HOME", tmp.path())
            .arg("restart_after_linux_tree_replacement");
        let output = cmd.env("CHASM_CHANNEL", "test-relaunch").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("restarted"));
        fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let output = cmd
            .env_remove("CHASM_CHANNEL")
            .env("CHASM_TEST_LATE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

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
