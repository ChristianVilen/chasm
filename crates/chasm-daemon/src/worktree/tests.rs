use super::*;

#[test]
fn a_failed_plan_stores_no_receipt_for_an_action_whose_operation_runs() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
    let (running, other) = (
        ActionId(ulid::Ulid::generate()),
        ActionId(ulid::Ulid::generate()),
    );
    let hash = [7u8; 32];
    db.execute(
        "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
         pending_action, pending_hash, started_at, updated_at) \
         VALUES (?1, 'create', 'p', 'running', '{}', '{}', 0, ?1, ?2, 0, 0)",
        params![running.to_string(), &hash[..]],
    )
    .unwrap();
    let failed = plan_failure("the branch exists");
    assert_eq!(
        store_unless_decided(&db, running, &hash, failed.clone()).unwrap(),
        failed
    );
    assert!(!command::has_receipt(&db, running).unwrap());
    // The operation's own result can still be stored.
    command::store_receipt(&db, running, &hash, &internal("done")).unwrap();

    store_unless_decided(&db, other, &hash, failed.clone()).unwrap();
    assert!(command::has_receipt(&db, other).unwrap());
}

#[test]
fn namer_timeout_hands_original_pending_result_to_later_step_once() {
    use std::sync::atomic::AtomicUsize;

    let calls = Arc::new(AtomicUsize::new(0));
    let (release_tx, release_rx) = mpsc::channel();
    let (started_tx, started_rx) = mpsc::channel();
    let calls_worker = Arc::clone(&calls);
    let namer = Namer::spawn(move || {
        calls_worker.fetch_add(1, Ordering::SeqCst);
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        Ok("late-branch".into())
    });
    started_rx.recv().unwrap();

    let naming = Mutex::new(HashMap::new());
    let id = ActionId(ulid::Ulid::generate());
    let pending = match wait_first(&naming, id, namer, Duration::from_millis(15)) {
        Named::Later(namer) => namer,
        Named::Name(n) => panic!("expected timeout, got name {n}"),
        Named::Stopped => panic!("expected timeout, got stopped"),
    };
    assert!(matches!(pending, Namer::Pending(_)));
    assert!(naming.lock().unwrap().is_empty());

    release_tx.send(()).unwrap();
    let stop = Stop::new();
    assert_eq!(pending.wait(&stop), Some(Ok("late-branch".into())));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn namer_stop_wakes_wait_first_and_wait_promptly() {
    // 0. Already-triggered stop returns immediately without blocking.
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let namer = Namer::spawn(move || {
        let _ = release_rx.recv();
        Ok("never".into())
    });
    let stop = Stop::new();
    stop.trigger();
    assert_eq!(namer.wait(&stop), None);
    drop(release_tx);

    // 1. Stop during wait_first wakes waiter promptly.
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel();
    let namer = Namer::spawn(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        Ok("never".into())
    });
    started_rx.recv().unwrap();

    let naming: Arc<Mutex<HashMap<ActionId, Arc<Stop>>>> = Arc::new(Mutex::new(HashMap::new()));
    let id = ActionId(ulid::Ulid::generate());
    let naming_waiter = Arc::clone(&naming);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let start = Instant::now();
        let named = wait_first(&naming_waiter, id, namer, Duration::from_secs(30));
        let _ = done_tx.send((named, start.elapsed()));
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    let stop = loop {
        if let Some(stop) = naming.lock().unwrap().get(&id).cloned() {
            break stop;
        }
        assert!(
            Instant::now() < deadline,
            "wait_first never registered stop"
        );
        thread::sleep(Duration::from_millis(1));
    };
    stop.trigger();

    let (named, elapsed) = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("wait_first did not wake on stop");
    waiter.join().unwrap();
    assert!(matches!(named, Named::Stopped));
    assert!(
        elapsed < Duration::from_secs(2),
        "stop took too long: {elapsed:?}"
    );
    assert!(naming.lock().unwrap().is_empty());
    drop(release_tx);

    // 2. Stop during name_branch's unbounded wait wakes waiter promptly.
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel();
    let namer = Namer::spawn(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        Ok("never".into())
    });
    started_rx.recv().unwrap();

    let stop = Stop::new();
    let stop_waiter = Arc::clone(&stop);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let start = Instant::now();
        let res = namer.wait(&stop_waiter);
        let _ = done_tx.send((res, start.elapsed()));
    });

    // Wait until the waiter has attached its state to `stop`.
    let deadline = Instant::now() + Duration::from_secs(2);
    while stop.namer.lock().unwrap().is_none() {
        assert!(Instant::now() < deadline, "waiter never attached to stop");
        thread::sleep(Duration::from_millis(1));
    }
    stop.trigger();

    let (res, elapsed) = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("namer.wait did not wake on stop");
    waiter.join().unwrap();
    assert_eq!(res, None);
    assert!(
        elapsed < Duration::from_secs(2),
        "stop took too long: {elapsed:?}"
    );
    drop(release_tx);
}

#[test]
fn namer_handles_spawn_failure_worker_error_panic_and_disconnect() {
    let naming = Mutex::new(HashMap::new());
    let stop = Stop::new();

    // Spawn failure never runs work or spawns a fallback thread.
    let failed_spawn = Namer::spawn_with(
        || panic!("work must not run when spawn fails"),
        |_| Err(std::io::Error::other("EAGAIN")),
    );
    assert!(matches!(failed_spawn, Namer::Ready(Err(_))));
    let id = ActionId(ulid::Ulid::generate());
    let later = match wait_first(&naming, id, failed_spawn, Duration::from_secs(5)) {
        Named::Later(namer) => namer,
        _ => panic!("expected Later on spawn failure"),
    };
    assert_eq!(
        later.wait(&stop),
        Some(Err("cannot start naming: EAGAIN".into()))
    );

    // Worker returning Err produces Ready(Err) without dummy thread.
    let worker_err = Namer::spawn(|| Err("model failed".into()));
    let later = match wait_first(
        &naming,
        ActionId(ulid::Ulid::generate()),
        worker_err,
        Duration::from_secs(5),
    ) {
        Named::Later(namer) => namer,
        _ => panic!("expected Later on worker error"),
    };
    assert!(matches!(later, Namer::Ready(Err(_))));
    assert_eq!(later.wait(&stop), Some(Err("model failed".into())));

    // Worker panicking while waiter is actively blocked wakes waiter deterministically.
    let (panic_tx, panic_rx) = mpsc::channel();
    let panicked = Namer::spawn(move || -> Result<String, String> {
        let _ = panic_rx.recv();
        panic!("boom");
    });
    let panic_stop = Stop::new();
    let panic_stop_waiter = Arc::clone(&panic_stop);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let _ = done_tx.send(panicked.wait(&panic_stop_waiter));
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while panic_stop.namer.lock().unwrap().is_none() {
        assert!(Instant::now() < deadline, "panic waiter never attached");
        thread::sleep(Duration::from_millis(1));
    }
    panic_tx.send(()).unwrap();
    let res = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("panic did not wake waiter");
    waiter.join().unwrap();
    assert_eq!(res, Some(Err("naming panicked".into())));

    // Producer dropped without running or panicking while waiter is actively blocked
    // wakes waiter deterministically.
    let state = Arc::new(NamingState::new());
    let producer = NamingProducer::new(Arc::clone(&state));
    let disconnected = Namer::Pending(state);
    let disc_stop = Stop::new();
    let disc_stop_waiter = Arc::clone(&disc_stop);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let _ = done_tx.send(disconnected.wait(&disc_stop_waiter));
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while disc_stop.namer.lock().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "disconnect waiter never attached"
        );
        thread::sleep(Duration::from_millis(1));
    }
    drop(producer);
    let res = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("disconnect did not wake waiter");
    waiter.join().unwrap();
    assert_eq!(res, Some(Err("naming ended without a result".into())));
}

#[test]
fn only_a_running_removal_counts_as_removing() {
    let dir = tempfile::tempdir().unwrap();
    let root = chasm_core::os::canonicalize(dir.path()).unwrap();
    let db = crate::db::open(&root.join(crate::db::DB_FILE)).unwrap();
    let path = root.join("wt");
    assert!(!removing(&db, &path).unwrap());
    for (id, kind, state) in [
        ("a", "create", "running"),
        ("b", "remove", "failed"),
        ("c", "remove", "interrupted"),
    ] {
        db.execute(
            "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
             started_at, updated_at, path) \
             VALUES (?1, ?2, 'p', ?3, '{}', '{}', 0, 0, 0, ?4)",
            rusqlite::params![id, kind, state, path.to_string_lossy()],
        )
        .unwrap();
    }
    assert!(!removing(&db, &path).unwrap());
    db.execute(
        "UPDATE worktree_ops SET state = 'running' WHERE op_id = 'b'",
        [],
    )
    .unwrap();
    assert!(removing(&db, &path).unwrap());
    assert!(!removing(&db, &root.join("other")).unwrap());
}
