//! The window closing, and the drafts of several hosts, with its views there.

use std::time::Duration;

use chasm_client::ConnState;
use chasm_core::channel::ChannelPaths;
use gpui::Entity;

use crate::hosts::{HostRegistry, ServerId, ServerRecord};
use crate::sync::SyncHub;

fn make_record(id: &str, name: &str, dest: &str, store: &str, channel: &str) -> ServerRecord {
    ServerRecord::new(ServerId::parse(id).unwrap(), name, dest, store, channel)
}

#[gpui::test]
fn a_draft_saved_after_a_switch_stays_with_its_server(cx: &mut gpui::TestAppContext) {
    let session: chasm_model::SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let channel = chasm_core::channel::Channel::parse("test").unwrap();
    let paths = chasm_core::channel::ChannelPaths::new(channel, dir.path(), 0);

    let registry = cx.update(|cx| {
        chasm_editor::init(cx);
        crate::chat::composer::init(cx);
        HostRegistry::init_offline(cx)
    });
    let record = make_record("srv-b", "Build B", "build-b", "store-b", "test");
    let remote_id = record.host_id();
    let remote = registry.update(cx, |reg, cx| reg.attach_remote_offline(record, cx).unwrap());
    let local = registry.read_with(cx, |r, _| r.local());
    let (root, mut vcx) =
        cx.add_window_view(|window, cx| crate::shell::Root::new(paths, window, cx));
    let vcx = &mut vcx;
    local.hub().update(vcx, |hub, cx| {
        hub.apply_events(
            vec![
                chasm_client::Event::Welcome {
                    instance: chasm_model::InstanceId(chasm_client::new_action_id().0),
                    build_id: chasm_build::BUILD_ID.to_owned(),
                    build_seq: chasm_build::BUILD_SEQ,
                    projection_epoch: 1,
                    phase: chasm_protocol::DaemonPhase::Ready {},
                    store_id: "store-a".to_owned(),
                },
                chasm_client::Event::State(ConnState::Ready),
                chasm_client::Event::DaemonReady,
            ],
            cx,
        );
    });

    vcx.update(|window, cx| {
        local.actions().update(cx, |a, cx| {
            a.live_draft(
                session,
                &chasm_protocol::Draft {
                    text: String::new(),
                    attachments: Vec::new(),
                    rev: chasm_protocol::DraftRev(1),
                },
                cx,
            );
            a.edited(session, "draft only for host A", cx);
        });
        root.update(cx, |r, cx| {
            assert!(r.activate_host(remote_id, window, cx));
        });
    });
    std::thread::sleep(crate::actions::draft::SAVE_DELAY + Duration::from_millis(25));
    vcx.advance_clock(crate::actions::draft::SAVE_DELAY + Duration::from_millis(50));
    vcx.run_until_parked_with_frame();

    let saves = |hub: &Entity<SyncHub>, vcx: &mut gpui::VisualTestContext| {
        hub.read_with(vcx, |h, _| {
            h.acted()
                .iter()
                .filter(|(_, a)| matches!(a, chasm_protocol::Action::SetDraft { .. }))
                .count()
        })
    };
    assert_eq!(saves(local.hub(), vcx), 1);
    assert_eq!(saves(remote.hub(), vcx), 0);
}

#[gpui::test]
fn closing_superseded_window_with_remote_server_keeps_local_drafts(cx: &mut gpui::TestAppContext) {
    use chasm_client::{ConnState, Event, Incompatible};
    use chasm_core::channel::Channel;
    use chasm_protocol::{Draft, DraftRev, Refusal};

    let dir = tempfile::tempdir().unwrap();
    let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
    let (reg, remote) = cx.update(|cx| {
        chasm_editor::init(cx);
        crate::chat::composer::init(cx);
        crate::shell::init(cx);
        let reg = HostRegistry::init_offline(cx);
        let rec = make_record("srv-close", "Build", "build.lan", "store-b", "stable");
        let remote = reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());
        crate::kept::init(dir.path(), cx);
        (reg, remote)
    });
    let (_root, mut vcx) =
        cx.add_window_view(|window, cx| crate::shell::Root::new(paths, window, cx));
    let vcx = &mut vcx;
    vcx.run_until_parked_with_frame();

    let local = reg.read_with(vcx, |r, _| r.local());
    let local_session: chasm_model::SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T010".parse().unwrap();
    let remote_session: chasm_model::SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T011".parse().unwrap();
    let empty = Draft {
        text: String::new(),
        attachments: Vec::new(),
        rev: DraftRev(1),
    };
    let superseded = ConnState::Incompatible(Incompatible::Refused(Refusal::Protocol {
        min: chasm_protocol::PROTOCOL + 1,
        max: chasm_protocol::PROTOCOL + 1,
        build_id: "new".into(),
        build_seq: chasm_build::BUILD_SEQ + 1,
    }));

    // Local daemon is superseded with an unsaved draft; remote has no
    // unsaved drafts. Closing saves local drafts to disk and closes.
    vcx.update(|window, cx| {
        local.hub().update(cx, |h, cx| {
            h.apply_events(vec![Event::State(superseded.clone())], cx);
        });
        local.actions().update(cx, |a, cx| {
            a.live_draft(local_session, &empty, cx);
            a.edited(local_session, "keep me on disk", cx);
        });
        assert!(HostRegistry::window_should_close(window, cx));
    });
    assert!(
        dir.path().join(crate::kept::FILE).is_file(),
        "local drafts must be written to kept file when closing with a remote configured"
    );

    // If the remote server ALSO has an unsaved draft (while unreachable),
    // closing saves local drafts to disk and holds with a notice visible
    // on BOTH local and remote shells.
    vcx.update(|window, cx| {
        remote.actions().update(cx, |a, cx| {
            a.live_draft(remote_session, &empty, cx);
            a.edited(remote_session, "unsaved remote edit", cx);
        });
        assert!(!HostRegistry::window_should_close(window, cx));
        let local_hold = local
            .actions()
            .read(cx)
            .close_held()
            .expect("hold notice must also be visible on local shell");
        let remote_hold = remote
            .actions()
            .read(cx)
            .close_held()
            .expect("hold notice must be visible on remote shell");
        assert!(local_hold.contains("Build"), "{local_hold}");
        assert_eq!(local_hold, remote_hold);
    });
}
