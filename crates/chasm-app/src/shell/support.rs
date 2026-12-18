//! Where the channel keeps what a bug report needs, reachable from the
//! app: its logs, data folder and crash reports, and support info to paste
//! into a report. Nothing is sent anywhere; support info only goes to the
//! clipboard, and carries what `chasm doctor` prints, with its redaction.

use std::path::{Path, PathBuf};

use chasm_core::channel::ChannelPaths;
use gpui::{AppContext as _, ClipboardItem, Context};

use super::Shell;

impl Shell {
    /// Shows the daemon log in the file manager, in the folder of logs.
    pub(super) fn reveal_logs(&mut self, cx: &mut Context<Self>) {
        let log = daemon_log(&self.paths);
        let shown = if log.is_file() {
            log
        } else {
            self.paths.data_dir.clone()
        };
        self.reveal_existing(&shown, "The data folder doesn't exist yet.", cx);
    }

    /// Opens the daemon log in the system's app for it.
    pub(super) fn open_daemon_log(&mut self, cx: &mut Context<Self>) {
        let log = daemon_log(&self.paths);
        if !log.is_file() {
            return self.hint(format!("No daemon log at {}.", log.display()), cx);
        }
        match url::Url::from_file_path(&log) {
            Ok(url) => crate::dev_control::open_url(url.as_str(), cx),
            Err(()) => self.hint(format!("Can't open {}.", log.display()), cx),
        }
    }

    /// Shows the channel's data folder in the file manager.
    pub(super) fn reveal_data_folder(&mut self, cx: &mut Context<Self>) {
        let dir = self.paths.data_dir.clone();
        self.reveal_existing(&dir, "The data folder doesn't exist yet.", cx);
    }

    /// Shows the channel's crash reports in the file manager.
    pub(super) fn reveal_crash_reports(&mut self, cx: &mut Context<Self>) {
        let dir = self.paths.crashes_dir();
        self.reveal_existing(&dir, "No crash reports on this channel.", cx);
    }

    fn reveal_existing(&mut self, path: &Path, missing: &str, cx: &mut Context<Self>) {
        if path.exists() {
            super::reveal(path, cx);
        } else {
            self.hint(missing.to_owned(), cx);
        }
    }

    /// Runs the diagnostics and copies support info: the version, channel
    /// and OS, then the diagnostics report as `chasm doctor` prints it.
    pub(super) fn copy_support_info(&mut self, cx: &mut Context<Self>) {
        if self.support_info.is_some() {
            return;
        }
        let paths = self.paths.clone();
        let config = self.app_config(cx);
        let gather = cx.background_spawn(async move {
            let report = chasm_doctor::run_app(
                paths.clone(),
                config.as_ref(),
                &chasm_doctor::Cancellation::default(),
                |_| {},
            );
            support_info(&paths, &os_name(), &report.text())
        });
        self.hint("Collecting support info…", cx);
        self.support_info = Some(cx.spawn(async move |this, cx| {
            let text = gather.await;
            let _ = this.update(cx, |this, cx| {
                this.support_info = None;
                this.hint = None;
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                this.toast("Copied support info", None, cx);
            });
        }));
    }
}

fn daemon_log(paths: &ChannelPaths) -> PathBuf {
    paths.data_dir.join(chasm_core::daemon::LOG_FILE)
}

/// The diagnostics report's text, which leads with the version and leaves
/// out paths, profile names and raw errors, with the channel and the OS
/// under its heading.
fn support_info(paths: &ChannelPaths, os: &str, report: &str) -> String {
    let (heading, rest) = report.split_once("\n\n").unwrap_or((report.trim_end(), ""));
    format!(
        "{heading}\nChannel: {}\nOS: {os} · {}\n\n{rest}",
        paths.channel,
        std::env::consts::ARCH,
    )
}

/// The OS's name and version, as far as it says.
fn os_name() -> String {
    let os = std::env::consts::OS;
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        && out.status.success()
    {
        return format!("macOS {}", String::from_utf8_lossy(&out.stdout).trim());
    }
    #[cfg(target_os = "linux")]
    if let Ok(release) = std::fs::read_to_string("/etc/os-release")
        && let Some(name) = pretty_name(&release)
    {
        return format!("{os} ({name})");
    }
    os.to_owned()
}

/// `PRETTY_NAME` of an os-release file.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn pretty_name(release: &str) -> Option<String> {
    let value = release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?
        .trim();
    let value = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn reveals_the_channels_files_and_says_when_one_is_missing(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = super::super::subagent_tests::shown(cx);
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(chasm_core::daemon::LOG_FILE);
        std::fs::write(&log, "").unwrap();
        crate::shell::REVEALED.take();
        let hint = |shell: &mut Shell| shell.hint.take().map(|(text, _)| text.to_string());
        shell.update(cx, |shell, cx| {
            shell.paths.data_dir = dir.path().to_owned();
            shell.reveal_logs(cx);
            shell.reveal_data_folder(cx);
            assert_eq!(hint(shell), None);
            shell.reveal_crash_reports(cx);
            assert_eq!(
                hint(shell).as_deref(),
                Some("No crash reports on this channel.")
            );
            std::fs::remove_file(&log).unwrap();
            shell.open_daemon_log(cx);
            assert!(hint(shell).unwrap().starts_with("No daemon log at "));
        });
        assert_eq!(crate::shell::REVEALED.take(), [log, dir.path().to_owned()]);
    }

    #[test]
    fn reads_the_pretty_name() {
        let release = "NAME=\"CachyOS Linux\"\nPRETTY_NAME=\"CachyOS\"\nID=cachyos\n";
        assert_eq!(pretty_name(release).as_deref(), Some("CachyOS"));
        assert_eq!(pretty_name("PRETTY_NAME=Arch\n").as_deref(), Some("Arch"));
        assert_eq!(pretty_name("ID=x\n"), None);
    }

    #[test]
    fn support_info_puts_the_channel_and_os_under_the_reports_heading() {
        let channel = chasm_core::channel::Channel::parse("dev-x").unwrap();
        let paths = ChannelPaths::new(channel, Path::new("/home/u"), 1000);
        let report = "Chasm 1 · linux\nComplete\n\nInstallation\n  Pass\n";
        let arch = std::env::consts::ARCH;
        assert_eq!(
            support_info(&paths, "linux (Arch)", report),
            format!(
                "Chasm 1 · linux\nComplete\nChannel: dev-x\nOS: linux (Arch) · {arch}\n\nInstallation\n  Pass\n"
            )
        );
    }
}
