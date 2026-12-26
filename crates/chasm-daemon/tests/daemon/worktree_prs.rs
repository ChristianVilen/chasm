//! Worktrees of pull requests end to end: a real chasmd, a stub `gh`, and
//! a project whose GitHub remotes are bare repositories on disk. git runs
//! through a wrapper that sends github.com fetches and pushes there, so the
//! remotes still name github.com as chasm reads them.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_daemon::publish::pr::GH_BIN_ENV;
use chasm_protocol::{
    ActResult, Action, Checks, Created, FetchBody, FetchError, FetchReq, ProjectId, Rejection,
    WorktreeStage,
};
use chasm_run::session_dir::{self, IN_LOG, InRecord};
use support::app::App;
use support::live::{Live, link_script};
use support::wait_until;

/// Answers `gh api graphql`: the list query with `list.json`, pull
/// request N with `pr-N.json`, else as GitHub does a missing one. Signed
/// out while `signed-out` is beside it.
const GH: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
[ -e "$dir/signed-out" ] && { echo "To get started with GitHub CLI, please run:  gh auth login" >&2; exit 4; }
query="$*"
case "$query" in
  *"search("*) cat "$dir/list.json"; exit 0 ;;
esac
# Lookups by head branch, of which bob's main has pull request 3.
case "$query" in
  *"headRefName:"*)
    out='' sep=''
    for arg; do
      case "$arg" in
        b[0-9]*=*)
          node=''
          [ "${arg#*=}" = main ] && node='{"number":3,"url":"https://github.com/acme/widget/pull/3","state":"OPEN","isDraft":false,"reviewDecision":null,"headRefOid":"0123456789012345678901234567890123456789","baseRefName":"main","headRefName":"main","headRepository":{"nameWithOwner":"bob/widget"},"baseRepository":{"nameWithOwner":"acme/widget"},"statusCheckRollup":{"state":"FAILURE"}}'
          out="$out$sep\"${arg%%=*}\":{\"nodes\":[$node]}" sep=, ;;
      esac
    done
    echo "{\"data\":{\"r0\":{$out},\"r1\":{$out}}}"; exit 0 ;;
esac
n="$(printf '%s' "$query" | sed -n 's/.*pullRequest(number:\([0-9]*\)).*/\1/p')"
if [ -e "$dir/pr-$n.json" ]; then cat "$dir/pr-$n.json"; exit 0; fi
echo '{"data":{"repository":{"pullRequest":null}},"errors":[{"type":"NOT_FOUND","path":["repository","pullRequest"]}]}'
exit 1
"#;

struct Fixture {
    live: Live,
    dir: PathBuf,
    root: PathBuf,
    project: ProjectId,
    _tmp: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn pull(number: u64, head_owner: &str, head_ref: &str) -> String {
    format!(
        r#"{{"data":{{"repository":{{"pullRequest":{{"number":{number},"title":"PR {number}","state":"OPEN","baseRefName":"main","headRefName":"{head_ref}","headRepository":{{"name":"widget","owner":{{"login":"{head_owner}"}}}}}}}}}}}}"#
    )
}

impl Fixture {
    /// acme/widget with `feature` (#1), a `fix` of its own (#4) and
    /// `stale` (#5); its fork bob/widget with `fix` (#2) and a `main` of
    /// its own (#3); the project a clone of acme's, with a local `stale`
    /// that has commits acme's doesn't.
    fn new() -> Self {
        Self::with_scripts(&[])
    }

    /// [`Self::new`], whose agents play `scripts` (see [`Live::new`]).
    fn with_scripts(scripts: &[&str]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let forge = dir.join("forge");
        let seed = dir.join("seed");
        fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "-q", "-b", "main"]);
        fs::write(seed.join("README"), "hello\n").unwrap();
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-q", "-m", "init"]);
        git(&seed, &["checkout", "-q", "-b", "feature"]);
        git(&seed, &["commit", "-q", "--allow-empty", "-m", "feature"]);
        let acme = forge.join("acme/widget.git");
        let bob = forge.join("bob/widget.git");
        for bare in [&acme, &bob] {
            fs::create_dir_all(bare).unwrap();
            git(bare, &["init", "-q", "--bare", "-b", "main"]);
        }
        git(
            &seed,
            &["push", "-q", acme.to_str().unwrap(), "main", "feature"],
        );
        git(&seed, &["checkout", "-q", "-b", "fix", "main"]);
        git(&seed, &["commit", "-q", "--allow-empty", "-m", "fix"]);
        git(&seed, &["push", "-q", bob.to_str().unwrap(), "fix"]);
        git(&seed, &["checkout", "-q", "main"]);
        git(
            &seed,
            &["commit", "-q", "--allow-empty", "-m", "bob's main"],
        );
        git(&seed, &["push", "-q", bob.to_str().unwrap(), "main"]);
        git(&seed, &["checkout", "-q", "-b", "acme-fix", "main~1"]);
        git(
            &seed,
            &["commit", "-q", "--allow-empty", "-m", "acme's fix"],
        );
        git(
            &seed,
            &[
                "push",
                "-q",
                acme.to_str().unwrap(),
                "acme-fix:fix",
                "acme-fix:stale",
            ],
        );

        // git as chasmd runs it, github.com being the forge.
        let bin = dir.join("bin");
        fs::create_dir(&bin).unwrap();
        let real = String::from_utf8(Command::new("which").arg("git").output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned();
        // Shared by every test, so macOS assesses it once: the forge is
        // read from beside the link.
        link_script(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\n\
                 IFS= read -r forge < \"$0.forge\"\n\
                 case \" $* \" in *\" fetch \"*|*\" push \"*|*\" pull \"*) exec '{real}' \
                 -c \"url.$forge/.insteadOf=git@github.com:\" \
                 -c \"url.$forge/.insteadOf=https://github.com/\" \"$@\";; esac\n\
                 exec '{real}' \"$@\"\n"
            ),
        );
        fs::write(bin.join("git.forge"), format!("{}\n", forge.display())).unwrap();
        link_script(&dir.join("gh"), GH);
        fs::write(
            dir.join("list.json"),
            r#"{"data":{
                "repository":{"pullRequests":{"nodes":[
                    {"number":3,"title":"Bob's main","isDraft":false,"author":{"login":"bob"},"statusCheckRollup":{"state":"FAILURE"}},
                    {"number":2,"title":"Fix","isDraft":false,"author":{"login":"bob"},"statusCheckRollup":null,"headRefName":"fix","isCrossRepository":true,"headRepositoryOwner":{"login":"bob"}},
                    {"number":1,"title":"Feature","isDraft":true,"author":{"login":"ann"},"statusCheckRollup":{"state":"SUCCESS"},"headRefName":"feature","isCrossRepository":false,"headRepositoryOwner":{"login":"acme"}}
                ]}},
                "search":{"nodes":[
                    {"number":2,"title":"Fix","isDraft":false,"author":{"login":"bob"},"statusCheckRollup":null,"headRefName":"fix","isCrossRepository":true,"headRepositoryOwner":{"login":"bob"}}
                ]}}}"#,
        )
        .unwrap();
        fs::write(dir.join("pr-1.json"), pull(1, "acme", "feature")).unwrap();
        fs::write(dir.join("pr-2.json"), pull(2, "bob", "fix")).unwrap();
        fs::write(dir.join("pr-3.json"), pull(3, "bob", "main")).unwrap();
        fs::write(dir.join("pr-4.json"), pull(4, "acme", "fix")).unwrap();
        fs::write(dir.join("pr-5.json"), pull(5, "acme", "stale")).unwrap();

        let root = dir.join("widget");
        git(&dir, &["clone", "-q", acme.to_str().unwrap(), "widget"]);
        git(
            &root,
            &[
                "remote",
                "set-url",
                "origin",
                "git@github.com:acme/widget.git",
            ],
        );
        git(&root, &["branch", "--no-track", "stale", "origin/main"]);
        git(
            &root,
            &["commit", "-q", "--allow-empty", "-m", "local stale"],
        );
        git(&root, &["branch", "-f", "stale", "HEAD"]);
        git(&root, &["reset", "-q", "--hard", "origin/main"]);

        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let live = Live::with_vars(
            scripts,
            &[
                ("PATH", leak(path)),
                (
                    GH_BIN_ENV,
                    leak(dir.join("gh").to_string_lossy().into_owned()),
                ),
            ],
        );
        let project = match live.ctl(Ctl::ProjectAdd {
            path: root.clone(),
            name: None,
        }) {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        };
        Self {
            live,
            dir,
            root,
            project,
            _tmp: tmp,
        }
    }

    fn create(&self, pr: &str, prompt: Option<&str>) -> Action {
        Action::CreateWorktree {
            start: None,
            project: self.project.clone(),
            name: String::new(),
            base: None,
            pr: Some(pr.to_owned()),
            prompt: prompt.map(str::to_owned),
            attachments: Vec::new(),
            agent: true,
            harness: chasm_model::Harness::Claude,
            from: None,
            model: None,
            effort: None,
            issue: None,
            issue_title: None,
            mode: None,
            last_picked: false,
        }
    }

    fn path(&self, handle: &str) -> PathBuf {
        self.dir.join("widget__worktrees").join(handle)
    }

    /// The branches bob's fork has.
    fn fork_branches(&self) -> String {
        git(
            &self.dir.join("forge/bob/widget.git"),
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        )
    }

    /// bob's fork as a remote, and local `branch` tracking its `head`.
    fn track_fork(&self, branch: &str, head: &str) {
        if !git(&self.root, &["remote"]).contains("fork-bob") {
            let url = "git@github.com:bob/widget.git";
            git(&self.root, &["remote", "add", "fork-bob", url]);
        }
        let fetched = Command::new(self.dir.join("bin/git"))
            .current_dir(&self.root)
            .args(["fetch", "-q", "fork-bob"])
            .status()
            .unwrap();
        assert!(fetched.success());
        let upstream = format!("fork-bob/{head}");
        git(&self.root, &["branch", "-q", "--track", branch, &upstream]);
    }

    fn config(&self, key: &str) -> String {
        git(&self.root, &["config", "--get", key])
    }
}

fn created(result: &ActResult) -> (PathBuf, Option<chasm_model::SessionId>, bool) {
    match result {
        ActResult::Done {
            created:
                Some(Created::Worktree {
                    path,
                    session,
                    existing,
                }),
            ..
        } => (PathBuf::from(path), *session, *existing),
        other => panic!("not a worktree: {other:?}"),
    }
}

/// The message of a create that failed before anything was made.
fn refused(result: ActResult) -> String {
    match result {
        ActResult::Rejected {
            reason: Rejection::WorktreeFailed(f),
        } if f.stage == WorktreeStage::Plan => f.message,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn local_branches_are_listed_with_those_worktrees_have() {
    let fx = Fixture::new();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    app.wait("the index", |a| {
        matches!(a.store.get(index).map(|t| &t.view), Some(chasm_client::View::Index(rows)) if !rows.is_empty())
    });
    let branches = |app: &mut App| match app.fetch(FetchReq::Branches {
        project: fx.project.clone(),
    }) {
        Ok(FetchBody::Branches { branches }) => branches,
        other => panic!("{other:?}\n{}", fx.live.log()),
    };
    assert_eq!(branches(&mut app), ["main", "stale"]);
    created(&app.act(fx.create("1", None)));
    assert_eq!(branches(&mut app), ["feature", "main", "stale"]);
}

/// What a chat on another machine asks before it starts a session here: the
/// project's own settings and the default mode of this machine's file.
#[test]
fn a_projects_start_defaults_are_told_before_a_session_starts() {
    use chasm_model::{AgentMode, Harness};
    use chasm_protocol::Preset;
    let fx = Fixture::new();
    fs::create_dir_all(fx.root.join(".claude")).unwrap();
    fs::write(
        fx.root.join(".claude/settings.json"),
        r#"{"model": "sonnet"}"#,
    )
    .unwrap();
    let mut app = App::new(&fx.live);
    let mut starts = |project: &str| {
        app.fetch(FetchReq::StartDefaults {
            project: ProjectId(project.into()),
            cwd: None,
            harness: Harness::Claude,
            model: None,
            wait: false,
        })
    };
    let Ok(FetchBody::StartDefaults { defaults, mode }) = starts(&fx.project.0) else {
        panic!("no defaults\n{}", fx.live.log());
    };
    assert_eq!(
        defaults.model,
        Some(Preset::Set {
            value: "sonnet".into()
        })
    );
    assert_eq!(mode, None);
    (fx.live.env).write_config("agents:\n  default_mode:\n    claude: plan\n");
    wait_until("the default mode", || {
        matches!(
            starts(&fx.project.0),
            Ok(FetchBody::StartDefaults {
                mode: Some(AgentMode::Plan),
                ..
            })
        )
    });
    assert!(starts("none").is_err());
}

#[test]
fn pull_requests_are_listed_checked_out_and_reopened() {
    let fx = Fixture::new();
    let mut app = App::new(&fx.live);
    // A fetch needs the connection up.
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    app.wait("the index", |a| {
        matches!(a.store.get(index).map(|t| &t.view), Some(chasm_client::View::Index(rows)) if !rows.is_empty())
    });

    match app.fetch(FetchReq::PullRequests {
        project: fx.project.clone(),
    }) {
        Ok(FetchBody::PullRequests {
            repo,
            remote,
            pulls,
        }) => {
            assert_eq!(repo, "acme/widget");
            assert_eq!(remote, "origin");
            assert!(pulls.iter().all(|p| p.local.is_none()));
            assert_eq!(pulls[0].local_branch(), "pr-2-fix");
            assert_eq!(pulls[2].local_branch(), "feature");
            assert_eq!(pulls[0].url, "https://github.com/acme/widget/pull/2");
            let rows: Vec<_> = pulls
                .iter()
                .map(|p| (p.number, p.review_requested, p.checks, p.draft))
                .collect();
            assert_eq!(
                rows,
                [
                    (2, true, None, false),
                    (3, false, Some(Checks::Failing), false),
                    (1, false, Some(Checks::Passing), true),
                ]
            );
        }
        other => panic!("{other:?}\n{}", fx.live.log()),
    }

    // A branch of the repository: tracked on origin, based on its base.
    let (path, session, existing) = created(&app.act(fx.create("1", Some("review it"))));
    assert_eq!(path, fx.path("feature"));
    assert!(session.is_some() && !existing);
    assert_eq!(git(&path, &["branch", "--show-current"]), "feature");
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "origin/feature"
    );
    assert_eq!(fx.config("branch.feature.chasm-base"), "origin/main");
    assert_eq!(git(&path, &["log", "-1", "--format=%s"]), "feature");

    // A fork's branch, from its URL: a remote for the fork is added, and
    // a push goes to the fork's branch.
    let url = "https://github.com/acme/widget/pull/2";
    let (path, _, existing) = created(&app.act(fx.create(url, None)));
    assert_eq!((path.clone(), existing), (fx.path("pr-2-fix"), false));
    assert_eq!(
        fx.config("remote.fork-bob.url"),
        "git@github.com:bob/widget.git"
    );
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "fork-bob/fix"
    );
    assert_eq!(fx.config("branch.pr-2-fix.pushRemote"), "fork-bob");
    assert_eq!(fx.config("branch.pr-2-fix.chasm-base"), "origin/main");
    git(
        &path,
        &["commit", "-q", "--allow-empty", "-m", "review fix"],
    );
    let forge = fx.dir.join("forge").to_string_lossy().into_owned();
    let push = Command::new(fx.dir.join("bin/git"))
        .current_dir(&path)
        .args(["push", "-q"])
        .output()
        .unwrap();
    assert!(
        push.status.success(),
        "{}",
        String::from_utf8_lossy(&push.stderr)
    );
    assert_eq!(
        git(
            Path::new(&forge).join("bob/widget.git").as_path(),
            &["log", "-1", "--format=%s", "fix"]
        ),
        "review fix"
    );

    assert_eq!(fx.fork_branches(), "fix\nmain");

    // A fork's main, named as any other of its branches.
    let (path, _, _) = created(&app.act(fx.create("#3", None)));
    assert_eq!(path, fx.path("pr-3-main"));
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "fork-bob/main"
    );
    assert_eq!(git(&path, &["log", "-1", "--format=%s"]), "bob's main");

    // A branch of the repository whose name one tracking something else
    // has, and which a fork's checked out already has too.
    git(&fx.root, &["branch", "-q", "--track", "fix", "origin/main"]);
    let (path, _, existing) = created(&app.act(fx.create("4", None)));
    assert_eq!((path.clone(), existing), (fx.path("acme-fix"), false));
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "origin/fix"
    );
    assert_eq!(git(&path, &["log", "-1", "--format=%s"]), "acme's fix");

    // Asked again, a pull request opens the worktree that has it: with a
    // prompt, in a new session there.
    let pkg = fx.root.join("pkg");
    fs::create_dir(&pkg).unwrap();
    fs::write(pkg.join(".chasm.yaml"), "").unwrap();
    let linked = fx.path("pr-2-fix");
    let metadata = chasm_worktree::config::metadata(&linked).unwrap();
    fs::write(&metadata, r#""pkg""#).unwrap();
    std::os::unix::fs::symlink(&fx.dir, linked.join("pkg")).unwrap();
    let mut reopen = fx.create("2", None);
    if let Action::CreateWorktree { start, .. } = &mut reopen {
        *start = Some(pkg.display().to_string())
    }
    assert!(matches!(
        app.act(reopen),
        ActResult::Rejected {
            reason: Rejection::WorktreeFailed(_)
        }
    ));
    fs::remove_file(linked.join("pkg")).unwrap();
    let (path, session, existing) = created(&app.act(fx.create("2", None)));
    assert_eq!((path, session, existing), (fx.path("pr-2-fix"), None, true));
    let (path, session, existing) = created(&app.act(fx.create("3", Some("again"))));
    assert_eq!(path, fx.path("pr-3-main"));
    assert!(existing && session.is_some());

    // A local branch of the name that has diverged from the pull
    // request's is kept, and the checkout refused.
    match app.act(fx.create("5", None)) {
        ActResult::Rejected {
            reason: Rejection::WorktreeFailed(f),
        } => assert!(f.message.contains("have diverged"), "{f:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        git(&fx.root, &["log", "-1", "--format=%s", "stale"]),
        "local stale"
    );

    // What can't be checked out says why.
    assert_eq!(
        refused(app.act(fx.create("99", None))),
        "acme/widget has no pull request #99"
    );
    assert!(refused(app.act(fx.create("abc", None))).contains("not a pull request number"));
    assert_eq!(
        refused(app.act(fx.create("https://github.com/other/thing/pull/1", None))),
        "no remote of the project fetches from other/thing"
    );

    // gh signed out, then missing.
    fs::write(fx.dir.join("signed-out"), "").unwrap();
    assert_eq!(
        refused(app.act(fx.create("1", None))),
        "gh is not signed in to github.com"
    );
    match app.fetch(FetchReq::PullRequests {
        project: fx.project.clone(),
    }) {
        Err(FetchError::Internal { message }) => {
            assert_eq!(message, "gh is not signed in to github.com")
        }
        other => panic!("{other:?}"),
    }
    fs::remove_file(fx.dir.join("gh")).unwrap();
    assert_eq!(
        refused(app.act(fx.create("1", None))),
        "gh is not installed"
    );
}

/// A pull request whose head a local branch tracks takes that branch,
/// under whatever name it has, and a worktree of one is opened.
#[test]
fn a_branch_tracking_a_forks_pull_request_keeps_its_name() {
    let fx = Fixture::new();
    let mut app = App::new(&fx.live);
    // Under the bare name, without a worktree.
    fx.track_fork("fix", "fix");
    let (path, _, existing) = created(&app.act(fx.create("2", None)));
    assert_eq!((path.clone(), existing), (fx.path("fix"), false));
    assert_eq!(git(&path, &["branch", "--show-current"]), "fix");
    // Under `<owner>-<branch>`, with one.
    fx.track_fork("bob-main", "main");
    let old = fx.path("bob-main");
    git(
        &fx.root,
        &["worktree", "add", "-q", old.to_str().unwrap(), "bob-main"],
    );
    let (path, _, existing) = created(&app.act(fx.create("3", None)));
    assert_eq!((path, existing), (old, true));
    assert_eq!(
        git(&fx.root, &["branch", "--list", "pr-*"]),
        "",
        "no second branch"
    );
}

/// A fork's head branch with slashes, whose local name is taken.
#[test]
fn a_forks_branch_with_slashes_is_numbered_when_taken() {
    let fx = Fixture::new();
    let bob = fx.dir.join("forge/bob/widget.git");
    git(&bob, &["branch", "feat/deep/x", "fix"]);
    fs::write(fx.dir.join("pr-6.json"), pull(6, "bob", "feat/deep/x")).unwrap();
    git(&fx.root, &["branch", "--no-track", "pr-6-feat/deep/x"]);
    let mut app = App::new(&fx.live);
    let (path, _, _) = created(&app.act(fx.create("6", None)));
    assert_eq!(path, fx.path("pr-6-feat-deep-x-2"));
    assert_eq!(
        git(&path, &["branch", "--show-current"]),
        "pr-6-feat/deep/x-2"
    );
    git(&path, &["commit", "-q", "--allow-empty", "-m", "deep fix"]);
    let push = Command::new(fx.dir.join("bin/git"))
        .current_dir(&path)
        .args(["push", "-q"])
        .output()
        .unwrap();
    assert!(
        push.status.success(),
        "{}",
        String::from_utf8_lossy(&push.stderr)
    );
    assert_eq!(
        git(&bob, &["log", "-1", "--format=%s", "feat/deep/x"]),
        "deep fix"
    );
    assert_eq!(fx.fork_branches(), "feat/deep/x\nfix\nmain");
    let (again, _, existing) = created(&app.act(fx.create("6", None)));
    assert_eq!((again, existing), (path, true));
}

/// The sidebar's pull request of a fork's checkout is found by the branch
/// it tracks, also after a pull has recorded the fork's HEAD, which is that
/// branch, and where the user's plain pushes go to a branch's own name.
#[test]
fn a_forks_checkout_shows_its_pull_request() {
    let fx = Fixture::new();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    git(&fx.root, &["config", "push.default", "current"]);
    let (path, _, _) = created(&app.act(fx.create("3", None)));
    assert_eq!(path, fx.path("pr-3-main"));
    let pull = Command::new(fx.dir.join("bin/git"))
        .current_dir(&path)
        .args(["pull", "-q"])
        .output()
        .unwrap();
    assert!(
        pull.status.success(),
        "{}",
        String::from_utf8_lossy(&pull.stderr)
    );
    app.wait("the pull request of the worktree", |a| {
        let Some(chasm_client::View::Index(rows)) = a.store.get(index).map(|t| &t.view) else {
            return false;
        };
        rows.iter().any(|(_, r)| match r {
            chasm_protocol::Row::Worktree(w) => {
                w.branch.as_deref() == Some("pr-3-main")
                    && w.pr
                        .as_ref()
                        .is_some_and(|pr| pr.number == 3 && pr.checks == Some(Checks::Failing))
            }
            _ => false,
        })
    });
}

/// A pull request's session runs the model and effort chosen with it, in a
/// new worktree and in the one that already has it.
#[test]
fn a_pull_requests_agent_takes_the_chosen_model_and_effort() {
    let fx = Fixture::with_scripts(&["### respond\n"; 2]);
    let mut app = App::new(&fx.live);
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    app.wait("the index", |a| {
        matches!(a.store.get(index).map(|t| &t.view), Some(chasm_client::View::Index(rows)) if !rows.is_empty())
    });
    for (model, effort, reopened) in [("sonnet", "high", false), ("haiku", "low", true)] {
        let mut action = fx.create("1", Some("review it"));
        if let Action::CreateWorktree {
            model: m,
            effort: e,
            ..
        } = &mut action
        {
            *m = Some(model.to_owned());
            *e = Some(effort.to_owned());
        }
        let (path, session, existing) = created(&app.act(action));
        assert_eq!((path, existing), (fx.path("feature"), reopened));
        let session = session.expect("a session");
        app.wait("the session's choices", |a| {
            a.summary(index, session).is_some_and(|s| {
                (s.model.as_deref(), s.effort.as_deref()) == (Some(model), Some(effort))
            })
        });
        // Its agent is told both before the prompt.
        let log = fx.live.dir(&session.to_string(), "1").join(IN_LOG);
        let mut writes = String::new();
        wait_until("the prompt to reach the agent", || {
            writes = session_dir::scan_log::<InRecord>(&log).map_or_else(
                |_| String::new(),
                |log| {
                    let accepted = log.records.into_iter().filter_map(|r| match r {
                        InRecord::Accepted { payload, .. } => Some(payload),
                        _ => None,
                    });
                    accepted
                        .map(|p| String::from_utf8_lossy(&p).into_owned())
                        .collect()
                },
            );
            writes.contains("review it")
        });
        let before = &writes[..writes.find("review it").unwrap()];
        for told in [
            format!(r#""model":"{model}","subtype":"set_model""#),
            format!(r#""effortLevel":"{effort}""#),
        ] {
            assert!(before.contains(&told), "{told}: {writes}");
        }
    }
}
