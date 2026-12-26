use std::path::Path;
use std::process::Command;

use chasm_model::ItemStatus;
use chasm_protocol::ProjectId;
use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px};

use super::super::tests::{facts, live, mount_split, reply, serve_live, serve_timeline};
use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=A", "-c", "user.email=a@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn commit_on(dir: &Path, subject: &str) -> String {
    git(dir, &["commit", "-q", "--allow-empty", "-m", subject]);
    git(dir, &["rev-parse", "HEAD"])
}

/// Two numbers whose commits, as [`alike`] writes them, have hashes that
/// start with the same seven digits.
const ALIKE: [u32; 2] = [16356, 25859];

/// Writes those two commits, on no branch, and returns their hashes.
fn alike(dir: &Path) -> [String; 2] {
    git(dir, &["read-tree", "--empty"]);
    git(dir, &["write-tree"]);
    ALIKE.map(|n| {
        let object = dir.join("object");
        let who = "A <a@b.c> 1700000000 +0000";
        let text = format!(
            "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\
             author {who}\ncommitter {who}\n\ncommit {n}\n"
        );
        std::fs::write(&object, text).unwrap();
        let oid = git(dir, &["hash-object", "-t", "commit", "-w", "object"]);
        std::fs::remove_file(&object).unwrap();
        oid
    })
}

/// A chat in a worktree at `root`, with its links and what it asked its
/// host for.
struct InRepo {
    chat: Entity<ChatView>,
    opened: Rc<RefCell<Vec<(String, String)>>>,
    menus: Rc<RefCell<Vec<CommitMenu>>>,
}

fn in_repo<'a>(root: &Path, cx: &'a mut TestAppContext) -> (InRepo, &'a mut VisualTestContext) {
    let (chats, cx) = mount_split(cx);
    let chat = chats[0].clone();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let menus = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let (opened, menus) = (opened.clone(), menus.clone());
        cx.subscribe(&chat, move |_, open: &OpenCommit, _| {
            let commit = &open.commit;
            opened
                .borrow_mut()
                .push((commit.oid.clone(), commit.subject.clone()));
        })
        .detach();
        cx.subscribe(&chat, move |_, asked: &CommitMenuRequested, _| {
            menus.borrow_mut().push(asked.menu.clone());
        })
        .detach();
    });
    place(&chat, root, cx);
    let repo = InRepo {
        chat,
        opened,
        menus,
    };
    (repo, cx)
}

fn place(chat: &Entity<ChatView>, root: &Path, cx: &mut VisualTestContext) {
    chat.update(cx, |chat, cx| {
        let path = root.display().to_string();
        let mut session = facts(chasm_model::Harness::Codex, path.clone());
        let project = ProjectId("repo".into());
        session.worktree = Some((WorktreeRef { project, path }, None));
        chat.facts = Some(session);
        chat.style_links(false, cx);
    });
}

impl InRepo {
    /// What `text` links to now.
    fn target(&self, text: &str, plain: bool, cx: &mut VisualTestContext) -> Option<String> {
        let links = (self.chat).read_with(cx, |chat, _| chat.markup.file_links.clone().unwrap());
        match links(text, plain)? {
            Link::Action(link) => Some(link.target.to_string()),
            Link::Url(url) => panic!("{url} is a web link"),
        }
    }

    /// What `text` links to once it was looked up.
    fn settled(&self, text: &str, plain: bool, cx: &mut VisualTestContext) -> Option<String> {
        self.target(text, plain, cx);
        cx.run_until_parked();
        self.target(text, plain, cx)
    }
}

#[gpui::test]
fn only_hashes_of_the_repository_s_commits_link(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    let merged = commit_on(root, "on main");
    git(root, &["checkout", "-q", "-b", "other"]);
    let other = commit_on(root, "on another branch");
    // Amended, it is on no branch, only in the object store.
    git(
        root,
        &["commit", "-q", "--amend", "--allow-empty", "-m", "b"],
    );
    git(root, &["checkout", "-q", "-b", "topic", "main"]);
    let own = commit_on(root, "on this branch");
    let tree = git(root, &["rev-parse", "HEAD^{tree}"]);
    git(root, &["tag", "-a", "v1", "-m", "release"]);
    let tag = git(root, &["rev-parse", "v1"]);
    git(root, &["branch", "abcdef1", "main"]);
    let twins = alike(root);
    assert_eq!(twins[0][..7], twins[1][..7]);

    let (repo, cx) = in_repo(root, cx);
    for commit in [&merged, &other, &own, &twins[0], &twins[1]] {
        // Until git tells, it is plain text.
        assert_eq!(repo.target(commit, false, cx), None);
        assert_eq!(repo.settled(commit, false, cx).as_ref(), Some(commit));
    }
    assert_eq!(repo.settled(&own[..9], false, cx).as_ref(), Some(&own));
    // Too short, and what only starts with a hash.
    assert_eq!(repo.settled(&own[..6], false, cx), None);
    for not_one in [
        &*tree,
        &tag,
        &tag[..9],
        &twins[0][..7],
        "abcdef1",
        "deadbeef",
        "1234567",
        "20261226",
        "550e8400-e29b-41d4-a716-446655440000",
        &format!("#{}", &own[..7]),
        &own.to_uppercase(),
        &"5e".repeat(32),
        &format!("{own}0"),
        &format!("sha256:{own}"),
    ] {
        assert_eq!(repo.settled(not_one, false, cx), None, "{not_one}");
        assert_eq!(repo.settled(not_one, true, cx), None, "{not_one}");
    }
}

/// A fetch may bring a commit named before, and pruning take one away.
#[gpui::test]
fn answers_are_looked_up_again_once_stale(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    let (repo, cx) = in_repo(root, cx);
    // As ALIKE's first is written, before it is.
    let to_come = {
        let elsewhere = tempfile::tempdir().unwrap();
        git(elsewhere.path(), &["init", "-q"]);
        alike(elsewhere.path())[0].clone()
    };
    assert_eq!(repo.settled(&to_come, false, cx), None);
    alike(root);
    assert_eq!(repo.settled(&to_come, false, cx), None);
    let commits = cx.update(|_, cx| CommitProbe::global(cx).read(cx).commits());
    commits.age();
    assert_eq!(repo.settled(&to_come, false, cx).as_ref(), Some(&to_come));

    std::fs::remove_dir_all(root.join(".git/objects")).unwrap();
    std::fs::create_dir(root.join(".git/objects")).unwrap();
    commits.age();
    // It stays as it was while it is looked up.
    assert_eq!(repo.target(&to_come, false, cx).as_ref(), Some(&to_come));
    cx.run_until_parked();
    assert_eq!(repo.target(&to_come, false, cx), None);
}

/// The hash in a reply still being written links from the first length
/// that names the commit, without a lookup of each.
#[gpui::test]
fn a_hash_stays_linked_as_it_streams_in(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    let own = commit_on(root, "one");
    let (repo, cx) = in_repo(root, cx);
    assert_eq!(repo.settled(&own[..7], false, cx).as_ref(), Some(&own));
    for len in 8..=40 {
        assert_eq!(repo.target(&own[..len], false, cx).as_ref(), Some(&own));
    }
    let commits = cx.update(|_, cx| CommitProbe::global(cx).read(cx).commits());
    assert!(commits.0.borrow().asking.is_empty());
    // One that goes on otherwise names nothing.
    let other = if own[7..8] == *"0" { "1" } else { "0" };
    let astray = format!("{}{other}", &own[..7]);
    assert_eq!(repo.settled(&astray, false, cx), None);
}

/// In a reply on screen, code and plain words link in place, open the
/// commit on a click and its menu on a right-click.
#[gpui::test]
fn a_reply_s_hashes_open_their_commits(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    let [first, second] = alike(root);
    let (repo, cx) = in_repo(root, cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let text = format!("`{}`\n\n{}, and more.", &first[..9], &second[..12]);
    serve_timeline(cx, 1, vec![reply(1, &text, ItemStatus::Complete)]);
    place(&repo.chat, root, cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let bounds = cx.debug_bounds("latest-reply").expect("the reply");
    // Down the reply's two paragraphs, of which the last has the bounds.
    let mut opened = Vec::new();
    for y in (-60..bounds.size.height.as_f32() as i32).step_by(4) {
        let at = bounds.origin + point(px(24.), px(y as f32));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        for commit in repo.opened.take() {
            cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::none());
            opened.push(commit);
        }
    }
    opened.dedup();
    let named = |oid: &String, n| (oid.clone(), format!("commit {n}"));
    assert_eq!(opened, [named(&first, ALIKE[0]), named(&second, ALIKE[1])]);

    let menus = repo.menus.take();
    let of = menus[0].commit.as_ref().expect("the commit's menu");
    assert_eq!((&of.hash, of.pushed), (&first, None));
    let items = crate::sidebar::menu::commit_menu(&menus[0], Some("https://github.com/a/b"));
    let labels: Vec<&str> = items.iter().map(|item| &*item.label).collect();
    assert_eq!(
        labels,
        ["Refer to in chat", "", "Copy hash", "Copy message"]
    );
}
