use chasm_core::channel::Channel;
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::relaunch::controller_tests::{Fake, connect, newer, refuse};

/// A window of an app whose restart is `fake`'s.
fn mount(fake: &Fake, cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    cx.update(|cx| {
        chasm_editor::init(cx);
        crate::chat::composer::init(cx);
        crate::shell::init(cx);
        SyncHub::init_offline(cx);
        Actions::init(cx);
        crate::kept::init(fake.dir.path(), cx);
        Relaunch::init(fake.setup(), cx);
    });
    let paths = ChannelPaths::new(
        Channel::parse("test").unwrap(),
        std::path::Path::new("/nonexistent"),
        0,
    );
    let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    let cx = &mut window_cx;
    cx.run_until_parked_with_frame();
    let shell = cx.update(|_, cx| root.read(cx).shell().clone());
    (shell, window_cx)
}

#[gpui::test]
fn a_name_being_typed_holds_the_restart_until_it_is_done(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let (shell, mut cx) = mount(&fake, cx);
    let cx = &mut cx;
    shell.update_in(cx, |s, window, cx| {
        let editor = cx.new(|cx| chasm_ui::theme::editor("half a na", |_| Default::default(), cx));
        let focus = editor.read(cx).focus_handle(cx);
        s.renaming = Some(rename::Renaming {
            target: rename::RenameTarget::Session("00000000000000000000000001".parse().unwrap()),
            editor,
            initial: "name".into(),
            _blur: cx.on_blur(&focus, window, |_, _, _| {}),
        });
    });
    cx.update(|_, cx| refuse(newer("new"), cx));
    cx.run_until_parked_with_frame();
    assert_eq!(fake.starts(), 0);
    assert!(
        cx.debug_bounds("restart-cover").is_none(),
        "it can be finished"
    );
    assert!(cx.debug_bounds("restart-app").is_some());
    shell.read_with(cx, |s, cx| {
        assert!(matches!(s.restart_phase(cx), Some(Phase::Held(_))));
    });

    shell.update(cx, |s, _| s.renaming = None);
    cx.advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked_with_frame();
    assert_eq!((fake.starts(), fake.quits()), (1, 1));
}

#[gpui::test]
fn newer_remote_server_does_not_show_local_restart_banner(cx: &mut TestAppContext) {
    use crate::hosts::{HostId, HostRegistry, ServerId, ServerRecord};
    use chasm_client::{ConnState, Event, Incompatible};

    let fake = Fake::new();
    cx.update(|cx| {
        chasm_editor::init(cx);
        crate::chat::composer::init(cx);
        crate::shell::init(cx);
        let reg = HostRegistry::init_offline(cx);
        let srv = ServerId::parse("srv-newer").unwrap();
        let rec = ServerRecord::new(srv, "build", "build.lan", "store-remote", "stable");
        reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());
        crate::kept::init(fake.dir.path(), cx);
        Relaunch::init(fake.setup(), cx);
    });
    let paths = ChannelPaths::new(
        Channel::parse("test").unwrap(),
        std::path::Path::new("/nonexistent"),
        0,
    );
    let (root, mut cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();

    let remote_host = HostId::Remote(ServerId::parse("srv-newer").unwrap());
    let remote_shell = cx.update(|window, cx| {
        connect(cx);
        let reg = HostRegistry::global(cx);
        let remote = reg.read(cx).get(&remote_host).unwrap();
        remote.hub().update(cx, |hub, cx| {
            hub.apply_events(
                vec![Event::State(ConnState::Incompatible(
                    Incompatible::Refused(newer("remote-new")),
                ))],
                cx,
            );
        });
        root.update(cx, |r, cx| {
            assert!(r.activate_host(remote_host.clone(), window, cx));
        });
        root.read(cx).shell_for(&remote_host).unwrap().clone()
    });
    cx.run_until_parked_with_frame();

    remote_shell.read_with(cx, |s, cx| {
        assert_eq!(s.restart_phase(cx), None);
        assert!(!s.restart_covers(cx));
    });
    assert!(cx.debug_bounds("restart-app").is_none());
    assert!(cx.debug_bounds("restart-cover").is_none());
    assert_eq!(fake.starts(), 0);
}

#[gpui::test]
fn remote_shell_rename_holds_local_restart(cx: &mut TestAppContext) {
    use crate::hosts::{HostId, HostRegistry, ServerId, ServerRecord};

    let fake = Fake::new();
    cx.update(|cx| {
        chasm_editor::init(cx);
        crate::chat::composer::init(cx);
        crate::shell::init(cx);
        let reg = HostRegistry::init_offline(cx);
        let srv = ServerId::parse("srv-rename").unwrap();
        let rec = ServerRecord::new(srv, "build", "build.lan", "store-remote", "stable");
        reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());
        crate::kept::init(fake.dir.path(), cx);
        Relaunch::init(fake.setup(), cx);
    });
    let paths = ChannelPaths::new(
        Channel::parse("test").unwrap(),
        std::path::Path::new("/nonexistent"),
        0,
    );
    let (root, mut cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    let cx = &mut cx;
    cx.run_until_parked_with_frame();

    let remote_host = HostId::Remote(ServerId::parse("srv-rename").unwrap());
    let remote_shell = cx.update(|_, cx| root.read(cx).shell_for(&remote_host).unwrap().clone());
    remote_shell.update_in(cx, |s, window, cx| {
        let editor = cx.new(|cx| chasm_ui::theme::editor("new title", |_| Default::default(), cx));
        let focus = editor.read(cx).focus_handle(cx);
        s.renaming = Some(rename::Renaming {
            target: rename::RenameTarget::Session("00000000000000000000000001".parse().unwrap()),
            editor,
            initial: "old title".into(),
            _blur: cx.on_blur(&focus, window, |_, _, _| {}),
        });
    });

    cx.update(|_, cx| refuse(newer("new"), cx));
    cx.run_until_parked_with_frame();
    assert_eq!(fake.starts(), 0);
    remote_shell.read_with(cx, |s, cx| {
        assert!(matches!(s.restart_phase(cx), Some(Phase::Held(_))));
    });

    remote_shell.update(cx, |s, _| s.renaming = None);
    cx.advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked_with_frame();
    assert_eq!((fake.starts(), fake.quits()), (1, 1));
}
