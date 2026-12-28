//! The order of comments, the user's own and those of review threads, and
//! the keys that go through them.
//!
//! It is the order the diff has them in: by file as listed, then by line.
//! Those of files that aren't in the changes come last.

use super::threads::{At, Thread};
use super::timeline::Area;
use super::*;

/// The comment gone to or pressed last, which the keys act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Marked {
    Thread(u64),
    Own(u64),
}

/// One of them.
#[derive(Clone, Copy)]
pub(super) enum Listed<'a> {
    Thread(&'a Thread),
    Own(&'a Comment),
}

impl Listed<'_> {
    pub fn marked(self) -> Marked {
        match self {
            Listed::Thread(thread) => Marked::Thread(thread.key),
            Listed::Own(comment) => Marked::Own(comment.id),
        }
    }
}

/// Where a comment comes: its file's place in the listing, or the path of one
/// that has none, then its row, a whole file's before the first, or its line
/// until the rows are read.
type Rank = (usize, Option<String>, usize);

/// The places of the files as listed. Files the list leaves out come after
/// those it has, and what is in no file after all.
struct Places(HashMap<usize, usize>);

impl Places {
    fn of(&self, file: Option<usize>) -> usize {
        file.map_or(usize::MAX, |file| {
            self.0.get(&file).copied().unwrap_or(usize::MAX - 1)
        })
    }
}

impl ChangesView {
    fn file_places(&self) -> Places {
        let listed = self.listed_order().into_iter().enumerate();
        Places(listed.map(|(at, file)| (file, at)).collect())
    }

    fn thread_rank(&self, thread: &Thread, places: &Places) -> Rank {
        let row = match self.thread_at(thread) {
            At::Lines(placed, _) => placed.b + 1,
            At::Top(_) => 0,
            At::Away | At::Unknown => self.last_line(thread),
        };
        let file = self.file_of(thread);
        let path = file.is_none().then(|| self.thread_path(thread).to_owned());
        (places.of(file), path, row)
    }

    fn own_rank(&self, comment: &Comment, places: &Places) -> Rank {
        let file = self.files().iter().position(|f| f.path == comment.path);
        let placed = match self.patches.get(&comment.path) {
            Some(Patch::Ready { prepared, .. }) => self.comment_at(comment, prepared),
            _ => None,
        };
        let line = || comment.anchor.last.1.or(comment.anchor.last.0).unwrap_or(0) as usize;
        let path = file.is_none().then(|| comment.path.clone());
        (places.of(file), path, placed.map_or_else(line, |p| p.b + 1))
    }

    /// The review threads as the diff has them.
    pub(super) fn threads_in_order(&self) -> Vec<&Thread> {
        let places = self.file_places();
        let mut threads: Vec<_> = self.threads().iter().collect();
        threads.sort_by_cached_key(|t| self.thread_rank(t, &places));
        threads
    }

    /// `own` comments as the diff has them.
    pub(super) fn in_order(&self, own: &mut [Comment]) {
        let places = self.file_places();
        own.sort_by_cached_key(|c| self.own_rank(c, &places));
    }

    fn ranked(&self) -> Vec<(Rank, Listed<'_>)> {
        let places = self.file_places();
        let threads =
            (self.threads().iter()).map(|t| (self.thread_rank(t, &places), Listed::Thread(t)));
        let own = (self.pending().iter()).map(|c| (self.own_rank(c, &places), Listed::Own(c)));
        let mut all: Vec<_> = threads.chain(own).collect();
        all.sort_by(|(a, _), (b, _)| a.cmp(b));
        all
    }

    /// All of them as the diff has them.
    pub(super) fn comments_in_order(&self) -> Vec<Listed<'_>> {
        self.ranked().into_iter().map(|(_, of)| of).collect()
    }

    /// Where the top of the diff is among them, or the start of the file gone
    /// to last, which can be too short to get there.
    fn top_rank(&self) -> Rank {
        if self.went_to.is_some() {
            return (self.file_places().of(self.went_to), None, 0);
        }
        let top = self.list.logical_scroll_top().item_ix;
        let Some(item) = self.items.get(top) else {
            return (0, None, 0);
        };
        // A card at the top is under the row before it.
        let row = (self.items[..=top].iter().rev())
            .take_while(|i| i.file() == item.file())
            .find_map(|i| match *i {
                Item::Row(_, row) => Some(row + 1),
                Item::Pair(file, k) => {
                    let path = &self.files().get(file)?.path;
                    let pair = self.pairs.get(path)?.get(k)?;
                    Some(pair.old.into_iter().chain(pair.new).max()? + 1)
                }
                _ => None,
            });
        let file = Some(item.file()).filter(|file| *file < self.files().len());
        match file {
            Some(file) => (self.file_places().of(Some(file)), None, row.unwrap_or(0)),
            None => (0, None, 0),
        }
    }

    /// The comment the keys act on, while there is one.
    pub(super) fn marked(&self) -> Option<Marked> {
        self.marked.filter(|marked| match marked {
            Marked::Thread(key) => self.thread(*key).is_some(),
            Marked::Own(id) => self.pending().iter().any(|c| c.id == *id),
        })
    }

    /// The keys act on the comment `of`, and scroll what it is in.
    fn mark(&mut self, of: Marked) {
        self.marked = Some(of);
        self.timeline.area = Area::Diff;
        self.keys_scroll_list = false;
    }

    /// The keys act on the comment `of`, which was pressed where it shows: in
    /// the list if `listed`. Nothing scrolls.
    pub(super) fn mark_pressed(&mut self, of: Marked, listed: bool, cx: &mut Context<Self>) {
        self.mark(of);
        self.keys_scroll_list = listed;
        cx.notify();
    }

    /// Whether there is a comment to go to.
    pub fn has_some_comment(&self) -> bool {
        self.folder.is_none() && !(self.threads().is_empty() && self.pending().is_empty())
    }

    /// Goes to the comment after the one gone to last, or before it; at
    /// first to the one after the top of the diff.
    pub fn step_comment(&mut self, next: bool, cx: &mut Context<Self>) {
        let all: Vec<_> = (self.ranked().into_iter())
            .map(|(rank, of)| (rank, of.marked()))
            .collect();
        let at = self
            .marked()
            .and_then(|m| all.iter().position(|(_, of)| *of == m));
        let to = match (at, next) {
            (Some(at), true) => at + 1,
            (Some(at), false) => at.saturating_sub(1),
            (None, _) => {
                let top = self.top_rank();
                let after = all.iter().position(|(rank, _)| *rank >= top);
                let after = after.unwrap_or(all.len());
                if next { after } else { after.saturating_sub(1) }
            }
        };
        let Some((_, to)) = all.get(to.min(all.len().saturating_sub(1))).cloned() else {
            return;
        };
        self.mark(to);
        match to {
            Marked::Thread(key) => {
                let away = |t: &Thread| self.thread_at(t) == At::Away;
                match self.thread(key).is_some_and(away) {
                    true => self.show_away(key, cx),
                    false => self.go_to_thread(key, cx),
                }
            }
            Marked::Own(id) => self.go_to_comment(id, cx),
        }
        if self.tray_open {
            self.show_listed(to);
        }
        cx.notify();
    }

    /// Goes to the comment `of` clicked in the list, which the keys act on
    /// then.
    pub(super) fn go_to_listed(&mut self, of: Marked, cx: &mut Context<Self>) {
        self.mark(of);
        match of {
            Marked::Thread(key) if self.starts_in_view(key) && self.has_room() => {
                if (self.thread(key)).is_some_and(|t| !self.thread_unfolded(t)) {
                    self.toggle_thread(key, cx);
                }
                (self.going, self.threads.to_first) = (None, false);
                self.opened = Some((key, None));
                cx.notify();
            }
            Marked::Thread(key) => self.go_to_thread(key, cx),
            Marked::Own(id) => self.go_to_comment(id, cx),
        }
    }

    /// The box of `of` was clicked, which has it `checked`. With ⇧ all from
    /// the one clicked last to it, as the list has them, become the same, but
    /// for others that were sent.
    pub(super) fn box_clicked(
        &mut self,
        of: Marked,
        checked: bool,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        if extend && let Some(range) = self.range_to(of) {
            return self.choose_range(&range, of, checked, cx);
        }
        self.check_from = Some(of);
        match of {
            Marked::Thread(key) => self.choose_thread(key, checked, cx),
            Marked::Own(id) => self.choose_comment(id, checked, cx),
        }
    }

    fn range_to(&self, of: Marked) -> Option<Vec<Marked>> {
        let all: Vec<_> = (self.comments_in_order().into_iter())
            .map(Listed::marked)
            .collect();
        let at = |of| all.iter().position(|other| *other == of);
        let (from, to) = (at(self.check_from?)?, at(of)?);
        Some(all[from.min(to)..=from.max(to)].to_vec())
    }

    /// Why the marked comment can't be left out or taken in, if it can't.
    pub fn choose_blocked(&self) -> Option<&'static str> {
        match self.marked() {
            None => Some("Go to a comment first."),
            Some(Marked::Own(_)) if !self.chooses() => Some("Your own comments go together."),
            Some(_) => None,
        }
    }

    /// The thread gone to last, if all of what it says shows, and if it can
    /// fold.
    fn marked_thread(&self) -> Option<(&Thread, bool, bool)> {
        let Some(Marked::Thread(key)) = self.marked() else {
            return None;
        };
        let thread = self.thread(key)?;
        let away = self.thread_at(thread) == At::Away;
        let open = match away {
            true => self.tray_open && self.listed_open(thread),
            false => self.thread_unfolded(thread),
        };
        let whole = (0..thread.texts.len()).all(|n| self.shown_whole(thread, n));
        Some((thread, open && whole, away || !thread.told.checked))
    }

    /// Why the marked comment can't be opened or closed, if it can't.
    pub fn open_blocked(&self) -> Option<&'static str> {
        match (self.marked(), self.marked_thread()) {
            (None, _) => Some("Go to a comment first."),
            (Some(Marked::Own(_)), _) => Some("Your own comments are always open."),
            (_, Some((thread, _, false))) if !thread.texts.iter().any(|t| t.has_more()) => {
                Some("All of the comment shows already.")
            }
            _ => None,
        }
    }

    /// Shows all that the comment gone to last says, or once it does, only
    /// as much as at first, folded if it is done with.
    pub fn open_marked(&mut self, cx: &mut Context<Self>) {
        if self.open_blocked().is_some() {
            return;
        }
        let Some((thread, shown, folds)) = self.marked_thread() else {
            return;
        };
        let (key, away) = (thread.key, self.thread_at(thread) == At::Away);
        let in_view = self.starts_in_view(key);
        let ids: Vec<_> = (thread.told.comments.iter())
            .map(|c| c.id.clone())
            .collect();
        self.keep_writing();
        match shown {
            true => {
                self.said.whole.retain(|id| !ids.contains(id));
                self.threads.open.remove(&key);
            }
            false => {
                self.said.whole.extend(ids);
                if folds {
                    self.threads.open.insert(key);
                }
            }
        }
        self.cards_changed(cx);
        if away {
            self.tray_open = true;
            self.keys_scroll_list = true;
            self.show_listed(Marked::Thread(key));
        } else if in_view {
            self.opened = (!shown).then_some((key, None));
        } else if let Some(path) = self.thread(key).map(|t| self.thread_path(t).to_owned()) {
            self.go_to(path, Goal::Thread(key), cx);
        }
    }

    /// The card of the thread `key` is in view from its top, as last drawn.
    pub(super) fn starts_in_view(&self, key: u64) -> bool {
        let first = |i: &Item| matches!(i, Item::Thread(_, of, 0) if *of == key);
        let Some(at) = self.items.iter().position(first) else {
            return false;
        };
        let (above, below) = self.covered(at);
        let begins = |b: gpui::Bounds<Pixels>| b.top() < self.list.viewport_bounds().bottom();
        self.whole().is_none()
            && !above
            && (!below || self.list.bounds_for_item(at).is_some_and(begins))
    }

    /// The list under the diff is what the keys scroll: the comment gone to
    /// last is open in it, and the diff wasn't used since.
    pub(super) fn keys_in_list(&self) -> bool {
        self.keys_scroll_list
            && self.timeline.area == Area::Diff
            && self.tray_open
            && self.tray_scroll.max_offset().y > px(0.)
            && matches!(self.marked(), Some(Marked::Thread(key))
                if self.thread(key).is_some_and(|t| self.listed_open(t)))
    }

    /// Scrolls the list under the diff by `distance`.
    pub(super) fn scroll_list(&self, distance: Pixels, cx: &mut Context<Self>) {
        let most = self.tray_scroll.max_offset().y;
        let at = self.tray_scroll.offset();
        let y = (at.y - distance).clamp(-most, px(0.));
        self.tray_scroll.set_offset(gpui::point(at.x, y));
        cx.notify();
    }

    /// Why nothing can be sent now, if it can't.
    pub fn send_blocked(&self) -> Option<&'static str> {
        if self.goes().is_none() {
            Some("No agent works in this worktree.")
        } else if self.sending.is_some() {
            Some("Other comments are still on their way.")
        } else if self.editing() {
            Some("Save or cancel the comment being edited first.")
        } else if self.going_out() == 0 {
            Some("No comment is chosen.")
        } else {
            None
        }
    }

    /// Has the comment gone to last stay out of what is sent next, or go
    /// with it again.
    pub fn choose_marked(&mut self, cx: &mut Context<Self>) {
        if self.choose_blocked().is_some() {
            return;
        }
        match self.marked() {
            Some(Marked::Thread(key)) => {
                let checked = self.thread(key).is_some_and(|t| t.told.checked);
                self.choose_thread(key, !checked, cx);
            }
            Some(Marked::Own(id)) => {
                let out = self.pending().iter().any(|c| c.id == id && c.left_out);
                self.choose_comment(id, out, cx);
            }
            None => {}
        }
    }
}
