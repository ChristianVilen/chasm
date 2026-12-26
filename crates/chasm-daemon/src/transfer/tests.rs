use super::*;
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_model::Harness;
use chasm_protocol::{LaunchAgent, LaunchStatus, LaunchTarget, RemoteLaunch};

fn test_daemon(
    tag: &str,
) -> (
    tempfile::TempDir,
    chasm_run::procs::ChannelGuard,
    crate::Daemon,
    ProjectId,
    PathBuf,
) {
    let home = tempfile::tempdir().unwrap();
    let channel = Channel::parse(&format!("test-tx-{tag}-{}", std::process::id())).unwrap();
    // SAFETY: no preconditions.
    let uid = unsafe { libc::getuid() };
    let paths = ChannelPaths::new(channel, home.path(), uid);
    let guard = chasm_run::procs::ChannelGuard::new(paths.clone());
    let daemon = crate::Daemon::start(paths).unwrap();
    // Install a disposable fake `claude` on a configured `default` profile's
    // PATH so unit tests do not depend on a host Claude installation.
    let fake_bin = home.path().join("bin");
    fs::create_dir(&fake_bin).unwrap();
    fs::create_dir(home.path().join(".claude")).unwrap();
    let fake_claude = fake_bin.join("claude");
    fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path_env = match std::env::var("PATH") {
        Ok(p) if !p.is_empty() => format!("{}:{p}", fake_bin.display()),
        _ => fake_bin.display().to_string(),
    };
    let yaml = format!(
        "profiles:\n  default:\n    default: true\n    env:\n      PATH: {:?}\n",
        path_env
    );
    let cfg = chasm_config::parse(&yaml, "stable", home.path())
        .config
        .expect("valid test profile config");
    daemon.shared().settings.set_config(cfg);
    let repo = home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("README"), "init\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "initial"]);
    let canonical = chasm_core::os::canonicalize(&repo).unwrap();
    let git_dir = canonical.join(".git");
    let project_id = ProjectId(format!("proj-{tag}"));
    daemon.shared().with_db(|db| {
        db.execute(
            "INSERT INTO projects (project_id, common_git_dir, root, name, kind, created_at) \
             VALUES (?1, ?2, ?3, 'repo', 'git', 1)",
            params![
                project_id.0,
                git_dir.to_string_lossy(),
                canonical.to_string_lossy()
            ],
        )
        .unwrap();
    });
    (home, guard, daemon, project_id, canonical)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@e")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@e")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn req_id(n: u8) -> LaunchRequestId {
    let ch = if n < 10 { b'0' + n } else { b'A' + (n - 10) } as char;
    LaunchRequestId(format!("01ARZ3NDEKTSV4RRFFQ69G5FT{ch}").parse().unwrap())
}

#[test]
fn pairing_crud_and_ambiguous_origin_suggestions() {
    let (_home, _guard, daemon, project, repo) = test_daemon("pair");
    let shared = daemon.shared();
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://user:secret@github.com/org/app.git",
        ],
    );
    // Add a second project sharing the same normalized origin to verify ambiguity.
    let repo2 = _home.path().join("repo2");
    fs::create_dir(&repo2).unwrap();
    git(&repo2, &["init", "-q", "-b", "main"]);
    git(
        &repo2,
        &["remote", "add", "origin", "git@github.com:org/app.git"],
    );
    let canon2 = chasm_core::os::canonicalize(&repo2).unwrap();
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO projects (project_id, common_git_dir, root, name, kind, created_at) \
             VALUES ('proj-pair-2', ?1, ?2, 'repo2', 'git', 2)",
            params![
                canon2.join(".git").to_string_lossy(),
                canon2.to_string_lossy()
            ],
        )
        .unwrap();
    });

    let body = fetch(
        shared,
        &TransferFetch::SuggestPairings {
            origin_url: "https://github.com/org/app.git".into(),
        },
    )
    .unwrap();
    match body {
        FetchBody::Transfer { body } => match *body {
            TransferFetchBody::Suggestions {
                suggestions,
                ambiguous,
            } => {
                assert_eq!(suggestions.len(), 2);
                assert!(ambiguous, "multiple matches must be flagged ambiguous");
            }
            other => panic!("unexpected {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    }

    let (res, cacheable) = act(
        shared,
        &TransferAction::ConfirmPairing {
            source_store_id: "src-store".into(),
            source_project_id: ProjectId("src-proj".into()),
            dest_store_id: shared.store_id.clone(),
            dest_channel: shared.paths.channel.to_string(),
            dest_project_id: project.clone(),
            dest_main_root: repo.to_string_lossy().into_owned(),
            origin_url: Some("https://user:pass@github.com/org/app.git".into()),
        },
    );
    assert!(cacheable, "confirm_pairing failed: {res:?}");
    let pairing_id = match res {
        ActResult::Done {
            created: Some(Created::Transfer { result }),
            ..
        } => match *result {
            TransferCreated::Pairing { pairing } => {
                assert_eq!(pairing.origin_url.as_deref(), Some("github.com/org/app"));
                pairing.pairing_id
            }
            other => panic!("unexpected {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    };

    let (del_res, _) = act(shared, &TransferAction::DeletePairing { pairing_id });
    assert!(matches!(
        del_res,
        ActResult::Done {
            created: Some(Created::Transfer { .. }),
            ..
        }
    ));
}

#[test]
fn prepare_import_reserve_setup_collision_and_receipt_lookup() {
    let (_home, _guard, daemon, project, repo) = test_daemon("flow");
    let shared = daemon.shared();
    let base = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    // Create a local edit and preview it.
    fs::write(repo.join("README"), "edited\n").unwrap();
    let prev = match fetch(
        shared,
        &TransferFetch::Preview {
            project: project.clone(),
            worktree: repo.to_string_lossy().into_owned(),
            mode: TransferMode::WorkingTree {},
            base: None,
        },
    )
    .unwrap()
    {
        FetchBody::Transfer { body } => match *body {
            TransferFetchBody::Preview { preview } => preview,
            other => panic!("unexpected {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    };

    let tid = TransferId("tx-flow-1".into());
    // Prepare outgoing bundle.
    let (prep_res, _) = act(
        shared,
        &TransferAction::PrepareOutgoing {
            transfer_id: tid.clone(),
            project: project.clone(),
            worktree: repo.to_string_lossy().into_owned(),
            token: prev.token.clone(),
            force_seed: false,
            candidate_bases: vec![base.clone()],
            departure_transfer_id: None,
            is_return: false,
        },
    );
    let manifest = match prep_res {
        ActResult::Done {
            created: Some(Created::Transfer { result }),
            ..
        } => match *result {
            TransferCreated::Prepared { manifest, .. } => manifest,
            other => panic!("unexpected {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    };

    // Corrupt digest fails import cleanly.
    let mut corrupt = manifest.clone();
    corrupt.bundle_sha256 = "f".repeat(64);
    let (bad_res, _) = act(
        shared,
        &TransferAction::ImportStaged {
            transfer_id: TransferId("tx-corrupt".into()),
            project: project.clone(),
            expected_ref: "refs/chasm/incoming/tx-corrupt".into(),
            manifest: corrupt,
        },
    );
    assert!(matches!(bad_res, ActResult::Rejected { .. }));

    // Import valid bundle on a fresh destination daemon.
    let (_dhome, _dguard, dest_daemon, dest_project, dest_repo) = test_daemon("flow-dest");
    let dshared = dest_daemon.shared();
    git(
        &dest_repo,
        &[
            "fetch",
            "-q",
            repo.to_str().unwrap(),
            "main:refs/heads/imported-base",
        ],
    );
    git(&dest_repo, &["checkout", "-q", "imported-base"]);

    // Copy staged bundle from source to destination staging dir.
    let src_bundle = staging_dir(shared).join("tx-flow-1.bundle");
    let dst_dir = staging_dir(dshared);
    ensure_private_dir(&dst_dir).unwrap();
    fs::copy(&src_bundle, dst_dir.join("tx-flow-1.bundle")).unwrap();

    // Malicious hook in destination repo must NOT run during import.
    #[cfg(unix)]
    let hook_marker = {
        use std::os::unix::fs::PermissionsExt;
        let marker = dest_repo.join("hook-executed");
        let hook = dest_repo.join(".git/hooks/reference-transaction");
        fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        marker
    };

    let (imp_res, _) = act(
        dshared,
        &TransferAction::ImportStaged {
            transfer_id: tid.clone(),
            project: dest_project.clone(),
            expected_ref: "refs/chasm/incoming/tx-flow-1".into(),
            manifest: manifest.clone(),
        },
    );
    assert!(matches!(
        imp_res,
        ActResult::Done {
            created: Some(Created::Transfer { .. }),
            ..
        }
    ));
    #[cfg(unix)]
    assert!(!hook_marker.exists(), "git hook ran during bundle import");

    // Branch collision with existing `main` is refused.
    let (coll_res, _) = act(
        dshared,
        &TransferAction::ReserveAndSetup {
            transfer_id: tid.clone(),
            project: dest_project.clone(),
            branch: "main".into(),
            trust_setup: false,
        },
    );
    assert!(matches!(coll_res, ActResult::Rejected { .. }));

    // Unique branch reserves, creates worktree, and verifies clean post-setup.
    let (setup_res, cacheable) = act(
        dshared,
        &TransferAction::ReserveAndSetup {
            transfer_id: tid.clone(),
            project: dest_project.clone(),
            branch: "tx-branch-1".into(),
            trust_setup: false,
        },
    );
    assert!(cacheable, "reserve_and_setup failed: {setup_res:?}");
    let wt_path = match setup_res {
        ActResult::Done {
            created: Some(Created::Transfer { result }),
            ..
        } => match *result {
            TransferCreated::Updated {
                record,
                setup_modified_files,
            } => {
                assert!(matches!(record.state, TransferState::Completed {}));
                assert!(setup_modified_files.is_empty());
                record.worktree_path.unwrap()
            }
            other => panic!("unexpected {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(
        fs::read_to_string(Path::new(&wt_path).join("README")).unwrap(),
        "edited\n"
    );

    // Durable receipt lookup succeeds after clearing ordinary receipts.
    dshared.with_db(|db| {
        db.execute("DELETE FROM receipts", []).unwrap();
    });
    match fetch(
        dshared,
        &TransferFetch::Status {
            transfer_id: tid.clone(),
        },
    )
    .unwrap()
    {
        FetchBody::Transfer { body } => match *body {
            TransferFetchBody::Status { record } => {
                let rec = record.expect("record must exist");
                assert!(matches!(rec.state, TransferState::Completed {}));
                assert_eq!(
                    rec.departure_tip.as_deref(),
                    Some(manifest.tip_oid.as_str())
                );
            }
            other => panic!("unexpected {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn setup_hook_failure_preserves_checkout_and_reconcile_marks_uncertain_hook() {
    let (_home, _guard, daemon, project, repo) = test_daemon("hookfail");
    let shared = daemon.shared();
    fs::write(
        repo.join(".chasm.yaml"),
        "worktree:\n  hooks:\n    post_create:\n      - \"exit 17\"\n",
    )
    .unwrap();
    git(&repo, &["add", ".chasm.yaml"]);
    git(&repo, &["commit", "-q", "-m", "add failing hook"]);
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    let tid = TransferId("tx-hook-fail".into());
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, source_head, transport_tip, \
              work_tree, is_wip, object_format, ref_name, created_at, updated_at) \
             VALUES (?1, 'incoming', 'imported', ?2, ?3, ?3, ?3, 0, 'sha1', 'refs/chasm/incoming/tx-hook-fail', 1, 1)",
            params![tid.0, project.0, head],
        )
        .unwrap();
    });
    let (res, _) = act(
        shared,
        &TransferAction::ReserveAndSetup {
            transfer_id: tid.clone(),
            project: project.clone(),
            branch: "hook-fail-wt".into(),
            trust_setup: true,
        },
    );
    assert!(matches!(res, ActResult::Rejected { .. }));
    let rec = load_record(&shared.db(), &tid.0).unwrap().unwrap();
    assert!(matches!(rec.state, TransferState::Failed {}));
    let wt_path = rec.worktree_path.expect("checkout path preserved");
    assert!(
        Path::new(&wt_path).is_dir(),
        "failed checkout must be preserved for diagnosis"
    );

    // Uncertain hook reconciliation marks hook:0:uncertain.
    let tid_unc = TransferId("tx-uncertain".into());
    let plan = create::plan_transfer(
        &crate::worktree::tools(shared).unwrap(),
        &crate::worktree::project_of(shared, &project)
            .unwrap()
            .unwrap(),
        "uncertain-wt",
        &tid_unc.0,
        "refs/chasm/incoming/tx-uncertain",
        &head,
        false,
        None,
        None,
        true,
    )
    .unwrap();
    let res_json = serde_json::to_string(&TransferReservation {
        profile_id: "default".into(),
        plan: Box::new(plan),
        completed_steps: 1,
        in_flight_hook: Some(0),
    })
    .unwrap();
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, branch, worktree_path, \
              reservation_json, setup_step, created_at, updated_at) \
             VALUES (?1, 'incoming', 'setting_up', ?2, 'uncertain-wt', '/tmp/u', ?3, 'hook:0:running', 1, 1)",
            params![tid_unc.0, project.0, res_json],
        )
        .unwrap();
    });
    assert!(reconcile(shared).is_empty());
    let unc = load_record(&shared.db(), &tid_unc.0).unwrap().unwrap();
    assert_eq!(unc.setup_step.as_deref(), Some("hook:0:uncertain"));
    assert_eq!(unc.error_code, Some(TransferErrorCode::SetupUncertain {}));
}

#[test]
fn cleanup_abandoned_staging_removes_only_expired_unreferenced_files() {
    let (_home, _guard, daemon, project, _repo) = test_daemon("clean");
    let shared = daemon.shared();
    let dir = staging_dir(shared);
    ensure_private_dir(&dir).unwrap();
    let abandoned = dir.join("old-abandoned.part");
    let active = dir.join("still-active.part");
    let stale_recv = dir.join("stale-receiving.part");
    let stale_staged = dir.join("stale-staged.bundle");
    fs::write(&abandoned, b"partial").unwrap();
    fs::write(&active, b"partial").unwrap();
    fs::write(&stale_recv, b"partial").unwrap();
    fs::write(&stale_staged, b"bundle").unwrap();
    // Backdate files past the 60s TTL window while keeping `active` fresh.
    let now = now_ms();
    let old_ts = now - 120_000;
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers (transfer_id, direction, state, project_id, created_at, updated_at) \
             VALUES ('still-active', 'incoming', 'receiving', ?1, ?2, ?2)",
            params![project.0, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO transfers (transfer_id, direction, state, project_id, created_at, updated_at) \
             VALUES ('stale-receiving', 'incoming', 'receiving', ?1, ?2, ?2)",
            params![project.0, old_ts],
        )
        .unwrap();
        db.execute(
            "INSERT INTO transfers (transfer_id, direction, state, project_id, created_at, updated_at) \
             VALUES ('stale-staged', 'incoming', 'staged', ?1, ?2, ?2)",
            params![project.0, old_ts],
        )
        .unwrap();
    });
    // Backdate mtimes on the expired files so cleanup removes them.
    let old_time = std::time::UNIX_EPOCH + std::time::Duration::from_millis(old_ts as u64);
    for p in [&abandoned, &stale_recv, &stale_staged] {
        let f = fs::OpenOptions::new().write(true).open(p).unwrap();
        f.set_modified(old_time).unwrap();
    }
    let removed = cleanup_abandoned_staging(shared, 60_000).unwrap();
    assert_eq!(removed, 3);
    assert!(!abandoned.exists());
    assert!(!stale_recv.exists());
    assert!(!stale_staged.exists());
    assert!(active.exists());

    for tid in ["stale-receiving", "stale-staged"] {
        let state = load_record(&shared.db(), tid).unwrap().unwrap().state;
        assert!(
            matches!(state, TransferState::Failed {}),
            "{tid} should fail"
        );
    }
    assert!(matches!(
        load_record(&shared.db(), "still-active")
            .unwrap()
            .unwrap()
            .state,
        TransferState::Receiving {}
    ));
}

#[test]
fn remote_launch_binds_verified_snapshot_and_completes_atomically() {
    let (_home, _guard, daemon, project, repo) = test_daemon("launch-snap");
    let shared = daemon.shared();
    let store = shared.store_id.clone();
    let channel = shared.paths.channel.to_string();

    // Freeze a clean incoming snapshot commit.
    fs::write(repo.join("snapshot.txt"), "from snapshot\n").unwrap();
    git(&repo, &["add", "snapshot.txt"]);
    git(&repo, &["commit", "-q", "-m", "snap"]);
    let tip = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    git(
        &repo,
        &["update-ref", "refs/chasm/incoming/tx-launch", &tip],
    );
    // Move main back so snapshot differs from main.
    git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);

    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, source_head, transport_tip, \
              work_tree, is_wip, object_format, ref_name, created_at, updated_at) \
             VALUES ('tx-launch', 'incoming', 'imported', ?1, ?2, ?2, ?2, 0, 'sha1', 'refs/chasm/incoming/tx-launch', 1, 1)",
            params![project.0, tip],
        )
        .unwrap();
    });

    let launch_req = RemoteLaunch {
        request_id: req_id(1),
        store_id: store.clone(),
        channel: channel.clone(),
        digest: None,
        project: project.clone(),
        target: LaunchTarget::NewWorktree {
            start: None,
            base: None,
            name: Some("snap-job".into()),
        },
        agent: LaunchAgent {
            harness: Harness::Claude,
            profile: None,
            model: None,
            effort: None,
            mode: None,
            approvals: None,
            tier: None,
            confirm_tier: false,
        },
        prompt: "work on snapshot".into(),
        attachments: Vec::new(),
        snapshot: Some("tx-launch".into()),
        trust_setup: false,
    };

    let (res, _) = crate::remote_launch::launch(shared, &launch_req);
    let ActResult::Done {
        created: Some(Created::Launch { status, .. }),
        ..
    } = res
    else {
        panic!("expected Done(Launch), got {res:?}");
    };
    let LaunchStatus::Accepted { worktree, .. } = *status else {
        panic!("expected Accepted, got {status:?}");
    };
    assert_eq!(
        fs::read_to_string(Path::new(&worktree.path).join("snapshot.txt")).unwrap(),
        "from snapshot\n"
    );
    let rec = load_record(&shared.db(), "tx-launch").unwrap().unwrap();
    assert!(matches!(rec.state, TransferState::Completed {}));
    assert_eq!(rec.launch_request_id, Some(req_id(1)));

    // Second launch request trying to reuse the same snapshot is refused.
    let mut dup = launch_req;
    dup.request_id = req_id(2);
    dup.target = LaunchTarget::NewWorktree {
        start: None,
        base: None,
        name: Some("snap-job-2".into()),
    };
    let (dup_res, _) = crate::remote_launch::launch(shared, &dup);
    assert!(matches!(
        dup_res,
        ActResult::Done {
            created: Some(Created::Launch { status, .. }),
            ..
        } if matches!(*status, LaunchStatus::Refused { .. })
    ));
}

#[test]
fn review_regressions_identity_binding_missing_baseline_and_launch_cancel() {
    let (_home, _guard, daemon, project, repo) = test_daemon("reg");
    let shared = daemon.shared();
    let store = shared.store_id.clone();
    let channel = shared.paths.channel.to_string();
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    // 1. Preview rejects worktree belonging to a different repository than project.
    let foreign_repo = _home.path().join("foreign");
    fs::create_dir(&foreign_repo).unwrap();
    git(&foreign_repo, &["init", "-q", "-b", "main"]);
    fs::write(foreign_repo.join("x"), "x\n").unwrap();
    git(&foreign_repo, &["add", "."]);
    git(&foreign_repo, &["commit", "-q", "-m", "f"]);
    assert!(matches!(
        fetch(
            shared,
            &TransferFetch::Preview {
                project: project.clone(),
                worktree: foreign_repo.to_string_lossy().into_owned(),
                mode: TransferMode::WorkingTree {},
                base: None,
            }
        ),
        Err(FetchError::InvalidInput { .. })
    ));

    // 2. StageBegin for Return with missing departure_tip leaves it NULL and
    // SinceDeparture returns Unavailable (never comparing against itself).
    let ret_manifest = TransferManifest {
        transfer_id: TransferId("tx-ret-nobase".into()),
        ref_name: "refs/chasm/returns/tx-ret-nobase".into(),
        tip_oid: head.clone(),
        source_head: head.clone(),
        tree_oid: head.clone(),
        is_wip: false,
        object_format: "sha1".into(),
        prerequisites: Vec::new(),
        is_seed: true,
        bundle_bytes: 128,
        bundle_sha256: "a".repeat(64),
        origin: None,
    };
    let (sb_res, _) = act(
        shared,
        &TransferAction::StageBegin {
            transfer_id: TransferId("tx-ret-nobase".into()),
            direction: TransferDirection::Return {},
            project: project.clone(),
            pairing_id: None,
            manifest: ret_manifest.clone(),
            departure_transfer_id: None,
            departure_tip: None,
        },
    );
    assert!(matches!(sb_res, ActResult::Done { .. }));
    let rec = load_record(&shared.db(), "tx-ret-nobase").unwrap().unwrap();
    assert_eq!(rec.departure_tip, None);
    match fetch(
        shared,
        &TransferFetch::SinceDeparture {
            project: project.clone(),
            transfer_id: TransferId("tx-ret-nobase".into()),
            target_tip: head.clone(),
        },
    )
    .unwrap()
    {
        FetchBody::Transfer { body } => match *body {
            TransferFetchBody::SinceDeparture { diff } => {
                assert!(matches!(diff, SinceDepartureDiff::Unavailable { .. }));
            }
            other => panic!("unexpected {other:?}"),
        },
        other => panic!("unexpected {other:?}"),
    }

    // 3. ImportStaged rejects unknown project and mismatched manifest digest after StageBegin.
    let (unk_proj, _) = act(
        shared,
        &TransferAction::ImportStaged {
            transfer_id: TransferId("tx-ret-nobase".into()),
            project: ProjectId("other-proj".into()),
            expected_ref: "refs/chasm/returns/tx-ret-nobase".into(),
            manifest: ret_manifest.clone(),
        },
    );
    assert_eq!(unk_proj, rejected(Rejection::NotFound {}));
    let mut tampered = ret_manifest;
    tampered.bundle_sha256 = "b".repeat(64);
    let (bad_imp, _) = act(
        shared,
        &TransferAction::ImportStaged {
            transfer_id: TransferId("tx-ret-nobase".into()),
            project: project.clone(),
            expected_ref: "refs/chasm/returns/tx-ret-nobase".into(),
            manifest: tampered,
        },
    );
    assert_eq!(bad_imp, rejected(Rejection::PayloadMismatch {}));

    // 4. Launch cancellation releases bound transfer reservation.
    git(
        &repo,
        &["update-ref", "refs/chasm/incoming/tx-cancel-rel", &head],
    );
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, source_head, transport_tip, \
              work_tree, is_wip, object_format, ref_name, created_at, updated_at) \
             VALUES ('tx-cancel-rel', 'incoming', 'imported', ?1, ?2, ?2, ?2, 0, 'sha1', 'refs/chasm/incoming/tx-cancel-rel', 1, 1)",
            params![project.0, head],
        )
        .unwrap();
    });
    let r = req_id(9);
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, branch, worktree_path, \
              request_json, created_at, updated_at) \
             VALUES (?1, 'd', 'preparing', ?2, 'rel-branch', '/tmp/rel', '{}', 1, 1)",
            params![r.0.to_string(), project.0],
        )
        .unwrap();
        claim_for_launch(
            db,
            "tx-cancel-rel",
            &project,
            r,
            "rel-branch",
            "/tmp/rel",
            1,
        )
        .unwrap();
    });
    let (c_res, _) = crate::remote_launch::cancel(shared, &store, &channel, r);
    assert!(matches!(c_res, ActResult::Done { .. }));
    let after = load_record(&shared.db(), "tx-cancel-rel").unwrap().unwrap();
    assert!(matches!(after.state, TransferState::Canceled {}));
}

#[test]
fn seed_new_repository_checks_out_source_commits_without_empty_commit() {
    let (home, _guard, daemon, _project, _repo) = test_daemon("seed-clean");
    let shared = daemon.shared();
    let tools = chasm_catalog::Tools::inherit();

    // Build a local source repo with two real commits on `main`.
    let src = home.path().join("src-repo");
    fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    fs::write(src.join("a.txt"), "first\n").unwrap();
    git(&src, &["add", "a.txt"]);
    git(&src, &["commit", "-q", "-m", "first"]);
    fs::write(src.join("b.txt"), "second\n").unwrap();
    git(&src, &["add", "b.txt"]);
    git(&src, &["commit", "-q", "-m", "second"]);
    let src_head = git(&src, &["rev-parse", "HEAD"]).trim().to_owned();
    let src_tree = git(&src, &["rev-parse", "HEAD^{tree}"]).trim().to_owned();

    // Create a full seed bundle pointing at refs/heads/main.
    let bundle_path = staging_dir(shared).join("tx-seed-clean.bundle");
    ensure_private_dir(&staging_dir(shared)).unwrap();
    git(
        &src,
        &[
            "bundle",
            "create",
            bundle_path.to_str().unwrap(),
            "refs/heads/main",
        ],
    );
    let bundle_bytes = fs::read(&bundle_path).unwrap();
    let manifest = TransferManifest {
        transfer_id: TransferId("tx-seed-clean".into()),
        ref_name: "refs/heads/main".into(),
        tip_oid: src_head.clone(),
        source_head: src_head.clone(),
        tree_oid: src_tree.clone(),
        is_wip: false,
        object_format: "sha1".into(),
        prerequisites: Vec::new(),
        is_seed: true,
        bundle_bytes: bundle_bytes.len() as u64,
        bundle_sha256: sha256_hex(&bundle_bytes),
        origin: Some("https://me:secret@github.com/org/app.git".into()),
    };

    // Confirm a pairing targeting a brand-new non-existent destination directory.
    let dest_dir = home.path().join("seeded-dest");
    let placeholder_proj = ProjectId("placeholder-seed-proj".into());
    let (pair_res, _) = act(
        shared,
        &TransferAction::ConfirmPairing {
            source_store_id: "mac-store".into(),
            source_project_id: ProjectId("mac-proj".into()),
            dest_store_id: shared.store_id.clone(),
            dest_channel: shared.paths.channel.to_string(),
            dest_project_id: placeholder_proj.clone(),
            dest_main_root: dest_dir.to_string_lossy().into_owned(),
            origin_url: None,
        },
    );
    let ActResult::Done {
        created: Some(Created::Transfer { result }),
        ..
    } = pair_res
    else {
        panic!("expected pairing created");
    };
    let TransferCreated::Pairing { pairing } = *result else {
        panic!("expected pairing");
    };

    let (stage_res, _) = act(
        shared,
        &TransferAction::StageBegin {
            transfer_id: TransferId("tx-seed-clean".into()),
            direction: TransferDirection::Seed {},
            project: placeholder_proj.clone(),
            pairing_id: Some(pairing.pairing_id.clone()),
            manifest: manifest.clone(),
            departure_transfer_id: None,
            departure_tip: None,
        },
    );
    assert!(matches!(stage_res, ActResult::Done { .. }));

    let (imp_res, _) = act(
        shared,
        &TransferAction::ImportStaged {
            transfer_id: TransferId("tx-seed-clean".into()),
            project: placeholder_proj,
            expected_ref: "refs/chasm/incoming/tx-seed-clean".into(),
            manifest: manifest.clone(),
        },
    );
    let ActResult::Done {
        created: Some(Created::Transfer { result }),
        ..
    } = imp_res
    else {
        panic!("expected import done, got {imp_res:?}");
    };
    let TransferCreated::Updated { record, .. } = *result else {
        panic!("expected updated record");
    };
    assert_eq!(record.branch.as_deref(), Some("main"));
    assert_eq!(record.setup_step.as_deref(), Some("seeded"));

    // Verify clean main checkout with zero unrelated empty initial commit.
    assert_eq!(
        git(&dest_dir, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "main"
    );
    assert_eq!(git(&dest_dir, &["rev-parse", "HEAD"]).trim(), src_head);
    assert_eq!(git(&dest_dir, &["rev-list", "--count", "HEAD"]).trim(), "2");
    assert_eq!(
        fs::read_to_string(dest_dir.join("a.txt")).unwrap(),
        "first\n"
    );
    assert_eq!(
        fs::read_to_string(dest_dir.join("b.txt")).unwrap(),
        "second\n"
    );
    // Its origin is the source's, but for the credentials.
    let config = fs::read_to_string(dest_dir.join(".git/config")).unwrap();
    assert!(!config.contains("secret"), "{config}");
    assert_eq!(
        git(&dest_dir, &["remote", "get-url", "origin"]).trim(),
        "https://github.com/org/app.git"
    );

    // Pairing updated with real project_id and real dest_common_git_dir.
    let updated_pairing: (String, String) = shared
        .with_db(|db| {
            db.query_row(
                "SELECT dest_project_id, dest_common_git_dir FROM repo_pairings WHERE pairing_id = ?1",
                [&pairing.pairing_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap();
    assert_eq!(updated_pairing.0, record.project_id.0);
    assert!(!updated_pairing.1.is_empty());

    // ReserveAndSetup marks the already-seeded transfer completed without a redundant worktree.
    let (done_res, _) = act(
        shared,
        &TransferAction::ReserveAndSetup {
            transfer_id: TransferId("tx-seed-clean".into()),
            project: record.project_id.clone(),
            branch: "main-seed".into(),
            trust_setup: false,
        },
    );
    let ActResult::Done {
        created: Some(Created::Transfer { result }),
        ..
    } = done_res
    else {
        panic!("expected reserve done");
    };
    let TransferCreated::Updated {
        record: done_rec, ..
    } = *result
    else {
        panic!("expected record");
    };
    assert!(matches!(done_rec.state, TransferState::Completed {}));
    assert_eq!(done_rec.branch.as_deref(), Some("main"));

    // Seeding into an existing non-empty directory must be refused cleanly.
    let nonempty = home.path().join("nonempty");
    fs::create_dir(&nonempty).unwrap();
    fs::write(nonempty.join("keep.txt"), "do not touch").unwrap();
    let wt_manifest = BundleManifest {
        transfer_id: "tx-seed-clean".into(),
        ref_name: "refs/heads/main".into(),
        tip_oid: src_head.clone(),
        source_head: src_head,
        tree_oid: src_tree,
        is_wip: false,
        object_format: "sha1".into(),
        prerequisites: Vec::new(),
        is_seed: true,
        bundle_bytes: bundle_bytes.len() as u64,
        bundle_sha256: sha256_hex(&bundle_bytes),
        origin: None,
    };
    assert!(
        wt::seed_repository_from_bundle(&tools, &nonempty, "main", &bundle_path, &wt_manifest)
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(nonempty.join("keep.txt")).unwrap(),
        "do not touch"
    );

    // Leading `-` branch name and WIP seed bundles are rejected before touching disk.
    let bad_dest = home.path().join("should-not-exist");
    assert!(
        wt::seed_repository_from_bundle(&tools, &bad_dest, "--bad", &bundle_path, &wt_manifest)
            .is_err()
    );
    assert!(!bad_dest.exists());
    let mut wip_manifest = wt_manifest;
    wip_manifest.is_wip = true;
    assert!(
        wt::seed_repository_from_bundle(&tools, &bad_dest, "main", &bundle_path, &wip_manifest)
            .is_err()
    );
    assert!(!bad_dest.exists());
}

#[test]
fn pairing_validation_common_git_dir_and_reserved_return_resume() {
    let (_home, _guard, daemon, project, repo) = test_daemon("pair-ret");
    let shared = daemon.shared();
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]).trim().to_owned();

    // Unknown pairing_id rejected on StageBegin.
    let manifest = TransferManifest {
        transfer_id: TransferId("tx-bad-pair".into()),
        ref_name: "refs/chasm/outgoing/tx-bad-pair".into(),
        tip_oid: head.clone(),
        source_head: head.clone(),
        tree_oid: tree,
        is_wip: false,
        object_format: "sha1".into(),
        prerequisites: Vec::new(),
        is_seed: true,
        bundle_bytes: 16,
        bundle_sha256: "a".repeat(64),
        origin: None,
    };
    let (bad, _) = act(
        shared,
        &TransferAction::StageBegin {
            transfer_id: TransferId("tx-bad-pair".into()),
            direction: TransferDirection::Incoming {},
            project: project.clone(),
            pairing_id: Some("does-not-exist".into()),
            manifest: manifest.clone(),
            departure_transfer_id: None,
            departure_tip: None,
        },
    );
    assert!(matches!(bad, ActResult::Rejected { .. }));

    // ConfirmPairing populates real dest_common_git_dir from existing checkout fallback.
    let (pair_res, _) = act(
        shared,
        &TransferAction::ConfirmPairing {
            source_store_id: "mac-store".into(),
            source_project_id: ProjectId("mac-proj".into()),
            dest_store_id: shared.store_id.clone(),
            dest_channel: shared.paths.channel.to_string(),
            dest_project_id: ProjectId("unindexed-proj".into()),
            dest_main_root: repo.to_string_lossy().into_owned(),
            origin_url: None,
        },
    );
    let ActResult::Done {
        created: Some(Created::Transfer { result }),
        ..
    } = pair_res
    else {
        panic!("expected pairing");
    };
    let TransferCreated::Pairing { pairing } = *result else {
        panic!("expected pairing");
    };
    assert!(
        pairing
            .dest_common_git_dir
            .as_deref()
            .is_some_and(|d| d.ends_with(".git")),
        "expected real dest_common_git_dir, got {:?}",
        pairing.dest_common_git_dir
    );

    // Mismatched pairing_id (different project) rejected on StageBegin.
    let (mismatch, _) = act(
        shared,
        &TransferAction::StageBegin {
            transfer_id: TransferId("tx-mismatch-pair".into()),
            direction: TransferDirection::Incoming {},
            project: project.clone(),
            pairing_id: Some(pairing.pairing_id),
            manifest,
            departure_transfer_id: None,
            departure_tip: None,
        },
    );
    assert_eq!(mismatch, rejected(Rejection::PayloadMismatch {}));

    // Interrupted `reserved` return transfer with missing worktree resets cleanly on reconcile()
    // and can also resume directly via CreateReturnWorktree.
    let ret_wt = _home.path().join("ret-review-wt");
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, branch, worktree_path, \
              source_head, transport_tip, is_wip, object_format, ref_name, setup_step, created_at, updated_at) \
             VALUES ('tx-ret-res', 'return', 'reserved', ?1, 'ret-br', ?2, ?3, ?3, 0, 'sha1', \
                     'refs/chasm/returns/tx-ret-res', 'materializing', 1, 1)",
            params![project.0, ret_wt.to_string_lossy(), head],
        )
        .unwrap();
    });
    let (resumed, _) = act(
        shared,
        &TransferAction::CreateReturnWorktree {
            transfer_id: TransferId("tx-ret-res".into()),
            project: project.clone(),
            branch: "ret-br".into(),
        },
    );
    let ActResult::Done {
        created: Some(Created::Transfer { result }),
        ..
    } = resumed
    else {
        panic!("expected return worktree resume, got {resumed:?}");
    };
    let TransferCreated::Updated { record, .. } = *result else {
        panic!("expected record");
    };
    assert!(matches!(record.state, TransferState::Completed {}));
    assert!(ret_wt.is_dir());

    // Reconcile resets unmaterialized reserved return transfer back to imported.
    let gone_wt = _home.path().join("never-created-wt");
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, branch, worktree_path, \
              source_head, transport_tip, is_wip, object_format, ref_name, setup_step, created_at, updated_at) \
             VALUES ('tx-ret-gone', 'return', 'reserved', ?1, 'gone-br', ?2, ?3, ?3, 0, 'sha1', \
                     'refs/chasm/returns/tx-ret-gone', 'materializing', 1, 1)",
            params![project.0, gone_wt.to_string_lossy(), head],
        )
        .unwrap();
    });
    assert!(reconcile(shared).is_empty());
    let rec_after = load_record(&shared.db(), "tx-ret-gone").unwrap().unwrap();
    assert!(matches!(rec_after.state, TransferState::Imported {}));
    assert!(rec_after.branch.is_none());
    assert!(rec_after.worktree_path.is_none());

    // Interrupted dirty (WIP) return worktree that stopped right after `git worktree add`
    // (still clean at result_head) must finish materializing edits instead of losing them.
    let base_head = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    let dirty_file = repo.join("wip.txt");
    fs::write(&dirty_file, "uncommitted edit\n").unwrap();
    git(&repo, &["add", "wip.txt"]);
    let wip_tree = git(&repo, &["write-tree"]).trim().to_owned();
    let wip_tip = git(
        &repo,
        &[
            "commit-tree",
            &wip_tree,
            "-p",
            &base_head,
            "-m",
            "wip\n\nChasm-Transfer-WIP: tx-ret-wip",
        ],
    )
    .trim()
    .to_owned();
    git(&repo, &["reset", "--hard", &base_head]);
    git(&repo, &["clean", "-fd"]);
    git(
        &repo,
        &["update-ref", "refs/chasm/returns/tx-ret-wip", &wip_tip],
    );
    let wip_wt = _home.path().join("ret-wip-wt");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "--no-track",
            "-b",
            "ret-wip-br",
            wip_wt.to_str().unwrap(),
            &base_head,
        ],
    );
    assert!(!wip_wt.join("wip.txt").exists());
    shared.with_db(|db| {
        db.execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, branch, worktree_path, \
              source_head, transport_tip, work_tree, is_wip, object_format, ref_name, setup_step, created_at, updated_at) \
             VALUES ('tx-ret-wip', 'return', 'reserved', ?1, 'ret-wip-br', ?2, ?3, ?4, ?5, 1, 'sha1', \
                     'refs/chasm/returns/tx-ret-wip', 'materializing', 1, 1)",
            params![
                project.0,
                wip_wt.to_string_lossy(),
                base_head,
                wip_tip,
                wip_tree
            ],
        )
        .unwrap();
    });
    let (wip_resumed, _) = act(
        shared,
        &TransferAction::CreateReturnWorktree {
            transfer_id: TransferId("tx-ret-wip".into()),
            project: project.clone(),
            branch: "ret-wip-br".into(),
        },
    );
    assert!(
        matches!(wip_resumed, ActResult::Done { .. }),
        "expected WIP return resume to succeed, got {wip_resumed:?}"
    );
    assert_eq!(
        fs::read_to_string(wip_wt.join("wip.txt")).unwrap(),
        "uncommitted edit\n"
    );
}
