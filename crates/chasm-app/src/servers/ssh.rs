//! Real SSH-backed [`ServerRunner`] implementation with bounded I/O and no
//! shell interpolation of user input.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use chasm_client::bridge::{
    BridgeStatus, DaemonState, skip_shell_noise, validate_destination, validate_store_id,
};
use chasm_client::ssh::{SshError, SshOptions, build_ssh_command, fetch_status};
use chasm_update::headless::{ARCHIVE_ENV, Resolver, platform_for, release_version};
use chasm_update::version::Build;

use crate::hosts::is_outdated;

use super::types::{
    CheckResult, InstallReceipt, InstallationStatus, Preflight, ServerRunner, SetupError,
    SetupTarget, VerifiedServer, Versions, classify_protocol_skew, may_uninstall,
};

/// Default SSH preflight command timeout.
pub(super) const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default SSH install/service command timeout.
pub(super) const INSTALL_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a service that was just started may take to answer. The installer
/// waits as long (`START_TIMEOUT` in `scripts/install-linux`).
pub(super) const SERVICE_START_TIMEOUT: Duration = Duration::from_secs(20);
/// Pause between two checks of a service that is starting.
pub(super) const SERVICE_POLL: Duration = Duration::from_millis(500);
/// Cap on captured stdout/stderr from a remote helper command.
pub(super) const MAX_CMD_OUTPUT: u64 = 256 * 1024;

/// Constant remote preflight probe script invoked via `sh -c <SCRIPT> -- <channel>`.
/// All inputs arrive via positional parameters; no shell interpolation is used.
pub(super) const PREFLIGHT_SCRIPT: &str = r#"
ch="$1"
name="chasm"
if [ "$ch" != "stable" ]; then name="chasm-$ch"; fi
printf 'user=%s\n' "$(id -un 2>/dev/null || echo unknown)"
printf 'os=%s\n' "$(uname -s 2>/dev/null | tr '[:upper:]' '[:lower:]')"
printf 'arch=%s\n' "$(uname -m 2>/dev/null)"
bin="$(command -v "$name" 2>/dev/null || true)"
if [ -z "$bin" ] && [ -x "$HOME/.local/bin/$name" ]; then
  bin="$HOME/.local/bin/$name"
fi
if [ -n "$bin" ]; then printf 'bin=%s\n' "$bin"; else printf 'bin=\n'; fi
if command -v git >/dev/null 2>&1; then printf 'git=ok\n'; else printf 'git=missing\n'; fi
if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  printf 'systemd=ok\n'
else
  printf 'systemd=missing\n'
fi
if command -v loginctl >/dev/null 2>&1; then
  linger="$(loginctl show-user "$(id -un)" --property=Linger --value 2>/dev/null || echo unknown)"
  printf 'linger=%s\n' "$linger"
else
  printf 'linger=unknown\n'
fi
# macOS answers for a missing python3 or git with an install dialog.
if [ "$(uname -s 2>/dev/null)" = Linux ]; then
  libc="$(getconf GNU_LIBC_VERSION 2>/dev/null)" || libc="$(ldd --version 2>&1 | head -n 1)"
  printf 'libc_version=%s\n' "$libc"
  printf 'python_version=%s\n' "$(python3 --version 2>&1 | head -n 1)"
  printf 'git_version=%s\n' "$(git --version 2>&1 | head -n 1)"
fi
"#;

/// The installer, which also checks a server's folders and uninstalls. Run
/// from here, since a server doesn't keep its own.
pub(super) const INSTALLER: &str = include_str!("../../../../scripts/install-linux");

/// Real SSH-backed [`ServerRunner`] using hardened `build_ssh_command` and
/// read-only `fetch_status`.
#[derive(Clone, Default)]
pub struct SshServerRunner {
    /// The local channel's data directory, whose `update/headless/` keeps
    /// the release archives installed on servers. `None` resolves only
    /// [`ARCHIVE_ENV`].
    data_dir: Option<PathBuf>,
}

impl SshServerRunner {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir: Some(data_dir),
        }
    }

    fn run_ssh(
        destination: &str,
        remote_bin: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<(i32, String, String), SetupError> {
        validate_destination(destination).map_err(SetupError::non_retryable)?;
        let mut opts = SshOptions::new(destination.to_owned());
        opts.remote_bin = remote_bin.to_owned();
        let mut cmd = build_ssh_command(&opts, args).map_err(SetupError::non_retryable)?;
        run_bounded(&mut cmd, Stdio::null(), b"", timeout)
    }

    /// Runs the installer on `target` with `args`, from here.
    fn run_installer(
        target: &SetupTarget,
        args: &[&str],
        timeout: Duration,
    ) -> Result<(i32, String, String), SetupError> {
        let args: Vec<String> = ["-I", "-", "--headless", "--channel", &target.channel]
            .iter()
            .chain(args)
            .map(|arg| (*arg).to_owned())
            .collect();
        let mut opts = SshOptions::new(target.destination.clone());
        opts.remote_bin = "python3".to_owned();
        let mut cmd = build_ssh_command(&opts, &args).map_err(SetupError::non_retryable)?;
        run_bounded(&mut cmd, Stdio::piped(), INSTALLER.as_bytes(), timeout)
    }

    /// Why the installer would refuse `target`, asked of itself. A check
    /// that can't run holds nothing back.
    fn refused(target: &SetupTarget) -> Option<String> {
        let (code, _, stderr) =
            Self::run_installer(target, &["--check"], PREFLIGHT_TIMEOUT).ok()?;
        refusal(code, &stderr)
    }
}

/// What the installer that exited with `code` refused in `stderr`, rather
/// than failed at.
pub(super) fn refusal(code: i32, stderr: &str) -> Option<String> {
    let said = stderr
        .lines()
        .find_map(|line| line.strip_prefix("install: "));
    said.filter(|_| code == 1).map(|why| why.trim().to_owned())
}

/// Unpacks the archive on stdin into a folder of its own and prints the
/// folder, which stays only if all of that worked.
pub(super) const COPY_SCRIPT: &str = r#"
d="$(mktemp -d "${TMPDIR:-/tmp}/chasm-install.XXXXXX")" || exit 1
trap 'rm -rf -- "$d"' EXIT
trap 'exit 1' HUP INT PIPE TERM
tar -xzf - -C "$d" && printf '%s\n' "$d" || exit 1
trap - EXIT
"#;

/// Runs the installer that [`COPY_SCRIPT`] unpacked in `$1` for channel
/// `$2`, and removes the folder whatever comes of it, also if the
/// connection is gone by then.
pub(super) const INSTALL_SCRIPT: &str = r#"
python3 "$1/chasm-linux/install" --headless --channel "$2"
code=$?
rm -rf -- "$1"
exit "$code"
"#;

/// Why the installer that exited with `code` and printed `stderr` didn't
/// install Chasm on `target`: its own sentence, with the details after it as
/// output.
pub(super) fn install_error(target: &SetupTarget, code: i32, stderr: &str) -> SetupError {
    let host = target.host_label();
    if code == 255 {
        return SetupError {
            message: format!("Lost the connection to {host} during the installation."),
            ..SetupError::ssh(target, code, stderr)
        };
    }
    let said = (stderr.starts_with("install: ").then_some(0))
        .or_else(|| stderr.find("\ninstall: ").map(|at| at + 1))
        .map(|at| &stderr[at + "install: ".len()..]);
    match said {
        Some(said) => {
            let (why, details) = said.split_once('\n').unwrap_or((said, ""));
            SetupError::new(why.trim()).with_output(details)
        }
        None => SetupError::new(format!("The installer failed on {host}.")).with_output(stderr),
    }
}

/// Runs `cmd`, of [`build_ssh_command`], for at most `timeout`: its exit code,
/// output and errors. `input` is written to a piped `stdin`.
pub(super) fn run_bounded(
    cmd: &mut Command,
    stdin: Stdio,
    input: &'static [u8],
    timeout: Duration,
) -> Result<(i32, String, String), SetupError> {
    let mut child = chasm_core::spawn::spawn(
        cmd.stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .map_err(|e| SetupError::new(format!("couldn't start ssh: {e}")))?;

    if let Some(mut pipe) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = pipe.write_all(input);
        });
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out_t = std::thread::spawn(move || {
        skip_shell_noise(&mut stdout)?;
        let mut buf = Vec::new();
        let _ = stdout.take(MAX_CMD_OUTPUT).read_to_end(&mut buf);
        Ok::<_, std::io::Error>(String::from_utf8_lossy(&buf).into_owned())
    });
    let err_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.take(MAX_CMD_OUTPUT).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_t.join();
                let err = err_t.join().unwrap_or_default();
                return Err(SetupError::new("SSH command timed out.").with_output(&err));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_t.join();
                let _ = err_t.join();
                return Err(SetupError::new(format!("failed waiting on ssh: {e}")));
            }
        }
    };
    let code = status.code().unwrap_or(-1);
    let err = err_t.join().unwrap_or_default();
    let out = match out_t.join().unwrap_or_else(|_| Ok(String::new())) {
        Ok(out) => out,
        // The command never ran, and what `ssh` printed says why.
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && code != 0 => String::new(),
        Err(e) => {
            return Err(
                SetupError::new(format!("Couldn't read the answer: {e}.")).with_output(&err)
            );
        }
    };
    Ok((code, out, err))
}

impl ServerRunner for SshServerRunner {
    fn release(&self) -> Option<Build> {
        let published = chasm_build::RELEASE || cfg!(feature = "update-test");
        (published && release_version(chasm_build::BUILD_ID).is_ok())
            .then(Build::running)
            .flatten()
    }

    fn preflight(&self, target: &SetupTarget) -> Result<Preflight, SetupError> {
        let args = vec![
            "-c".to_owned(),
            PREFLIGHT_SCRIPT.to_owned(),
            "--".to_owned(),
            target.channel.clone(),
        ];
        let (code, stdout, stderr) =
            Self::run_ssh(&target.destination, "sh", &args, PREFLIGHT_TIMEOUT)?;
        if code != 0 {
            return Err(SetupError::ssh(target, code, &stderr));
        }

        let mut account = target.account_hint().to_owned();
        let mut os = String::new();
        let mut arch = String::new();
        let mut bin: Option<String> = None;
        let mut git = CheckResult::Unknown {
            detail: "not checked".into(),
        };
        let mut systemd_user = CheckResult::Unknown {
            detail: "not checked".into(),
        };
        let mut linger = CheckResult::Unknown {
            detail: "not checked".into(),
        };

        let mut versions = Versions::default();
        for line in stdout.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k {
                "user" if !v.is_empty() => account = v.to_owned(),
                "os" => os = v.to_owned(),
                "arch" => arch = v.to_owned(),
                "bin" if !v.is_empty() => bin = Some(v.to_owned()),
                "libc_version" => versions.libc = v.to_owned(),
                "python_version" => versions.python = v.to_owned(),
                "git_version" => versions.git = v.to_owned(),
                "git" => {
                    git = if v == "ok" {
                        CheckResult::Ok
                    } else {
                        CheckResult::Failed {
                            detail: "missing".into(),
                        }
                    };
                }
                "systemd" => {
                    systemd_user = if v == "ok" {
                        CheckResult::Ok
                    } else {
                        CheckResult::Failed {
                            detail: "user bus unavailable".into(),
                        }
                    };
                }
                "linger" => {
                    linger = match v {
                        "yes" => CheckResult::Ok,
                        "no" => CheckResult::Failed {
                            detail: "disabled".into(),
                        },
                        other => CheckResult::Unknown {
                            detail: other.to_owned(),
                        },
                    };
                }
                _ => {}
            }
        }
        let platform = (!os.is_empty()).then(|| format!("{os}-{arch}"));
        let installation = match bin.as_deref() {
            None => InstallationStatus::Missing,
            Some(remote_bin) => {
                let cfg = target.ssh_config(Some(remote_bin));
                match fetch_status(&cfg) {
                    Ok(status) => match status.daemon_state {
                        DaemonState::Running => {
                            if classify_protocol_skew(&status).is_some() {
                                InstallationStatus::ProtocolMismatch(Box::new(status))
                            } else {
                                InstallationStatus::Compatible(Box::new(status))
                            }
                        }
                        DaemonState::ProtocolMismatch => {
                            InstallationStatus::ProtocolMismatch(Box::new(status))
                        }
                        DaemonState::NotRunning => InstallationStatus::Stopped(Box::new(status)),
                        other => InstallationStatus::Broken {
                            detail: format!(
                                "Chasm on {} reported {other:?}{}.",
                                target.host_label(),
                                status
                                    .error
                                    .as_deref()
                                    .map_or(String::new(), |e| format!(": {e}"))
                            ),
                        },
                    },
                    Err(SshError::ProtocolMismatch {
                        message, protocol, ..
                    }) => InstallationStatus::ProtocolMismatch(Box::new(BridgeStatus {
                        bridge_protocol: chasm_client::bridge::BRIDGE_PROTOCOL,
                        channel: target.channel.clone(),
                        daemon_state: DaemonState::ProtocolMismatch,
                        compatible: false,
                        client_protocol: chasm_protocol::PROTOCOL,
                        daemon_protocol: protocol,
                        protocol_min: protocol,
                        protocol_max: protocol,
                        store_id: None,
                        instance: None,
                        build_id: None,
                        build_seq: None,
                        phase: None,
                        scheduler_enabled: None,
                        refusal: Some(message),
                        service_state: None,
                        error: None,
                        hostname: Some(target.host_label().to_owned()),
                        platform: None,
                        headless: None,
                    })),
                    Err(err) => InstallationStatus::Broken {
                        detail: format!("Couldn't check Chasm on {}: {err}", target.host_label()),
                    },
                }
            }
        };

        let mut found = Preflight {
            destination: target.destination.clone(),
            channel: target.channel.clone(),
            account,
            platform,
            remote_bin: bin,
            installation,
            systemd_user,
            linger,
            git,
            versions,
            refused: None,
        };
        // An older release is updated even if it speaks this app's protocol.
        let outdated = match &found.installation {
            InstallationStatus::Compatible(status) => (status.build_id.as_deref())
                .zip(status.build_seq)
                .is_some_and(|(id, seq)| is_outdated(id, seq, self.release().as_ref())),
            _ => false,
        };
        if found.installs().is_some() || outdated {
            found.refused = Self::refused(target);
        }
        Ok(found)
    }

    fn copy_binaries(
        &self,
        target: &SetupTarget,
        is_update: bool,
    ) -> Result<InstallReceipt, SetupError> {
        let local_archive = resolve_headless_archive(
            std::env::var_os(ARCHIVE_ENV).map(PathBuf::from),
            target,
            || {
                let data_dir = self.data_dir.as_deref().ok_or_else(|| {
                    chasm_update::Error::Install("this window has no data directory".into())
                })?;
                Resolver::for_process(data_dir, chasm_protocol::PROTOCOL)
            },
        )?;
        let args = vec!["-c".to_owned(), COPY_SCRIPT.to_owned()];
        let mut opts = SshOptions::new(target.destination.clone());
        opts.remote_bin = "sh".to_owned();
        let mut cmd = build_ssh_command(&opts, &args).map_err(SetupError::non_retryable)?;
        let archive_file = std::fs::File::open(&local_archive).map_err(|e| {
            SetupError::new(format!("couldn't read {}: {e}", local_archive.display()))
        })?;
        let (code, stdout, stderr) =
            run_bounded(&mut cmd, Stdio::from(archive_file), b"", INSTALL_TIMEOUT)?;
        if code != 0 {
            let why = match code {
                255 => ": the connection was lost.",
                _ => ".",
            };
            return Err(SetupError::new(format!(
                "Couldn't copy Chasm to {}{why}",
                target.host_label()
            ))
            .with_output(&stderr));
        }
        let staging_dir = stdout.trim().to_owned();
        if staging_dir.is_empty() || !staging_dir.starts_with('/') {
            return Err(SetupError::new("Remote staging directory was invalid."));
        }
        Ok(InstallReceipt {
            target: target.clone(),
            staging_dir,
            is_update,
        })
    }

    fn start_service(&self, receipt: &InstallReceipt) -> Result<(), SetupError> {
        let args = vec![
            "-c".to_owned(),
            INSTALL_SCRIPT.to_owned(),
            "--".to_owned(),
            receipt.staging_dir.clone(),
            receipt.target.channel.clone(),
        ];
        let (code, _, stderr) =
            Self::run_ssh(&receipt.target.destination, "sh", &args, INSTALL_TIMEOUT)?;
        match code {
            0 => Ok(()),
            _ => Err(install_error(&receipt.target, code, &stderr)),
        }
    }

    fn verify_service(&self, receipt: &InstallReceipt) -> Result<VerifiedServer, SetupError> {
        let pf = wait_for_service(SERVICE_START_TIMEOUT, SERVICE_POLL, || {
            self.preflight(&receipt.target)
        })?;
        match &pf.linger {
            CheckResult::Ok => {}
            CheckResult::Failed { .. } => {
                return Err(SetupError::new(format!(
                    "Agents would stop when you disconnect. Enable lingering on {} (loginctl enable-linger {}).",
                    receipt.target.host_label(),
                    pf.account
                )));
            }
            CheckResult::Unknown { detail } => {
                return Err(SetupError::new(format!(
                    "Couldn't verify that agents survive logout on {} ({detail}). Enable lingering with `loginctl enable-linger {}`, then retry.",
                    receipt.target.host_label(),
                    pf.account
                )));
            }
        }
        let status = match pf.installation {
            InstallationStatus::Compatible(st) => st,
            other => return Err(not_serving(&receipt.target, &other)),
        };
        let store_id = status
            .store_id
            .filter(|s| validate_store_id(s).is_ok())
            .ok_or_else(|| SetupError::new("Server daemon didn't report a valid store ID."))?;
        Ok(VerifiedServer {
            destination: receipt.target.destination.clone(),
            channel: receipt.target.channel.clone(),
            store_id,
            remote_bin: pf.remote_bin,
            display_name: status
                .hostname
                .clone()
                .filter(|h| !h.trim().is_empty())
                .unwrap_or_else(|| receipt.target.host_label().to_owned()),
            hostname: status.hostname,
        })
    }

    fn cleanup_staging(&self, receipt: &InstallReceipt) {
        let _ = Self::run_ssh(
            &receipt.target.destination,
            "sh",
            &[
                "-c".to_owned(),
                "rm -rf -- \"$1\"".to_owned(),
                "--".to_owned(),
                receipt.staging_dir.clone(),
            ],
            PREFLIGHT_TIMEOUT,
        );
    }

    fn uninstall(&self, target: &SetupTarget, store_id: &str) -> Result<(), SetupError> {
        let found = self.preflight(target)?;
        may_uninstall(&found.installation, target, store_id)?;
        let (code, _, stderr) =
            Self::run_installer(target, &["--uninstall", "--end-agents"], INSTALL_TIMEOUT)?;
        match code {
            0 => Ok(()),
            255 => Err(SetupError::ssh(target, code, &stderr)),
            _ => Err(SetupError::new("The uninstaller failed.").with_output(&stderr)),
        }
    }

    fn rollback(&self, receipt: &InstallReceipt) -> Result<(), String> {
        self.cleanup_staging(receipt);
        // The installer puts the previous version back by itself.
        if receipt.is_update {
            return Ok(());
        }
        match Self::run_installer(&receipt.target, &["--uninstall"], INSTALL_TIMEOUT) {
            Ok((0, _, _)) => Ok(()),
            Ok((code, _, stderr)) => Err(format!("uninstall exited {code}: {}", stderr.trim())),
            Err(err) => Err(err.message),
        }
    }
}

/// Runs `check` until the service it finds answers, or `timeout` has passed.
/// systemd reports a service as started before it accepts connections, so one
/// that can't be reached yet is asked again every `poll`.
pub(super) fn wait_for_service(
    timeout: Duration,
    poll: Duration,
    mut check: impl FnMut() -> Result<Preflight, SetupError>,
) -> Result<Preflight, SetupError> {
    let deadline = Instant::now() + timeout;
    loop {
        let found = check()?;
        let starting = matches!(
            found.installation,
            InstallationStatus::Stopped(_) | InstallationStatus::Broken { .. }
        );
        if !starting || Instant::now() >= deadline {
            return Ok(found);
        }
        std::thread::sleep(poll);
    }
}

/// Why the service just installed on `target` can't be used, from what the
/// last check `found`.
pub(super) fn not_serving(target: &SetupTarget, found: &InstallationStatus) -> SetupError {
    let host = target.host_label();
    SetupError::new(match found {
        InstallationStatus::Missing => {
            format!("Chasm was installed on {host}, but its command can't be found there.")
        }
        InstallationStatus::Stopped(status) => format!(
            "Chasm was installed on {host}, but its service didn't start{}",
            status
                .error
                .as_deref()
                .map_or(".".to_owned(), |e| format!(": {e}"))
        ),
        InstallationStatus::Broken { detail } => {
            format!("Chasm was installed on {host}, but its service doesn't answer: {detail}")
        }
        InstallationStatus::ProtocolMismatch(_) | InstallationStatus::Compatible(_) => {
            format!("Chasm on {host} still runs another version than this app needs.")
        }
    })
}

/// The headless archive to install on `target`: `override_path`
/// ([`ARCHIVE_ENV`]) if given, else the verified archive of this build's
/// release for the server's architecture.
pub(super) fn resolve_headless_archive(
    override_path: Option<PathBuf>,
    target: &SetupTarget,
    resolver: impl FnOnce() -> chasm_update::Result<Resolver>,
) -> Result<PathBuf, SetupError> {
    if let Some(path) = override_path {
        if path.is_file() {
            return Ok(path);
        }
        return Err(SetupError::non_retryable(format!(
            "{ARCHIVE_ENV} points to missing file: {}",
            path.display()
        )));
    }
    let host = target.host_label();
    let Some(platform) = target.platform.as_deref() else {
        return Err(SetupError::new(format!(
            "Couldn't tell which architecture {host} runs. Retry, or use the manual installation instructions."
        )));
    };
    let Some(key) = platform_for(platform) else {
        return Err(SetupError::non_retryable(format!(
            "Chasm publishes no server build for {platform}. Install Chasm on {host} by hand."
        )));
    };
    resolver()
        .and_then(|resolver| resolver.resolve(key, &AtomicBool::new(false)))
        .map_err(|err| match err {
            chasm_update::Error::Network(_) => {
                SetupError::new(format!("Couldn't download Chasm for {host}: {err}"))
            }
            err => SetupError::non_retryable(format!("Couldn't get Chasm for {host}: {err}.")),
        })
}
