//! Writing, editing and sending the review's comments, and what a reply
//! to them changes.

use super::*;

impl ChangesView {
    /// Why the lines of `anchor` in the file at `path` aren't drawn, if
    /// they aren't: their file isn't shown or its diff hasn't them, or
    /// their text changed. A diff not read yet is taken to have them.
    pub(super) fn away(&self, path: &str, anchor: &Anchor) -> Option<&'static str> {
        let shown = (self.files().iter()).any(|f| {
            f.path == path
                && !(self.hide_tests && review::is_test(path))
                && !(self.ignore_whitespace && f.whitespace_only)
        });
        if !shown {
            return Some("not in this view");
        }
        match self.patches.get(path) {
            Some(Patch::Ready { prepared, .. }) => match review::place(prepared, anchor) {
                None => Some("not in this view"),
                Some(placed) if placed.stale => Some("outdated"),
                Some(_) => None,
            },
            Some(Patch::Note(_)) => Some("not in this view"),
            None => None,
        }
    }

    /// The comment being written has text in it.
    pub(super) fn draft_has_text(&self, cx: &App) -> bool {
        self.drafting.is_some() && !self.editor.read(cx).text().trim().is_empty()
    }

    /// The pointer pressed the gutter of row `row` of the file at `file`,
    /// drawn in `column`: a shift-press extends the comment being written
    /// on that file; otherwise a pick starts there, unless a comment with
    /// text is being written, which is brought into view instead.
    pub(super) fn press(
        &mut self,
        file: usize,
        row: usize,
        column: Option<Side>,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.files().get(file).map(|f| f.path.clone()) else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&path) else {
            return;
        };
        if shift
            && let Some(drafting) = self.drafting.as_ref().filter(|d| d.path == path)
            && let Some(from) = review::row_of(prepared, drafting.press)
        {
            // Side by side, it stays on the side it was written on.
            let column = column.and(drafting.anchor.side);
            let to = review::reach(prepared, from, row);
            self.pick = Some(Pick {
                path,
                column,
                from,
                to,
            });
            return self.open_draft(true, window, cx);
        }
        if self.draft_has_text(cx) {
            return self.nudge(window, cx);
        }
        if let Some(drafting) = self.drafting.take() {
            self.relist_path(&drafting.path);
        }
        self.pick = Some(Pick {
            path,
            column,
            from: row,
            to: row,
        });
        cx.notify();
    }

    /// The pointer moved over row `row` of the file at `path`, drawn in
    /// `column`, while picking: the pick reaches it, within its hunk and
    /// its column.
    pub(super) fn drag_to(
        &mut self,
        path: &str,
        row: usize,
        column: Option<Side>,
        cx: &mut Context<Self>,
    ) {
        let Some(pick) = (self.pick.as_mut()).filter(|p| p.path == path && p.column == column)
        else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(path) else {
            return;
        };
        let to = review::reach(prepared, pick.from, row);
        if to != pick.to {
            pick.to = to;
            cx.notify();
        }
    }

    /// The pick ended: a comment opens on its lines, under the last one,
    /// keeping the text and the comment edited of the one being written
    /// if it was extended.
    pub(super) fn open_draft(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pick) = self.pick.take() else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&pick.path) else {
            return;
        };
        let (a, b) = (pick.from.min(pick.to), pick.from.max(pick.to));
        let Some(anchor) = review::anchor(prepared, a, b, pick.column) else {
            return cx.notify();
        };
        let press = (review::line(prepared, pick.from))
            .map(|l| (l.old, l.new))
            .unwrap_or_default();
        let kept = self.drafting.as_ref().filter(|_| keep);
        let edit = kept.and_then(|d| d.edit);
        let scope = kept.map_or_else(|| self.scope_label(), |d| d.scope.clone());
        if !keep {
            self.editor.update(cx, |e, cx| e.set_text("", cx));
        }
        self.redraft(Drafting {
            path: pick.path,
            anchor,
            press,
            edit,
            scope,
        });
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// `drafting` becomes the comment being written: its file's items
    /// and those of the file of the one it replaces are brought up to
    /// date.
    fn redraft(&mut self, drafting: Drafting) {
        let path = drafting.path.clone();
        let before = self.drafting.replace(drafting);
        if let Some(before) = before.filter(|d| d.path != path) {
            self.relist_path(&before.path);
        }
        self.relist_path(&path);
    }

    /// Brings the comment being written into view and shakes it, for a
    /// pick that would have dropped its text.
    pub(super) fn nudge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drafting) = &self.drafting else {
            return;
        };
        match self.items.iter().position(|i| matches!(i, Item::Draft(_))) {
            Some(at) => self.list.scroll_to_reveal_item(at),
            None => {
                let (path, anchor) = (drafting.path.clone(), drafting.anchor.clone());
                self.go(path, anchor, cx);
            }
        }
        self.nudged += 1;
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// Edits the saved comment `id` in place.
    pub(super) fn edit_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft_has_text(cx) {
            return self.nudge(window, cx);
        }
        let Some(comment) = self.pending().iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.editor
            .update(cx, |e, cx| e.set_text(&comment.text, cx));
        self.redraft(Drafting {
            path: comment.path,
            press: comment.anchor.first,
            anchor: comment.anchor,
            edit: Some(id),
            scope: comment.scope,
        });
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    pub(super) fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().trim().to_owned();
        let (Some(drafting), Some(worktree)) = (self.drafting.take(), self.worktree.clone()) else {
            return;
        };
        if text.is_empty() {
            self.drafting = Some(drafting);
            return;
        }
        let path = drafting.path.clone();
        let list = self.comments.entry(worktree).or_default();
        match drafting
            .edit
            .and_then(|id| list.iter_mut().find(|c| c.id == id))
        {
            Some(comment) => {
                comment.anchor = drafting.anchor;
                comment.text = text;
            }
            None => {
                self.next_id += 1;
                list.push(Comment {
                    id: self.next_id,
                    scope: drafting.scope,
                    path: drafting.path,
                    anchor: drafting.anchor,
                    text,
                });
            }
        }
        self.outcome = None;
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        window.focus(&self.focus, cx);
        self.relist_path(&path);
        self.release(cx);
        cx.notify();
    }

    pub(super) fn cancel_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gone = self.drafting.take();
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        window.focus(&self.focus, cx);
        if let Some(drafting) = gone {
            self.relist_path(&drafting.path);
        }
        self.release(cx);
        cx.notify();
    }

    pub(super) fn remove_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(list) = (self.worktree.as_ref()).and_then(|w| self.comments.get_mut(w)) else {
            return;
        };
        let Some(at) = list.iter().position(|c| c.id == id) else {
            return;
        };
        let comment = list.remove(at);
        // Its edit goes with it, or saving it would add it back.
        if self.drafting.as_ref().is_some_and(|d| d.edit == Some(id)) {
            self.drafting = None;
            self.editor.update(cx, |e, cx| e.set_text("", cx));
            self.refocus = true;
            self.release(cx);
        }
        self.relist_path(&comment.path);
        cx.notify();
    }

    /// The comments on this worktree, not sent yet.
    pub(super) fn pending(&self) -> &[Comment] {
        (self.worktree.as_ref())
            .and_then(|w| self.comments.get(w))
            .map_or(&[], Vec::as_slice)
    }

    /// A saved comment is being edited: its saved text isn't what the
    /// reader means to send.
    pub(super) fn editing(&self) -> bool {
        self.drafting.as_ref().is_some_and(|d| d.edit.is_some())
    }

    /// Sends this worktree's comments as one prompt. They leave the list
    /// while on their way, and come back if chasmd refuses them. Not while
    /// one of them is being edited.
    pub(super) fn send(&mut self, cx: &mut Context<Self>) {
        let (Some(recipient), Some(worktree)) = (self.recipient.clone(), self.worktree.clone())
        else {
            return;
        };
        if self.pending().is_empty() || self.sending.is_some() || self.editing() {
            return;
        }
        let comments = self.comments.remove(&worktree).unwrap_or_default();
        self.relist();
        let text = comments::prompt(&comments);
        let id = self
            .actions
            .update(cx, |a, cx| a.send_text(recipient.id, text, cx));
        match id {
            Some(id) => {
                if self.maximised {
                    cx.emit(ChangesEvent::Maximise(false));
                }
                self.sending = Some(Sending {
                    id,
                    worktree,
                    to: recipient.title,
                    comments,
                });
            }
            None => {
                self.comments.insert(worktree, comments);
                self.relist();
                self.outcome = Some(("They can't be sent now.".into(), false));
            }
        }
        cx.notify();
    }

    pub(super) fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Some(sending) = self.sending.take_if(|s| s.id == acked.id) else {
            return;
        };
        let outcome = match &acked.result {
            ActResult::Done { .. } => (
                format!(
                    "Sent {} to {}.",
                    plural(sending.comments.len(), "comment", "comments"),
                    sending.to
                ),
                true,
            ),
            ActResult::Rejected { reason } => {
                let list = self.comments.entry(sending.worktree.clone()).or_default();
                list.splice(0..0, sending.comments);
                self.relist();
                (
                    format!("Not sent: {}", crate::actions::draft::describe(reason)),
                    false,
                )
            }
        };
        if self.worktree.as_ref() == Some(&sending.worktree) {
            self.outcome = Some(outcome);
        }
        cx.notify();
    }

    /// The comments on the file at `path`, in any scope: they show
    /// wherever their lines do.
    pub(super) fn comments_on<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = &'a Comment> + 'a {
        (self.pending().iter()).filter(move |c| c.path == path)
    }
}
