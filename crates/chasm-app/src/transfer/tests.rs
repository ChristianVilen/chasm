use std::fs;
use std::path::Path;
use std::process::Command;

use chasm_model::{ApprovalMode, Harness};
use chasm_protocol::{
    Action, CheckoutValidation, LaunchAgent, LaunchRequestId, PairingSuggestion, ProjectId,
    ProjectKind, Repo, RepoPairing, RepoRoot, RootStatus, TransferAction, TransferDirection,
    TransferFileEntry, TransferId, TransferManifest, TransferMode, TransferPreview,
    TransferPreviewToken, TransferRecord, TransferState, WorktreeRef,
};

use super::machine::{
    ActionOutcome, ActionPurpose, BringBackContext, BringBackEvent, BringBackMachine,
    BringBackState, Effect, INCOMING_REF_PREFIX, LARGE_TRANSFER_BYTES, LocalGitProject,
    PairingStatus, RETURNS_REF_PREFIX, RunnerReply, SeedContext, SeedEvent, SeedMachine, SeedPhase,
    SeedStage, SeedState, TransferFailure, UseCurrentFilesContext, UseCurrentFilesEvent,
    UseCurrentFilesMachine, UseCurrentFilesState, is_large_transfer, new_project_root,
    publishing_notice, seed_placeholder_project, unique_branch_name, validate_destination_branch,
};
use super::origin::{
    TransferOrigin, TransferOriginStore, normalize_origin_url, read_local_origin_url,
};
use crate::hosts::{HostId, ServerId};

fn sid() -> ServerId {
    ServerId::parse("srv-build").unwrap()
}

fn sample_token(head: &str, mode: TransferMode) -> TransferPreviewToken {
    TransferPreviewToken {
        worktree_top: "/mac/ledger".to_owned(),
        head: head.to_owned(),
        index_tree: "idx111".to_owned(),
        work_tree: "wt222".to_owned(),
        mode,
        object_format: "sha1".to_owned(),
    }
}

fn sample_preview(head: &str, mode: TransferMode, total_bytes: u64) -> TransferPreview {
    TransferPreview {
        token: sample_token(head, mode),
        files: vec![
            TransferFileEntry {
                path: "src/lib.rs".to_owned(),
                status: 'M',
                size_bytes: 120,
                untracked: false,
                sensitive: false,
            },
            TransferFileEntry {
                path: ".env.local".to_owned(),
                status: '?',
                size_bytes: 40,
                untracked: true,
                sensitive: true,
            },
        ],
        omitted_files: 0,
        total_bytes,
        tracked_changes: 1,
        deletions: 0,
        untracked_count: 1,
        ignored_count: 2,
        sensitive_paths: vec![".env.local".to_owned()],
        committed: None,
        unpushed: 0,
    }
}

fn sample_manifest(id: &str, tip: &str, source_head: &str, bytes: u64) -> TransferManifest {
    TransferManifest {
        transfer_id: TransferId(id.to_owned()),
        ref_name: format!("refs/chasm/outgoing/{id}"),
        tip_oid: tip.to_owned(),
        source_head: source_head.to_owned(),
        tree_oid: "tree0000".to_owned(),
        is_wip: false,
        object_format: "sha1".to_owned(),
        prerequisites: Vec::new(),
        is_seed: true,
        bundle_bytes: bytes,
        bundle_sha256: "a".repeat(64),
        origin: None,
    }
}

fn sample_record(id: &str, project: &str, wt_path: Option<&str>) -> TransferRecord {
    TransferRecord {
        transfer_id: TransferId(id.to_owned()),
        direction: TransferDirection::Return {},
        state: TransferState::Completed {},
        project_id: ProjectId(project.to_owned()),
        pairing_id: None,
        branch: Some("fix-review".to_owned()),
        worktree_path: wt_path.map(str::to_owned),
        departure_transfer_id: None,
        departure_tip: Some("dep12345".to_owned()),
        source_head: Some("head1111".to_owned()),
        transport_tip: Some("tip2222".to_owned()),
        result_head: Some("res3333".to_owned()),
        is_wip: false,
        object_format: "sha1".to_owned(),
        expected_sha256: None,
        expected_bytes: 100,
        received_bytes: 100,
        ref_name: None,
        setup_step: None,
        launch_request_id: None,
        error_code: None,
        error: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    }
}

fn seed_ctx() -> SeedContext {
    SeedContext {
        server_id: sid(),
        host_name: "build".to_owned(),
        dest_store_id: "store-remote".to_owned(),
        dest_channel: "stable".to_owned(),
        source_store_id: "store-local".to_owned(),
        local_projects: vec![
            LocalGitProject {
                project: ProjectId("p-a".to_owned()),
                name: "ledger".to_owned(),
                main_root: "/Users/me/code/ledger".to_owned(),
                main_branch: Some("main".to_owned()),
            },
            LocalGitProject {
                project: ProjectId("p-b".to_owned()),
                name: "ledger".to_owned(),
                main_root: "/Users/me/work/ledger".to_owned(),
                main_branch: Some("main".to_owned()),
            },
        ],
        continuation: None,
    }
}

fn launch_ctx(origin_url: Option<&str>, prompt: &str) -> UseCurrentFilesContext {
    UseCurrentFilesContext {
        server_id: sid(),
        host_name: "build".to_owned(),
        dest_store_id: "store-remote".to_owned(),
        dest_channel: "stable".to_owned(),
        source_store_id: "store-local".to_owned(),
        local_project: ProjectId("p-local".to_owned()),
        local_project_name: "ledger".to_owned(),
        local_worktree: WorktreeRef {
            project: ProjectId("p-local".to_owned()),
            path: "/mac/ledger".to_owned(),
        },
        local_branch: Some("feat/csv".to_owned()),
        base: Some("main".to_owned()),
        origin_url: origin_url.map(str::to_owned),
        origin_session: None,
        prompt: prompt.to_owned(),
        attachments: Vec::new(),
        agent: LaunchAgent {
            harness: Harness::Claude,
            profile: None,
            model: None,
            effort: None,
            mode: None,
            approvals: Some(ApprovalMode::Ask),
            tier: None,
            confirm_tier: false,
        },
        again: None,
    }
}

fn return_ctx() -> BringBackContext {
    BringBackContext {
        server_id: sid(),
        host_name: "build".into(),
        dest_store_id: "store-remote".into(),
        dest_channel: "stable".into(),
        remote_project: ProjectId("r-proj".into()),
        remote_worktree: WorktreeRef {
            project: ProjectId("r-proj".into()),
            path: "/srv/ledger-csv".into(),
        },
        remote_branch: Some("feat/csv".into()),
        remote_agent_working: false,
        local_project: Some(ProjectId("l-proj".into())),
        local_project_name: "ledger".into(),
        local_projects: Vec::new(),
        origin: Some(TransferOrigin {
            transfer_id: TransferId("tr-dep".into()),
            departure_transfer_id: None,
            departure_tip: Some("dep-oid".into()),
            local_project: Some(ProjectId("l-proj".into())),
            local_branch: Some("main".into()),
            local_head_at_departure: Some("local-head-0".into()),
            return_transport_tip: None,
        }),
        base: Some("main".into()),
    }
}

/// Takes `m` to where changes can be brought back.
fn return_ready(m: &mut BringBackMachine) {
    let op_gen = m.op_gen;
    m.apply(BringBackEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::WorkingTree {}, 100)),
    });
    m.apply(BringBackEvent::LocalBranchesReady {
        op_gen,
        result: Ok(vec!["main".into()]),
    });
}

/// Answers a seed's question where the server's new projects go.
fn suggest_root(m: &mut SeedMachine, root: Option<&str>) -> Vec<Effect> {
    m.handle_reply(RunnerReply::RemoteRoot {
        op_gen: m.op_gen,
        root: root.map(str::to_owned),
    })
}

/// A seed with a project selected and its preview ready.
fn seed_confirming() -> SeedMachine {
    let mut m = SeedMachine::new(seed_ctx());
    m.apply(SeedEvent::SelectRepo {
        project: ProjectId("p-a".into()),
    });
    m.apply(SeedEvent::PreviewReady {
        op_gen: m.op_gen,
        result: Ok(sample_preview("h1", TransferMode::CommittedOnly {}, 0)),
    });
    m
}

/// A seed's destination, error and note.
fn dest(m: &SeedMachine) -> (&str, Option<&str>, Option<&str>) {
    match &m.state {
        SeedState::Confirming {
            dest_path,
            dest_error,
            dest_note,
            ..
        } => (dest_path, dest_error.as_deref(), dest_note.as_deref()),
        other => panic!("not confirming: {other:?}"),
    }
}

fn root(path: &str, status: RootStatus) -> RepoRoot {
    RepoRoot {
        path: path.into(),
        profile: None,
        of_profile: None,
        status,
    }
}

fn listed(path: &str, kind: ProjectKind) -> Repo {
    Repo {
        path: path.into(),
        name: "x".into(),
        kind,
        project: None,
        root: None,
        last: None,
        profile: None,
    }
}

#[test]
fn new_projects_go_in_the_first_usable_project_folder_else_home() {
    let repos = [
        listed("/home/dev/todoapp", ProjectKind::Git),
        listed("/home/dev", ProjectKind::Home),
    ];
    let code = || root("/srv/code", RootStatus::Scanned { count: 0 });
    let gone = || root("/srv/gone", RootStatus::Missing {});
    let home = Some("/home/dev".to_owned());
    let of = |roots: &[RepoRoot]| new_project_root(&repos, roots);
    assert_eq!(of(&[code()]).as_deref(), Some("/srv/code"));
    assert_eq!(of(&[gone(), code()]).as_deref(), Some("/srv/code"));
    assert_eq!(of(&[gone()]), home);
    assert_eq!(of(&[]), home);
    // Without Home listed, it isn't guessed from another project.
    assert_eq!(new_project_root(&repos[..1], &[]), None);
    assert_eq!(new_project_root(&[], &[gone()]), None);
}

#[test]
fn seed_suggests_a_destination_only_in_a_known_folder() {
    let mut m = seed_confirming();
    let effects = suggest_root(&mut m, Some("/home/dev/"));
    assert_eq!(dest(&m), ("/home/dev/ledger", None, None));
    assert!(matches!(
        effects.as_slice(),
        [Effect::CheckRemoteDest { path, .. }] if path == "/home/dev/ledger"
    ));

    // Unknown: the field stays empty, and copying asks for a folder.
    let mut m = seed_confirming();
    assert!(suggest_root(&mut m, None).is_empty());
    assert_eq!(dest(&m), ("", None, None));
    let effects = m.apply(SeedEvent::Confirm {
        transfer_id: TransferId("tr-empty".into()),
    });
    assert!(effects.is_empty());
    assert!(dest(&m).1.is_some());

    // A late suggestion never replaces what the user typed.
    let mut m = seed_confirming();
    m.apply(SeedEvent::SetDestPath("/data/ledger".into()));
    assert!(suggest_root(&mut m, Some("/home/dev")).is_empty());
    assert_eq!(dest(&m).0, "/data/ledger");
}

#[test]
fn seed_says_what_is_at_the_destination_before_copying() {
    let valid = |kind, main: Option<&str>| CheckoutValidation::Valid {
        path: "/home/dev/ledger".into(),
        kind,
        project: None,
        profile: None,
        main: main.map(str::to_owned),
        branch: None,
        head: None,
    };
    let after = |found| {
        let mut m = seed_confirming();
        suggest_root(&mut m, Some("/home/dev"));
        m.handle_reply(RunnerReply::DestChecked {
            op_gen: m.op_gen,
            path: "/home/dev/ledger".into(),
            found,
        });
        m
    };
    let copies = |m: &mut SeedMachine| {
        !(m.apply(SeedEvent::Confirm {
            transfer_id: TransferId("tr-dest".into()),
        }))
        .is_empty()
    };

    let mut m = after(CheckoutValidation::Missing {});
    assert_eq!(dest(&m), ("/home/dev/ledger", None, None));
    assert!(copies(&mut m));

    let mut m = after(valid(ProjectKind::Git, Some("/home/dev/ledger")));
    assert!(dest(&m).1.unwrap().contains("already a Git repository"));
    assert!(!copies(&mut m));
    // Another folder clears it, and an answer about the old one is dropped.
    m.apply(SeedEvent::SetDestPath("/home/dev/ledger-2".into()));
    m.handle_reply(RunnerReply::DestChecked {
        op_gen: m.op_gen,
        path: "/home/dev/ledger".into(),
        found: CheckoutValidation::NotDirectory {},
    });
    assert_eq!(dest(&m), ("/home/dev/ledger-2", None, None));
    assert!(copies(&mut m));

    // The server refuses a folder that isn't empty; an empty one works.
    let mut m = after(valid(ProjectKind::Folder, None));
    assert!(dest(&m).1.is_none() && dest(&m).2.unwrap().contains("already exists"));
    assert!(copies(&mut m));

    let mut m = after(CheckoutValidation::NotDirectory {});
    assert!(dest(&m).1.unwrap().contains("is a file"));
    assert!(!copies(&mut m));
}

#[test]
fn seed_lists_local_projects_with_full_paths_and_never_preselects() {
    let mut m = SeedMachine::new(seed_ctx());
    assert!(matches!(m.state, SeedState::PickingLocalRepo { .. }));
    assert_eq!(m.filtered_projects().len(), 2);

    // Filter disambiguates two local projects sharing the same name by full path.
    m.apply(SeedEvent::SetFilter("/work/".to_owned()));
    let filtered = m.filtered_projects();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].main_root, "/Users/me/work/ledger");

    // Confirming requires explicit selection first.
    let effects = m.apply(SeedEvent::SelectRepo {
        project: ProjectId("p-b".to_owned()),
    });
    assert!(matches!(
        &m.state,
        SeedState::Confirming { repo, dest_path, .. }
            if repo.main_root == "/Users/me/work/ledger" && dest_path.is_empty()
    ));
    assert!(matches!(
        effects.as_slice(),
        [
            Effect::FetchLocal { .. },
            Effect::MeasureLocalRepoSize { .. },
            Effect::FetchRemoteRoot { .. }
        ]
    ));
    suggest_root(&mut m, Some("/srv/code"));

    // Large size preview is flagged accurately via measured `.git/objects` bytes.
    let op_gen = m.op_gen;
    m.apply(SeedEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview(
            "abc12345",
            TransferMode::CommittedOnly {},
            0,
        )),
    });
    m.apply(SeedEvent::RepoSizeReady {
        op_gen,
        bytes: LARGE_TRANSFER_BYTES + 1,
    });
    assert!(is_large_transfer(LARGE_TRANSFER_BYTES + 1));

    // Full seed pipeline prepares the bundle locally FIRST and NEVER invokes
    // Action::CreateProject (which would leave an unrelated empty initial commit).
    let tid = TransferId("tr-seed-1".to_owned());
    let placeholder = seed_placeholder_project(&tid);
    let effects = m.apply(SeedEvent::Confirm {
        transfer_id: tid.clone(),
    });
    assert!(
        !effects.iter().any(|e| matches!(
            e,
            Effect::ActRemote {
                action: Action::CreateProject { .. },
                ..
            }
        )),
        "SeedMachine must never call Action::CreateProject"
    );
    match effects.as_slice() {
        [
            Effect::ActLocal {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::PrepareOutgoing { force_seed, .. } => assert!(*force_seed),
            other => panic!("expected PrepareOutgoing, got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }

    let op_gen = m.op_gen;
    let manifest = sample_manifest("tr-seed-1", "tip1", "abc12345", 512);
    let effects = m.apply(SeedEvent::BundlePrepared {
        op_gen,
        result: Ok((
            Box::new(sample_record("tr-seed-1", "p-local", None)),
            manifest.clone(),
        )),
    });
    match effects.as_slice() {
        [
            Effect::ActRemote {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::ConfirmPairing {
                dest_project_id,
                dest_main_root,
                ..
            } => {
                assert_eq!(*dest_project_id, placeholder);
                assert_eq!(dest_main_root, "/srv/code/ledger");
            }
            other => panic!("expected remote ConfirmPairing, got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }

    let op_gen = m.op_gen;
    let effects = m.apply(SeedEvent::RemotePairingConfirmed {
        op_gen,
        result: Ok(RepoPairing {
            pairing_id: "pair-seed-1".into(),
            source_store_id: "store-local".into(),
            source_project_id: ProjectId("p-b".into()),
            dest_store_id: "store-remote".into(),
            dest_channel: "stable".into(),
            dest_project_id: placeholder.clone(),
            dest_main_root: "/srv/code/ledger".into(),
            dest_common_git_dir: None,
            origin_url: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }),
    });
    match effects.as_slice() {
        [
            Effect::ActRemote {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::StageBegin {
                direction: TransferDirection::Seed {},
                project,
                pairing_id,
                ..
            } => {
                assert_eq!(*project, placeholder);
                assert_eq!(pairing_id.as_deref(), Some("pair-seed-1"));
            }
            other => panic!("expected StageBegin(Seed), got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }

    let op_gen = m.op_gen;
    let effects = m.apply(SeedEvent::StageBegan {
        op_gen,
        result: Ok(()),
    });
    assert!(matches!(effects.as_slice(), [Effect::UploadBundle { .. }]));

    let op_gen = m.op_gen;
    let effects = m.apply(SeedEvent::UploadFinished {
        op_gen,
        result: Ok(()),
    });
    match effects.as_slice() {
        [
            Effect::ActRemote {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::ImportStaged { expected_ref, .. } => {
                assert_eq!(expected_ref, &format!("{INCOMING_REF_PREFIX}tr-seed-1"));
            }
            other => panic!("expected ImportStaged, got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }

    // ImportStaged returns the real registered project ID, canonical root, and checked-out branch.
    let op_gen = m.op_gen;
    let mut seeded_rec = sample_record("tr-seed-1", "p-remote-real", Some("/srv/real/ledger"));
    seeded_rec.branch = Some("main".into());
    seeded_rec.setup_step = Some("seeded".into());
    let effects = m.apply(SeedEvent::Imported {
        op_gen,
        result: Ok(Box::new(seeded_rec)),
    });
    assert!(matches!(
        &m.state,
        SeedState::Running { phase, .. } if phase.stage() == SeedStage::Finalizing
    ));
    match effects.as_slice() {
        [
            Effect::ActRemote {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::ReserveAndSetup {
                project, branch, ..
            } => {
                assert_eq!(project.0, "p-remote-real");
                assert_eq!(branch, "main");
            }
            other => panic!("expected ReserveAndSetup, got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }

    // Finalized transitions to ConfirmingLocalPairing and does NOT toast/close yet.
    let op_gen = m.op_gen;
    let effects = m.apply(SeedEvent::Finalized {
        op_gen,
        result: Ok(()),
    });
    assert!(matches!(
        &m.state,
        SeedState::Running { phase, .. } if phase.stage() == SeedStage::ConfirmingLocalPairing
    ));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Toast(_) | Effect::Close))
    );
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::ActLocal {
            action: Action::Transfer { action },
            ..
        } if matches!(
            action.as_ref(),
            TransferAction::ConfirmPairing {
                dest_project_id,
                dest_main_root,
                ..
            } if dest_project_id.0 == "p-remote-real" && dest_main_root == "/srv/real/ledger"
        )
    )));

    // Local pairing failure keeps the completed remote project and offers retry without re-seeding.
    let op_gen = m.op_gen;
    let effects = m.apply(SeedEvent::LocalPairingConfirmed {
        op_gen,
        result: Err("local daemon busy".into()),
    });
    assert!(effects.is_empty());
    assert!(matches!(
        &m.state,
        SeedState::Failed {
            phase: SeedPhase::ConfirmingLocalPairing { remote_project: p },
            error,
            ..
        } if p.0 == "p-remote-real" && error.contains("local daemon busy")
    ));

    let retry_effects = m.apply(SeedEvent::Retry);
    assert!(matches!(
        retry_effects.as_slice(),
        [Effect::ActLocal {
            action: Action::Transfer { .. },
            ..
        }]
    ));
    let op_gen = m.op_gen;
    let effects = m.apply(SeedEvent::LocalPairingConfirmed {
        op_gen,
        result: Ok(RepoPairing {
            pairing_id: "pair-local-1".into(),
            source_store_id: "store-local".into(),
            source_project_id: ProjectId("p-b".into()),
            dest_store_id: "store-remote".into(),
            dest_channel: "stable".into(),
            dest_project_id: ProjectId("p-remote-real".into()),
            dest_main_root: "/srv/real/ledger".into(),
            dest_common_git_dir: None,
            origin_url: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }),
    });
    assert!(matches!(
        &m.state,
        SeedState::Done { remote_project, dest_path }
            if remote_project.0 == "p-remote-real" && dest_path == "/srv/real/ledger"
    ));
    assert!(effects.iter().any(|e| matches!(e, Effect::Toast(_))));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::OpenRemoteProject { .. }))
    );
}

#[test]
fn seed_takes_a_destination_in_the_servers_home() {
    let mut m = SeedMachine::new(seed_ctx());
    m.apply(SeedEvent::SelectRepo {
        project: ProjectId("p-a".into()),
    });
    let op_gen = m.op_gen;
    let error = |m: &SeedMachine| match &m.state {
        SeedState::Confirming { dest_error, .. } => dest_error.clone(),
        other => panic!("{other:?}"),
    };
    // Typed before the server told where its home is.
    assert!(
        m.apply(SeedEvent::SetDestPath("~/ledger".into()))
            .is_empty()
    );
    assert!(error(&m).is_some());
    let effects = m.apply(SeedEvent::RemoteHomeReady {
        op_gen,
        home: Some("/home/dev".into()),
    });
    assert_eq!(error(&m), None);
    assert!(matches!(
        effects.as_slice(),
        [Effect::CheckRemoteDest { path, .. }] if path == "/home/dev/ledger"
    ));
    m.apply(SeedEvent::DestChecked {
        op_gen,
        path: "/home/dev/ledger".into(),
        found: CheckoutValidation::NotDirectory {},
    });
    assert!(error(&m).unwrap().contains("/home/dev/ledger is a file"));
    m.apply(SeedEvent::DestChecked {
        op_gen,
        path: "/home/dev/ledger".into(),
        found: CheckoutValidation::Missing {},
    });
    m.apply(SeedEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::CommittedOnly {}, 0)),
    });
    m.apply(SeedEvent::Confirm {
        transfer_id: TransferId("tr-home".into()),
    });
    assert!(matches!(
        &m.state,
        SeedState::Running { dest_path, .. } if dest_path == "/home/dev/ledger"
    ));
}

#[test]
fn seed_failure_and_cancel_delete_remote_placeholder_pairing() {
    let mut m = SeedMachine::new(seed_ctx());
    m.apply(SeedEvent::SelectRepo {
        project: ProjectId("p-a".into()),
    });
    suggest_root(&mut m, Some("/srv/code"));
    let op_gen = m.op_gen;
    m.apply(SeedEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::CommittedOnly {}, 0)),
    });
    let tid = TransferId("tr-seed-clean".into());
    m.apply(SeedEvent::Confirm {
        transfer_id: tid.clone(),
    });
    let op_gen = m.op_gen;
    let manifest = sample_manifest("tr-seed-clean", "tip1", "h1", 64);
    m.apply(SeedEvent::BundlePrepared {
        op_gen,
        result: Ok((
            Box::new(sample_record("tr-seed-clean", "p-a", None)),
            manifest,
        )),
    });
    let op_gen = m.op_gen;
    m.apply(SeedEvent::RemotePairingConfirmed {
        op_gen,
        result: Ok(RepoPairing {
            pairing_id: "pair-tmp".into(),
            source_store_id: "store-local".into(),
            source_project_id: ProjectId("p-a".into()),
            dest_store_id: "store-remote".into(),
            dest_channel: "stable".into(),
            dest_project_id: seed_placeholder_project(&tid),
            dest_main_root: "/srv/code/ledger".into(),
            dest_common_git_dir: None,
            origin_url: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }),
    });
    let op_gen = m.op_gen;
    let fail_effects = m.apply(SeedEvent::StageBegan {
        op_gen,
        result: Err("disk full".into()),
    });
    assert!(fail_effects.iter().any(|e| matches!(
        e,
        Effect::ActRemote {
            action: Action::Transfer { action },
            ..
        } if matches!(action.as_ref(), TransferAction::DeletePairing { pairing_id } if pairing_id == "pair-tmp")
    )));
}

#[test]
fn use_current_files_pairing_toggle_stale_drop_and_preview_changed() {
    let (mut m, init_effects) = UseCurrentFilesMachine::new(launch_ctx(
        Some("git@github.com:me/ledger.git"),
        "Fix parser",
    ));
    assert!(matches!(
        init_effects.as_slice(),
        [Effect::FetchLocal { .. }]
    ));

    // No existing pairing -> queries SuggestPairings on remote.
    let op_gen = m.op_gen;
    let effects = m.apply(UseCurrentFilesEvent::PairingsLoaded {
        op_gen,
        result: Ok(Vec::new()),
    });
    assert!(matches!(effects.as_slice(), [Effect::FetchRemote { .. }]));

    // Ambiguous suggestions require explicit user selection.
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::SuggestionsLoaded {
        op_gen,
        result: Ok((
            vec![
                PairingSuggestion {
                    project_id: ProjectId("r1".into()),
                    root: "/srv/a".into(),
                    origin_url: None,
                },
                PairingSuggestion {
                    project_id: ProjectId("r2".into()),
                    root: "/srv/b".into(),
                    origin_url: None,
                },
            ],
            true,
        )),
    });
    assert!(matches!(
        &m.state,
        UseCurrentFilesState::ResolvingPairing {
            status: PairingStatus::Suggestions { ambiguous: true, items },
            ..
        } if items.len() == 2
    ));

    // User picks one -> confirms pairing -> loads preview & remote branches.
    m.apply(UseCurrentFilesEvent::ConfirmSuggestion {
        project: ProjectId("r2".into()),
        root: "/srv/b".into(),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PairingConfirmed {
        op_gen,
        result: Ok(RepoPairing {
            pairing_id: "pair-1".into(),
            source_store_id: "store-local".into(),
            source_project_id: ProjectId("p-local".into()),
            dest_store_id: "store-remote".into(),
            dest_channel: "stable".into(),
            dest_project_id: ProjectId("r2".into()),
            dest_main_root: "/srv/b".into(),
            dest_common_git_dir: None,
            origin_url: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }),
    });

    // Late working-tree preview after toggling CommittedOnly is dropped.
    let working_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::ToggleCommittedOnly(true));
    let committed_gen = m.op_gen;
    assert_ne!(working_gen, committed_gen);
    m.apply(UseCurrentFilesEvent::PreviewReady {
        op_gen: committed_gen,
        result: Ok(sample_preview(
            "head-c",
            TransferMode::CommittedOnly {},
            200,
        )),
    });
    m.apply(UseCurrentFilesEvent::PreviewReady {
        op_gen: working_gen,
        result: Ok(sample_preview("head-w", TransferMode::WorkingTree {}, 999)),
    });
    match &m.state {
        UseCurrentFilesState::Previewing {
            preview: super::machine::Load::Ready(p),
            mode,
            ..
        } => {
            assert_eq!(*mode, TransferMode::CommittedOnly {});
            assert_eq!(p.token.head, "head-c");
            assert_eq!(p.sensitive_paths, vec![".env.local".to_owned()]);
        }
        other => panic!("unexpected state: {other:?}"),
    }

    // Existing remote branch blocks Send until edited to a unique branch.
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::RemoteBranchesReady {
        op_gen,
        result: Ok(vec!["main".into(), "taken".into()]),
    });
    m.apply(UseCurrentFilesEvent::SetBranch("taken".into()));
    assert!(!m.can_send());
    m.apply(UseCurrentFilesEvent::SetBranch("feat/csv-run2".into()));
    assert!(m.can_send());

    // Empty prompt blocks Send.
    m.apply(UseCurrentFilesEvent::SetPrompt("   ".into()));
    assert!(!m.can_send());
    m.apply(UseCurrentFilesEvent::SetPrompt("Fix parser".into()));
    assert!(m.can_send());
    assert_eq!(publishing_notice(0), None);
    assert!(
        publishing_notice(1)
            .unwrap()
            .contains(" 1 commit you haven't pushed")
    );

    // PreviewChanged on PrepareOutgoing bounces cleanly back to Previewing with
    // notice while preserving cached remote branch collision checks and trust_setup.
    assert!(matches!(
        m.state,
        UseCurrentFilesState::Previewing {
            trust_setup: false,
            ..
        }
    ));
    let req_id = LaunchRequestId(chasm_client::new_action_id());
    let send_effects = m.apply(UseCurrentFilesEvent::Send {
        transfer_id: TransferId("tr-1".into()),
        request_id: req_id,
    });
    assert!(matches!(
        send_effects.as_slice(),
        [Effect::ListLocalCandidateCommits { .. }]
    ));
    let op_gen = m.op_gen;
    let cand_effects = m.apply(UseCurrentFilesEvent::CandidateCommitsReady {
        op_gen,
        candidates: vec!["base111".into()],
    });
    assert!(matches!(
        cand_effects.as_slice(),
        [Effect::FetchRemote {
            query: chasm_protocol::TransferFetch::CommonCommits { .. },
            ..
        }]
    ));
    let op_gen = m.op_gen;
    let prep_effects = m.apply(UseCurrentFilesEvent::CommonCommitsReady {
        op_gen,
        result: Ok(vec!["base111".into()]),
    });
    match prep_effects.as_slice() {
        [
            Effect::ActLocal {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::PrepareOutgoing {
                candidate_bases, ..
            } => assert_eq!(candidate_bases, &vec!["base111".to_owned()]),
            other => panic!("expected PrepareOutgoing, got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }
    let op_gen = m.op_gen;
    let effects = m.apply(UseCurrentFilesEvent::BundlePrepared {
        op_gen,
        result: Err(TransferFailure::PreviewChanged(
            "PreviewChanged: working tree changed since preview".into(),
        )),
    });
    assert!(matches!(effects.as_slice(), [Effect::FetchLocal { .. }]));
    assert!(matches!(
        &m.state,
        UseCurrentFilesState::Previewing {
            stale_error: Some(msg),
            trust_setup: false,
            ..
        } if msg == "The files changed meanwhile. Check them, then send them."
    ));
    m.apply(UseCurrentFilesEvent::SetBranch("taken".into()));
    assert!(!m.can_send());
    m.apply(UseCurrentFilesEvent::SetBranch("feat/csv-run2".into()));

    // Retry succeeds and preserves exact request_id through SubmitRemoteLaunch.
    // Default trust_setup must remain false unless explicitly toggled on.
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview(
            "head-c2",
            TransferMode::CommittedOnly {},
            200,
        )),
    });
    let req_id_2 = LaunchRequestId(chasm_client::new_action_id());
    m.apply(UseCurrentFilesEvent::Send {
        transfer_id: TransferId("tr-2".into()),
        request_id: req_id_2,
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::CandidateCommitsReady {
        op_gen,
        candidates: vec!["base222".into()],
    });
    let op_gen = m.op_gen;
    // CommonCommits error falls back cleanly to empty candidate_bases (full seed).
    let fallback_effects = m.apply(UseCurrentFilesEvent::CommonCommitsReady {
        op_gen,
        result: Err("unsupported".into()),
    });
    match fallback_effects.as_slice() {
        [
            Effect::ActLocal {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::PrepareOutgoing {
                candidate_bases, ..
            } => assert!(candidate_bases.is_empty()),
            other => panic!("expected PrepareOutgoing, got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }
    let op_gen = m.op_gen;
    let manifest = sample_manifest("tr-2", "tip-c2", "head-c2", 200);
    m.apply(UseCurrentFilesEvent::BundlePrepared {
        op_gen,
        result: Ok((Box::new(sample_record("tr-2", "p-local", None)), manifest)),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::StageBegan {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::UploadFinished {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    let effects = m.apply(UseCurrentFilesEvent::Imported {
        op_gen,
        result: Ok(()),
    });
    match effects.as_slice() {
        [
            Effect::SubmitRemoteLaunch { launch, origin, .. },
            Effect::Close,
        ] => {
            assert_eq!(launch.request_id, req_id_2);
            assert_eq!(launch.snapshot.as_deref(), Some("tr-2"));
            assert!(!launch.trust_setup, "trust_setup must default to false");
            assert_eq!(origin.departure_tip.as_deref(), Some("tip-c2"));
        }
        other => panic!("unexpected effects: {other:?}"),
    }
}

#[test]
fn use_current_files_sends_trust_setup_only_after_explicit_opt_in() {
    // Attachments alone are enough to start with, and go along.
    let report = chasm_model::Attachment::File {
        path: "/mac/report.pdf".into(),
        bytes: 9,
        origin: None,
    };
    let mut ctx = launch_ctx(None, "");
    ctx.attachments = vec![report.clone()];
    let (mut m, _) = UseCurrentFilesMachine::new(ctx);
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PairingsLoaded {
        op_gen,
        result: Ok(vec![RepoPairing {
            pairing_id: "pair-1".into(),
            source_store_id: "store-local".into(),
            source_project_id: ProjectId("p-local".into()),
            dest_store_id: "store-remote".into(),
            dest_channel: "stable".into(),
            dest_project_id: ProjectId("r1".into()),
            dest_main_root: "/srv/r1".into(),
            dest_common_git_dir: None,
            origin_url: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }]),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::WorkingTree {}, 100)),
    });
    m.apply(UseCurrentFilesEvent::RemoteBranchesReady {
        op_gen,
        result: Ok(vec!["main".into()]),
    });
    assert!(matches!(
        m.state,
        UseCurrentFilesState::Previewing {
            trust_setup: false,
            ..
        }
    ));
    m.apply(UseCurrentFilesEvent::ToggleTrustSetup(true));
    // Survives mode toggle and refresh.
    m.apply(UseCurrentFilesEvent::ToggleCommittedOnly(true));
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::CommittedOnly {}, 100)),
    });
    assert!(matches!(
        m.state,
        UseCurrentFilesState::Previewing {
            trust_setup: true,
            ..
        }
    ));
    m.apply(UseCurrentFilesEvent::Send {
        transfer_id: TransferId("tr-trust".into()),
        request_id: LaunchRequestId(chasm_client::new_action_id()),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::CandidateCommitsReady {
        op_gen,
        candidates: Vec::new(),
    });
    let op_gen = m.op_gen;
    let manifest = sample_manifest("tr-trust", "tip-t", "h1", 100);
    m.apply(UseCurrentFilesEvent::BundlePrepared {
        op_gen,
        result: Ok((
            Box::new(sample_record("tr-trust", "p-local", None)),
            manifest,
        )),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::StageBegan {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::UploadFinished {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    let effects = m.apply(UseCurrentFilesEvent::Imported {
        op_gen,
        result: Ok(()),
    });
    match effects.as_slice() {
        [Effect::SubmitRemoteLaunch { launch, .. }, Effect::Close] => {
            assert_eq!(launch.attachments, [report]);
            assert!(launch.trust_setup);
        }
        other => panic!("unexpected effects: {other:?}"),
    }
}

#[test]
fn bring_back_defaults_safely_when_working_and_uses_returns_ref() {
    let ctx = BringBackContext {
        remote_agent_working: true,
        ..return_ctx()
    };
    let (mut m, _) = BringBackMachine::new(ctx);
    assert!(matches!(
        &m.state,
        BringBackState::Inspecting {
            mode: TransferMode::CommittedOnly {},
            branch,
            ..
        } if branch.name == "feat/csv-review"
    ));

    // Colliding local review branch is deduplicated automatically.
    let op_gen = m.op_gen;
    m.apply(BringBackEvent::LocalBranchesReady {
        op_gen,
        result: Ok(vec!["feat/csv-review".into()]),
    });
    assert!(matches!(
        &m.state,
        BringBackState::Inspecting { branch, .. } if branch.name == "feat/csv-review-2"
    ));

    let op_gen = m.op_gen;
    m.apply(BringBackEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview(
            "rem-head",
            TransferMode::CommittedOnly {},
            400,
        )),
    });
    assert!(m.can_confirm());

    let effects = m.apply(BringBackEvent::Confirm {
        transfer_id: TransferId("tr-ret".into()),
    });
    assert!(matches!(effects.as_slice(), [Effect::ActRemote { .. }]));

    let op_gen = m.op_gen;
    let manifest = sample_manifest("tr-ret", "rem-tip", "rem-head", 400);
    m.apply(BringBackEvent::Prepared {
        op_gen,
        result: Ok((Box::new(sample_record("tr-ret", "r-proj", None)), manifest)),
    });
    let op_gen = m.op_gen;
    m.apply(BringBackEvent::StageBegan {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    let effects = m.apply(BringBackEvent::DownloadFinished {
        op_gen,
        result: Ok(()),
    });
    match effects.as_slice() {
        [
            Effect::ActLocal {
                action: Action::Transfer { action },
                ..
            },
        ] => match action.as_ref() {
            TransferAction::ImportStaged { expected_ref, .. } => {
                assert_eq!(expected_ref, &format!("{RETURNS_REF_PREFIX}tr-ret"));
            }
            other => panic!("expected ImportStaged, got {other:?}"),
        },
        other => panic!("unexpected effects: {other:?}"),
    }

    let op_gen = m.op_gen;
    m.apply(BringBackEvent::Imported {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    let effects = m.apply(BringBackEvent::WorktreeCreated {
        op_gen,
        result: Ok(sample_record(
            "tr-ret",
            "l-proj",
            Some("/mac/wt/csv-review-2"),
        )),
    });
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::RecordOrigin {
            host: HostId::Local,
            origin,
            ..
        } if origin.departure_tip.as_deref() == Some("dep-oid")
    )));
}

#[test]
fn transfer_origin_store_persists_settles_and_handles_corrupt_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transfer-origins.json");
    let remote = HostId::Remote(sid());
    let req_id = LaunchRequestId(chasm_client::new_action_id());
    let wt = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/srv/wt".into(),
    };
    let origin = TransferOrigin {
        transfer_id: TransferId("tr-1".into()),
        departure_transfer_id: None,
        departure_tip: Some("deadbeef".into()),
        local_project: Some(ProjectId("local-p".into())),
        local_branch: Some("main".into()),
        local_head_at_departure: Some("cafebabe".into()),
        return_transport_tip: Some("wip12345".into()),
    };

    let mut store = TransferOriginStore::load(path.clone());
    store.record_pending_launch(req_id, &remote, origin.clone());

    let mut reloaded = TransferOriginStore::load(path.clone());
    assert!(reloaded.settle_launch(req_id, &remote, &wt));
    assert_eq!(reloaded.get(&remote, &wt), Some(&origin));

    let mut after_remove = TransferOriginStore::load(path.clone());
    after_remove.remove_host(&remote);
    assert_eq!(after_remove.get(&remote, &wt), None);

    // A file that can't be parsed is kept aside, and what comes after it is
    // saved as usual.
    fs::write(&path, "{not valid json").unwrap();
    let mut degraded = TransferOriginStore::load(path.clone());
    assert_eq!(degraded.get(&remote, &wt), None);
    degraded.record(&remote, &wt, origin.clone());
    assert_eq!(
        fs::read_to_string(dir.path().join("transfer-origins.json.corrupt")).unwrap(),
        "{not valid json"
    );
    assert_eq!(
        TransferOriginStore::load(path).get(&remote, &wt),
        Some(&origin)
    );
}

#[cfg(unix)]
#[test]
fn an_origins_file_that_cannot_be_read_is_not_overwritten() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transfer-origins.json");
    let saved = r#"{"version":1,"entries":[],"pending_launches":[]}"#;
    fs::write(&path, saved).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();

    let mut store = TransferOriginStore::load(path.clone());
    let origin = TransferOrigin {
        transfer_id: TransferId("tr-1".into()),
        departure_transfer_id: None,
        departure_tip: None,
        local_project: None,
        local_branch: None,
        local_head_at_departure: None,
        return_transport_tip: None,
    };
    let wt = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/srv/wt".into(),
    };
    store.record(&HostId::Local, &wt, origin.clone());
    assert_eq!(store.get(&HostId::Local, &wt), Some(&origin));

    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), saved);
}

#[test]
fn read_local_origin_url_handles_regular_and_linked_worktrees() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    let linked = dir.path().join("linked");
    fs::create_dir_all(main.join(".git")).unwrap();
    fs::write(
        main.join(".git/config"),
        "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:org/repo.git\n",
    )
    .unwrap();
    assert_eq!(
        read_local_origin_url(&main).as_deref(),
        Some("github.com/org/repo")
    );

    let wt_git = main.join(".git/worktrees/linked");
    fs::create_dir_all(&wt_git).unwrap();
    fs::write(wt_git.join("commondir"), "../..\n").unwrap();
    fs::create_dir_all(&linked).unwrap();
    fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", wt_git.display()),
    )
    .unwrap();
    assert_eq!(
        read_local_origin_url(&linked).as_deref(),
        Some("github.com/org/repo")
    );
    // Embedded HTTPS credentials must be stripped before leaving the Mac.
    assert_eq!(
        normalize_origin_url("https://user:secret-token@github.com/Org/Repo.git").as_deref(),
        Some("github.com/Org/Repo")
    );
}

#[test]
fn branch_helpers_enforce_uniqueness_and_validity() {
    let existing = vec!["feat-review".to_owned(), "feat-review-2".to_owned()];
    assert_eq!(
        unique_branch_name("feat", "review", &existing),
        "feat-review-3"
    );
    assert!(validate_destination_branch("feat-review", &existing).is_some());
    assert!(validate_destination_branch("bad..name", &existing).is_some());
    assert!(validate_destination_branch("good-branch", &existing).is_none());
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.org")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.org")
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

struct CheckoutSnapshot {
    branch: String,
    head: String,
    status: String,
    staged: String,
    unstaged: String,
    untracked_content: Option<String>,
}

fn snapshot_checkout(dir: &Path) -> CheckoutSnapshot {
    CheckoutSnapshot {
        branch: git(dir, &["branch", "--show-current"]),
        head: git(dir, &["rev-parse", "HEAD"]),
        status: git(dir, &["status", "--porcelain=v1"]),
        staged: git(dir, &["diff", "--cached"]),
        unstaged: git(dir, &["diff"]),
        untracked_content: fs::read_to_string(dir.join("note.txt")).ok(),
    }
}

/// Exercises the four required return & `Since departure` scenarios against
/// real temporary Git repositories, asserting the original local checkout's
/// branch, HEAD, index, diffs, and untracked files remain completely untouched.
#[test]
fn return_scenarios_leave_original_local_checkout_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let mac = tmp.path().join("mac");
    let srv = tmp.path().join("srv");
    fs::create_dir_all(&mac).unwrap();
    git(&mac, &["init", "-q", "-b", "main"]);
    fs::write(mac.join("parser.rs"), "line1\n").unwrap();
    git(&mac, &["add", "."]);
    git(&mac, &["commit", "-qm", "base"]);

    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--no-local",
            mac.to_str().unwrap(),
            srv.to_str().unwrap(),
        ],
    );
    let dep_tip = git(&mac, &["rev-parse", "HEAD"]);

    // (a) Concurrent local edits: staged + unstaged + untracked in original checkout.
    fs::write(mac.join("parser.rs"), "line1\nstaged\n").unwrap();
    git(&mac, &["add", "parser.rs"]);
    fs::write(mac.join("parser.rs"), "line1\nstaged\nunstaged\n").unwrap();
    fs::write(mac.join("note.txt"), "local scratch\n").unwrap();
    let before = snapshot_checkout(&mac);

    // (b) Unchanged remote tip -> diff since departure is empty.
    let srv_tip_unchanged = git(&srv, &["rev-parse", "HEAD"]);
    assert_eq!(
        git(
            &srv,
            &["diff", "--name-status", &dep_tip, &srv_tip_unchanged]
        ),
        ""
    );

    // (c) Rebased remote branch -> endpoint tree comparison reflects only worker change.
    git(&srv, &["checkout", "-qb", "worker-rebased"]);
    fs::write(srv.join("worker.rs"), "pub fn ok() {}\n").unwrap();
    git(&srv, &["add", "worker.rs"]);
    git(&srv, &["commit", "-qm", "worker commit"]);
    let srv_tip_rebased = git(&srv, &["rev-parse", "HEAD"]);
    let bundle = tmp.path().join("return.bundle");
    git(
        &srv,
        &[
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "worker-rebased",
        ],
    );
    git(
        &mac,
        &[
            "fetch",
            "-q",
            bundle.to_str().unwrap(),
            "refs/heads/worker-rebased:refs/chasm/returns/r1",
        ],
    );
    let review_wt = tmp.path().join("mac-review");
    git(
        &mac,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "worker-rebased-review",
            review_wt.to_str().unwrap(),
            "refs/chasm/returns/r1",
        ],
    );
    assert_eq!(
        git(&mac, &["diff", "--name-status", &dep_tip, &srv_tip_rebased]),
        "A\tworker.rs"
    );

    // (d) Dirty remote return materialized as uncommitted changes in a NEW review worktree.
    let dirty_wt = tmp.path().join("mac-dirty-review");
    git(
        &mac,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "worker-dirty-review",
            dirty_wt.to_str().unwrap(),
            "refs/chasm/returns/r1",
        ],
    );
    fs::write(dirty_wt.join("dirty.rs"), "// uncommitted from server\n").unwrap();
    assert!(!mac.join("dirty.rs").exists());

    // Original local checkout is completely untouched across all four cases.
    let after = snapshot_checkout(&mac);
    assert_eq!(before.branch, after.branch);
    assert_eq!(before.head, after.head);
    assert_eq!(before.status, after.status);
    assert_eq!(before.staged, after.staged);
    assert_eq!(before.unstaged, after.unstaged);
    assert_eq!(before.untracked_content, after.untracked_content);
}

#[test]
fn ambiguous_saved_pairings_require_explicit_selection() {
    let (mut m, _) = UseCurrentFilesMachine::new(launch_ctx(None, "Fix parser"));
    let op_gen = m.op_gen;
    let mk = |id: &str, dest: &str, root: &str| RepoPairing {
        pairing_id: id.into(),
        source_store_id: "store-local".into(),
        source_project_id: ProjectId("p-local".into()),
        dest_store_id: "store-remote".into(),
        dest_channel: "stable".into(),
        dest_project_id: ProjectId(dest.into()),
        dest_main_root: root.into(),
        dest_common_git_dir: None,
        origin_url: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    m.apply(UseCurrentFilesEvent::PairingsLoaded {
        op_gen,
        result: Ok(vec![mk("p1", "r1", "/srv/a"), mk("p2", "r2", "/srv/b")]),
    });
    assert!(matches!(
        &m.state,
        UseCurrentFilesState::ResolvingPairing {
            status: PairingStatus::Suggestions {
                ambiguous: true,
                items
            },
            ..
        } if items.len() == 2
    ));
}

#[test]
fn bring_back_latches_uncommitted_toggle_when_switched_to_committed_only() {
    let ctx = BringBackContext {
        server_id: sid(),
        host_name: "build".into(),
        dest_store_id: "store-remote".into(),
        dest_channel: "stable".into(),
        remote_project: ProjectId("r-proj".into()),
        remote_worktree: WorktreeRef {
            project: ProjectId("r-proj".into()),
            path: "/srv/ledger-csv".into(),
        },
        remote_branch: Some("feat/csv".into()),
        remote_agent_working: false,
        local_project: Some(ProjectId("l-proj".into())),
        local_project_name: "ledger".into(),
        local_projects: Vec::new(),
        origin: None,
        base: Some("main".into()),
    };
    let (mut m, _) = BringBackMachine::new(ctx);
    let op_gen = m.op_gen;
    m.apply(BringBackEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview(
            "rem-head",
            TransferMode::WorkingTree {},
            160,
        )),
    });
    assert!(m.had_uncommitted);
    // The commits it lists are those since the base, whatever is included.
    let effects = m.apply(BringBackEvent::ToggleIncludeUncommitted(false));
    let asked = effects.iter().any(|e| {
        matches!(e, Effect::FetchRemote {
            query: chasm_protocol::TransferFetch::Preview { base: Some(base), .. },
            ..
        } if base == "main")
    });
    assert!(asked, "{effects:?}");
    let op_gen = m.op_gen;
    m.apply(BringBackEvent::PreviewReady {
        op_gen,
        result: Ok(TransferPreview {
            tracked_changes: 0,
            deletions: 0,
            untracked_count: 0,
            ..sample_preview("rem-head", TransferMode::CommittedOnly {}, 0)
        }),
    });
    // Still latched so user can re-enable uncommitted edits without reopening.
    assert!(m.had_uncommitted);
}

#[test]
fn bring_back_never_auto_pairs_unrelated_repos_with_same_display_name() {
    let local_projects = vec![
        LocalGitProject {
            project: ProjectId("p-a".into()),
            name: "ledger".into(),
            main_root: "/Users/me/personal/ledger".into(),
            main_branch: Some("main".into()),
        },
        LocalGitProject {
            project: ProjectId("p-b".into()),
            name: "ledger".into(),
            main_root: "/Users/me/work/ledger".into(),
            main_branch: Some("main".into()),
        },
    ];
    let ctx = BringBackContext {
        server_id: sid(),
        host_name: "build".into(),
        dest_store_id: "store-remote".into(),
        dest_channel: "stable".into(),
        remote_project: ProjectId("r-ledger".into()),
        remote_worktree: WorktreeRef {
            project: ProjectId("r-ledger".into()),
            path: "/srv/ledger-feat".into(),
        },
        remote_branch: Some("feat".into()),
        remote_agent_working: false,
        local_project: None,
        local_project_name: String::new(),
        local_projects: local_projects.clone(),
        origin: None,
        base: Some("main".into()),
    };
    let (mut m, init_effects) = BringBackMachine::new(ctx);
    assert!(matches!(
        m.state,
        BringBackState::PickingLocalRepo {
            pairings_loading: true,
            ..
        }
    ));
    assert!(matches!(
        init_effects.as_slice(),
        [Effect::FetchLocal {
            query: chasm_protocol::TransferFetch::ListPairings { .. },
            ..
        }]
    ));
    // Zero confirmed pairings -> stay in picker listing BOTH repos with full paths.
    let op_gen = m.op_gen;
    let effects = m.apply(BringBackEvent::PairingsLoaded {
        op_gen,
        result: Ok(Vec::new()),
    });
    assert!(effects.is_empty());
    assert!(matches!(
        m.state,
        BringBackState::PickingLocalRepo {
            pairings_loading: false,
            ..
        }
    ));
    assert_eq!(m.filtered_projects().len(), 2);
    assert!(m.ctx.local_project.is_none());

    // Explicit selection opens Inspecting for that exact project.
    let effects = m.apply(BringBackEvent::SelectLocalRepo {
        project: ProjectId("p-b".into()),
    });
    assert_eq!(m.ctx.local_project, Some(ProjectId("p-b".into())));
    assert!(matches!(m.state, BringBackState::Inspecting { .. }));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::FetchLocalBranches { project, .. } if project.0 == "p-b"
    )));

    // Unique confirmed pairing resolves automatically without showing picker.
    let ctx2 = BringBackContext {
        server_id: sid(),
        host_name: "build".into(),
        dest_store_id: "store-remote".into(),
        dest_channel: "stable".into(),
        remote_project: ProjectId("r-ledger".into()),
        remote_worktree: WorktreeRef {
            project: ProjectId("r-ledger".into()),
            path: "/srv/ledger-feat".into(),
        },
        remote_branch: Some("feat".into()),
        remote_agent_working: false,
        local_project: None,
        local_project_name: String::new(),
        local_projects,
        origin: None,
        base: Some("main".into()),
    };
    let (mut m2, _) = BringBackMachine::new(ctx2);
    let op_gen = m2.op_gen;
    m2.apply(BringBackEvent::PairingsLoaded {
        op_gen,
        result: Ok(vec![RepoPairing {
            pairing_id: "pair-exact".into(),
            source_store_id: "store-local".into(),
            source_project_id: ProjectId("p-a".into()),
            dest_store_id: "store-remote".into(),
            dest_channel: "stable".into(),
            dest_project_id: ProjectId("r-ledger".into()),
            dest_main_root: "/srv/ledger".into(),
            dest_common_git_dir: None,
            origin_url: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }]),
    });
    assert_eq!(m2.ctx.local_project, Some(ProjectId("p-a".into())));
    assert!(matches!(m2.state, BringBackState::Inspecting { .. }));
}

#[gpui::test]
fn transfer_sheet_escape_closes_without_reentry_panic(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
    });
    let closed = std::rc::Rc::new(std::cell::Cell::new(false));
    let closed_c = closed.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        super::TransferSheet::new_seed(seed_ctx(), dir.path().to_path_buf(), window, cx)
    });
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &super::TransferSheetEvent, _| {
            if matches!(event, super::TransferSheetEvent::Close) {
                closed_c.set(true);
            }
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(closed.get());
}

#[gpui::test]
fn seed_sheet_fills_its_field_with_the_suggestion_until_edited(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        super::TransferSheet::new_seed(seed_ctx(), dir.path().to_path_buf(), window, cx)
    });
    // Enter takes the only project left, not one of several.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |sheet, cx| assert_eq!(sheet.primary_text(cx), ""));
    // A filter typed first must not count as an edited destination.
    cx.simulate_input("me/code");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let suggest = |cx: &mut gpui::VisualTestContext, root: &str| {
        view.update(cx, |sheet, cx| sheet.suggest_seed_root(root, cx));
        cx.run_until_parked();
        view.read_with(cx, |sheet, cx| sheet.primary_text(cx))
    };
    assert_eq!(suggest(cx, "/home/dev"), "/home/dev/ledger");
    // The field reporting the suggestion doesn't count as an edit either.
    assert_eq!(suggest(cx, "/srv/code"), "/srv/code/ledger");
    cx.simulate_input("-2");
    cx.run_until_parked();
    let edited = view.read_with(cx, |sheet, cx| sheet.primary_text(cx));
    assert_ne!(edited, "/srv/code/ledger");
    assert_eq!(suggest(cx, "/home/dev"), edited);
}

/// Files that weren't committed when sent are a commit when they come back.
/// Alone they are nothing new; with an agent's work they count.
#[test]
fn files_sent_uncommitted_are_nothing_new_by_themselves() {
    let (m, _) = BringBackMachine::new(return_ctx());
    let mut preview = sample_preview("dep-oid", TransferMode::WorkingTree {}, 0);
    preview.committed = Some(chasm_protocol::TransferCommits {
        commits: 1,
        files: Vec::new(),
        omitted_files: 0,
        sent_files: true,
    });
    assert!(!m.nothing_new(&preview));
    preview.files.clear();
    assert!(m.nothing_new(&preview));
    preview.token.head = "later".into();
    assert!(!m.nothing_new(&preview));
}

/// What a server couldn't answer while it was away is asked again once it is
/// back, with why the last try failed still there.
#[gpui::test]
fn a_sheet_goes_on_once_its_server_is_back(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let registry = cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
        crate::hosts::HostRegistry::init_offline(cx)
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let dir = dir.path().to_path_buf();
        super::TransferSheet::new_bring_back(return_ctx(), dir, window, cx)
    });
    let sheet = |cx: &mut gpui::VisualTestContext,
                 change: &mut dyn FnMut(&mut BringBackMachine)| {
        view.update(cx, |sheet, cx| sheet.with_bring_back(change, cx));
        cx.run_until_parked();
    };
    sheet(cx, &mut |m| {
        return_ready(m);
        m.apply(BringBackEvent::Confirm {
            transfer_id: TransferId("tr-1".into()),
        });
        let op_gen = m.op_gen;
        m.apply(BringBackEvent::Prepared {
            op_gen,
            result: Err(TransferFailure::Transport("lost".into())),
        });
        let op_gen = m.op_gen;
        m.apply(BringBackEvent::PreviewReady {
            op_gen,
            result: Err("lost".into()),
        });
    });
    let mut asked = 0;
    sheet(cx, &mut |m| asked = m.op_gen);
    let back = |cx: &mut gpui::VisualTestContext, id: &str| {
        let host = HostId::Remote(ServerId::parse(id).unwrap());
        registry.update(cx, |_, cx| {
            cx.emit(crate::hosts::HostChange::Reconnected {
                host,
                connection: 2,
            });
        });
        cx.run_until_parked();
    };
    back(cx, "another");
    sheet(cx, &mut |m| assert_eq!(m.op_gen, asked));
    back(cx, "srv-build");
    sheet(cx, &mut |m| {
        assert_eq!(m.op_gen, asked + 1);
        assert!(matches!(
            &m.state,
            BringBackState::Inspecting { error: Some(why), .. } if why == "lost"
        ));
    });
    // A preview that is there already isn't taken away.
    sheet(cx, &mut return_ready);
    back(cx, "srv-build");
    sheet(cx, &mut |m| assert_eq!(m.op_gen, asked + 1));

    let (mut m, _) = UseCurrentFilesMachine::new(launch_ctx(None, "Fix it"));
    preview_ready(&mut m);
    assert!(m.server_back().is_empty());
    let UseCurrentFilesState::Previewing { branch, .. } = &mut m.state else {
        panic!("{:?}", m.state);
    };
    branch.existing = super::machine::Load::Failed("lost".into());
    assert!(!m.can_send());
    assert!(matches!(
        m.server_back().as_slice(),
        [Effect::FetchRemoteBranches { .. }]
    ));
}

/// Files to use on a server that lacks their project say which one to copy.
#[gpui::test]
fn a_copy_for_current_files_starts_at_their_project(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
    });
    let mut launch = launch_ctx(None, "Fix it");
    launch.local_project = ProjectId("p-b".into());
    let ctx = SeedContext {
        continuation: Some(Box::new(launch)),
        ..seed_ctx()
    };
    let (view, cx) = cx.add_window_view(|window, cx| {
        super::TransferSheet::new_seed(ctx, dir.path().to_path_buf(), window, cx)
    });
    view.update(cx, |sheet, cx| {
        sheet.with_seed(
            |m| {
                assert!(matches!(
                    &m.state,
                    SeedState::Confirming { repo, .. } if repo.project.0 == "p-b"
                ))
            },
            cx,
        )
    });
}

#[test]
fn a_project_whose_folder_is_gone_is_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let project = |id: &str, root: &Path| {
        let row = serde_json::json!({
            "Project": {"id": id, "name": id, "root": root.to_str().unwrap()}
        });
        serde_json::from_value::<chasm_protocol::Row>(row).unwrap()
    };
    let rows = [
        project("gone", &dir.path().join("gone")),
        project("here", dir.path()),
    ];
    let offered = super::local_git_projects(rows.iter());
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].name, "here");
}

/// What is typed in the prompt goes on after what came from the chat, and
/// back to the chat when the sheet closes without sending.
#[gpui::test]
fn a_prompt_not_sent_goes_back_to_its_chat(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let registry = cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
        crate::hosts::HostRegistry::init_offline(cx)
    });
    let session: chasm_model::SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T007".parse().unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut ctx = launch_ctx(None, "Fix it");
        ctx.origin_session = Some(session);
        super::TransferSheet::new_use_current_files(ctx, dir.path().to_path_buf(), window, cx)
    });
    view.update(cx, |sheet, cx| {
        sheet.with_use_current_files(preview_ready, cx)
    });
    cx.run_until_parked();
    cx.simulate_input(" today");
    cx.simulate_click(gpui::point(gpui::px(2.), gpui::px(2.)), Default::default());
    cx.run_until_parked();
    let actions = registry.read_with(cx, |r, _| r.local().actions().clone());
    let kept = actions.read_with(cx, |a, _| a.draft(session).map(|d| d.text().to_owned()));
    assert_eq!(kept.as_deref(), Some("Fix it today"));
}

/// A copy that fails goes back to its form with the reason and the folder,
/// drops what it left on the server, and goes again as another transfer.
/// One the server has already only does the failed step again.
#[gpui::test]
fn a_failed_copy_can_be_tried_again_or_closed(cx: &mut gpui::TestAppContext) {
    let mut m = seed_confirming();
    m.apply(SeedEvent::SetDestPath("/srv/code/mine".into()));
    let start = |m: &mut SeedMachine, id: &str| {
        let op_gen = m.op_gen;
        m.apply(SeedEvent::PreviewReady {
            op_gen,
            result: Ok(sample_preview("h1", TransferMode::CommittedOnly {}, 0)),
        });
        m.apply(SeedEvent::Confirm {
            transfer_id: TransferId(id.into()),
        });
        let op_gen = m.op_gen;
        m.apply(SeedEvent::BundlePrepared {
            op_gen,
            result: Ok((
                Box::new(sample_record(id, "p-a", None)),
                sample_manifest(id, "tip1", "h1", 64),
            )),
        });
        let op_gen = m.op_gen;
        m.apply(SeedEvent::RemotePairingConfirmed {
            op_gen,
            result: Ok(paired()),
        });
    };
    start(&mut m, "tr-1");
    let op_gen = m.op_gen;
    let effects = m.apply(SeedEvent::StageBegan {
        op_gen,
        result: Err("There isn't enough space on build.".into()),
    });
    assert_eq!(dest(&m).0, "/srv/code/mine");
    assert!(matches!(
        &m.state,
        SeedState::Confirming { error: Some(e), .. } if e.contains("enough space")
    ));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::ActRemote { action: Action::Transfer { action }, .. }
            if matches!(action.as_ref(), TransferAction::Cancel { transfer_id } if transfer_id.0 == "tr-1")
    )));

    start(&mut m, "tr-2");
    for step in 0..3 {
        let op_gen = m.op_gen;
        let record = Box::new(sample_record("tr-2", "p-remote", Some("/srv/code/mine")));
        m.apply(match step {
            0 => SeedEvent::StageBegan {
                op_gen,
                result: Ok(()),
            },
            1 => SeedEvent::UploadFinished {
                op_gen,
                result: Ok(()),
            },
            _ => SeedEvent::Imported {
                op_gen,
                result: Ok(record),
            },
        });
    }
    let op_gen = m.op_gen;
    m.apply(SeedEvent::Finalized {
        op_gen,
        result: Err("The copy didn't work.\nbusy".into()),
    });
    let effects = m.clone().apply(SeedEvent::Retry);
    assert!(matches!(
        effects.as_slice(),
        [Effect::ActRemote { purpose: ActionPurpose::Finalize, action: Action::Transfer { action }, .. }]
            if matches!(action.as_ref(), TransferAction::ReserveAndSetup { transfer_id, .. } if transfer_id.0 == "tr-2")
    ));

    // Without a field to type in, Esc still closes the sheet.
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        super::TransferSheet::new_seed(seed_ctx(), dir.path().to_path_buf(), window, cx)
    });
    let closed = std::rc::Rc::new(std::cell::Cell::new(false));
    let closed_c = closed.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &super::TransferSheetEvent, _| {
            if matches!(event, super::TransferSheetEvent::Close) {
                closed_c.set(true);
            }
        })
    });
    view.update(cx, |sheet, cx| sheet.with_seed(|seed| *seed = m, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(closed.get());
}

fn paired() -> RepoPairing {
    RepoPairing {
        pairing_id: "pair-1".into(),
        source_store_id: "store-local".into(),
        source_project_id: ProjectId("p-local".into()),
        dest_store_id: "store-remote".into(),
        dest_channel: "stable".into(),
        dest_project_id: ProjectId("r1".into()),
        dest_main_root: "/srv/r1".into(),
        dest_common_git_dir: None,
        origin_url: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    }
}

/// Takes `m` to where files can be sent.
fn preview_ready(m: &mut UseCurrentFilesMachine) {
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PairingsLoaded {
        op_gen,
        result: Ok(vec![paired()]),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::WorkingTree {}, 100)),
    });
    m.apply(UseCurrentFilesEvent::RemoteBranchesReady {
        op_gen,
        result: Ok(vec!["main".into()]),
    });
}

/// Why a try to send or bring back failed stays until something is typed:
/// the branch field being filled again as the sheet comes back is no edit.
#[gpui::test]
fn why_a_transfer_failed_stays_until_something_is_typed(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
    });
    let (view, vcx) = cx.add_window_view(|window, cx| {
        let ctx = launch_ctx(None, "Fix it");
        super::TransferSheet::new_use_current_files(ctx, dir.path().to_path_buf(), window, cx)
    });
    let sheet = |vcx: &mut gpui::VisualTestContext,
                 change: &dyn Fn(&mut UseCurrentFilesMachine)| {
        view.update(vcx, |sheet, cx| sheet.with_use_current_files(change, cx));
        vcx.run_until_parked();
    };
    sheet(vcx, &preview_ready);
    sheet(vcx, &|m| {
        m.apply(UseCurrentFilesEvent::Send {
            transfer_id: TransferId("tr-1".into()),
            request_id: LaunchRequestId(chasm_client::new_action_id()),
        });
        let op_gen = m.op_gen;
        m.apply(UseCurrentFilesEvent::CandidateCommitsReady {
            op_gen,
            candidates: Vec::new(),
        });
    });
    sheet(vcx, &|m| {
        let op_gen = m.op_gen;
        m.apply(UseCurrentFilesEvent::BundlePrepared {
            op_gen,
            result: Err(TransferFailure::Transport("the disk is full".into())),
        });
    });
    let why = |vcx: &mut gpui::VisualTestContext| {
        view.update(vcx, |sheet, cx| {
            let mut why = false;
            sheet.with_use_current_files(
                |m| match &m.state {
                    UseCurrentFilesState::Previewing { error, .. } => why = error.is_some(),
                    other => panic!("not back at the preview: {other:?}"),
                },
                cx,
            );
            why
        })
    };
    assert!(why(vcx));
    vcx.simulate_input("!");
    vcx.run_until_parked();
    assert!(!why(vcx));

    let (view, vcx) = cx.add_window_view(|window, cx| {
        let dir = dir.path().to_path_buf();
        super::TransferSheet::new_bring_back(return_ctx(), dir, window, cx)
    });
    let sheet = |vcx: &mut gpui::VisualTestContext, change: &dyn Fn(&mut BringBackMachine)| {
        view.update(vcx, |sheet, cx| sheet.with_bring_back(change, cx));
        vcx.run_until_parked();
    };
    sheet(vcx, &return_ready);
    sheet(vcx, &|m| {
        m.apply(BringBackEvent::Confirm {
            transfer_id: TransferId("tr-2".into()),
        });
    });
    sheet(vcx, &|m| {
        let op_gen = m.op_gen;
        m.apply(BringBackEvent::Prepared {
            op_gen,
            result: Err(TransferFailure::PreviewChanged("HEAD changed".into())),
        });
    });
    let why = |vcx: &mut gpui::VisualTestContext| {
        view.update(vcx, |sheet, cx| {
            let mut why = false;
            sheet.with_bring_back(
                |m| match &m.state {
                    BringBackState::Inspecting { error, .. } => why = error.is_some(),
                    other => panic!("not back at the preview: {other:?}"),
                },
                cx,
            );
            why
        })
    };
    assert!(why(vcx));
    vcx.simulate_input("x");
    vcx.run_until_parked();
    assert!(!why(vcx));
}

/// The sheet before sending files from a chat with nothing typed: a click
/// in the prompt's box types there, and Tab goes between the fields.
#[gpui::test]
fn use_current_files_sheet_takes_a_prompt(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        super::sheet::init(cx);
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let ctx = launch_ctx(None, "");
        super::TransferSheet::new_use_current_files(ctx, dir.path().to_path_buf(), window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1400.)));
    view.update(cx, |sheet, cx| {
        sheet.with_use_current_files(preview_ready, cx);
    });
    cx.run_until_parked();
    let fields = |cx: &mut gpui::VisualTestContext| {
        view.update(cx, |sheet, cx| {
            let (mut prompt, mut sendable) = (String::new(), false);
            sheet.with_use_current_files(
                |m| {
                    if let UseCurrentFilesState::Previewing { prompt: p, .. } = &m.state {
                        prompt = p.clone();
                    }
                    sendable = m.can_send();
                },
                cx,
            );
            (sheet.primary_text(cx), prompt, sendable)
        })
    };
    let (branch, prompt, sendable) = fields(cx);
    assert_eq!((prompt.as_str(), sendable), ("", false));

    // The prompt has the focus as the fields come, and says so.
    cx.simulate_input("Do");
    cx.run_until_parked();
    assert_eq!(fields(cx).1, "Do");
    cx.simulate_keystrokes("backspace backspace");

    // Near the box's edge, not on a line of text.
    let bounds = cx.debug_bounds("transfer-prompt").unwrap();
    let corner = bounds.bottom_right() - gpui::point(gpui::px(4.), gpui::px(4.));
    cx.simulate_click(corner, gpui::Modifiers::default());
    cx.simulate_input("Fix it");
    cx.run_until_parked();
    assert_eq!(fields(cx), (branch.clone(), "Fix it".to_owned(), true));

    // Enter breaks the line in the prompt only.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(fields(cx).1, "Fix it\n");
    cx.simulate_keystrokes("backspace");

    cx.simulate_keystrokes("tab");
    cx.simulate_input("x");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("!");
    cx.run_until_parked();
    let (other, prompt, _) = fields(cx);
    assert_eq!(prompt, "Fix it!");
    assert_eq!(other.replace('x', ""), branch.replace('x', ""));
    assert_ne!(other, branch);

    // In a window too low for all of it, the buttons are in view.
    let low = gpui::size(gpui::px(1000.), gpui::px(320.));
    cx.simulate_resize(low);
    cx.run_until_parked();
    let panel = cx.debug_bounds("sheet-panel").unwrap();
    let foot = cx.debug_bounds("transfer-foot").unwrap();
    assert!(panel.bottom() <= low.height, "{panel:?}");
    assert!(foot.bottom() <= panel.bottom(), "{foot:?} in {panel:?}");
    let prompt = cx.debug_bounds("transfer-prompt").unwrap();
    assert!(prompt.top() < foot.top(), "{prompt:?} above {foot:?}");
}

#[test]
fn handle_reply_routes_only_matching_action_purpose() {
    let mut seed = SeedMachine::new(seed_ctx());
    seed.apply(SeedEvent::SelectRepo {
        project: ProjectId("p-a".into()),
    });
    suggest_root(&mut seed, Some("/srv/code"));
    let op_gen = seed.op_gen;
    seed.apply(SeedEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::CommittedOnly {}, 0)),
    });
    let tid = TransferId("tr-purpose".into());
    let effects = seed.apply(SeedEvent::Confirm {
        transfer_id: tid.clone(),
    });
    assert!(matches!(
        effects.as_slice(),
        [Effect::ActLocal {
            purpose: ActionPurpose::Prepare,
            ..
        }]
    ));
    let op_gen = seed.op_gen;
    // Wrong purpose (e.g. DeletePairing or ConfirmLocalPairing) is ignored.
    let ignored = seed.handle_reply(RunnerReply::ActionCompleted {
        op_gen,
        purpose: ActionPurpose::Discard,
        result: Ok(ActionOutcome::Empty),
    });
    assert!(ignored.is_empty());
    assert!(matches!(
        &seed.state,
        SeedState::Running { phase, .. } if phase.stage() == SeedStage::PreparingBundle
    ));
    // Correct purpose advances to RegisteringDestination with ConfirmRemotePairing.
    let manifest = sample_manifest("tr-purpose", "tip1", "h1", 64);
    let next = seed.handle_reply(RunnerReply::ActionCompleted {
        op_gen,
        purpose: ActionPurpose::Prepare,
        result: Ok(ActionOutcome::Prepared {
            record: Box::new(sample_record("tr-purpose", "p-a", None)),
            manifest,
        }),
    });
    assert!(matches!(
        next.as_slice(),
        [Effect::ActRemote {
            purpose: ActionPurpose::ConfirmRemotePairing,
            ..
        }]
    ));
    assert!(matches!(
        &seed.state,
        SeedState::Running { phase, .. } if phase.stage() == SeedStage::RegisteringDestination
    ));
}

#[test]
fn ordinary_send_cancel_preserves_existing_pairings() {
    let (mut m, _) = UseCurrentFilesMachine::new(launch_ctx(None, "Fix parser"));
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PairingsLoaded {
        op_gen,
        result: Ok(vec![RepoPairing {
            pairing_id: "pair-existing".into(),
            source_store_id: "store-local".into(),
            source_project_id: ProjectId("p-local".into()),
            dest_store_id: "store-remote".into(),
            dest_channel: "stable".into(),
            dest_project_id: ProjectId("r1".into()),
            dest_main_root: "/srv/r1".into(),
            dest_common_git_dir: None,
            origin_url: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }]),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PreviewReady {
        op_gen,
        result: Ok(sample_preview("h1", TransferMode::WorkingTree {}, 100)),
    });
    m.apply(UseCurrentFilesEvent::RemoteBranchesReady {
        op_gen,
        result: Ok(vec!["main".into()]),
    });
    m.apply(UseCurrentFilesEvent::Send {
        transfer_id: TransferId("tr-cancel-send".into()),
        request_id: LaunchRequestId(chasm_client::new_action_id()),
    });
    let effects = m.apply(UseCurrentFilesEvent::Cancel);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CancelTransfer { .. }))
    );
    assert!(effects.iter().any(|e| matches!(e, Effect::Close)));
    assert!(!effects.iter().any(|e| matches!(
        e,
        Effect::ActLocal {
            purpose: ActionPurpose::Discard,
            ..
        } | Effect::ActRemote {
            purpose: ActionPurpose::Discard,
            ..
        }
    )));
}

/// A launch tried again goes by itself with the files the user already saw,
/// and asks once they differ.
#[test]
fn files_sent_again_go_unless_they_changed() {
    use crate::remote_launch::{CurrentFiles, LaunchPlace};
    let mode = TransferMode::CommittedOnly {};
    let files = |branch: &str| CurrentFiles {
        token: sample_token("head-1", mode),
        branch: branch.into(),
        trust_setup: true,
    };
    let pairing = |project: &str| RepoPairing {
        pairing_id: format!("pair-{project}"),
        source_store_id: "store-local".into(),
        source_project_id: ProjectId("p-local".into()),
        dest_store_id: "store-remote".into(),
        dest_channel: "stable".into(),
        dest_project_id: ProjectId(project.into()),
        dest_main_root: format!("/srv/{project}"),
        dest_common_git_dir: None,
        origin_url: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    let checked = |branch: &str, head: &str, existing: &[&str]| {
        let mut ctx = launch_ctx(None, "Fix parser");
        ctx.again = Some((ProjectId("r2".into()), files(branch)));
        let (mut m, _) = UseCurrentFilesMachine::new(ctx);
        let op_gen = m.op_gen;
        m.apply(UseCurrentFilesEvent::PairingsLoaded {
            op_gen,
            result: Ok(vec![pairing("r1"), pairing("r2")]),
        });
        let op_gen = m.op_gen;
        m.apply(UseCurrentFilesEvent::PreviewReady {
            op_gen,
            result: Ok(sample_preview(head, mode, 200)),
        });
        assert!(!m.sends_again());
        m.apply(UseCurrentFilesEvent::RemoteBranchesReady {
            op_gen,
            result: Ok(existing.iter().map(|b| (*b).to_owned()).collect()),
        });
        m
    };

    let mut m = checked("csv", "head-1", &["main"]);
    assert!(m.checking_again() && m.sends_again());
    assert!(matches!(
        &m.state,
        UseCurrentFilesState::Previewing { dest_project, trust_setup: true, branch, .. }
            if dest_project.0 == "r2" && branch.name == "csv"
    ));
    m.apply(UseCurrentFilesEvent::Send {
        transfer_id: TransferId("tr-1".into()),
        request_id: LaunchRequestId(chasm_client::new_action_id()),
    });
    // What fails on the way is the user's to send, not tried forever.
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::CandidateCommitsReady {
        op_gen,
        candidates: Vec::new(),
    });
    let op_gen = m.op_gen;
    let prepared = |m: &mut UseCurrentFilesMachine, op_gen| {
        let manifest = sample_manifest("tr-1", "tip", "head-1", 200);
        m.apply(UseCurrentFilesEvent::BundlePrepared {
            op_gen,
            result: Ok((Box::new(sample_record("tr-1", "p-local", None)), manifest)),
        })
    };
    let mut failed = m.clone();
    failed.apply(UseCurrentFilesEvent::BundlePrepared {
        op_gen,
        result: Err(TransferFailure::Rejected("disk full".into())),
    });
    assert!(!failed.checking_again() && !failed.sends_again());
    // The launch says what was chosen, for the next try.
    prepared(&mut m, op_gen);
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::StageBegan {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::UploadFinished {
        op_gen,
        result: Ok(()),
    });
    let op_gen = m.op_gen;
    let effects = m.apply(UseCurrentFilesEvent::Imported {
        op_gen,
        result: Ok(()),
    });
    let [Effect::SubmitRemoteLaunch { choice, .. }, Effect::Close] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    let choice = choice.as_ref().unwrap();
    assert_eq!(choice.project.0, "r2");
    assert_eq!(choice.place, LaunchPlace::CurrentFiles(files("csv")));

    // Changed files are shown first.
    let m = checked("csv", "head-2", &["main"]);
    assert!(!m.checking_again() && !m.sends_again() && m.can_send());
    assert!(matches!(
        &m.state,
        UseCurrentFilesState::Previewing { stale_error: Some(why), .. }
            if why.contains("changed since the last try")
    ));
    // So is anything to be sent to another project than before.
    let mut ctx = launch_ctx(None, "Fix parser");
    ctx.again = Some((ProjectId("gone".into()), files("csv")));
    let (mut m, _) = UseCurrentFilesMachine::new(ctx);
    let op_gen = m.op_gen;
    m.apply(UseCurrentFilesEvent::PairingsLoaded {
        op_gen,
        result: Ok(vec![pairing("r1")]),
    });
    assert!(!m.checking_again());
    assert!(matches!(
        &m.state,
        UseCurrentFilesState::Previewing {
            trust_setup: false,
            ..
        }
    ));
    // The branch the failed launch left there isn't in the way.
    let m = checked("csv", "head-2", &["main", "csv"]);
    assert!(!m.checking_again());
    assert!(matches!(
        &m.state,
        UseCurrentFilesState::Previewing { branch, .. } if branch.name == "csv-2"
    ));
    for (branch, next) in [("csv", "csv-2"), ("feat/csv-remote", "feat/csv-remote-2")] {
        let m = checked(branch, "head-1", &["main", branch]);
        assert!(m.sends_again());
        assert!(matches!(
            &m.state,
            UseCurrentFilesState::Previewing { branch, .. } if branch.name == next
        ));
    }
}
