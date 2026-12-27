//! Searching the text of the files of the worktree in view.

use std::path::Path;

use gpui::{App, AppContext, Context, Window};

use super::Shell;
use super::keys::Open;
use crate::file_search_window::{FileSearch, FileSearchEvent};
use crate::prefix::Held;

impl Shell {
    /// Opens the search of the files of the worktree in view, for the text
    /// selected where the keys are, else what was searched for last.
    pub(super) fn search_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(worktree) = self.selected_worktree() else {
            return;
        };
        (self.file_search.borrow_mut()).look_in(&worktree.project);
        if let Some(text) = self.focused_text(window, cx) {
            self.file_search.borrow_mut().look_for(&text);
        }
        let root = Path::new(&worktree.path).to_owned();
        let restore = window.focused(cx);
        let last = self.file_search.clone();
        let search = cx.new(|cx| FileSearch::new(root.clone(), last, window, cx));
        let events = cx.subscribe_in(
            &search,
            window,
            move |this, _, event: &FileSearchEvent, window, cx| {
                let Some(open) = this.chooser.take() else {
                    return;
                };
                let (FileSearchEvent::Chose { key, .. } | FileSearchEvent::Dismissed(key)) = event;
                // The key that ended it is still down: its repeats aren't
                // for what gets focus next.
                if let Some(key) = key {
                    this.prefix.held = Some(Held::new(key, window.modifiers()));
                }
                // Focus goes back where it was, unless the selection moved
                // meanwhile or the viewer takes it.
                if !matches!(event, FileSearchEvent::Chose { edit: false, .. }) {
                    match open.restore.filter(|_| open.over == this.leaf_in_view()) {
                        Some(handle) => this.refocus = Some(handle),
                        None => this.focus_selected = true,
                    }
                }
                if let FileSearchEvent::Chose {
                    path,
                    line,
                    gone,
                    edit,
                    ..
                } = event
                {
                    if *gone {
                        let name = crate::paths::basename(path);
                        let text = format!(
                            "{name} changed since the search: what was on line {line} is gone"
                        );
                        this.toast(text, None, cx);
                    }
                    this.open_in_worktree(
                        root.join(path),
                        Some(*line),
                        *edit,
                        &worktree,
                        window,
                        cx,
                    );
                }
                this.mark_seen();
                cx.notify();
            },
        );
        self.chooser = Some(Open::new(
            search.into(),
            restore,
            self.leaf_in_view(),
            events,
        ));
        cx.notify();
    }

    /// The text selected in the chat, diff or file that has focus.
    fn focused_text(&self, window: &Window, cx: &App) -> Option<String> {
        let in_panel = || self.shown_changes()?.read(cx).focused_text(window, cx);
        let in_chat = || self.selected_chat()?.read(cx).focused_text(window, cx);
        in_panel().or_else(in_chat)
    }
}
