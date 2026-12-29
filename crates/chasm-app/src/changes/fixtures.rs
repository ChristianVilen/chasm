//! Helpers for tests above the changes panel.

use gpui::{Entity, VisualTestContext};

use super::ChangesView;
use super::comments::Comment;
use super::drafts::Drafting;
use super::review::Anchor;

/// Types `text` into the box of a comment on a line of a file.
pub fn write_comment(view: &Entity<ChangesView>, text: &str, cx: &mut VisualTestContext) {
    let editor = view.update(cx, |view, _| {
        view.drafting.get_or_insert_with(|| Drafting {
            path: "a.txt".into(),
            old_path: None,
            anchor: Anchor {
                side: None,
                first: (None, None),
                last: (None, None),
                lines: Vec::new(),
                range: "1".into(),
                excerpt: Vec::new(),
            },
            press: (None, None),
            edit: None,
            scope: "the branch's changes".into(),
            home: None,
            lost: false,
        });
        view.editor()
    });
    editor.update_in(cx, |editor, window, cx| {
        gpui::EntityInputHandler::replace_text_in_range(editor, None, text, window, cx)
    });
    cx.run_until_parked_with_frame();
}

/// Saves a comment on `view`'s worktree, without a diff to write it on.
pub fn save_comment(view: &Entity<ChangesView>, text: &str, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.next_id += 1;
        let comment = Comment {
            id: view.next_id,
            scope: "the branch's changes".into(),
            path: "a.txt".into(),
            old_path: None,
            anchor: Anchor {
                side: None,
                first: (None, None),
                last: (None, None),
                lines: Vec::new(),
                range: "1".into(),
                excerpt: Vec::new(),
            },
            text: text.into(),
            home: None,
            lost: false,
            left_out: false,
        };
        let worktree = view.worktree.clone().unwrap();
        view.comments.entry(worktree).or_default().push(comment);
        cx.notify();
    });
    cx.run_until_parked_with_frame();
}

/// Who gets them, by name.
pub fn goes_to(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| view.goes().map(|g| g.name().to_owned()))
}

/// The titles the menu would list, and whether each can be picked.
pub fn listed_now(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    view.read_with(cx, |view, _| {
        (view.recipient_items(&view.recipients.offered).iter())
            .filter(|i| i.action.is_some() || i.heading)
            .map(|i| (i.label.to_string(), i.enabled))
            .collect()
    })
}
