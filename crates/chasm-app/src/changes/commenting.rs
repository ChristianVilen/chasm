//! Writing, editing and sending the review's comments, and what a reply
//! to them changes.

use super::drafts::is_live;
use super::*;

impl ChangesView {
    /// Why the lines of `anchor` in the file at `path` aren't drawn, if
    /// they aren't: their file isn't shown or its diff hasn't them, or
    /// their text changed. A diff not read yet is taken to have them.
    pub(super) fn away(&self, path: &str, anchor: &Anchor) -> Option<&'static str> {
        self.away_with(path, |prepared| review::place(prepared, anchor))
    }

    /// Why a saved comment isn't drawn under its lines, if they were
    /// looked for.
    pub(super) fn comment_away(&self, comment: &Comment) -> Option<&'static str> {
        if comment.lost && self.shares_lines(comment.home.as_ref()) {
            return Some("outdated");
        }
        self.away_with(&comment.path, |prepared| self.comment_at(comment, prepared))
    }

    /// The scope shown has the lines of `home` under the same numbers: it
    /// is that one, or both show the files as they are now.
    fn shares_lines(&self, home: Option<&ChangeScope>) -> bool {
        home.is_none_or(|home| *home == self.scope || is_live(home) && is_live(&self.scope))
    }

    /// Where a saved comment is in the rows read of its file; stale if other
    /// lines are there. Turns have them by their numbers, as far as those
    /// lines are the same; a commit's lines are only its own.
    pub(super) fn comment_at(&self, comment: &Comment, prepared: &Prepared) -> Option<Placed> {
        let turn = |scope: &ChangeScope| matches!(scope, ChangeScope::Turn { .. });
        let by_number = (comment.home.as_ref()).is_some_and(|home| {
            !settled(home) && !settled(&self.scope) && (turn(home) || turn(&self.scope))
        });
        if comment.lost || !(by_number || self.shares_lines(comment.home.as_ref())) {
            return None;
        }
        let placed = review::place(prepared, &comment.anchor);
        if placed.is_some_and(|p| !p.stale) || comment.home.as_ref() == Some(&self.scope) {
            return placed;
        }
        review::place_new(prepared, &comment.anchor).or(placed)
    }

    /// Why what `place` finds in the file at `path` isn't drawn.
    fn away_with(
        &self,
        path: &str,
        place: impl FnOnce(&Prepared) -> Option<Placed>,
    ) -> Option<&'static str> {
        let shown = (self.files().iter()).any(|f| {
            f.path == path
                && !(self.hide_tests && review::is_test(path))
                && !(self.ignore_whitespace && f.whitespace_only)
        });
        if !shown {
            return Some("not in this view");
        }
        match self.patches.get(path) {
            Some(Patch::Ready { prepared, .. }) => match place(prepared) {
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

    /// The code of row `row` of the file at `file`, drawn in `column`, was
    /// clicked: a comment opens on it. A press that selected text does
    /// nothing more, and a second click, which selects a word, closes the
    /// empty comment the first one opened.
    pub(super) fn click_line(
        &mut self,
        file: usize,
        row: usize,
        column: Option<Side>,
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.selection.read(cx);
        if clicks > 1 {
            if !self.draft_has_text(cx)
                && let Some(drafting) = self.drafting.take()
            {
                self.relist_path(&drafting.path);
                self.release(cx);
                cx.notify();
            }
            return;
        }
        if selection.moved() || selection.range().is_some() {
            return;
        }
        self.press(file, row, column, false, window, cx);
        self.open_draft(false, window, cx);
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
        let file = self.files().iter().find(|f| f.path == pick.path);
        let old_path = file.and_then(|f| f.old_path.clone().filter(|_| f.status == 'R'));
        self.redraft(Drafting {
            path: pick.path,
            old_path,
            anchor,
            press,
            edit,
            scope,
            home: Some(self.scope.clone()),
            lost: false,
        });
        self.reveal_draft = true;
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// `drafting` becomes the comment being written: its file's items
    /// and those of the file of the one it replaces are brought up to
    /// date.
    fn redraft(&mut self, drafting: Drafting) {
        let path = drafting.path.clone();
        self.draft_behind = false;
        let before = self.drafting.replace(drafting);
        if let Some(before) = before.filter(|d| d.path != path) {
            self.relist_path(&before.path);
        }
        self.relist_path(&path);
    }

    /// Brings the comment being written into view and shakes it, for a
    /// pick that would have dropped its text.
    pub(super) fn nudge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drafting.is_none() {
            return;
        }
        match self.items.iter().position(|i| matches!(i, Item::Draft(_))) {
            Some(at) => {
                self.settling = None;
                self.went_to = None;
                self.bring_draft(at);
            }
            None => self.go_to_draft(cx),
        }
        self.nudged += 1;
        self.go_on_writing(cx);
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
        self.write_on(&comment.text, cx);
        let here = match self.patches.get(&comment.path) {
            Some(Patch::Ready { prepared, .. }) => {
                (self.comment_at(&comment, prepared).filter(|p| !p.stale))
                    .and_then(|p| review::anchor(prepared, p.a, p.b, comment.anchor.side))
            }
            _ => None,
        };
        let (home, lost) = match here {
            Some(_) => (Some(self.scope.clone()), false),
            None => (comment.home, comment.lost),
        };
        let anchor = here.unwrap_or(comment.anchor);
        self.redraft(Drafting {
            home,
            lost,
            path: comment.path,
            old_path: comment.old_path,
            press: anchor.first,
            anchor,
            edit: Some(id),
            scope: comment.scope,
        });
        self.reveal_draft = true;
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// The comment being written as it would be saved, unless it has no
    /// text. One that edits a saved comment has its id.
    fn draft_comment(&self, cx: &App) -> Option<Comment> {
        let drafting = self.drafting.as_ref()?;
        let text = self.editor.read(cx).text_to_send().trim().to_owned();
        (!text.is_empty()).then(|| Comment {
            id: drafting.edit.unwrap_or(self.next_id + 1),
            scope: drafting.scope.clone(),
            path: drafting.path.clone(),
            old_path: drafting.old_path.clone(),
            anchor: drafting.anchor.clone(),
            text,
            home: drafting.home.clone(),
            lost: drafting.lost,
            left_out: false,
        })
    }

    /// Closes the comment being written, and gives the diff the keys.
    fn close_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gone = self.drafting.take();
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        window.focus(&self.focus, cx);
        if let Some(drafting) = gone {
            self.relist_path(&drafting.path);
        }
        self.release(cx);
        cx.notify();
    }

    pub(super) fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(comment), Some(worktree)) = (self.draft_comment(cx), self.worktree.clone())
        else {
            return;
        };
        self.next_id = self.next_id.max(comment.id);
        let list = self.comments.entry(worktree).or_default();
        match list.iter_mut().find(|c| c.id == comment.id) {
            Some(saved) => {
                *saved = Comment {
                    left_out: saved.left_out,
                    ..comment
                }
            }
            None => list.push(comment),
        }
        self.outcome = None;
        self.close_draft(window, cx);
    }

    /// Sends the comment being written by itself, leaving the saved ones,
    /// but for the one it edits, which goes with it. It stays open if it
    /// can't be sent, and is saved if chasmd refuses it.
    pub(super) fn send_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(comment), Some(worktree)) = (self.draft_comment(cx), self.worktree.clone())
        else {
            return;
        };
        let (Some(to), None) = (self.goes(), self.no_send(cx)) else {
            return self.say_not_now(cx);
        };
        // It is kept as sent from here on, and not as written.
        let drafting = self.drafting.take();
        let list = self.comments.entry(worktree.clone()).or_default();
        let saved = (list.iter().position(|c| c.id == comment.id)).map(|at| (at, list.remove(at)));
        self.next_id = self.next_id.max(comment.id);
        let sent = self.dispatch_one(to, worktree.clone(), vec![comment], &[], cx);
        self.drafting = drafting;
        if sent.is_err() {
            if let Some((at, saved)) = saved {
                (self.comments.entry(worktree).or_default()).insert(at, saved);
            }
            return self.say_not_now(cx);
        }
        self.close_draft(window, cx);
    }

    /// Why no comments can be sent now, if so.
    pub(super) fn no_send(&self, cx: &App) -> Option<String> {
        let to = match self.goes() {
            None => return Some("no agent works in this worktree".to_owned()),
            Some(Goes::Chat(chat)) => Some(crate::actions::Busy::Comments(chat.id)),
            Some(Goes::New(_)) => None,
        };
        let hub = self.hub.read(cx);
        if hub.state().offline() {
            Some(crate::review_failure::away(hub, cx))
        } else if self.sending.is_some()
            || to.is_some_and(|busy| self.actions.read(cx).is_busy(&busy))
        {
            Some("other comments are still on their way".to_owned())
        } else {
            (!hub.state().can_act()).then(|| "a chat is still loading".to_owned())
        }
    }

    /// Says that comments weren't sent, and why while that is so.
    fn say_not_now(&mut self, cx: &mut Context<Self>) {
        self.outcome = (self.worktree.clone()).map(|worktree| (worktree, Outcome::NotNow));
        cx.notify();
    }

    pub(super) fn cancel_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Why it couldn't be sent goes with it.
        self.outcome = None;
        self.close_draft(window, cx);
    }

    pub(super) fn remove_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(list) = (self.worktree.as_ref()).and_then(|w| self.comments.get_mut(w)) else {
            return;
        };
        let Some(at) = list.iter().position(|c| c.id == id) else {
            return;
        };
        let comment = list.remove(at);
        if list.is_empty()
            && self.sending.is_none()
            && self.threads.none_checked()
            && let Some(worktree) = self.worktree.clone()
        {
            self.unpick_recipient(&worktree);
        }
        self.close_stale_menu();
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

    /// Those of [`Self::pending`] that go with what is sent next. Without
    /// review threads beside them there is nothing to choose: all go.
    pub(super) fn checked_comments(&self) -> impl Iterator<Item = &Comment> {
        let choose = self.chooses();
        self.pending()
            .iter()
            .filter(move |c| !(choose && c.left_out))
    }

    /// How many comments and review threads go with what is sent next.
    pub(super) fn going_out(&self) -> usize {
        self.checked_comments().count() + self.checked_threads().count()
    }

    /// Has the user's comment `id` go with what is sent next, or stay.
    pub(super) fn choose_comment(&mut self, id: u64, checked: bool, cx: &mut Context<Self>) {
        let list = (self.worktree.as_ref()).and_then(|w| self.comments.get_mut(w));
        for comment in list.into_iter().flatten().filter(|c| c.id == id) {
            comment.left_out = !checked;
        }
        self.go_on();
        self.close_stale_menu();
        cx.notify();
    }

    /// Leaves all of the user's comments out of what is sent next, or has all
    /// go if none does.
    pub(super) fn choose_own(&mut self, cx: &mut Context<Self>) {
        let left_out = self.checked_comments().next().is_some();
        let list = (self.worktree.as_ref()).and_then(|w| self.comments.get_mut(w));
        for comment in list.into_iter().flatten() {
            comment.left_out = left_out;
        }
        self.go_on();
        self.close_stale_menu();
        cx.notify();
    }

    /// Sends this worktree's comments and review threads that are checked
    /// as one prompt. The comments leave the list while on their way, and
    /// come back if chasmd refuses them; what becomes of the threads chasmd
    /// tells. Not while one of the comments is being edited.
    pub(crate) fn send(&mut self, cx: &mut Context<Self>) {
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        let mut going: Vec<_> = self.checked_comments().cloned().collect();
        let threads: Vec<_> = self.checked_threads().map(|t| t.key).collect();
        if going.is_empty() && threads.is_empty() || self.editing() {
            return;
        }
        let (Some(to), None) = (self.goes(), self.no_send(cx)) else {
            return self.say_not_now(cx);
        };
        self.in_order(&mut going);
        if let Some(list) = self.comments.get_mut(&worktree) {
            list.retain(|c| going.iter().all(|g| g.id != c.id));
        }
        self.relist();
        match self.dispatch(to, worktree.clone(), going, &threads, cx) {
            Ok(()) => {
                if self.maximised {
                    cx.emit(ChangesEvent::Maximise(false));
                }
            }
            Err(comments) => {
                self.give_back(worktree, comments);
                self.say_not_now(cx);
            }
        }
        cx.notify();
    }

    /// Why the comment `of` can't be sent by itself now, if it can't.
    pub(super) fn one_blocked(&self, of: Marked) -> Option<&'static str> {
        let edited = self.drafting.as_ref().and_then(|d| d.edit);
        if self.goes().is_none() {
            Some("no agent here")
        } else if self.sending.is_some() {
            Some("others are on their way")
        } else if edited.is_some_and(|id| of == Marked::Own(id)) {
            Some("being edited")
        } else {
            None
        }
    }

    /// Sends the comment `only` is of by itself, whether it is chosen or
    /// not, and leaves what is chosen of the others.
    pub fn send_only(&mut self, only: &OnlyThis, cx: &mut Context<Self>) {
        let here = self.worktree.as_ref() == Some(&only.worktree);
        if !here || self.one_blocked(only.of).is_some() {
            return;
        }
        let (Some(to), None) = (self.goes(), self.no_send(cx)) else {
            return self.say_not_now(cx);
        };
        let worktree = only.worktree.clone();
        let (comments, keys) = match only.of {
            Marked::Thread(key) if self.thread(key).is_none() => return,
            Marked::Thread(key) => (Vec::new(), vec![key]),
            Marked::Own(id) => {
                let list = self.comments.entry(worktree.clone()).or_default();
                let Some(at) = list.iter().position(|c| c.id == id) else {
                    return;
                };
                (vec![list.remove(at)], Vec::new())
            }
        };
        self.relist();
        if let Err(comments) = self.dispatch_one(to, worktree.clone(), comments, &keys, cx) {
            self.give_back(worktree, comments);
            self.say_not_now(cx);
        }
        cx.notify();
    }

    /// [`Self::dispatch`] of one comment. A maximised panel stays, but for a
    /// new chat, which it would cover as that shows.
    fn dispatch_one(
        &mut self,
        to: Goes,
        worktree: WorktreeRef,
        comments: Vec<Comment>,
        threads: &[u64],
        cx: &mut Context<Self>,
    ) -> Result<(), Vec<Comment>> {
        let uncovers = self.maximised && matches!(to, Goes::New(_));
        self.dispatch(to, worktree, comments, threads, cx)?;
        if uncovers {
            cx.emit(ChangesEvent::Maximise(false));
        }
        Ok(())
    }

    /// Has `comments` join the others of `worktree` again.
    fn give_back(&mut self, worktree: WorktreeRef, comments: Vec<Comment>) {
        let shown = self.worktree.as_ref() == Some(&worktree);
        let paths: HashSet<String> = comments.iter().map(|c| c.path.clone()).collect();
        comments::put_back(self.comments.entry(worktree).or_default(), comments);
        if shown {
            // Their files may have been renamed or changed meanwhile.
            self.rename_comments();
            for path in paths {
                self.follow_saved(&path, None, None);
            }
        }
        self.relist();
    }

    /// Sends `comments` on `worktree` and the review threads with these keys
    /// to `to` as one prompt, starting the chat first if it is a new one;
    /// refused by chasmd, they join the saved ones. Gives them back if they
    /// can't be sent now.
    fn dispatch(
        &mut self,
        to: Goes,
        worktree: WorktreeRef,
        comments: Vec<Comment>,
        keys: &[u64],
        cx: &mut Context<Self>,
    ) -> Result<(), Vec<Comment>> {
        let going: HashSet<u64> = comments.iter().map(|c| c.id).collect();
        // Threads that don't show here still wait to be sent.
        let all =
            self.pending().iter().all(|c| going.contains(&c.id)) && self.threads.checked_but(keys);
        let mut told = comments.clone();
        for comment in &mut told {
            if self.comment_away(comment) == Some("outdated") {
                comment.anchor.range.push_str(cited::CHANGED);
            }
        }
        let (text, threads) = match self.with_threads(&told, keys, cx) {
            Some((text, threads)) => (text, Some(threads)),
            None => (comments::prompt(&told), None),
        };
        let mut sending = Sending {
            id: chasm_client::new_action_id(),
            worktree,
            to: None,
            name: "a new chat".to_owned(),
            comments,
            threads,
            text,
            all,
        };
        match to {
            Goes::Chat(chat) => {
                (sending.to, sending.name) = (Some(chat.id), chat.title);
                self.sending = Some(sending.clone());
                self.keep_now(cx);
                let (text, threads) = (sending.text.clone(), sending.threads.clone());
                let sent = (self.actions).update(cx, |a, cx| {
                    a.send_comments(sending.id, chat.id, text, threads, cx)
                });
                if !sent {
                    self.sending = None;
                    return Err(sending.comments);
                }
            }
            Goes::New(harness) => {
                let at = &sending.worktree;
                let id = (self.actions).update(cx, |a, cx| a.start_chat(at, harness, cx));
                let Some(id) = id else {
                    return Err(sending.comments);
                };
                cx.emit(ChangesEvent::ChatStarting(id, at.clone()));
                sending.id = id;
                self.sending = Some(sending);
            }
        }
        self.go_on();
        // Their cards fold once they are gone.
        self.threads.open.retain(|key| !keys.contains(key));
        self.close_stale_menu();
        Ok(())
    }

    pub(super) fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if self.choice_acked(acked, cx) {
            return;
        }
        let Some(mut sending) = self.sending.take_if(|s| s.id == acked.id) else {
            return;
        };
        let worktree = sending.worktree.clone();
        let refused = match (&acked.result, sending.to) {
            (
                ActResult::Done {
                    created: Some(Created::Session { session }),
                    ..
                },
                None,
            ) => {
                // If its prompt is refused, sending again goes to this chat
                // rather than starting another.
                self.pick_recipient(worktree, SendTo::Chat(*session));
                sending.id = chasm_client::new_action_id();
                sending.to = Some(*session);
                self.sending = Some(sending.clone());
                self.keep_now(cx);
                self.actions.update(cx, |a, cx| {
                    a.send_first(sending.id, *session, sending.text, sending.threads, cx)
                });
                return cx.notify();
            }
            (ActResult::Done { .. }, None) => Some("Not sent: no chat was started".to_owned()),
            (ActResult::Done { .. }, Some(_)) => None,
            (ActResult::Rejected { reason }, None) => Some(format!(
                "Not sent, as no chat started: {}",
                crate::review_failure::refusal(reason)
            )),
            (ActResult::Rejected { reason }, Some(_)) => Some(sent::refused(reason)),
        };
        let outcome = match refused {
            None => {
                if sending.all {
                    self.unpick_recipient(&worktree);
                }
                // The line tells of threads.
                sending.threads.is_none().then(|| {
                    let sent = plural(sending.comments.len(), "comment", "comments");
                    let stop = if sending.name.ends_with('.') { "" } else { "." };
                    Outcome::Sent(format!("Sent {sent} to {}{stop}", sending.name))
                })
            }
            Some(why) => {
                if let Some(to) = sending.to {
                    self.pick_recipient(worktree.clone(), SendTo::Chat(to));
                }
                self.give_back(worktree.clone(), sending.comments);
                Some(Outcome::Refused(why))
            }
        };
        self.outcome = outcome.map(|outcome| (worktree, outcome));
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
