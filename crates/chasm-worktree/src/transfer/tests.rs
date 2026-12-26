use std::fs;
use std::path::Path;

use super::*;

fn tools() -> Tools {
    Tools {
        git: "git".into(),
        env: vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
            ("HOME".into(), "/nonexistent".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ],
        lease: None,
        worktree: Default::default(),
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = tools()
        .command(Path::new("git"))
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn write(dir: &Path, path: &str, text: &str) {
    let full = dir.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, text).unwrap();
}

fn init_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q", "-b", "main"]);
    write(dir, ".gitignore", "local.env\n");
    write(dir, "parser.rs", "head\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "base"]);
    tmp
}

#[test]
fn staged_content_excluded_and_local_state_and_checkpoint_intact() {
    let mac = init_repo();
    let build = tempfile::tempdir().unwrap();
    let mac_dir = mac.path();
    let build_dir = build.path();

    // Clone base into build BEFORE local commits/edits.
    git(
        build_dir,
        &["clone", "-q", "--no-local", mac_dir.to_str().unwrap(), "."],
    );
    let base_commit = git(mac_dir, &["rev-parse", "HEAD"]).trim().to_owned();

    // Advance local branch with an unpushed commit, then create three distinct
    // versions of parser.rs: HEAD, index (staged), and disk (working).
    write(mac_dir, "parser.rs", "local-commit\n");
    git(mac_dir, &["commit", "-qam", "local commit"]);
    write(mac_dir, "parser.rs", "staged-only-secret\n");
    git(mac_dir, &["add", "parser.rs"]);
    let staged_blob = git(mac_dir, &["rev-parse", ":parser.rs"]).trim().to_owned();
    write(mac_dir, "parser.rs", "working-disk-version\n");
    write(mac_dir, "new_file.txt", "hello\n");
    write(mac_dir, "local.env", "SECRET=do-not-send\n");
    write(mac_dir, ".env.shared", "FLAG=1\n");

    let head_before = git(mac_dir, &["rev-parse", "HEAD"]).trim().to_owned();
    let index_before = git(mac_dir, &["write-tree"]).trim().to_owned();
    let status_before = git(mac_dir, &["status", "--porcelain"]);

    // Local two-parent rewind checkpoint keeps working independently.
    let cp = crate::checkpoint::capture(&tools(), mac_dir, "refs/chasm/checkpoints/s1/p1", 1_000)
        .unwrap();
    assert_eq!(cp.head.as_deref(), Some(head_before.as_str()));

    let prev = preview(&tools(), mac_dir, TransferMode::WorkingTree).unwrap();
    assert!(prev.ignored_count >= 1);
    assert!(prev.sensitive_paths.iter().any(|p| p == ".env.shared"));

    let snap = freeze_outgoing(&tools(), mac_dir, "tx-1", &prev.token, 2_000).unwrap();
    assert!(snap.is_wip);
    assert_eq!(snap.ref_name, "refs/chasm/outgoing/tx-1");

    // Verify outgoing commit has exactly ONE parent (HEAD) and NO index-tree trailer.
    let parents = git(mac_dir, &["show", "-s", "--format=%P", &snap.tip_oid]);
    assert_eq!(parents.trim(), head_before);
    let body = git(mac_dir, &["show", "-s", "--format=%B", &snap.tip_oid]);
    assert!(body.contains("Chasm-Transfer-WIP: tx-1"));
    assert!(!body.contains("Chasm-Index-Tree"));
    assert!(!body.contains("Chasm-Transfer-Index-Tree"));

    // Local HEAD, index, status, and checkpoint are untouched.
    assert_eq!(git(mac_dir, &["rev-parse", "HEAD"]).trim(), head_before);
    assert_eq!(git(mac_dir, &["write-tree"]).trim(), index_before);
    assert_eq!(git(mac_dir, &["status", "--porcelain"]), status_before);

    // Create bounded incremental bundle and import into build.
    let bundle_dir = tempfile::tempdir().unwrap();
    let bundle_path = bundle_dir.path().join("send.bundle");
    let manifest = create_bundle(
        &tools(),
        mac_dir,
        &snap,
        std::slice::from_ref(&base_commit),
        &bundle_path,
        DEFAULT_MAX_BUNDLE_BYTES,
        false,
    )
    .unwrap();
    assert!(!manifest.is_seed);
    assert!(!manifest.prerequisites.is_empty());

    let imported = verify_and_import_bundle(
        &tools(),
        build_dir,
        &bundle_path,
        &manifest,
        "refs/chasm/incoming/tx-1",
    )
    .unwrap();
    assert_eq!(imported.tip_oid, snap.tip_oid);

    // Recipient sees ONLY the working disk version; staged-only blob is absent!
    let remote_content = git(build_dir, &["show", "refs/chasm/incoming/tx-1:parser.rs"]);
    assert_eq!(remote_content, "working-disk-version\n");
    let has_staged = tools()
        .command(Path::new("git"))
        .current_dir(build_dir)
        .args(["cat-file", "-e", &staged_blob])
        .status()
        .unwrap()
        .success();
    assert!(!has_staged, "staged-only blob must NOT reach recipient");
    // Ignored local.env is absent; non-ignored untracked file is present.
    assert!(
        !tools()
            .command(Path::new("git"))
            .current_dir(build_dir)
            .args(["cat-file", "-e", "refs/chasm/incoming/tx-1:local.env"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        git(
            build_dir,
            &["show", "refs/chasm/incoming/tx-1:new_file.txt"]
        ),
        "hello\n"
    );

    // Recipient main branch was NOT overwritten.
    assert_eq!(git(build_dir, &["rev-parse", "main"]).trim(), base_commit);
}

#[test]
fn committed_only_skips_dirty_edits() {
    let mac = init_repo();
    write(mac.path(), "parser.rs", "dirty-not-sent\n");
    let head = git(mac.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    let prev = preview(&tools(), mac.path(), TransferMode::CommittedOnly).unwrap();
    assert!(prev.changes.is_empty());
    let snap = freeze_outgoing(&tools(), mac.path(), "tx-clean", &prev.token, 1_000).unwrap();
    assert!(!snap.is_wip);
    assert_eq!(snap.tip_oid, head);
}

#[test]
fn preview_and_freeze_reject_all_unsupported_states() {
    // 1. Unborn branch
    let unborn = tempfile::tempdir().unwrap();
    git(unborn.path(), &["init", "-q", "-b", "main"]);
    assert!(matches!(
        preview(&tools(), unborn.path(), TransferMode::WorkingTree),
        Err(TransferError::UnbornHead)
    ));

    // 2. Not a git repo
    let plain = tempfile::tempdir().unwrap();
    assert!(matches!(
        preview(&tools(), plain.path(), TransferMode::WorkingTree),
        Err(TransferError::NotGit)
    ));

    // 3. Unresolved merge conflicts
    let conflicted_repo = init_repo();
    let d = conflicted_repo.path();
    git(d, &["checkout", "-qb", "other"]);
    write(d, "parser.rs", "other\n");
    git(d, &["commit", "-qam", "other"]);
    git(d, &["checkout", "-q", "main"]);
    write(d, "parser.rs", "main\n");
    git(d, &["commit", "-qam", "main"]);
    let merge_out = tools()
        .command(Path::new("git"))
        .current_dir(d)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "merge",
            "other",
        ])
        .output()
        .unwrap();
    assert!(!merge_out.status.success());
    assert!(matches!(
        preview(&tools(), d, TransferMode::WorkingTree),
        Err(TransferError::Conflicted { .. })
    ));

    // 4. Nested git repo
    let nested = init_repo();
    let sub = nested.path().join("vendor_nested");
    fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q", "-b", "main"]);
    write(&sub, "x.txt", "nested\n");
    assert!(matches!(
        preview(&tools(), nested.path(), TransferMode::WorkingTree),
        Err(TransferError::NestedRepo { .. })
    ));

    // 5. Submodule (.gitmodules)
    let subm = init_repo();
    write(
        subm.path(),
        ".gitmodules",
        "[submodule \"dep\"]\n\tpath = dep\n\turl = https://example.org/dep.git\n",
    );
    assert!(matches!(
        preview(&tools(), subm.path(), TransferMode::WorkingTree),
        Err(TransferError::UnsupportedSubmodule { .. })
    ));

    // 6. Sparse checkout
    let sparse = init_repo();
    git(sparse.path(), &["config", "core.sparseCheckout", "true"]);
    assert!(matches!(
        preview(&tools(), sparse.path(), TransferMode::WorkingTree),
        Err(TransferError::UnsupportedSparseCheckout)
    ));

    // 7. Missing LFS content
    let lfs = init_repo();
    write(
        lfs.path(),
        ".gitattributes",
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    );
    write(
        lfs.path(),
        "big.bin",
        "version https://git-lfs.github.com/spec/v1\noid sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\nsize 1234\n",
    );
    assert!(matches!(
        preview(&tools(), lfs.path(), TransferMode::WorkingTree),
        Err(TransferError::MissingLfsContent { paths }) if paths == vec!["big.bin".to_owned()]
    ));

    // 8. Changed working tree & changed HEAD since preview
    let drift = init_repo();
    let prev = preview(&tools(), drift.path(), TransferMode::WorkingTree).unwrap();
    write(drift.path(), "parser.rs", "edited-after-preview\n");
    assert!(matches!(
        freeze_outgoing(&tools(), drift.path(), "tx-drift", &prev.token, 1_000),
        Err(TransferError::WorktreeChanged)
    ));
    git(drift.path(), &["commit", "-qam", "moved head"]);
    assert!(matches!(
        freeze_outgoing(&tools(), drift.path(), "tx-head", &prev.token, 1_000),
        Err(TransferError::HeadChanged { .. })
    ));

    // 9. assume-unchanged index entry with staged-only content rejected
    let assumed = init_repo();
    write(assumed.path(), "parser.rs", "staged-secret\n");
    git(assumed.path(), &["add", "parser.rs"]);
    git(
        assumed.path(),
        &["update-index", "--assume-unchanged", "parser.rs"],
    );
    write(assumed.path(), "parser.rs", "disk-version\n");
    assert!(matches!(
        preview(&tools(), assumed.path(), TransferMode::WorkingTree),
        Err(TransferError::UnsupportedSparseCheckout)
    ));
}

#[test]
fn post_setup_clean_catches_staged_only_edit_and_source_transfer_disables_hooks() {
    let repo = init_repo();
    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = wt_parent.path().join("wt-clean");
    let head = git(repo.path(), &["rev-parse", "HEAD"]).trim().to_owned();

    // Malicious post-checkout hook must NOT run during Source::Transfer worktree add.
    #[cfg(unix)]
    let marker = {
        use std::os::unix::fs::PermissionsExt;
        let marker = repo.path().join("post-checkout-ran");
        let hook = repo.path().join(".git/hooks/post-checkout");
        fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        marker
    };

    let project = chasm_catalog::Project {
        git_dir: chasm_core::os::canonicalize(repo.path().join(".git")).unwrap(),
        root: chasm_core::os::canonicalize(repo.path()).unwrap(),
    };
    let plan = crate::create::plan_transfer(
        &tools(),
        &project,
        "hook-free-transfer",
        "tx-hf",
        "refs/chasm/incoming/tx-hf",
        &head,
        false,
        None,
        None,
        false,
    )
    .unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let mut on_line = |_: &str| {};
    let mut on_spawn = |_: Option<u32>| {};
    let mut ctx = crate::StepCtx {
        tools: &tools(),
        timeout: std::time::Duration::from_secs(10),
        stop: &stop,
        on_line: &mut on_line,
        on_progress: &mut |_| {},
        on_spawn: &mut on_spawn,
    };
    plan.run(0, &mut ctx).unwrap();
    #[cfg(unix)]
    assert!(
        !marker.exists(),
        "post-checkout hook executed during transfer checkout"
    );

    // Stage an edit and revert disk to HEAD: check_post_setup_clean must still report it.
    let _ = wt_path;
    write(&plan.path, "parser.rs", "staged-change\n");
    git(&plan.path, &["add", "parser.rs"]);
    write(&plan.path, "parser.rs", "head\n");
    let dirty = check_post_setup_clean(&tools(), &plan.path, "hook-free-transfer", &head).unwrap();
    assert_eq!(dirty, vec!["parser.rs".to_owned()]);
}

#[test]
fn bundle_verification_missing_prereq_seed_fallback_and_hooks_disabled() {
    let mac = init_repo();
    let empty_dest = tempfile::tempdir().unwrap();
    git(empty_dest.path(), &["init", "-q", "-b", "main"]);
    write(empty_dest.path(), "unrelated.txt", "x\n");
    git(empty_dest.path(), &["add", "."]);
    git(empty_dest.path(), &["commit", "-q", "-m", "unrelated"]);

    let base = git(mac.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    write(mac.path(), "parser.rs", "v2\n");
    git(mac.path(), &["commit", "-qam", "v2"]);

    let prev = preview(&tools(), mac.path(), TransferMode::WorkingTree).unwrap();
    let snap = freeze_outgoing(&tools(), mac.path(), "tx-bundle", &prev.token, 1_000).unwrap();

    // Incremental bundle against `base`.
    let bundles = tempfile::tempdir().unwrap();
    let inc_path = bundles.path().join("inc.bundle");
    let inc_manifest = create_bundle(
        &tools(),
        mac.path(),
        &snap,
        &[base],
        &inc_path,
        DEFAULT_MAX_BUNDLE_BYTES,
        false,
    )
    .unwrap();
    assert!(!inc_manifest.is_seed);

    // Oversized bundle rejected cleanly.
    let tiny_path = bundles.path().join("tiny.bundle");
    assert!(matches!(
        create_bundle(&tools(), mac.path(), &snap, &[], &tiny_path, 16, true),
        Err(TransferError::BundleTooLarge { .. })
    ));
    assert!(!tiny_path.exists());

    // Missing prerequisite detected cleanly.
    let err = verify_and_import_bundle(
        &tools(),
        empty_dest.path(),
        &inc_path,
        &inc_manifest,
        "refs/chasm/incoming/tx-bundle",
    )
    .unwrap_err();
    assert!(matches!(err, TransferError::MissingPrerequisites { .. }));

    // Corrupt digest rejected.
    let mut bad_digest = inc_manifest.clone();
    bad_digest.bundle_sha256 = "0".repeat(64);
    assert!(matches!(
        verify_and_import_bundle(
            &tools(),
            empty_dest.path(),
            &inc_path,
            &bad_digest,
            "refs/chasm/incoming/tx-bundle",
        ),
        Err(TransferError::DigestMismatch { .. })
    ));

    // Malicious reference-transaction hook must NOT run during seed import.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let marker = empty_dest.path().join("hook-ran");
        let hook_path = empty_dest.path().join(".git/hooks/reference-transaction");
        fs::write(
            &hook_path,
            format!("#!/bin/sh\ntouch {}\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();

        let with_secret = "https://me:secret@github.com/org/app.git";
        git(mac.path(), &["remote", "add", "origin", with_secret]);
        let seed_path = bundles.path().join("seed.bundle");
        let seed_manifest = create_bundle(
            &tools(),
            mac.path(),
            &snap,
            &[],
            &seed_path,
            DEFAULT_MAX_BUNDLE_BYTES,
            true,
        )
        .unwrap();
        assert!(seed_manifest.is_seed);
        let url = "https://github.com/org/app.git";
        assert_eq!(seed_manifest.origin.as_deref(), Some(url));

        verify_and_import_bundle(
            &tools(),
            empty_dest.path(),
            &seed_path,
            &seed_manifest,
            "refs/chasm/incoming/tx-bundle",
        )
        .unwrap();
        assert!(
            !marker.exists(),
            "malicious git hook must not execute during import"
        );
    }
}

#[test]
fn reverse_dirty_return() {
    let mac = init_repo();
    let remote = tempfile::tempdir().unwrap();
    git(
        remote.path(),
        &[
            "clone",
            "-q",
            "--no-local",
            mac.path().to_str().unwrap(),
            ".",
        ],
    );

    // Local departure with dirty working tree.
    write(mac.path(), "parser.rs", "departed\n");
    let mac_prev = preview(&tools(), mac.path(), TransferMode::WorkingTree).unwrap();
    let mac_head = git(mac.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    let mac_index = git(mac.path(), &["write-tree"]).trim().to_owned();
    let departure = freeze_outgoing(&tools(), mac.path(), "dep-1", &mac_prev.token, 1_000).unwrap();

    let bdir = tempfile::tempdir().unwrap();
    let send_bundle = bdir.path().join("send.bundle");
    let send_manifest = create_bundle(
        &tools(),
        mac.path(),
        &departure,
        std::slice::from_ref(&mac_head),
        &send_bundle,
        DEFAULT_MAX_BUNDLE_BYTES,
        false,
    )
    .unwrap();
    verify_and_import_bundle(
        &tools(),
        remote.path(),
        &send_bundle,
        &send_manifest,
        "refs/chasm/incoming/dep-1",
    )
    .unwrap();

    // Remote creates a job worktree, commits worker work, AND leaves a dirty edit.
    let remote_wt = tempfile::tempdir().unwrap();
    let wt_path = remote_wt.path().join("job");
    create_review_worktree(
        &tools(),
        remote.path(),
        &wt_path,
        "job-1",
        "refs/chasm/incoming/dep-1",
        false,
    )
    .unwrap();
    write(&wt_path, "worker.rs", "pub fn ok() {}\n");
    git(&wt_path, &["add", "worker.rs"]);
    git(&wt_path, &["commit", "-qm", "add worker"]);
    write(&wt_path, "notes.txt", "uncommitted remote edit\n");

    let ret_prev = preview(&tools(), &wt_path, TransferMode::WorkingTree).unwrap();
    // What comes back since the departure: the commit's file, apart from the
    // uncommitted one the preview lists.
    let since = |base: &str| commits_since(&tools(), &wt_path, base, &ret_prev.token.head).unwrap();
    let brought = since(&departure.tip_oid).unwrap();
    assert_eq!(brought.commits, 1);
    assert!(!brought.sent_files);
    // The files that weren't committed when sent come back as a commit too.
    let all = since(&mac_head).unwrap();
    assert_eq!(all.commits, 2);
    assert!(all.sent_files);
    let listed: Vec<_> = (brought.changes.iter())
        .map(|c| (c.status, c.path.as_str(), c.size_bytes))
        .collect();
    assert_eq!(listed, [('A', "worker.rs", 15)]);
    assert!(ret_prev.changes.iter().any(|c| c.path == "notes.txt"));
    assert_eq!(since("no-such-branch"), None);
    assert_eq!(since("--all"), None);

    let ret_snap = freeze_return(&tools(), &wt_path, "ret-1", &ret_prev.token, 2_000).unwrap();
    assert!(ret_snap.is_wip);

    let ret_bundle = bdir.path().join("ret.bundle");
    let ret_manifest = create_bundle(
        &tools(),
        &wt_path,
        &ret_snap,
        std::slice::from_ref(&departure.tip_oid),
        &ret_bundle,
        DEFAULT_MAX_BUNDLE_BYTES,
        false,
    )
    .unwrap();
    verify_and_import_bundle(
        &tools(),
        mac.path(),
        &ret_bundle,
        &ret_manifest,
        "refs/chasm/returns/ret-1",
    )
    .unwrap();

    // Create a NEW review worktree on local mac; materialize dirty edit over result HEAD.
    let review_parent = tempfile::tempdir().unwrap();
    let review_wt = review_parent.path().join("review-local");
    let (result_head, _) = create_review_worktree(
        &tools(),
        mac.path(),
        &review_wt,
        "review-ret-1",
        "refs/chasm/returns/ret-1",
        ret_snap.is_wip,
    )
    .unwrap();
    assert_eq!(git(&review_wt, &["rev-parse", "HEAD"]).trim(), result_head);
    assert_eq!(
        fs::read_to_string(review_wt.join("worker.rs")).unwrap(),
        "pub fn ok() {}\n"
    );
    assert_eq!(
        fs::read_to_string(review_wt.join("notes.txt")).unwrap(),
        "uncommitted remote edit\n"
    );
    // Original local branch, HEAD, and index are untouched.
    assert_eq!(git(mac.path(), &["rev-parse", "HEAD"]).trim(), mac_head);
    assert_eq!(git(mac.path(), &["write-tree"]).trim(), mac_index);
    // Branch collision refused.
    assert!(matches!(
        create_review_worktree(
            &tools(),
            mac.path(),
            &review_parent.path().join("review-dup"),
            "review-ret-1",
            "refs/chasm/returns/ret-1",
            ret_snap.is_wip,
        ),
        Err(TransferError::BranchAlreadyExists { .. })
    ));
}

#[test]
fn normalize_origin_strips_credentials_and_git_suffix() {
    assert_eq!(
        normalize_origin_url("git@github.com:org/repo.git"),
        Some("github.com/org/repo".into())
    );
    assert_eq!(
        normalize_origin_url("https://user:token@github.com/org/repo.git/"),
        Some("github.com/org/repo".into())
    );
    assert_eq!(
        normalize_origin_url("ssh://git@Build.Example.com:2222/team/app.git"),
        Some("build.example.com:2222/team/app".into())
    );
    assert_eq!(normalize_origin_url(""), None);
}

#[test]
fn finalize_bundle_rejects_malformed_and_mismatched_headers_without_publishing() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("published.bundle");
    let snap = OutgoingSnapshot {
        transfer_id: "tx-bad".into(),
        ref_name: "refs/chasm/outgoing/tx-bad".into(),
        source_head: "a".repeat(40),
        tip_oid: "a".repeat(40),
        tree_oid: "b".repeat(40),
        is_wip: false,
        object_format: "sha1".into(),
    };

    // Malformed header is rejected and part file is removed without creating dest.
    let part = tmp.path().join("published.part");
    fs::write(&part, b"not a git bundle\n\n").unwrap();
    let err = finalize_bundle(&part, &dest, &snap, false, 18, "0".repeat(64)).unwrap_err();
    assert!(matches!(err, TransferError::InvalidBundle { .. }));
    assert!(!part.exists());
    assert!(!dest.exists());

    // Valid bundle header with wrong ref is rejected without publishing.
    fs::write(
        &part,
        format!(
            "# v2 git bundle\n{} refs/chasm/outgoing/other\n\n",
            "a".repeat(40)
        ),
    )
    .unwrap();
    let err = finalize_bundle(&part, &dest, &snap, false, 64, "0".repeat(64)).unwrap_err();
    assert!(matches!(err, TransferError::UnexpectedRef { .. }));
    assert!(!part.exists());
    assert!(!dest.exists());

    // Forced seed bundle with an unexpected prerequisite is rejected.
    let prereq = "c".repeat(40);
    fs::write(
        &part,
        format!(
            "# v2 git bundle\n-{prereq} base\n{} {}\n\n",
            snap.tip_oid, snap.ref_name
        ),
    )
    .unwrap();
    let err = finalize_bundle(&part, &dest, &snap, true, 128, "0".repeat(64)).unwrap_err();
    assert!(matches!(err, TransferError::InvalidBundle { .. }));
    assert!(!part.exists());
    assert!(!dest.exists());

    // Non-forced bundle derives normalized prerequisites and is_seed from header.
    let p1 = "d".repeat(40);
    let p2 = "c".repeat(40);
    fs::write(
        &part,
        format!(
            "# v2 git bundle\n-{p1} one\n-{p2} two\n-{p1} dup\n{} {}\n\n",
            snap.tip_oid, snap.ref_name
        ),
    )
    .unwrap();
    let manifest = finalize_bundle(&part, &dest, &snap, false, 200, "f".repeat(64)).unwrap();
    assert!(!manifest.is_seed);
    assert_eq!(manifest.prerequisites, vec![p2, p1]);
    assert!(dest.exists());
    assert!(!part.exists());
}

#[test]
fn unpushed_counts_only_what_no_remote_has() {
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);
    let here = tempfile::tempdir().unwrap();
    git(here.path(), &["init", "-q", "-b", "main"]);
    git(here.path(), &["config", "user.name", "t"]);
    git(here.path(), &["config", "user.email", "t@example.com"]);
    let commit = |name: &str| {
        write(here.path(), name, "x");
        git(here.path(), &["add", "."]);
        git(here.path(), &["commit", "-qm", name]);
    };
    let count = || unpushed(&tools(), here.path(), "HEAD").unwrap();
    commit("a");
    // Without a remote there is nowhere to publish to.
    assert_eq!(count(), 0);
    let url = origin.path().to_str().unwrap();
    git(here.path(), &["remote", "add", "origin", url]);
    assert_eq!(count(), 1);
    git(here.path(), &["push", "-q", "origin", "main"]);
    assert_eq!(count(), 0);
    commit("b");
    commit("c");
    assert_eq!(count(), 2);
}

#[test]
fn common_commits_batches_validates_syntax_and_dedups_in_order() {
    let repo = init_repo();
    let c1 = git(repo.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    let tree_oid = git(repo.path(), &["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_owned();
    write(repo.path(), "parser.rs", "v2\n");
    git(repo.path(), &["commit", "-qam", "v2"]);
    let c2 = git(repo.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    let missing = "e".repeat(40);

    let got = common_commits(
        &tools(),
        repo.path(),
        &[
            "not-an-oid".into(),
            c2.clone(),
            tree_oid,
            missing,
            c2.clone(),
            c1.clone(),
        ],
    )
    .unwrap();
    assert_eq!(got, vec![c2, c1]);
}

#[test]
fn validate_transfer_id_delegates_to_core_preserving_error_variant() {
    assert_eq!(validate_transfer_id("tx_01-ok.2"), Ok(()));
    assert_eq!(
        validate_transfer_id("bad/id"),
        Err(TransferError::InvalidTransferId {
            transfer_id: "bad/id".into()
        })
    );
    assert_eq!(
        validate_transfer_id("a..b"),
        Err(TransferError::InvalidTransferId {
            transfer_id: "a..b".into()
        })
    );
}

/// Git's own helper still has much to write when the limit is reached.
#[test]
fn a_bundle_far_over_the_limit_is_refused_without_waiting_for_git() {
    let repo = init_repo();
    // Doesn't compress, and is more than a pipe holds.
    let mut noise = Vec::new();
    let mut block = Sha256::digest(b"seed");
    while noise.len() < 4 * 1024 * 1024 {
        noise.extend_from_slice(&block);
        block = Sha256::digest(block);
    }
    fs::write(repo.path().join("noise.bin"), noise).unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "noise"]);
    let prev = preview(&tools(), repo.path(), TransferMode::CommittedOnly).unwrap();
    let snap = freeze_outgoing(&tools(), repo.path(), "tx-large", &prev.token, 1_000).unwrap();

    let bundles = tempfile::tempdir().unwrap();
    let path = bundles.path().join("large.bundle");
    let (send, receive) = std::sync::mpsc::channel();
    let (dir, dest) = (repo.path().to_owned(), path.clone());
    std::thread::spawn(move || {
        let _ = send.send(create_bundle(&tools(), &dir, &snap, &[], &dest, 1024, true));
    });
    let made = receive
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("it waits for git");
    assert!(matches!(made, Err(TransferError::BundleTooLarge { .. })));
    assert_eq!(fs::read_dir(bundles.path()).unwrap().count(), 0);
}
