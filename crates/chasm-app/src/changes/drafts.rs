//! The comment being written while what it is on changes: it stays on its
//! lines, in its file.

use super::*;

/// A comment being written. Its text is in the panel's editor.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Drafting {
    pub(super) path: String,
    /// See [`Comment::old_path`].
    #[serde(default)]
    pub(super) old_path: Option<String>,
    pub(super) anchor: Anchor,
    /// The line the pick started on, which a shift-press extends from.
    pub(super) press: (Option<u32>, Option<u32>),
    /// The saved comment it edits, by id.
    pub(super) edit: Option<u64>,
    /// The scope it was written in, as its prompt names it.
    pub(super) scope: String,
    /// That scope, whose rows its lines are followed in; none if it isn't
    /// known, and then its lines are only looked up by their numbers.
    #[serde(default)]
    pub(super) home: Option<ChangeScope>,
    /// Its lines changed or went: whatever has their numbers now isn't
    /// them.
    #[serde(default)]
    pub(super) lost: bool,
}

impl Drafting {
    /// Its lines, once read as `new`: found by where the rows `old` had
    /// went, `rows`, or without those, by their text if it is there once.
    fn follow(&mut self, old: Option<&Prepared>, rows: Option<&[Option<usize>]>, new: &Prepared) {
        let placed = (old.filter(|_| !self.lost))
            .and_then(|old| Some((old, review::place(old, &self.anchor)?)))
            .filter(|(_, placed)| !placed.stale);
        let found = match (placed, rows) {
            (Some((old, placed)), Some(rows)) => {
                let now = |row: usize| rows.get(row).copied().flatten();
                let found = now(placed.a).zip(now(placed.b));
                let press = review::row_of(old, self.press).and_then(now);
                let found = found.and_then(|(a, b)| self.moved_to(new, a, b, press));
                self.lost = found.is_none();
                found
            }
            _ if !self.lost && review::place(new, &self.anchor).is_some_and(|p| !p.stale) => None,
            _ => review::find(new, &self.anchor).and_then(|(a, b)| self.moved_to(new, a, b, None)),
        };
        if let Some((anchor, press)) = found {
            (self.anchor, self.press, self.lost) = (anchor, press, false);
        }
    }

    /// Its anchor and the line it is extended from at rows `a` to `b`, if
    /// those are its lines as they were.
    #[allow(clippy::type_complexity)]
    fn moved_to(
        &self,
        rows: &Prepared,
        a: usize,
        b: usize,
        press: Option<usize>,
    ) -> Option<(Anchor, (Option<u32>, Option<u32>))> {
        let anchor = review::anchor(rows, a, b, self.anchor.side)?;
        if anchor.lines != self.anchor.lines {
            return None;
        }
        let press = (press.and_then(|row| review::line(rows, row)))
            .map_or(anchor.first, |line| (line.old, line.new));
        Some((anchor, press))
    }
}

/// Which of `files` is the one at `path`, which was at `old` before it was
/// renamed: it can have been renamed since, or back.
fn file_now<'a>(
    files: &'a [ChangedFile],
    path: &str,
    old: Option<&str>,
) -> Option<&'a ChangedFile> {
    let renamed = |f: &&ChangedFile| {
        let from = f.old_path.as_deref().filter(|_| f.status == 'R');
        from.is_some_and(|from| from == path || Some(from) == old)
    };
    (files.iter().find(|f| f.path == path))
        .or_else(|| files.iter().find(renamed))
        .or_else(|| {
            files
                .iter()
                .find(|f| Some(f.path.as_str()) == old && f.status != 'D')
        })
}

/// The scope shows the files as they are now, whose lines have the same
/// numbers in every such scope.
pub(super) fn is_live(scope: &ChangeScope) -> bool {
    matches!(
        scope,
        ChangeScope::Uncommitted {}
            | ChangeScope::Branch {}
            | ChangeScope::Since { .. }
            | ChangeScope::From { .. }
            | ChangeScope::Stopped {}
    )
}

impl ChangesView {
    /// The changes moved: reads them again, or once the comment being
    /// written is added or dropped.
    pub(super) fn moved_on(&mut self, cx: &mut Context<Self>) {
        self.state_behind();
        self.read_history(cx);
        if self.drafting.is_some() {
            self.held = true;
            self.draft_behind = true;
        } else if !(settled(self.scope_picked()) && matches!(self.listing, Listing::Ready(_))) {
            self.refresh_files(cx);
        }
    }

    /// Puts the comment being written away under `left`, the worktree the
    /// panel left, with its text, and brings back the one put away under
    /// the worktree it shows now.
    pub(super) fn park(&mut self, left: Option<WorktreeRef>, cx: &mut Context<Self>) {
        let gone = self.drafting.take();
        let had = gone.is_some();
        // One with no text isn't kept.
        let text = self.editor.read(cx).text().to_owned();
        if let (Some(drafting), Some(left)) = (gone, left)
            && !text.trim().is_empty()
        {
            self.parked.insert(left, (drafting, text));
        }
        let back = (self.worktree.as_ref()).and_then(|w| self.parked.remove(w));
        if had || back.is_some() {
            self.refocus = true;
            let text = back.as_ref().map_or("", |(_, text)| text.as_str());
            self.write_on(text, cx);
        }
        self.drafting = back.map(|(drafting, _)| drafting);
        // Its files may have changed unseen.
        self.draft_behind = true;
    }

    /// Puts `text` in the box to be written on, with the cursor after it.
    pub(super) fn write_on(&self, text: &str, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.set_text(text, cx));
        self.go_on_writing(cx);
    }

    /// Puts the cursor after the text of the comment being written.
    pub(super) fn go_on_writing(&self, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| {
            let end = e.text().len();
            e.select_range(end..end, cx);
        });
    }

    /// The scope shown is the one `drafting` was written in.
    fn at_home(&self, drafting: &Drafting) -> bool {
        drafting
            .home
            .as_ref()
            .is_none_or(|home| *home == self.scope)
    }

    /// Where `drafting` is in the patch read of the file at `path`, if its
    /// very lines are there. Another scope has them by their numbers in
    /// the files as they are now, while those are as when it was written.
    pub(super) fn draft_at(
        &self,
        drafting: &Drafting,
        path: &str,
        prepared: &Prepared,
    ) -> Option<Placed> {
        if drafting.path != path || drafting.lost {
            return None;
        }
        let placed = if self.at_home(drafting) {
            review::place(prepared, &drafting.anchor)
        } else {
            let live = is_live(&self.scope) && drafting.home.as_ref().is_some_and(is_live);
            (live && !self.draft_behind)
                .then(|| review::place_new(prepared, &drafting.anchor))
                .flatten()
        };
        placed.filter(|placed| !placed.stale)
    }

    /// Why the comment being written isn't drawn under its lines, if they
    /// were looked for.
    pub(super) fn draft_away(&self, drafting: &Drafting) -> Option<&'static str> {
        if drafting.lost && self.at_home(drafting) {
            return Some("outdated");
        }
        match self.patches.get(&drafting.path) {
            Some(Patch::Ready { prepared, .. })
                if self.draft_at(drafting, &drafting.path, prepared).is_none() =>
            {
                match self.at_home(drafting) {
                    true => self.away(&drafting.path, &drafting.anchor),
                    false => Some("not in this view"),
                }
            }
            _ => self.away(&drafting.path, &drafting.anchor),
        }
    }

    /// Brings the comment being written into view: here if its lines are,
    /// else in the scope it was written in.
    pub(super) fn go_to_draft(&mut self, cx: &mut Context<Self>) {
        let Some(drafting) = self.drafting.clone() else {
            return;
        };
        let here = match self.patches.get(&drafting.path) {
            Some(Patch::Ready { prepared, .. }) => {
                self.draft_at(&drafting, &drafting.path, prepared).is_some()
            }
            _ => false,
        };
        // A turn of another agent isn't offered now.
        let home = drafting.home.filter(|home| match home {
            ChangeScope::Turn { session, .. } => {
                self.recipient.as_ref().is_some_and(|r| r.id == *session)
            }
            _ => true,
        });
        match home {
            Some(home) if !here && home != *self.scope_picked() => {
                self.show_changes(cx);
                if self.hide_tests && review::is_test(&drafting.path) {
                    self.set_tests(false, cx);
                }
                self.set_scope(home, cx);
                self.going = Some((drafting.path, Goal::Comment(drafting.anchor)));
                self.arrive(cx);
            }
            _ => self.go(drafting.path, drafting.anchor, cx),
        }
    }

    /// Has the box that takes what is typed be in view: over the list while
    /// it isn't under its lines, such as until its file is read, and where
    /// it is in the diff once something is typed.
    pub(super) fn keep_draft_seen(&mut self, window: &Window) {
        let typed = std::mem::take(&mut self.typed);
        let writing = self.drafting.is_some() && self.editor_focus.is_focused(window);
        let at = (self.items.iter()).position(|i| matches!(i, Item::Draft(_)));
        let drawn = at.is_some() && self.whole().is_none();
        self.draft_boxed = writing && !drawn;
        let Some(at) = at.filter(|_| writing && typed && drawn) else {
            return;
        };
        self.bring_draft(at);
    }

    /// Brings the box of the comment being written, the item at `at`, into
    /// view as far as it isn't.
    pub(super) fn bring_draft(&mut self, at: usize) {
        let (above, below) = self.covered(at);
        // Longer than the view, it can't be there whole.
        let fits = (self.list.bounds_for_item(at))
            .is_none_or(|b| b.size.height <= self.list.viewport_bounds().size.height - self.cover);
        if above && (fits || at < self.list.logical_scroll_top().item_ix) {
            self.jump_near(at);
        }
        self.reveal_draft |= (above || below) && fits;
    }

    /// How much of the diff the header kept at its top covers.
    pub(super) fn headed(&self) -> Pixels {
        match self.one_scroll() {
            true => self.cover,
            false => px(0.),
        }
    }

    /// Whether the item at `at` begins above what shows of the diff, and
    /// whether it ends below it or isn't drawn.
    pub(super) fn covered(&self, at: usize) -> (bool, bool) {
        let view = self.list.viewport_bounds();
        let top = self.list.logical_scroll_top();
        let begun = at < top.item_ix || at == top.item_ix && top.offset_in_item > px(0.);
        let cover = self.headed();
        let bounds = self.list.bounds_for_item(at);
        (
            begun || bounds.is_some_and(|b| b.top() < view.top() + cover),
            bounds.is_none_or(|b| b.bottom() > view.bottom()),
        )
    }

    /// The patch of the file at `path` was read again, where `old` was,
    /// whose rows went to `rows`: the comment being written there and the
    /// lines being picked go with their lines.
    pub(super) fn follow_lines(
        &mut self,
        path: &str,
        old: Option<&Patch>,
        rows: Option<&[Option<usize>]>,
    ) {
        if let Some(pick) = self.pick.take_if(|p| p.path == path) {
            let now = |row: usize| rows?.get(row).copied().flatten();
            self.pick =
                now(pick.from)
                    .zip(now(pick.to))
                    .map(|(from, to)| Pick { from, to, ..pick });
        }
        self.follow_saved(path, old, rows);
        let home = (self.drafting.as_ref()).is_some_and(|d| d.path == path && self.at_home(d));
        let (true, Some(Patch::Ready { prepared: new, .. })) = (home, self.patches.get(path))
        else {
            return;
        };
        let old = match old {
            Some(Patch::Ready { prepared, .. }) => Some(&**prepared),
            _ => None,
        };
        if let Some(drafting) = &mut self.drafting {
            drafting.follow(old, rows, new);
            self.draft_behind = false;
        }
    }

    /// The saved comments on the file at `path` go with their lines, as
    /// [`Self::follow_lines`] says. Only a scope with the lines of the one
    /// they were last found in moves them.
    pub(super) fn follow_saved(
        &mut self,
        path: &str,
        old: Option<&Patch>,
        rows: Option<&[Option<usize>]>,
    ) {
        let Some(Patch::Ready { prepared: new, .. }) = self.patches.get(path) else {
            return;
        };
        let old = match old {
            Some(Patch::Ready { prepared, .. }) => Some(&**prepared),
            _ => None,
        };
        let mut followed = Vec::new();
        for comment in self.comments_on(path) {
            let ours = (comment.home.as_ref())
                .is_none_or(|home| *home == self.scope || is_live(home) && is_live(&self.scope));
            if !ours || settled(&self.scope) && !comment.lost {
                continue;
            }
            let placed = |rows| self.comment_at(comment, rows).filter(|p| !p.stale);
            let was = old.and_then(|old| Some((old, placed(old)?)));
            if was.is_none() && placed(new).is_some() {
                continue;
            }
            let mut comment = comment.clone();
            comment.follow(was, rows, new, &self.scope);
            followed.push(comment);
        }
        let list = (self.worktree.as_ref()).and_then(|w| self.comments.get_mut(w));
        for comment in list.into_iter().flatten() {
            if let Some(at) = followed.iter().position(|c| c.id == comment.id) {
                *comment = followed.swap_remove(at);
            }
        }
    }

    /// The comments, saved and being written, on files listed under another
    /// path go along to it.
    pub(super) fn rename_comments(&mut self) {
        if settled(&self.scope) {
            return;
        }
        let Listing::Ready(Changes { files, .. }) = &self.listing else {
            return;
        };
        let moves = |home: &Option<ChangeScope>| !home.as_ref().is_some_and(settled);
        let saved = (self.worktree.as_ref()).and_then(|w| self.comments.get_mut(w));
        let saved = (saved.into_iter().flatten())
            .filter(|c| moves(&c.home))
            .map(|c| (&mut c.path, &mut c.old_path));
        let writing = (self.drafting.iter_mut())
            .filter(|d| moves(&d.home))
            .map(|d| (&mut d.path, &mut d.old_path));
        for (path, old) in saved.chain(writing) {
            let Some(file) = file_now(files, path, old.as_deref()) else {
                continue;
            };
            path.clone_from(&file.path);
            if file.status == 'R' {
                old.clone_from(&file.old_path);
            }
        }
    }

    /// Reads the changes held back while a comment was written.
    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        if self.drafting.is_none() && std::mem::take(&mut self.held) {
            self.refresh(cx);
        }
    }
}
