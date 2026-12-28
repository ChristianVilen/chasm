use std::sync::{Arc, Mutex};

use super::types::*;
use super::*;
use crate::fixtures::base_preflight;
use crate::hosts::{HostId, HostRegistry, HostStatus};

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
