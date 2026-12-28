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

fn in_repo(root: &Path, cx: &mut TestAppContext) -> (InRepo, VisualTestContext) {
    let (chats, mut window_cx) = mount_split(cx);
    let cx = &mut window_cx;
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
    (repo, window_cx)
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

/// In a reply on screen, code and plain words link in place, open the
/// commit on a click and its menu on a right-click.
#[gpui::test]
fn a_reply_s_hashes_open_their_commits(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    let [first, second] = alike(root);
    let (repo, mut cx) = in_repo(root, cx);
    let cx = &mut cx;
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let text = format!("`{}`\n\n{}, and more.", &first[..9], &second[..12]);
    serve_timeline(cx, 1, vec![reply(1, &text, ItemStatus::Complete)]);
    place(&repo.chat, root, cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    let bounds = cx.debug_bounds("latest-reply").expect("the reply");
    // Down the reply's two paragraphs, of which the last has the bounds.
    let mut opened = Vec::new();
    for y in (-60..bounds.size.height.as_f32() as i32).step_by(4) {
        let at = bounds.origin + point(px(24.), px(y as f32));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked_with_frame();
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
