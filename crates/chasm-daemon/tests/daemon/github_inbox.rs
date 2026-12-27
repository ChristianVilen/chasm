//! The GitHub inbox end to end: a real chasmd running a stub `gh` against a
//! repository with a GitHub remote.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::{TopicHandle, View};
use chasm_daemon::publish::pr::GH_BIN_ENV;
use chasm_model::config::GithubLevel;
use chasm_protocol::ctl::{Request as Ctl, Response};
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchReq, GithubItem, PrState, ProjectGithub, ProjectId,
    ProjectRow, Row, SeenItem, Topic,
};
use support::app::App;
use support::live::{Live, link_script};

/// Logs each inbox query in `$DIR/inbox-calls` and prints `$DIR/inbox`,
/// after `$DIR/hold` is gone, both suffixed with `$GH_WHO`; signed out with `$DIR/signed-out`. A lookup of one item is logged in `$DIR/finds` and gets
/// `$DIR/found`. Another query, for worktrees' pull requests, gets `$DIR/pulls`.
const STUB: &str = r#"#!/bin/sh
DIR="$(dirname "$0")"
case "$*" in
*"viewer{login}"*)
  echo x >> "$DIR/inbox-calls"
  while [ -e "$DIR/hold$GH_WHO" ]; do sleep 0.1; done
  [ -e "$DIR/signed-out" ] && { echo "To get started with GitHub CLI, please run:  gh auth login" >&2; exit 4; }
  cat "$DIR/inbox$GH_WHO" ;;
*issueOrPullRequest*|*in:title*)
  echo "$*" >> "$DIR/finds"
  cat "$DIR/found" ;;
*)
  cat "$DIR/pulls" ;;
esac
"#;

/// A second of chasmd's schedule passes in 5 ms: an inbox is read every
/// 1.5 s, an unlisted project looked at again after 300 ms, and a
/// signed-out account tried again after 3 s.
const UNIT: (&str, &str) = ("CHASM_TEST_PR_UNIT_MS", "5");

/// Longer than a scaled interval between reads.
const PAST_A_READ: Duration = Duration::from_millis(2500);

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// An issue or pull request of the stub's answer: its number also says when
/// it was opened.
#[derive(Clone, Copy)]
struct It {
    pr: bool,
    number: u64,
    mentions_me: bool,
}

fn issue(number: u64) -> It {
    It {
        pr: false,
        number,
        mentions_me: false,
    }
}

fn mentioning(number: u64) -> It {
    It {
        mentions_me: true,
        ..issue(number)
    }
}

fn pull(number: u64) -> It {
    It {
        pr: true,
        ..issue(number)
    }
}

struct Fixture {
    live: Live,
    app: App,
    index: TopicHandle,
    stub: tempfile::TempDir,
    repo: PathBuf,
    project: ProjectId,
}

impl Fixture {
    /// A chasmd that knows a repository on GitHub, not yet listed in the
    /// sidebar, and a stub `gh` answering with `items` to the viewer `acme`,
    /// its owner: Everything by default.
    fn new(items: &[It]) -> Self {
        Self::with_vars(items, &[UNIT])
    }

    /// [`Self::new`], chasmd started with `vars` as well.
    fn with_vars(items: &[It], vars: &[(&'static str, &'static str)]) -> Self {
        Self::with_config(items, vars, "")
    }

    /// [`Self::with_vars`], chasmd's config file holding `config`.
    fn with_config(items: &[It], vars: &[(&'static str, &'static str)], config: &str) -> Self {
        let stub = tempfile::tempdir().unwrap();
        let gh = stub.path().join("gh");
        link_script(&gh, STUB);
        write(stub.path(), "inbox", &inbox(items));
        write(
            stub.path(),
            "pulls",
            r#"{"data":{"r0":{"b0":{"nodes":[]}}}}"#,
        );
        let gh: &'static str = Box::leak(gh.to_str().unwrap().to_owned().into_boxed_str());
        let mut all = vec![(GH_BIN_ENV, gh)];
        all.extend_from_slice(vars);
        let live = Live::with_config(&[], &all, config);

        let repo = live.env.home.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
        git(
            &repo,
            &["remote", "add", "origin", "git@github.com:Acme/widget.git"],
        );

        let mut app = App::new(&live);
        let index = app.subscribe(Topic::Index {});
        let Response::ProjectAdded { .. } = live.ctl(Ctl::ProjectAdd {
            path: repo.clone(),
            name: None,
        }) else {
            panic!("not added");
        };
        app.wait("the project's row", |app| project(app, index).is_some());
        let project = project(&app, index).unwrap().id;
        let mut fixture = Self {
            live,
            app,
            index,
            stub,
            repo,
            project,
        };
        fixture.wait("its repository", |_| true);
        fixture
    }

    /// [`Self::new`], listed and first looked at.
    fn looked(items: &[It]) -> Self {
        let mut f = Self::new(items);
        f.list();
        let open = items.len() as u32;
        f.wait("the first look", |g| g.open_issues + g.open_prs == open);
        f
    }

    fn list(&mut self) {
        let project = self.project.clone();
        self.act(Action::ListSidebarProject { project });
    }

    fn act(&mut self, action: Action) {
        let result = self.app.act(action);
        assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    }

    fn set(&mut self, level: Option<GithubLevel>) {
        let project = self.project.clone();
        self.act(Action::SetGithubLevel { project, level });
    }

    fn see(&mut self, items: &[GithubItem]) {
        let project = self.project.clone();
        let items = items
            .iter()
            .map(|i| SeenItem {
                number: i.number,
                involved: i.involves.is_some(),
            })
            .collect();
        self.act(Action::MarkGithubSeen { project, items });
    }

    fn answer(&self, items: &[It]) {
        write(self.stub.path(), "inbox", &inbox(items));
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.stub.path().join("inbox-calls"))
            .map_or(0, |calls| calls.lines().count())
    }

    /// Waits until the project's row says what `cond` accepts of its
    /// repository.
    fn wait(&mut self, what: &str, cond: impl Fn(&ProjectGithub) -> bool) -> ProjectGithub {
        let index = self.index;
        self.app.wait(what, |app| {
            project(app, index)
                .and_then(|p| p.github)
                .is_some_and(|g| cond(&g))
        });
        project(&self.app, index).unwrap().github.unwrap()
    }

    fn github(&self) -> ProjectGithub {
        project(&self.app, self.index).unwrap().github.unwrap()
    }

    fn fetch(&mut self) -> Vec<GithubItem> {
        let project = self.project.clone();
        match self.app.fetch(FetchReq::GithubInbox { project }) {
            Ok(FetchBody::GithubInbox { items }) => items,
            other => panic!("{other:?}"),
        }
    }
}

fn project(app: &App, index: TopicHandle) -> Option<ProjectRow> {
    match &app.store.get(index)?.view {
        View::Index(rows) => rows.values().find_map(|row| match row {
            Row::Project(p) if p.name == "repo" => Some(p.clone()),
            _ => None,
        }),
        _ => None,
    }
}

fn write(dir: &Path, name: &str, text: &str) {
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, text).unwrap();
    fs::rename(tmp, dir.join(name)).unwrap();
}

fn inbox(items: &[It]) -> String {
    let node = |i: &It| {
        let kind = if i.pr { "PullRequest" } else { "Issue" };
        format!(
            r#"{{"__typename":"{kind}","number":{n},"title":"item {n}","createdAt":"2026-01-01T00:{n:02}:00Z","author":{{"login":"kim"}}}}"#,
            n = i.number
        )
    };
    let nodes = |which: &dyn Fn(&It) -> bool| {
        let nodes: Vec<String> = items.iter().filter(|i| which(i)).map(node).collect();
        nodes.join(",")
    };
    let search = |nodes: String| {
        format!(r#"{{"pageInfo":{{"hasNextPage":false,"endCursor":null}},"nodes":[{nodes}]}}"#)
    };
    let count = |pr: bool| items.iter().filter(|i| i.pr == pr).count();
    format!(
        r#"{{"data":{{"viewer":{{"login":"acme"}},"repository":{{"issues":{{"totalCount":{},"nodes":[{}]}},"pullRequests":{{"totalCount":{},"nodes":[{}]}}}},"review":{},"assigned":{},"mentioned":{}}}}}"#,
        count(false),
        nodes(&|i| !i.pr),
        count(true),
        nodes(&|i| i.pr),
        search(String::new()),
        search(String::new()),
        search(nodes(&|i| i.mentions_me)),
    )
}

fn new(g: &ProjectGithub) -> (u32, u32) {
    (g.new_issues, g.new_prs)
}

/// The first answer is silent, a later one's new item is counted, and
/// marking what was fetched clears it for good, also across a restart,
/// leaving what arrived since the fetch.
#[test]
fn new_items_are_counted_until_marked_seen() {
    let mut f = Fixture::looked(&[issue(1)]);
    let first = f.github();
    assert_eq!(new(&first), (0, 0));
    assert_eq!(first.url, "https://github.com/acme/widget");
    assert_eq!(first.level, Some(GithubLevel::Everything));

    f.answer(&[issue(1), issue(2)]);
    f.wait("the new issue", |g| new(g) == (1, 0));
    let items = f.fetch();
    assert_eq!(
        items.iter().map(|i| (i.number, i.new)).collect::<Vec<_>>(),
        [(2, true), (1, false)]
    );
    assert_eq!(items[0].url, "https://github.com/acme/widget/issues/2");

    f.answer(&[issue(1), issue(2), pull(3)]);
    f.wait("the pull request", |g| new(g) == (1, 1));
    f.see(&items[..1]);
    assert_eq!(new(&f.github()), (0, 1));
    let left = f.fetch();
    f.see(&left[..1]);
    assert_eq!(new(&f.github()), (0, 0));

    f.live.kill9();
    f.live.start();
    f.app = App::new(&f.live);
    f.index = f.app.subscribe(Topic::Index {});
    f.wait("the answer after a restart", |g| g.open_issues == 2);
    assert_eq!(new(&f.github()), (0, 0));
    f.answer(&[issue(1), issue(2), pull(3), issue(4)]);
    f.wait("what is new after the restart", |g| new(g) == (1, 0));
}

/// A project listed after it was passed over is read at once, not at its
/// next look, a minute later on chasmd's own schedule.
#[test]
fn listing_a_project_reads_its_inbox_at_once() {
    let mut f = Fixture::with_vars(&[issue(1)], &[]);
    std::thread::sleep(Duration::from_millis(500));
    let listed = Instant::now();
    f.list();
    f.wait("the first look", |g| g.open_issues == 1);
    assert!(listed.elapsed() < Duration::from_secs(30));
}

/// A level changes what counts at once; an Off project runs no `gh`;
/// turning it on again starts silently.
#[test]
fn levels_apply_at_once_and_an_off_project_runs_no_gh() {
    let mut f = Fixture::looked(&[issue(1)]);
    f.answer(&[issue(1), issue(2), mentioning(3)]);
    f.wait("both new issues", |g| new(g) == (2, 0));
    f.set(Some(GithubLevel::ForMe));
    let g = f.github();
    assert_eq!(
        (new(&g), g.open_issues, g.choice),
        ((1, 0), 3, Some(GithubLevel::ForMe))
    );
    assert_eq!(f.fetch().len(), 1);

    f.set(Some(GithubLevel::Off));
    let g = f.github();
    assert_eq!((new(&g), g.open_issues), ((0, 0), 0));
    assert_eq!(g.level, Some(GithubLevel::Off));
    assert!(f.fetch().is_empty());
    // A read under way when it was turned off ends first.
    std::thread::sleep(Duration::from_millis(500));
    let calls = f.calls();
    f.answer(&[issue(1), issue(2), mentioning(3), issue(4)]);
    std::thread::sleep(PAST_A_READ);
    assert_eq!(f.calls(), calls, "off");

    f.set(None);
    let g = f.wait("the answer read again", |g| g.open_issues == 4);
    assert_eq!((new(&g), g.choice), ((0, 0), None));
}

/// What a prompt can refer to is every open item, whatever the level counts,
/// and what GitHub finds; an Off project has none and runs no `gh`.
#[test]
fn references_are_all_open_items_or_what_github_finds() {
    let mut f = Fixture::looked(&[issue(1), pull(2)]);
    f.set(Some(GithubLevel::ForMe));
    let ask = |f: &mut Fixture, find: Option<&str>| {
        let project = f.project.clone();
        let find = find.map(str::to_owned);
        match f.app.fetch(FetchReq::GithubReferences { project, find }) {
            Ok(FetchBody::GithubReferences { items }) => Some(
                (items.into_iter())
                    .map(|i| (i.pr, i.number, i.state, i.url))
                    .collect::<Vec<_>>(),
            ),
            Err(_) => None,
            other => panic!("{other:?}"),
        }
    };
    let url = |path: &str| format!("https://github.com/acme/widget/{path}");
    assert_eq!(
        ask(&mut f, None).unwrap(),
        [
            (true, 2, PrState::Open, url("pull/2")),
            (false, 1, PrState::Open, url("issues/1")),
        ]
    );
    write(
        f.stub.path(),
        "found",
        r#"{"data":{"repository":{"issueOrPullRequest":{"__typename":"PullRequest","number":7,"title":"x","state":"MERGED","isDraft":false}}}}"#,
    );
    assert_eq!(
        ask(&mut f, Some("7")).unwrap(),
        [(true, 7, PrState::Merged, url("pull/7"))]
    );
    write(f.stub.path(), "found", "{}");
    assert_eq!(ask(&mut f, Some("some words")), None);
    let finds = |f: &Fixture| fs::read_to_string(f.stub.path().join("finds")).unwrap();
    assert!(finds(&f).contains("q=repo:acme/widget in:title some words"));
    let before = finds(&f);
    f.set(Some(GithubLevel::Off));
    assert_eq!(ask(&mut f, None), Some(Vec::new()));
    assert_eq!(ask(&mut f, Some("7")), Some(Vec::new()));
    assert_eq!(finds(&f), before);
}

/// An unlisted project runs no `gh`, before it is first listed or once it is
/// closed; its level survives closing it and listing it again.
#[test]
fn an_unlisted_project_runs_no_gh_and_keeps_its_level() {
    let mut f = Fixture::new(&[issue(1)]);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(f.calls(), 0, "not listed");
    f.list();
    f.wait("the first look", |g| g.open_issues == 1);

    f.set(Some(GithubLevel::ForMe));
    let project = f.project.clone();
    f.act(Action::RemoveSidebarProject { project });
    std::thread::sleep(Duration::from_millis(500));
    let calls = f.calls();
    std::thread::sleep(PAST_A_READ);
    assert_eq!(f.calls(), calls, "removed");
    f.list();
    assert_eq!(f.github().choice, Some(GithubLevel::ForMe));
}

/// The row's word on GitHub once it says nothing, or once it says what
/// `cond` accepts.
fn row_github(f: &mut Fixture, what: &str, cond: impl Fn(Option<&ProjectGithub>) -> bool) {
    let index = f.index;
    f.app.wait(what, |app| {
        project(app, index).is_some_and(|p| cond(p.github.as_ref()))
    });
}

/// Signed out, the row says nothing of GitHub, unless the project is Off,
/// which only its menu can undo; signed in again, the counts come back.
#[test]
fn signed_out_shows_nothing_until_it_recovers() {
    let mut f = Fixture::looked(&[issue(1)]);
    f.answer(&[issue(1), issue(2)]);
    f.wait("the new issue", |g| new(g) == (1, 0));
    write(f.stub.path(), "signed-out", "");
    row_github(&mut f, "nothing while signed out", |g| g.is_none());
    assert!(f.fetch().is_empty());

    f.set(Some(GithubLevel::Off));
    row_github(&mut f, "the way to turn it on", |g| {
        g.is_some_and(|g| g.level == Some(GithubLevel::Off))
    });
    f.set(None);
    row_github(&mut f, "nothing again", |g| g.is_none());

    fs::remove_file(f.stub.path().join("signed-out")).unwrap();
    f.wait("the counts again", |g| g.open_issues == 2);
}

/// With no `gh` the row says nothing of GitHub.
#[test]
fn without_gh_the_row_says_nothing_of_github() {
    let mut f = Fixture::with_vars(&[issue(1)], &[UNIT, (GH_BIN_ENV, "/nonexistent/gh")]);
    f.list();
    row_github(&mut f, "nothing without gh", |g| g.is_none());
}

/// A profile running `gh` as the account `who`, which the stub answers for
/// from files suffixed with it.
fn profile_of(who: &str) -> String {
    format!("profiles:\n  work:\n    default: true\n    env: {{ GH_WHO: '{who}' }}\n")
}

/// Changing what a profile's `gh` runs as drops the previous account's
/// answer and reads at once, on chasmd's own schedule, where the next read
/// is minutes away.
#[test]
fn another_account_in_the_config_is_read_at_once() {
    let mut f = Fixture::with_config(&[issue(1)], &[], &profile_of("-a"));
    write(f.stub.path(), "inbox-a", &inbox(&[issue(1)]));
    f.list();
    f.wait("the first account's answer", |g| g.open_issues == 1);

    write(
        f.stub.path(),
        "inbox-b",
        &inbox(&[issue(1), issue(2), issue(3)]),
    );
    write(f.stub.path(), "hold-b", "");
    f.live.env.write_config(&profile_of("-b"));
    f.wait("the first account's answer gone", |g| g.open_issues == 0);
    fs::remove_file(f.stub.path().join("hold-b")).unwrap();
    f.wait("the second account's answer", |g| g.open_issues == 3);
}

/// An answer still on its way for the previous account is dropped.
#[test]
fn an_answer_for_the_previous_account_does_not_land() {
    let mut f = Fixture::with_config(&[issue(1)], &[], &profile_of("-a"));
    write(f.stub.path(), "inbox-a", &inbox(&[issue(1)]));
    write(f.stub.path(), "inbox-b", &inbox(&[issue(1), issue(2)]));
    write(f.stub.path(), "hold-a", "");
    write(f.stub.path(), "hold-b", "");
    f.list();
    let stub = f.stub.path().to_owned();
    f.app
        .wait("the held query", |_| stub.join("inbox-calls").exists());
    f.live.env.write_config(&profile_of("-b"));
    // Nothing published shows that chasmd read it.
    std::thread::sleep(Duration::from_secs(2));
    fs::remove_file(stub.join("hold-a")).unwrap();
    f.app.wait("the second account's query", |_| {
        fs::read_to_string(stub.join("inbox-calls")).is_ok_and(|c| c.lines().count() == 2)
    });
    assert_eq!(f.github().open_issues, 0);
    fs::remove_file(stub.join("hold-b")).unwrap();
    f.wait("the second account's answer", |g| g.open_issues == 2);
}

/// A pull request checked out in a worktree stops counting, and stays seen
/// once the worktree is gone.
#[test]
fn a_checked_out_pull_request_is_not_new_nor_again_after_removal() {
    let mut f = Fixture::looked(&[issue(1)]);
    f.answer(&[issue(1), pull(7)]);
    f.wait("the new pull request", |g| new(g) == (0, 1));

    write(
        f.stub.path(),
        "pulls",
        r#"{"data":{"r0":{"b0":{"nodes":[{"number":7,"url":"https://github.com/acme/widget/pull/7","state":"OPEN","isDraft":false,"reviewDecision":null,"baseRefName":"main","baseRepository":{"nameWithOwner":"Acme/widget"},"headRepository":{"nameWithOwner":"Acme/widget"},"statusCheckRollup":null}]}}}}"#,
    );
    git(
        &f.repo,
        &["update-ref", "refs/remotes/origin/feature", "HEAD"],
    );
    git(
        &f.repo,
        &["worktree", "add", "-q", "../repo-wt", "-b", "feature"],
    );
    f.wait("the checked out pull request", |g| new(g) == (0, 0));

    git(&f.repo, &["worktree", "remove", "../repo-wt"]);
    let index = f.index;
    f.app.wait("the worktree's removal", |app| {
        matches!(&app.store.get(index).unwrap().view, View::Index(rows)
            if !rows.values().any(|r| matches!(r, Row::Worktree(w) if !w.main)))
    });
    let before = f.calls();
    std::thread::sleep(PAST_A_READ);
    assert!(f.calls() > before);
    assert_eq!(new(&f.github()), (0, 0));
    assert!(f.fetch().iter().all(|i| !i.new));
}

/// A rename republishes the row with what it said of GitHub.
#[test]
fn a_rename_keeps_the_rows_counts() {
    let mut f = Fixture::looked(&[issue(1)]);
    f.answer(&[issue(1), issue(2)]);
    let before = f.wait("the new issue", |g| new(g) == (1, 0));
    let project_id = f.project.clone();
    f.act(Action::RenameProject {
        project: project_id,
        name: "Widgets".into(),
    });
    let index = f.index;
    let row = project(&f.app, index).unwrap();
    assert_eq!(row.renamed.as_deref(), Some("Widgets"));
    assert_eq!(row.github, Some(before));
}

/// The inbox has a thread of its own: while its `gh` hangs, a worktree's
/// pull request is still read.
#[test]
fn a_slow_inbox_answer_does_not_delay_a_worktrees_pull_request() {
    let mut f = Fixture::new(&[issue(1)]);
    write(f.stub.path(), "hold", "");
    f.list();
    let stub = f.stub.path().to_owned();
    f.app.wait("the held inbox query", |_| {
        stub.join("inbox-calls").exists()
    });
    write(
        &stub,
        "pulls",
        r#"{"data":{"r0":{"b0":{"nodes":[{"number":7,"url":"https://github.com/acme/widget/pull/7","state":"OPEN","isDraft":false,"reviewDecision":null,"headRepository":{"nameWithOwner":"Acme/widget"},"statusCheckRollup":null}]}}}}"#,
    );
    git(
        &f.repo,
        &["update-ref", "refs/remotes/origin/feature", "HEAD"],
    );
    git(
        &f.repo,
        &["worktree", "add", "-q", "../repo-wt", "-b", "feature"],
    );
    let index = f.index;
    f.app.wait("the worktree's pull request", |app| {
        matches!(&app.store.get(index).unwrap().view, View::Index(rows)
            if rows.values().any(|r| matches!(r, Row::Worktree(w) if w.pr.is_some())))
    });
    assert_eq!(f.github().open_issues, 0, "still held");
    fs::remove_file(stub.join("hold")).unwrap();
    f.wait("the inbox", |g| g.open_issues == 1);
}

/// A pull request of a repository of the same name on another host is not
/// the inbox's.
#[test]
fn a_checked_out_pull_request_of_another_host_stays_new() {
    let host = ("GH_HOST", "ghe.example.com");
    let mut f = Fixture::with_vars(&[issue(1)], &[UNIT, host]);
    f.list();
    f.wait("the first look", |g| g.open_issues == 1);
    f.answer(&[issue(1), pull(7)]);
    f.wait("the new pull request", |g| new(g) == (0, 1));
    write(
        f.stub.path(),
        "pulls",
        r#"{"data":{"r0":{"b0":{"nodes":[{"number":7,"url":"https://ghe.example.com/Acme/widget/pull/7","state":"OPEN","isDraft":false,"reviewDecision":null,"baseRefName":"main","baseRepository":{"nameWithOwner":"Acme/widget"},"headRepository":{"nameWithOwner":"Acme/widget"},"statusCheckRollup":null}]}}}}"#,
    );
    for args in [
        &[
            "remote",
            "add",
            "ent",
            "git@ghe.example.com:Acme/widget.git",
        ][..],
        &["update-ref", "refs/remotes/ent/feature", "HEAD"],
        &["worktree", "add", "-q", "../repo-wt", "-b", "feature"],
        &["config", "branch.feature.remote", "ent"],
        &["config", "branch.feature.merge", "refs/heads/feature"],
    ] {
        git(&f.repo, args);
    }
    let index = f.index;
    f.app.wait("the worktree's pull request", |app| {
        matches!(&app.store.get(index).unwrap().view, View::Index(rows)
            if rows.values().any(|r| matches!(r, Row::Worktree(w) if w.pr.is_some())))
    });
    // A later answer, so that the row has caught up with the worktree's.
    f.answer(&[issue(1), issue(2), pull(7)]);
    let g = f.wait("the next answer", |g| g.new_issues == 1);
    assert_eq!(new(&g), (1, 1));
}
