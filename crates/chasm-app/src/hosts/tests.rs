use super::record::parse_servers_json;
use super::*;

fn make_record(id: &str, name: &str, dest: &str, store: &str, channel: &str) -> ServerRecord {
    ServerRecord::new(ServerId::parse(id).unwrap(), name, dest, store, channel)
}

#[test]
fn servers_file_round_trips_records_and_pending_launches() {
    let dir = tempfile::tempdir().unwrap();
    let store = ServersFile::new(dir.path());
    let launch_id = LaunchRequestId(chasm_client::new_action_id());
    let mut rec = make_record("srv-1", "Build", "build.local", "store-a", "stable");
    rec.explicitly_disconnected = true;
    rec.last_synced_ms = Some(1_700_000_000_000);
    rec.last_activity_seq = 42;
    rec.known_causes = Some(["turn".into()].into());
    rec.pending_launches.push(PendingLaunch {
        request_id: launch_id,
        project: "proj-1".into(),
        branch: Some("feat/remote".into()),
        created_at_ms: 1_700_000_000_123,
        label: Some("Fix CSV".into()),
        origin_host: Some(HostId::Local),
        origin_session: Some(format!("{:026}", 7).parse().unwrap()),
        cancel_requested: true,
        choice: None,
    });
    store.save(std::slice::from_ref(&rec)).unwrap();

    let mut reloaded = ServersFile::new(dir.path());
    let loaded = reloaded.load();
    assert_eq!(loaded, vec![rec]);
    assert!(reloaded.corrupt_error.is_none());
}

#[test]
fn servers_file_rejects_duplicate_ids_and_deduplicates_identities() {
    let dup_id = json!({
        "version": 1,
        "servers": [
            { "id": "a", "display_name": "One", "destination": "one", "store_id": "s1", "channel": "stable" },
            { "id": "a", "display_name": "Two", "destination": "two", "store_id": "s2", "channel": "stable" }
        ]
    })
    .to_string();
    assert!(parse_servers_json(&dup_id).is_err());

    let dup_identity = json!({
        "version": 1,
        "servers": [
            { "id": "a", "display_name": "Alias1", "destination": "build-1", "store_id": "same", "channel": "stable" },
            { "id": "b", "display_name": "Alias2", "destination": "build-2", "store_id": "same", "channel": "stable" }
        ]
    })
    .to_string();
    assert!(parse_servers_json(&dup_identity).is_err());

    let missing_store = json!({
        "version": 1,
        "servers": [
            { "id": "a", "display_name": "NoStore", "destination": "build-1", "channel": "stable" }
        ]
    })
    .to_string();
    assert!(parse_servers_json(&missing_store).is_err());

    let bad_disconnect = json!({
        "version": 1,
        "servers": [
            { "id": "a", "display_name": "BadFlag", "destination": "build-1", "store_id": "s1", "channel": "stable", "explicitly_disconnected": "yes" }
        ]
    })
    .to_string();
    assert!(parse_servers_json(&bad_disconnect).is_err());
}

#[gpui::test]
fn transactional_persistence_leaves_memory_intact_on_corrupt_file(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SERVERS_FILE);
    let reg = cx.update(|cx| {
        let hub = SyncHub::new_offline(HostId::Local, "test".into(), cx);
        let actions = Actions::start(HostId::Local, hub.clone(), cx);
        let mut store = ServersFile::new(dir.path());
        let _ = store.load();
        cx.new(|cx| {
            let local = build_entry(
                HostId::Local,
                "test".into(),
                hub,
                actions,
                None,
                None,
                None,
                cx,
            );
            HostRegistry {
                local,
                remotes: BTreeMap::new(),
                store: Some(store),
                aliases: AliasRegistry::new(),
                server_runner: None,
                next_update_op: 0,
                asked: Default::default(),
                offline: true,
            }
        })
    });
    let rec = make_record("srv-tx", "Build", "build", "store-tx", "stable");
    let srv_id = rec.id.clone();
    let handle = reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());

    // Corrupt the on-disk file and reload the store's error state.
    let garbage = "{corrupt";
    std::fs::write(&path, garbage).unwrap();
    reg.update(cx, |r, _| {
        if let Some(store) = &mut r.store {
            let _ = store.load();
        }
    });

    reg.update(cx, |r, cx| {
        assert!(r.disconnect_remote(&srv_id, cx).is_err());
        assert!(r.set_activity_cursor_quiet(&srv_id, 99).is_err());
        assert!(r.remove_remote(&srv_id, cx).is_err());
    });
    assert!(!handle.is_revoked());
    assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 1);
    assert!(!reg.read_with(cx, |r, _| {
        r.entry(&HostId::Remote(srv_id.clone()))
            .unwrap()
            .record()
            .unwrap()
            .explicitly_disconnected
    }));
    assert_eq!(
        reg.read_with(cx, |r, _| {
            r.entry(&HostId::Remote(srv_id))
                .unwrap()
                .record()
                .unwrap()
                .last_activity_seq
        }),
        0
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), garbage);
}

#[gpui::test]
fn registry_persists_disconnect_pending_launches_and_identity_mismatch(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let reg = cx.update(|cx| {
        let hub = SyncHub::new_offline(HostId::Local, "test".into(), cx);
        let actions = Actions::start(HostId::Local, hub.clone(), cx);
        let mut store = ServersFile::new(dir.path());
        let _ = store.load();
        cx.new(|cx| {
            let local = build_entry(
                HostId::Local,
                "test".into(),
                hub,
                actions,
                None,
                None,
                None,
                cx,
            );
            HostRegistry {
                local,
                remotes: BTreeMap::new(),
                store: Some(store),
                aliases: AliasRegistry::new(),
                server_runner: None,
                next_update_op: 0,
                asked: Default::default(),
                offline: true,
            }
        })
    });

    let rec = make_record("srv-build", "Build", "build", "store-build", "stable");
    let srv_id = rec.id.clone();
    let handle = reg.update(cx, |reg, cx| reg.attach_remote_offline(rec, cx).unwrap());
    assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 1);

    // Duplicate pinned identity is rejected.
    let dup = make_record("srv-other", "Other", "build-alias", "store-build", "stable");
    reg.update(cx, |reg, cx| {
        assert!(reg.attach_remote_offline(dup, cx).is_err());
    });

    // Explicit disconnect flips hub state immediately and persists.
    reg.update(cx, |reg, cx| reg.disconnect_remote(&srv_id, cx).unwrap());
    cx.run_until_parked_with_frame();
    assert_eq!(
        reg.read_with(cx, |r, cx| r
            .entry(&HostId::Remote(srv_id.clone()))
            .unwrap()
            .status(cx)),
        HostStatus::ExplicitlyDisconnected
    );
    let reloaded = ServersFile::new(dir.path()).load();
    assert!(reloaded[0].explicitly_disconnected);

    // Pending launch persists and resolves cleanly.
    let launch_id = LaunchRequestId(chasm_client::new_action_id());
    reg.update(cx, |reg, cx| {
        reg.record_pending_launch(
            &srv_id,
            PendingLaunch {
                request_id: launch_id,
                project: "p1".into(),
                branch: Some("fix".into()),
                created_at_ms: 100,
                label: None,
                origin_host: None,
                origin_session: None,
                cancel_requested: false,
                choice: None,
            },
            cx,
        )
        .unwrap();
    });
    assert_eq!(
        ServersFile::new(dir.path()).load()[0]
            .pending_launches
            .len(),
        1
    );
    reg.update(cx, |reg, cx| {
        reg.resolve_pending_launch(&srv_id, launch_id, cx).unwrap();
    });
    assert!(
        ServersFile::new(dir.path()).load()[0]
            .pending_launches
            .is_empty()
    );

    // Identity mismatch surfaces as HostStatus::IdentityMismatch.
    reg.update(cx, |reg, cx| reg.reconnect_remote(&srv_id, cx).unwrap());
    handle.hub().update(cx, |hub, cx| {
        hub.apply_events(
            vec![chasm_client::Event::IdentityChanged(
                IdentityMismatch::StoreChanged {
                    expected: "store-build".into(),
                    actual: "store-evil".into(),
                },
            )],
            cx,
        );
    });
    cx.run_until_parked_with_frame();
    assert!(matches!(
        reg.read_with(cx, |r, cx| r
            .entry(&HostId::Remote(srv_id.clone()))
            .unwrap()
            .status(cx)),
        HostStatus::IdentityMismatch(_)
    ));
    assert!(!handle.hub().read_with(cx, |h, _| h.state().can_act()));

    // Removing revokes handle.
    reg.update(cx, |reg, cx| reg.remove_remote(&srv_id, cx).unwrap());
    assert!(handle.is_revoked());
    assert_eq!(reg.read_with(cx, |r, _| r.remote_count()), 0);
}

#[gpui::test]
fn remove_remote_force_and_re_pair_remote_force_abandon_pending_launches(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let reg = cx.update(|cx| HostRegistry::init_offline_in(Some(dir.path()), cx));
    let srv_a = ServerId::parse("srv-force-a").unwrap();
    let srv_b = ServerId::parse("srv-force-b").unwrap();
    let launch_a = LaunchRequestId(chasm_client::new_action_id());
    let launch_b = LaunchRequestId(chasm_client::new_action_id());

    let mut rec_a = make_record("srv-force-a", "Wiped A", "a.local", "store-a", "stable");
    rec_a.pending_launches.push(PendingLaunch {
        request_id: launch_a,
        project: "proj".into(),
        branch: Some("feat/a".into()),
        created_at_ms: 1000,
        label: None,
        origin_host: None,
        origin_session: None,
        cancel_requested: false,
        choice: None,
    });
    let mut rec_b = make_record("srv-force-b", "Wiped B", "b.local", "store-b", "stable");
    rec_b.pending_launches.push(PendingLaunch {
        request_id: launch_b,
        project: "proj".into(),
        branch: Some("feat/b".into()),
        created_at_ms: 1000,
        label: None,
        origin_host: None,
        origin_session: None,
        cancel_requested: false,
        choice: None,
    });
    reg.update(cx, |r, cx| {
        r.attach_remote_offline(rec_a, cx).unwrap();
        r.attach_remote_offline(rec_b, cx).unwrap();
    });

    // Default forget refuses; force forget removes.
    assert!(reg.update(cx, |r, cx| r.remove_remote(&srv_a, cx)).is_err());
    assert!(
        reg.update(cx, |r, cx| r.remove_remote_force(&srv_a, cx))
            .unwrap()
            .is_some()
    );
    assert!(reg.read_with(cx, |r, _| r.entry(&HostId::Remote(srv_a.clone())).is_none()));

    // Default re-pair refuses; force re-pair replaces store_id and clears pending launches.
    assert!(
        reg.update(cx, |r, cx| {
            r.re_pair_remote(&srv_b, "store-b-new".into(), None, cx)
        })
        .is_err()
    );
    reg.update(cx, |r, cx| {
        r.re_pair_remote_force(&srv_b, "store-b-new".into(), None, cx)
            .unwrap();
    });
    let updated = reg.read_with(cx, |r, _| {
        r.entry(&HostId::Remote(srv_b.clone()))
            .and_then(|e| e.record().cloned())
            .unwrap()
    });
    assert_eq!(updated.store_id, "store-b-new");
    assert!(updated.pending_launches.is_empty());
}

#[test]
fn explicit_disconnect_ignores_late_welcome_and_state_events() {
    use crate::sync::state::SyncState;
    use chasm_client::Event;
    use chasm_protocol::DaemonPhase;

    let mut state = SyncState::default();
    assert!(state.set_explicitly_disconnected(true));
    let conn_before = state.connection();
    state.apply(Event::State(ConnState::Ready));
    state.apply(crate::fixtures::welcome(DaemonPhase::Ready {}));
    state.apply(Event::DaemonReady);
    assert_eq!(state.connection(), conn_before);
    assert!(!state.connected());
    assert!(!state.can_act());
    assert!(state.explicitly_disconnected());
}
