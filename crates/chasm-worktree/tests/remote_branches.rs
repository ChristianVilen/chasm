//! Integration tests for D.3: remote child branch inheritance, parent
//! cleanliness/existence checks, sequential worker merges, conflicts, and
//! strict target resolution (never falling back to `main`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use chasm_catalog::{Catalog, Project, Tools};
use chasm_worktree::land::{MergeOptions, MergeRefused};
use chasm_worktree::{CreatePlan, CreateRequest, StepCtx, create, land};

struct Repo {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    tools: Tools,
}

impl Repo {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        fs::create_dir(&root).unwrap();
        let tools = Tools {
            git: "git".into(),
            env: vec![
                ("GIT_AUTHOR_NAME".into(), "Test".into()),
                ("GIT_AUTHOR_EMAIL".into(), "test@example.org".into()),
                ("GIT_COMMITTER_NAME".into(), "Test".into()),
                ("GIT_COMMITTER_EMAIL".into(), "test@example.org".into()),
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
                (
                    "HOME".into(),
                    tmp.path().to_string_lossy().into_owned().into(),
                ),
            ],
            lease: None,
            worktree: Default::default(),
        };
        let repo = Self {
            _tmp: tmp,
            root,
            tools,
        };
        repo.git(&repo.root, &["init", "-q", "-b", "main"]);
        fs::write(repo.root.join("parser.txt"), "base\n").unwrap();
        fs::write(repo.root.join("tests.txt"), "t0\n").unwrap();
        repo.git(&repo.root, &["add", "."]);
        repo.git(&repo.root, &["commit", "-q", "-m", "initial"]);
        repo
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.env_clear()
            .envs(self.tools.env.iter().cloned())
            .current_dir(dir)
            .args(args);
        let out = chasm_core::spawn::output(&mut cmd).unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn project(&self) -> Project {
        Catalog::load(&self.tools, &self.root).unwrap().project
    }

    fn run_plan(&self, plan: &CreatePlan) {
        let stop = AtomicBool::new(false);
        let mut ctx = StepCtx {
            tools: &self.tools,
            timeout: Duration::from_secs(30),
            stop: &stop,
            on_line: &mut |_| {},
            on_progress: &mut |_| {},
            on_spawn: &mut |_| {},
        };
        for i in 0..plan.steps.len() {
            plan.run(i, &mut ctx).unwrap();
        }
    }

    fn create_worktree(
        &self,
        branch: &str,
        base: Option<&str>,
        start: Option<&Path>,
        inherited: Option<&str>,
    ) -> CreatePlan {
        let proj = self.project();
        let start_dir = start.unwrap_or(&self.root);
        let cfg = create::config(&self.tools, &proj, start_dir).unwrap();
        let req = CreateRequest {
            branch: Some(branch),
            generated: None,
            base,
            start,
        };
        let plan =
            create::plan_with_config_and_parent(&self.tools, &proj, &req, cfg, inherited).unwrap();
        self.run_plan(&plan);
        plan
    }
}

#[test]
fn remote_child_inherits_parent_ahead_of_auto_and_merges_two_workers_without_moving_main() {
    let repo = Repo::new();
    let main_before = repo.git(&repo.root, &["rev-parse", "main"]);
    // Configure base_branch: auto so ordinary local sessions branch from main.
    fs::write(
        repo.root.join(".chasm.yaml"),
        "worktree:\n  base_branch: auto\n",
    )
    .unwrap();
    repo.git(&repo.root, &["add", ".chasm.yaml"]);
    repo.git(&repo.root, &["commit", "-q", "-m", "config"]);
    let main_with_cfg = repo.git(&repo.root, &["rev-parse", "main"]);
    assert_ne!(main_before, main_with_cfg);

    // Coordinator starts on `csv-fix`.
    let coord = repo.create_worktree("csv-fix", Some("main"), None, None);
    fs::write(coord.path.join("parser.txt"), "coord-base\n").unwrap();
    repo.git(&coord.path, &["commit", "-q", "-am", "coord commit"]);

    // Unrelated local session (inherited = None) still branches from main (`auto`).
    let local_wt = repo.create_worktree("local-task", None, Some(&coord.path), None);
    assert_eq!(
        repo.git(&local_wt.path, &["rev-parse", "HEAD"]),
        main_with_cfg
    );

    // Remote coordinator spawns two workers: both inherit `csv-fix` ahead of `auto`.
    let parent = create::parent_branch(&repo.tools, &repo.root, &coord.path).unwrap();
    assert_eq!(parent, "csv-fix");
    let w1 = repo.create_worktree("worker-1", None, Some(&coord.path), Some(&parent));
    let w2 = repo.create_worktree("worker-2", None, Some(&coord.path), Some(&parent));
    let coord_tip = repo.git(&coord.path, &["rev-parse", "HEAD"]);
    assert_eq!(repo.git(&w1.path, &["rev-parse", "HEAD"]), coord_tip);
    assert_eq!(repo.git(&w2.path, &["rev-parse", "HEAD"]), coord_tip);

    // Explicit --base overrides inherited parent branch.
    let explicit = repo.create_worktree(
        "explicit-main",
        Some("main"),
        Some(&coord.path),
        Some(&parent),
    );
    assert_eq!(
        repo.git(&explicit.path, &["rev-parse", "HEAD"]),
        main_with_cfg
    );

    // Descendant inherits worker-1's branch.
    let sub_parent = create::parent_branch(&repo.tools, &repo.root, &w1.path).unwrap();
    assert_eq!(sub_parent, "worker-1");
    let sub = repo.create_worktree("sub-worker", None, Some(&w1.path), Some(&sub_parent));
    assert_eq!(
        repo.git(
            &sub.path,
            &["config", "--get", "branch.sub-worker.chasm-parent-branch"]
        ),
        "worker-1"
    );

    // Two sequential worker merges rebase + fast-forward into `csv-fix`; `main` untouched.
    fs::write(w1.path.join("parser.txt"), "worker-1\n").unwrap();
    repo.git(&w1.path, &["commit", "-q", "-am", "w1 parser"]);
    fs::write(w2.path.join("tests.txt"), "worker-2\n").unwrap();
    repo.git(&w2.path, &["commit", "-q", "-am", "w2 tests"]);

    let catalog = Catalog::load(&repo.tools, &repo.root).unwrap();
    let wt1 = catalog
        .worktrees
        .iter()
        .find(|w| w.path == w1.path)
        .unwrap();
    let wt2 = catalog
        .worktrees
        .iter()
        .find(|w| w.path == w2.path)
        .unwrap();
    let stop = AtomicBool::new(false);
    let mut ctx = StepCtx {
        tools: &repo.tools,
        timeout: Duration::from_secs(30),
        stop: &stop,
        on_line: &mut |_| {},
        on_progress: &mut |_| {},
        on_spawn: &mut |_| {},
    };
    let m1 = land::merge(
        &catalog.project,
        wt1,
        &MergeOptions::default(),
        &mut ctx,
        &mut |_| {},
        &mut || Ok(false),
    )
    .unwrap();
    assert_eq!(m1.into, "csv-fix");
    let m2 = land::merge(
        &catalog.project,
        wt2,
        &MergeOptions::default(),
        &mut ctx,
        &mut |_| {},
        &mut || Ok(false),
    )
    .unwrap();
    assert_eq!(m2.into, "csv-fix");
    assert!(m2.rebased);

    assert_eq!(
        fs::read_to_string(coord.path.join("parser.txt")).unwrap(),
        "worker-1\n"
    );
    assert_eq!(
        fs::read_to_string(coord.path.join("tests.txt")).unwrap(),
        "worker-2\n"
    );
    assert_eq!(repo.git(&repo.root, &["rev-parse", "main"]), main_with_cfg);
}

#[test]
fn conflict_dirty_parent_and_missing_parent_fail_cleanly_without_touching_main() {
    let repo = Repo::new();
    let main_tip = repo.git(&repo.root, &["rev-parse", "main"]);
    let coord = repo.create_worktree("csv-fix", Some("main"), None, None);
    let parent = create::parent_branch(&repo.tools, &repo.root, &coord.path).unwrap();

    // Dirty parent refuses worker branching with actionable message.
    fs::write(coord.path.join("parser.txt"), "dirty\n").unwrap();
    let err = create::parent_branch(&repo.tools, &repo.root, &coord.path).unwrap_err();
    assert!(
        err.contains("commit them before sharing with workers"),
        "{err}"
    );
    repo.git(&coord.path, &["checkout", "--", "parser.txt"]);

    // Conflicting worker merge reports MergeRefused::Conflict cleanly.
    let w_a = repo.create_worktree("worker-a", None, Some(&coord.path), Some(&parent));
    let w_b = repo.create_worktree("worker-b", None, Some(&coord.path), Some(&parent));
    fs::write(w_a.path.join("parser.txt"), "from-a\n").unwrap();
    repo.git(&w_a.path, &["commit", "-q", "-am", "a"]);
    fs::write(w_b.path.join("parser.txt"), "from-b\n").unwrap();
    repo.git(&w_b.path, &["commit", "-q", "-am", "b"]);

    let catalog = Catalog::load(&repo.tools, &repo.root).unwrap();
    let wt_a = catalog
        .worktrees
        .iter()
        .find(|w| w.path == w_a.path)
        .unwrap();
    let wt_b = catalog
        .worktrees
        .iter()
        .find(|w| w.path == w_b.path)
        .unwrap();
    let stop = AtomicBool::new(false);
    let mut ctx = StepCtx {
        tools: &repo.tools,
        timeout: Duration::from_secs(30),
        stop: &stop,
        on_line: &mut |_| {},
        on_progress: &mut |_| {},
        on_spawn: &mut |_| {},
    };
    land::merge(
        &catalog.project,
        wt_a,
        &MergeOptions::default(),
        &mut ctx,
        &mut |_| {},
        &mut || Ok(false),
    )
    .unwrap();
    match land::merge(
        &catalog.project,
        wt_b,
        &MergeOptions::default(),
        &mut ctx,
        &mut |_| {},
        &mut || Ok(false),
    ) {
        Err(MergeRefused::Conflict { into, conflicts }) => {
            assert_eq!(into, "csv-fix");
            assert!(
                conflicts.contains(&"parser.txt".to_owned()),
                "{conflicts:?}"
            );
        }
        other => panic!("expected Conflict, got {other:?}"),
    }

    // Dirty parent refuses merge without touching main.
    fs::write(coord.path.join("tests.txt"), "uncommitted\n").unwrap();
    let w_c = repo.create_worktree("worker-c", Some("csv-fix"), Some(&w_a.path), None);
    repo.git(
        &repo.root,
        &[
            "config",
            "--local",
            "branch.worker-c.chasm-parent-branch",
            "csv-fix",
        ],
    );
    fs::write(w_c.path.join("tests.txt"), "c\n").unwrap();
    repo.git(&w_c.path, &["commit", "-q", "-am", "c"]);
    let catalog = Catalog::load(&repo.tools, &repo.root).unwrap();
    let wt_c = catalog
        .worktrees
        .iter()
        .find(|w| w.path == w_c.path)
        .unwrap();
    let err = land::merge(
        &catalog.project,
        wt_c,
        &MergeOptions::default(),
        &mut ctx,
        &mut |_| {},
        &mut || Ok(false),
    )
    .unwrap_err();
    assert!(matches!(err, MergeRefused::Failed(_)), "{err:?}");
    repo.git(&coord.path, &["checkout", "--", "tests.txt"]);

    // Missing/deleted recorded parent refuses merge — NEVER falls back to main.
    repo.git(&coord.path, &["checkout", "--detach", "HEAD"]);
    repo.git(&repo.root, &["branch", "-D", "csv-fix"]);
    let err = land::merge(
        &catalog.project,
        wt_c,
        &MergeOptions::default(),
        &mut ctx,
        &mut |_| {},
        &mut || Ok(false),
    )
    .unwrap_err();
    match err {
        MergeRefused::Failed(step) => {
            assert!(step.message.contains("csv-fix"), "{}", step.message);
            assert!(
                step.message.contains("no longer exists"),
                "{}",
                step.message
            );
        }
        other => panic!("expected Failed on vanished parent, got {other:?}"),
    }
    assert_eq!(repo.git(&repo.root, &["rev-parse", "main"]), main_tip);

    // set_base clears strict chasm-parent-branch so explicit re-targeting works.
    create::set_base(&repo.tools, &repo.root, "worker-c", "main").unwrap();
    assert_eq!(
        land::target_by(&repo.tools, &catalog.project, wt_c, None, None).unwrap(),
        Some(chasm_catalog::Target::Branch("main".to_owned()))
    );
}
