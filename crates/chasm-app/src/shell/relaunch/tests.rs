use chasm_core::channel::Channel;
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::relaunch::controller_tests::{Fake, connect, newer, refuse};

/// A window of an app whose restart is `fake`'s.
fn mount<'a>(
    fake: &Fake,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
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
    let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    cx.run_until_parked();
    let shell = cx.update(|_, cx| root.read(cx).shell().clone());
    (shell, cx)
}

#[gpui::test]
fn a_failed_restart_dims_the_window_behind_its_button(cx: &mut TestAppContext) {
    let fake = Fake::new();
    fake.fails.store(true, std::sync::atomic::Ordering::Relaxed);
    let (shell, cx) = mount(&fake, cx);
    assert!(cx.debug_bounds("restart-cover").is_none());
    cx.update(|_, cx| refuse(newer("new"), cx));
    cx.run_until_parked();
    assert_eq!(fake.starts(), 1);
    assert!(cx.debug_bounds("restart-cover").is_some());
    shell.read_with(cx, |s, _| assert!(s.keys_taken() && s.covered()));

    let button = cx.debug_bounds("restart-app").expect("Restart Chasm");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(fake.starts(), 2);
    cx.simulate_keystrokes(crate::keymap::RESTART_KEY);
    cx.run_until_parked();
    assert_eq!(fake.starts(), 3);

    cx.update(|_, cx| connect(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("restart-cover").is_none());
    shell.read_with(cx, |s, _| assert!(!s.keys_taken()));
    shell.update_in(cx, |s, window, _| {
        assert!(s.focus.is_focused(window), "the keys come back")
    });
}

#[gpui::test]
fn a_name_being_typed_holds_the_restart_until_it_is_done(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let (shell, cx) = mount(&fake, cx);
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
    cx.run_until_parked();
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
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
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
    let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    cx.run_until_parked();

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
    cx.run_until_parked();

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
    let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    cx.run_until_parked();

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
    cx.run_until_parked();
    assert_eq!(fake.starts(), 0);
    remote_shell.read_with(cx, |s, cx| {
        assert!(matches!(s.restart_phase(cx), Some(Phase::Held(_))));
    });

    remote_shell.update(cx, |s, _| s.renaming = None);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!((fake.starts(), fake.quits()), (1, 1));
}
