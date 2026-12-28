use std::sync::{Arc, Mutex};

use chasm_client::bridge::{BridgeStatus, DaemonState};

use super::*;
use crate::hosts::{HostId, HostRegistry, HostStatus, ServerId, ServerRecord};

fn status(daemon_protocol: u16, store_id: &str) -> BridgeStatus {
    BridgeStatus {
        bridge_protocol: chasm_client::bridge::BRIDGE_PROTOCOL,
        channel: "stable".into(),
        daemon_state: DaemonState::Running,
        compatible: true,
        client_protocol: daemon_protocol,
        daemon_protocol: Some(daemon_protocol),
        protocol_min: Some(daemon_protocol),
        protocol_max: Some(daemon_protocol),
        store_id: Some(store_id.into()),
        instance: Some("inst-1".into()),
        build_id: Some("build-1".into()),
        build_seq: Some(1),
        phase: Some("ready".into()),
        scheduler_enabled: Some(true),
        refusal: None,
        service_state: Some("active".into()),
        error: None,
        hostname: Some("build".into()),
        platform: Some("linux-x86_64".into()),
        headless: Some(true),
    }
}

fn base_preflight(dest: &str, installation: InstallationStatus) -> Preflight {
    Preflight {
        destination: dest.into(),
        channel: "stable".into(),
        account: "dev".into(),
        platform: Some("linux-x86_64".into()),
        remote_bin: None,
        installation,
        systemd_user: CheckResult::Ok,
        linger: CheckResult::Ok,
        git: CheckResult::Ok,
        versions: Versions {
            libc: "glibc 2.35".into(),
            python: "Python 3.10.12".into(),
            git: "git version 2.36.0".into(),
        },
        refused: None,
    }
}

struct FakeRunner {
    calls: Arc<Mutex<Vec<&'static str>>>,
    fail_step2: bool,
}

impl FakeRunner {
    fn new(fail_step2: bool) -> (Arc<Self>, Arc<Mutex<Vec<&'static str>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let runner = Arc::new(Self {
            calls: calls.clone(),
            fail_step2,
        });
        (runner, calls)
    }
}

impl ServerRunner for FakeRunner {
    fn preflight(&self, target: &SetupTarget) -> Result<Preflight, SetupError> {
        self.calls.lock().unwrap().push("preflight");
        Ok(base_preflight(
            &target.destination,
            InstallationStatus::Missing,
        ))
    }

    fn copy_binaries(
        &self,
        target: &SetupTarget,
        _is_update: bool,
    ) -> Result<InstallReceipt, SetupError> {
        self.calls.lock().unwrap().push("copy_binaries");
        Ok(InstallReceipt {
            target: target.clone(),
            staging_dir: "/tmp/chasm-stage".into(),
            is_update: false,
        })
    }

    fn start_service(&self, _receipt: &InstallReceipt) -> Result<(), SetupError> {
        self.calls.lock().unwrap().push("start_service");
        if self.fail_step2 {
            Err(SetupError::new("systemd start failed"))
        } else {
            Ok(())
        }
    }

    fn verify_service(&self, receipt: &InstallReceipt) -> Result<VerifiedServer, SetupError> {
        self.calls.lock().unwrap().push("verify_service");
        Ok(VerifiedServer {
            destination: receipt.target.destination.clone(),
            channel: receipt.target.channel.clone(),
            store_id: "store-installed-123".into(),
            remote_bin: Some("/home/dev/.local/bin/chasm".into()),
            display_name: "build".into(),
            hostname: Some("build".into()),
        })
    }

    fn uninstall(&self, _target: &SetupTarget, _store_id: &str) -> Result<(), SetupError> {
        unreachable!("setup never uninstalls a registered server")
    }

    fn rollback(&self, _receipt: &InstallReceipt) -> Result<(), String> {
        self.calls.lock().unwrap().push("rollback");
        Ok(())
    }
}

#[test]
fn an_ssh_failure_is_explained_with_a_command_and_ssh_s_own_output() {
    let failed =
        |stderr: &str| SetupError::ssh(&SetupTarget::new("dev@build", "stable"), 255, stderr);
    let unknown = failed(
        "No ED25519 host key is known for build and you have requested strict checking.\r\nHost key verification failed.\r\n",
    );
    assert!(unknown.message.contains("doesn't know build's key yet"));
    assert_eq!(unknown.command.as_deref(), Some("ssh dev@build"));
    assert_eq!(
        unknown.output.as_deref(),
        Some(
            "No ED25519 host key is known for build and you have requested strict checking.\nHost key verification failed."
        )
    );

    let changed = failed(
        "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\nHost key for [build]:2222 has changed and you have requested strict checking.\r\nHost key verification failed.\r\n",
    );
    assert!(changed.message.contains("different host key"));
    assert_eq!(
        changed.command.as_deref(),
        Some("ssh-keygen -R '[build]:2222' && ssh dev@build")
    );

    let refused = failed("dev@build: Permission denied (publickey,password).\r\n");
    assert!(refused.message.contains("didn't accept your SSH key"));
    assert_eq!(refused.command.as_deref(), Some("ssh-add"));

    let password = failed("dev@build: Permission denied (password).\r\n");
    assert!(password.message.contains("only accepts a password"));
    assert_eq!(password.command, None);

    let unreachable = failed("ssh: connect to host build port 22: Connection refused\r\n");
    assert!(unreachable.message.contains("Couldn't reach build"));

    // What isn't recognised is still shown, and a remote command's failure
    // isn't taken for SSH's.
    let other = failed(
        "Received disconnect from 192.0.2.1 port 22:2: Too many authentication failures\r\n",
    );
    assert_eq!(other.message, "Couldn't connect to build over SSH.");
    assert!(other.output.unwrap().contains("Too many authentication"));
    let remote = SetupError::ssh(&SetupTarget::new("build", "stable"), 127, "sh: not found\n");
    assert_eq!(
        remote.message,
        "Couldn't check build: SSH exited with status 127."
    );
    assert_eq!(
        remote.detail(),
        format!("{}\nsh: not found", remote.message)
    );
}

#[test]
fn preflight_blocks_when_linger_disabled_or_git_missing() {
    let mut linger_pf = base_preflight("dev@build", InstallationStatus::Missing);
    linger_pf.linger = CheckResult::Failed {
        detail: "disabled".into(),
    };
    let mut machine = SetupMachine::new("stable");
    machine.transition(SetupEvent::Connect {
        destination: "dev@build".into(),
    });
    machine.transition(SetupEvent::PreflightDone(Ok(linger_pf)));
    match &machine.phase {
        SetupPhase::PreflightBlocked { error, .. } => {
            assert!(
                error
                    .message
                    .contains("Agents would stop when you disconnect")
            );
            assert!(error.message.contains("loginctl enable-linger dev"));
        }
        other => panic!("expected PreflightBlocked, got {other:?}"),
    }

    let mut git_pf = base_preflight("dev@build", InstallationStatus::Missing);
    git_pf.git = CheckResult::Failed {
        detail: "missing".into(),
    };
    let mut machine = SetupMachine::new("stable");
    machine.transition(SetupEvent::Connect {
        destination: "dev@build".into(),
    });
    machine.transition(SetupEvent::PreflightDone(Ok(git_pf)));
    match &machine.phase {
        SetupPhase::PreflightBlocked { error, .. } => {
            assert!(error.message.contains("Git isn't installed on build"));
        }
        other => panic!("expected PreflightBlocked, got {other:?}"),
    }

    // All that is missing is told together, a line for each.
    let mut pf = base_preflight("dev@build", InstallationStatus::Missing);
    pf.versions.libc = "glibc 2.31".into();
    pf.versions.git = "sh: 1: git: not found".into();
    pf.git = CheckResult::Failed {
        detail: "missing".into(),
    };
    pf.linger = CheckResult::Failed {
        detail: "disabled".into(),
    };
    let issue = pf.blocking_issue().unwrap();
    let lines: Vec<_> = issue.message.lines().collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(
        lines[..2],
        [
            "Chasm needs glibc 2.35 or later; build has 2.31.",
            "Chasm needs Git 2.36 or later; build has none."
        ]
    );
    assert!(lines[2].contains("loginctl enable-linger dev"));
}

/// The phase setup reaches with what preflight found, and that it asked
/// for nothing to be done.
fn phase_after(pf: Preflight) -> SetupPhase {
    let mut machine = SetupMachine::new("stable");
    machine.transition(SetupEvent::Connect {
        destination: pf.destination.clone(),
    });
    assert!(
        machine
            .transition(SetupEvent::PreflightDone(Ok(pf)))
            .is_empty()
    );
    machine.phase
}

#[test]
fn requirements_a_server_lacks_are_told_before_an_install() {
    let lacking = |libc: &str, python: &str, git: &str| {
        let mut pf = base_preflight("dev@build", InstallationStatus::Missing);
        pf.versions = Versions {
            libc: libc.into(),
            python: python.into(),
            git: git.into(),
        };
        match phase_after(pf) {
            SetupPhase::PreflightBlocked { error, .. } => {
                assert_eq!(error.retryable, !libc.contains("musl"));
                Some((error.message, error.output.unwrap()))
            }
            SetupPhase::ConfirmInstall { .. } => None,
            other => panic!("unexpected {other:?}"),
        }
    };
    let (glibc, python, git) = ("glibc 2.35", "Python 3.8.0", "git version 2.36.0");
    for (libc, python, git) in [
        (glibc, python, git),
        (
            "glibc 2.41",
            "Python 3.13.1",
            "git version 2.51.0.windows.1",
        ),
        ("ldd (Ubuntu GLIBC 2.35-0ubuntu3.8) 2.35", python, git),
        // What a server doesn't tell doesn't hold it back.
        ("", "", ""),
        ("sh: 1: ldd: not found", python, git),
    ] {
        assert_eq!(lacking(libc, python, git), None);
    }

    let told = |message: &str, output: &str| Some((message.to_owned(), output.to_owned()));
    assert_eq!(
        lacking("glibc 2.31", python, git),
        told(
            "Chasm needs glibc 2.35 or later; build has 2.31.",
            "glibc 2.31"
        )
    );
    assert_eq!(
        lacking("musl libc (x86_64)", python, git),
        told(
            "Chasm needs glibc 2.35 or later; build uses musl.",
            "musl libc (x86_64)"
        )
    );
    assert_eq!(
        lacking(glibc, "Python 3.6.8", git),
        told(
            "Chasm needs Python 3.8 or later; build has 3.6.",
            "Python 3.6.8"
        )
    );
    // All at once, so that one retry is enough.
    assert_eq!(
        lacking(glibc, "sh: 1: python3: not found", "git version 2.34.1"),
        told(
            "Chasm needs Python 3.8 or later; build has none.\n\
             Chasm needs Git 2.36 or later; build has 2.34.",
            "sh: 1: python3: not found\ngit version 2.34.1"
        )
    );
}

/// The script runs in whatever `sh` a server has and reports what its
/// tools print, or that they are missing.
#[cfg(target_os = "linux")]
#[test]
fn the_preflight_script_reports_what_the_tools_print() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    for name in ["uname", "head", "tr", "id"] {
        let found = ["/usr/bin", "/bin"]
            .map(|bin| std::path::Path::new(bin).join(name))
            .into_iter()
            .find(|path| path.exists())
            .unwrap();
        std::os::unix::fs::symlink(found, dir.path().join(name)).unwrap();
    }
    let tool = |name: &str, script: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    tool("getconf", "echo unknown variable >&2; exit 1");
    tool(
        "ldd",
        "echo 'musl libc (x86_64)' >&2; echo 'Version 1.2.5' >&2; exit 1",
    );
    tool("git", "echo git version 2.34.1");
    let output = chasm_core::spawn::output(
        std::process::Command::new("/bin/sh")
            .args(["-c", super::ssh::PREFLIGHT_SCRIPT, "--", "stable"])
            .env("PATH", dir.path())
            .env("HOME", dir.path()),
    )
    .unwrap();
    assert!(output.status.success());
    let printed = String::from_utf8(output.stdout).unwrap();
    let value = |key: &str| {
        (printed.lines())
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("no {key} in {printed}"))
    };
    assert_eq!(value("libc_version"), "musl libc (x86_64)");
    assert!(value("python_version").contains("not found"), "{printed}");
    assert_eq!(value("git_version"), "git version 2.34.1");
}

#[test]
fn protocol_skew_compares_desktop_protocol_not_remote_cli_flag() {
    let current = chasm_protocol::PROTOCOL;
    if current > 1 {
        let older = status(current - 1, "store-1");
        assert_eq!(classify_protocol_skew(&older), Some(SkewKind::ServerOlder));
        let mut machine = SetupMachine::new("stable");
        machine.transition(SetupEvent::Connect {
            destination: "build".into(),
        });
        machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
            "build",
            InstallationStatus::Compatible(Box::new(older)),
        ))));
        assert!(matches!(
            machine.phase,
            SetupPhase::ProtocolSkew {
                kind: SkewKind::ServerOlder,
                ..
            }
        ));
        let effects = machine.transition(SetupEvent::StartUpdate);
        assert!(matches!(
            effects.as_slice(),
            [SetupEffect::RunCopyBinaries {
                is_update: true,
                ..
            }]
        ));
    }

    let newer = status(current + 1, "store-1");
    assert_eq!(classify_protocol_skew(&newer), Some(SkewKind::DesktopOlder));
    let mut machine = SetupMachine::new("stable");
    machine.transition(SetupEvent::Connect {
        destination: "build".into(),
    });
    machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
        "build",
        InstallationStatus::Compatible(Box::new(newer)),
    ))));
    assert!(matches!(
        machine.phase,
        SetupPhase::ProtocolSkew {
            kind: SkewKind::DesktopOlder,
            ..
        }
    ));
    assert!(machine.transition(SetupEvent::StartUpdate).is_empty());
}

#[test]
fn identity_mismatch_requires_explicit_repair_confirmation() {
    let mut machine = SetupMachine::new("stable");
    machine.transition(SetupEvent::Connect {
        destination: "dev@build".into(),
    });
    let existing_id = ServerId::parse("srv-1").unwrap();
    let effects = machine.transition(SetupEvent::IdentityMismatchDetected {
        existing_id: existing_id.clone(),
        display_name: "build".into(),
        expected_store_id: "store-old".into(),
        actual_store_id: "store-new".into(),
        remote_bin: Some("/usr/local/bin/chasm".into()),
        pending_launches: 0,
    });
    assert!(effects.is_empty());
    assert!(matches!(machine.phase, SetupPhase::IdentityMismatch { .. }));
    let effects = machine.transition(SetupEvent::ConfirmRePair);
    assert_eq!(
        effects,
        vec![SetupEffect::RePairExisting {
            id: existing_id.clone(),
            store_id: "store-new".into(),
            remote_bin: Some("/usr/local/bin/chasm".into()),
            abandon_pending_launches: false,
        }]
    );
    let abandon = machine.transition(SetupEvent::ConfirmAbandonAndRePair);
    assert_eq!(
        abandon,
        vec![SetupEffect::RePairExisting {
            id: existing_id,
            store_id: "store-new".into(),
            remote_bin: Some("/usr/local/bin/chasm".into()),
            abandon_pending_launches: true,
        }]
    );
}

#[gpui::test]
fn modal_runs_fake_runner_and_waits_for_done(cx: &mut gpui::TestAppContext) {
    let (runner, calls) = FakeRunner::new(false);
    let reg = cx.update(HostRegistry::init_offline);
    let completed = Arc::new(Mutex::new(None));
    let completed_sub = completed.clone();
    let (modal, mut cx) = cx.add_window_view(|window, cx| {
        let mut modal =
            ServerSetupModal::new("stable".into(), runner, Some(reg.clone()), window, cx);
        modal.offline_registration = true;
        modal
    });
    let cx = &mut cx;
    cx.update(|_, cx| {
        cx.subscribe(&modal, move |_, event: &SetupModalEvent, _| {
            if let SetupModalEvent::Completed(id) = event {
                *completed_sub.lock().unwrap() = Some(id.clone());
            }
        })
        .detach();
    });
    modal.update(cx, |m, cx| {
        m.dispatch(
            SetupEvent::Connect {
                destination: "dev@build".into(),
            },
            cx,
        )
    });
    cx.run_until_parked_with_frame();
    modal.read_with(cx, |m, _| {
        assert_eq!(m.phase().heading(), "Install Chasm on build?");
    });
    modal.update(cx, |m, cx| m.dispatch(SetupEvent::StartInstall, cx));
    cx.run_until_parked_with_frame();
    modal.read_with(cx, |m, _| {
        assert!(m.phase().is_installed());
        assert_eq!(m.phase().heading(), "Chasm installed on build");
    });
    assert!(completed.lock().unwrap().is_none(), "must wait for Done");
    modal.update(cx, |m, cx| m.dispatch(SetupEvent::Done, cx));
    cx.run_until_parked_with_frame();
    assert!(completed.lock().unwrap().is_some());
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            "preflight",
            "copy_binaries",
            "start_service",
            "verify_service"
        ]
    );
}

/// Lets a sheet with `reg` register `server` as one it just checked.
fn register(
    reg: &gpui::Entity<HostRegistry>,
    server: VerifiedServer,
    cx: &mut gpui::TestAppContext,
) {
    let (runner, _) = FakeRunner::new(false);
    let window = cx.add_window(|window, cx| {
        let mut modal =
            ServerSetupModal::new("stable".into(), runner, Some(reg.clone()), window, cx);
        modal.offline_registration = true;
        modal
    });
    window
        .update(cx, |m, _, cx| m.register_verified(server, cx))
        .unwrap();
    cx.run_until_parked_with_frame();
}

fn verified(destination: &str, store_id: &str) -> VerifiedServer {
    VerifiedServer {
        destination: destination.into(),
        channel: "stable".into(),
        store_id: store_id.into(),
        remote_bin: None,
        display_name: "build".into(),
        hostname: Some("build".into()),
    }
}

#[gpui::test]
fn a_paired_server_that_answers_again_is_connected_to(cx: &mut gpui::TestAppContext) {
    use chasm_client::Event;

    let reg = cx.update(HostRegistry::init_offline);
    register(&reg, verified("dev@build", "store-1"), cx);
    let host = reg.read_with(cx, |r, _| {
        HostId::Remote(r.remotes().next().unwrap().0.clone())
    });
    let hub = reg.read_with(cx, |r, _| r.entry(&host).unwrap().hub().clone());
    hub.update(cx, |h, cx| {
        h.apply_events(vec![Event::ConnectFailed("the key changed".into())], cx)
    });
    let state = |cx: &mut gpui::TestAppContext| {
        reg.read_with(cx, |r, cx| {
            let entry = r.entry(&host).unwrap();
            (entry.status(cx), entry.offline_reason(cx))
        })
    };
    assert_eq!(
        state(cx),
        (HostStatus::Unavailable, Some("the key changed".into()))
    );
    register(&reg, verified("dev@build", "store-1"), cx);
    assert_eq!(state(cx).1, None, "it tries again");
    assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 1);
}

#[gpui::test]
fn a_changed_identity_stops_the_forwarded_ports(cx: &mut gpui::TestAppContext) {
    use chasm_client::{Event, IdentityMismatch};

    let reg = cx.update(HostRegistry::init_offline);
    let id = ServerId::parse("srv").unwrap();
    let forwards = Arc::new(crate::remote_ports::tests::FakeForwards::default());
    let hub = reg.update(cx, |r, cx| {
        let record = ServerRecord::new(id.clone(), "build", "dev@build", "store", "stable");
        let handle = r.attach_remote_offline(record, cx).unwrap();
        r.set_forwards(&id, forwards.clone());
        handle.hub().clone()
    });
    let calls = || forwards.calls.lock().unwrap().clone();
    let mismatch = Event::IdentityChanged(IdentityMismatch::MissingStoreId);
    hub.update(cx, |h, cx| h.apply_events(vec![mismatch], cx));
    cx.run_until_parked_with_frame();
    assert_eq!(calls(), ["suspend"]);
    // Only the right server's answer opens them again.
    reg.update(cx, |r, cx| r.reconnect_remote(&id, cx)).unwrap();
    cx.run_until_parked_with_frame();
    assert_eq!(calls(), ["suspend"]);
    let welcome = crate::sync::state::tests::welcome(chasm_protocol::DaemonPhase::Ready {});
    hub.update(cx, |h, cx| h.apply_events(vec![welcome], cx));
    cx.run_until_parked_with_frame();
    assert_eq!(calls()[..2], ["suspend", "resume"]);
}

#[gpui::test]
fn modal_rolls_back_failed_install_without_registering(cx: &mut gpui::TestAppContext) {
    let (runner, calls) = FakeRunner::new(true);
    let reg = cx.update(HostRegistry::init_offline);
    let (modal, mut cx) = cx.add_window_view(|window, cx| {
        ServerSetupModal::new("stable".into(), runner, Some(reg.clone()), window, cx)
    });
    let cx = &mut cx;
    modal.update(cx, |m, cx| {
        m.dispatch(
            SetupEvent::Connect {
                destination: "dev@build".into(),
            },
            cx,
        )
    });
    cx.run_until_parked_with_frame();
    modal.update(cx, |m, cx| m.dispatch(SetupEvent::StartInstall, cx));
    cx.run_until_parked_with_frame();
    assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 0);
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["preflight", "copy_binaries", "start_service", "rollback"]
    );
}

#[test]
fn a_desktop_install_is_never_updated_over_ssh() {
    let mut desktop = status(chasm_protocol::PROTOCOL - 1, "store-1");
    desktop.headless = Some(false);
    assert!(!may_push_headless(&desktop));
    let mut machine = SetupMachine::new("stable");
    machine.transition(SetupEvent::Connect {
        destination: "build".into(),
    });
    machine.transition(SetupEvent::PreflightDone(Ok(base_preflight(
        "build",
        InstallationStatus::Compatible(Box::new(desktop)),
    ))));
    assert!(matches!(
        machine.phase,
        SetupPhase::ProtocolSkew {
            kind: SkewKind::ServerOlder,
            ..
        }
    ));
    assert_eq!(machine.phase.heading(), "Update Chasm on build");
    assert!(machine.transition(SetupEvent::StartUpdate).is_empty());

    // An install of unknown kind (an older CLI) may still be updated.
    let mut unknown = status(chasm_protocol::PROTOCOL - 1, "store-1");
    unknown.headless = None;
    assert!(may_push_headless(&unknown));
}

#[test]
fn only_the_paired_server_s_own_headless_install_is_uninstalled() {
    let target = SetupTarget::new("dev@build", "stable");
    let may = |found: InstallationStatus| may_uninstall(&found, &target, "store-1");
    let mut found = status(chasm_protocol::PROTOCOL, "store-1");
    let compatible = |s: &BridgeStatus| InstallationStatus::Compatible(Box::new(s.clone()));
    assert_eq!(may(compatible(&found)), Ok(()));
    // An older server can be uninstalled too.
    assert_eq!(
        may(InstallationStatus::ProtocolMismatch(Box::new(
            found.clone()
        ))),
        Ok(())
    );
    // Not finding it doesn't mean that nothing runs there.
    assert!(may(InstallationStatus::Missing).is_err());
    assert!(may(InstallationStatus::Stopped(Box::new(found.clone()))).is_err());

    assert!(may_uninstall(&compatible(&found), &target, "store-2").is_err());
    for headless in [Some(false), None] {
        found.headless = headless;
        assert!(may(compatible(&found)).is_err());
    }
    found.headless = Some(true);
    found.channel = "dev-foo".into();
    assert!(may(compatible(&found)).is_err());
    found.channel = "stable".into();
    found.service_state = Some("inactive".into());
    assert!(may(compatible(&found)).is_err());
    assert!(may(InstallationStatus::Broken { detail: "x".into() }).is_err());
}

mod headless_archive {
    use std::fs;
    use std::path::Path;

    use chasm_update::headless::Resolver;
    use chasm_update::manifest::{self, Manifest};
    use chasm_update::{Feed, Trust};
    use semver::Version;

    use super::super::ssh::resolve_headless_archive;
    use super::super::types::SetupTarget;

    fn target(platform: Option<&str>) -> SetupTarget {
        let mut target = SetupTarget::new("dev@build", "stable");
        target.platform = platform.map(str::to_owned);
        target
    }

    /// Publishes release `version` at `root` as GitHub serves it, signed
    /// by `key`, with a headless archive for x86_64 and one for aarch64.
    fn publish(root: &Path, key: &minisign::KeyPair, version: &Version, protocol: u16) {
        let dir = root.join(format!("download/v{version}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("CHANGELOG.md"), "# Changelog\n").unwrap();
        for (platform, archive) in [
            ("linux-x86_64-headless", "server"),
            ("linux-aarch64-headless", "arm server"),
        ] {
            fs::write(dir.join(manifest::archive_name(version, platform)), archive).unwrap();
        }
        let json = Manifest::describe(
            &dir,
            version.clone(),
            1,
            "2026-12-21",
            protocol,
            "CHANGELOG.md",
        )
        .unwrap()
        .to_json();
        fs::write(dir.join(manifest::MANIFEST), &json).unwrap();
        let signature = minisign::sign(None, &key.sk, json.as_bytes(), None, None)
            .unwrap()
            .into_string();
        fs::write(dir.join(manifest::SIGNATURE), signature).unwrap();
    }

    #[test]
    fn the_build_s_signed_release_is_fetched_for_the_server_s_architecture() {
        let feed = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let key = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        let version = Version::new(0, 3, 0);
        publish(feed.path(), &key, &version, chasm_protocol::PROTOCOL);
        let resolver = |public_key: String| {
            let feed = Feed::parse(&format!("file://{}", feed.path().display())).unwrap();
            let cache = cache.path().to_owned();
            move || {
                Ok(Resolver {
                    feed,
                    trust: Trust {
                        public_key: Some(public_key),
                        ..Trust::release()
                    },
                    build_id: "0.3.0".into(),
                    protocol: chasm_protocol::PROTOCOL,
                    cache,
                })
            }
        };

        let path = resolve_headless_archive(
            None,
            &target(Some("linux-x86_64")),
            resolver(key.pk.to_base64()),
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"server");
        assert!(path.starts_with(cache.path()));
        let arm = resolve_headless_archive(
            None,
            &target(Some("linux-aarch64")),
            resolver(key.pk.to_base64()),
        )
        .unwrap();
        assert_eq!(fs::read(arm).unwrap(), b"arm server");

        // A release signed by another key is refused.
        let other =
            minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                .unwrap();
        fs::remove_file(&path).unwrap();
        let err = resolve_headless_archive(
            None,
            &target(Some("linux-x86_64")),
            resolver(other.pk.to_base64()),
        )
        .unwrap_err();
        assert!(!err.retryable);
        assert!(err.message.starts_with("Couldn't get Chasm for build"));
        assert!(!path.exists());
    }
}

#[test]
fn a_service_that_is_still_starting_is_asked_again() {
    let unreachable = || InstallationStatus::Broken {
        detail: "cannot connect to chasmd".into(),
    };
    let run = |timeout, found: Vec<InstallationStatus>| {
        let mut asked = 0;
        let last = ssh::wait_for_service(timeout, std::time::Duration::ZERO, || {
            asked += 1;
            Ok(base_preflight(
                "dev@build",
                found[(asked - 1).min(found.len() - 1)].clone(),
            ))
        });
        (asked, last.unwrap().installation)
    };
    let long = std::time::Duration::from_secs(60);
    let current = || Box::new(status(chasm_protocol::PROTOCOL, "store-1"));
    let ready = InstallationStatus::Compatible(current());
    assert_eq!(
        run(
            long,
            vec![
                InstallationStatus::Stopped(current()),
                unreachable(),
                ready.clone()
            ]
        ),
        (3, ready)
    );
    // Waiting can't resolve another version or a missing install.
    let skewed = InstallationStatus::ProtocolMismatch(current());
    assert_eq!(run(long, vec![skewed.clone()]), (1, skewed));
    assert_eq!(
        run(long, vec![InstallationStatus::Missing]),
        (1, InstallationStatus::Missing)
    );
    // A service that never answers is reported in words, with the reason.
    let (_, last) = run(std::time::Duration::ZERO, vec![unreachable()]);
    let error = ssh::not_serving(&SetupTarget::new("dev@build", "stable"), &last);
    assert_eq!(
        error.message,
        "Chasm was installed on build, but its service doesn't answer: cannot connect to chasmd"
    );
}

#[test]
fn the_installer_waits_as_long_as_the_app() {
    let line = format!("\nSTART_TIMEOUT = {}\n", SERVICE_START_TIMEOUT.as_secs());
    assert!(ssh::INSTALLER.contains(&line));
}

#[cfg(unix)]
#[test]
fn what_a_server_s_shell_prints_first_is_no_part_of_an_answer() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Stdio;

    use chasm_client::ssh::{SshOptions, build_ssh_command};

    let dir = tempfile::tempdir().unwrap();
    let run = |noise: &str, command: &str| {
        // Runs its last argument, as a server's shell does.
        let ssh = dir.path().join("ssh");
        let text = format!("#!/bin/sh\n{noise}\nfor last; do :; done\nexec sh -c \"$last\"\n");
        std::fs::write(&ssh, text).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut opts = SshOptions::new("dev@build");
        opts.ssh_bin = ssh;
        opts.remote_bin = "sh".into();
        let mut cmd = build_ssh_command(&opts, &["-c".into(), command.into()]).unwrap();
        ssh::run_bounded(
            &mut cmd,
            Stdio::null(),
            b"",
            std::time::Duration::from_secs(20),
        )
    };
    let noise = "echo 'Welcome!'; echo; printf 'os=plan9 '";
    let (code, out, _) = run(noise, "echo /tmp/staging").unwrap();
    assert_eq!((code, out.trim()), (0, "/tmp/staging"));
    assert_eq!(run(noise, "exit 3").unwrap().0, 3);
    // A login that failed ran nothing, and SSH says why.
    let refused = run("echo 'Permission denied' >&2; exit 255", "true").unwrap();
    assert_eq!(refused, (255, String::new(), "Permission denied\n".into()));
    let endless = run("yes | head -c 200000", "echo hi").unwrap_err();
    assert!(endless.message.contains("prints too much"), "{endless:?}");
}

/// Runs the server's side of an install, without SSH.
#[cfg(unix)]
#[test]
fn no_unpacked_files_stay_on_the_server() {
    use std::process::{Command, Stdio};

    let tmp = tempfile::tempdir().unwrap();
    let package = tempfile::tempdir().unwrap();
    let archive = package.path().join("a.tar.gz");
    std::fs::create_dir(package.path().join("chasm-linux")).unwrap();
    std::fs::write(
        package.path().join("chasm-linux/install"),
        "import sys; sys.exit('install: ' + ' '.join(sys.argv[1:]))",
    )
    .unwrap();
    let packed = Command::new("tar")
        .args(["-czf"])
        .arg(&archive)
        .arg("-C")
        .arg(package.path())
        .arg("chasm-linux")
        .status();
    assert!(packed.unwrap().success());
    let sh = |script: &str, args: &[&str], stdin: Stdio| {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script, "--"])
            .args(args)
            .env("TMPDIR", tmp.path())
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = chasm_core::spawn::spawn(&mut cmd).unwrap();
        child.wait_with_output().unwrap()
    };
    let left = || std::fs::read_dir(tmp.path()).unwrap().count();

    let copied = sh(
        ssh::COPY_SCRIPT,
        &[],
        std::fs::File::open(&archive).unwrap().into(),
    );
    assert!(copied.status.success());
    assert_eq!(left(), 1);
    let staging = String::from_utf8(copied.stdout).unwrap();
    let installed = sh(
        ssh::INSTALL_SCRIPT,
        &[staging.trim_end(), "a channel"],
        Stdio::null(),
    );
    assert_eq!(installed.status.code(), Some(1));
    let said = String::from_utf8(installed.stderr).unwrap();
    assert_eq!(said.trim(), "install: --headless --channel a channel");
    assert_eq!(left(), 0);

    // An upload that breaks off.
    let whole = std::fs::read(&archive).unwrap();
    std::fs::write(&archive, &whole[..whole.len() / 2]).unwrap();
    let broken = sh(
        ssh::COPY_SCRIPT,
        &[],
        std::fs::File::open(&archive).unwrap().into(),
    );
    assert!(!broken.status.success());
    assert_eq!(left(), 0);
}
