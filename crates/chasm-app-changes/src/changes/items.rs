//! The diff's items: what its list draws, and bringing them up to date
//! with the files, their patches and the comments on them.

use super::threads::At;
use super::*;

/// One item of the diff's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    /// The file at this index of the listing: its header.
    Header(usize),
    /// Its patch is being read, or why it can't be shown.
    Note(usize),
    /// A row of its patch.
    Row(usize, usize),
    /// Over hunk `1` of its uncommitted changes, which can be discarded.
    Hunk(usize, usize),
    /// Its lines past what is shown.
    More(usize),
    /// Only its whitespace changed, and whitespace changes are hidden.
    Whitespace(usize),
    /// A row of side by side, by its index in the file's pairs.
    Pair(usize, usize),
    /// A saved comment, by its id, under its last line.
    Card(usize, u64),
    /// The comment being written, under its last line.
    Draft(usize),
    /// A comment, by its place, of a review thread, by its key: under the
    /// thread's last line, or without one, over the file's rows. A folded
    /// thread has the first only.
    Thread(usize, u64, usize),
    /// The card on the commit, range or turn shown, over its files.
    About,
    /// Under the card, why there are no files.
    Nothing,
    /// The step to the next commit, under the last file.
    Next,
}

impl Item {
    /// The same item of the file at `index`.
    pub(super) fn of(self, index: usize) -> Item {
        match self {
            Item::Header(_) => Item::Header(index),
            Item::Note(_) => Item::Note(index),
            Item::Row(_, row) => Item::Row(index, row),
            Item::Hunk(_, k) => Item::Hunk(index, k),
            Item::More(_) => Item::More(index),
            Item::Whitespace(_) => Item::Whitespace(index),
            Item::Pair(_, k) => Item::Pair(index, k),
            Item::Card(_, id) => Item::Card(index, id),
            Item::Draft(_) => Item::Draft(index),
            Item::Thread(_, key, n) => Item::Thread(index, key, n),
            Item::About | Item::Nothing | Item::Next => self,
        }
    }

    /// Its file's index in the listing; past any for what is of no file.
    pub(super) fn file(self) -> usize {
        match self {
            Item::Header(f)
            | Item::Note(f)
            | Item::Row(f, _)
            | Item::Hunk(f, _)
            | Item::More(f)
            | Item::Whitespace(f)
            | Item::Pair(f, _)
            | Item::Card(f, _)
            | Item::Draft(f)
            | Item::Thread(f, ..) => f,
            Item::About | Item::Nothing | Item::Next => usize::MAX,
        }
    }
}

/// What lines of a diff are marked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum On {
    Comment,
    Draft,
    Thread,
}

/// A file's items in the diff's list, as [`ChangesView::file_items`]
/// makes them.
pub(super) struct FileItems {
    items: Vec<Item>,
    /// Where its comments are, once its rows are read.
    marks: Option<Vec<(Placed, Option<Side>, On)>>,
    /// Its rows side by side, once read, while split.
    pairs: Option<Vec<review::Pair>>,
}

impl ChangesView {
    /// The files the diff shows, in the tree's order.
    pub(super) fn shown_files(&self) -> Vec<usize> {
        if !self.one_scroll() {
            return self.selected.into_iter().collect();
        }
        self.listed_order()
    }

    /// Brings the list's items up to date with the files shown and their
    /// patches, keeping the row at the top where it is.
    pub(super) fn relist(&mut self) {
        self.carded = self.about_card();
        // A file's diff alone has none of what is around the files.
        let whole = self.viewing.is_none();
        let shown = self.shown_files();
        let mut items = Vec::new();
        if whole && self.carded.is_some() {
            items.push(Item::About);
            items.extend(shown.is_empty().then_some(Item::Nothing));
        }
        let mut marks = HashMap::new();
        let mut pairs = HashMap::new();
        for index in shown {
            let listed = self.file_items(index);
            items.extend(listed.items);
            let path = &self.files()[index].path;
            if let Some(m) = listed.marks {
                marks.insert(path.clone(), m);
            }
            if let Some(p) = listed.pairs {
                pairs.insert(path.clone(), p);
            }
        }
        if whole && self.one_scroll() && self.next_named().is_some() {
            items.push(Item::Next);
        }
        self.marks = marks;
        self.replace(0..self.items.len(), items, |all| *all = pairs);
    }

    /// Has the items name their files by where `was`, the files listed
    /// before, are in the listing now. Those of a file no longer listed
    /// name none, until the next [`Self::relist`].
    pub(super) fn reindex(&mut self, was: &[String], renamed: &HashMap<String, String>) {
        let at: HashMap<&str, usize> = (self.files().iter().enumerate())
            .map(|(i, f)| (f.path.as_str(), i))
            .collect();
        let now: Vec<usize> = (was.iter())
            .map(|path| at.get(renamed.get(path).unwrap_or(path).as_str()))
            .map(|index| index.copied().unwrap_or(usize::MAX))
            .collect();
        for item in &mut self.items {
            *item = item.of(now.get(item.file()).copied().unwrap_or(usize::MAX));
        }
    }

    /// Brings the items of the file at `index` up to date, if it is
    /// shown, leaving the other files' as they are; where its items are
    /// after.
    pub(super) fn relist_file(&mut self, index: usize) -> Option<Range<usize>> {
        let start = self.items.iter().position(|i| *i == Item::Header(index))?;
        let end = (self.items[start + 1..].iter())
            .position(|i| matches!(i, Item::Header(_) | Item::Next))
            .map_or(self.items.len(), |n| start + 1 + n);
        let listed = self.file_items(index);
        let path = self.files()[index].path.clone();
        let len = listed.items.len();
        match listed.marks {
            Some(m) => self.marks.insert(path.clone(), m),
            None => self.marks.remove(&path),
        };
        self.replace(start..end, listed.items, |all| match listed.pairs {
            Some(p) => {
                all.insert(path, p);
            }
            None => {
                all.remove(&path);
            }
        });
        Some(start..start + len)
    }

    /// Brings the items of the file at `path` up to date, if it is shown.
    pub(super) fn relist_path(&mut self, path: &str) {
        if let Some(index) = self.files().iter().position(|f| f.path == path) {
            self.relist_file(index);
        }
    }

    /// The items of the file at `index`, and, once its rows are read,
    /// where its comments are and, side by side, its pairs.
    pub(super) fn file_items(&self, index: usize) -> FileItems {
        let mut items = vec![Item::Header(index)];
        let none = |items| FileItems {
            items,
            marks: None,
            pairs: None,
        };
        let file = &self.files()[index];
        let path = &file.path;
        if self.one_scroll() && self.folded.contains(path) {
            return none(items);
        }
        let mut threads = Vec::new();
        for thread in self.threads().iter().filter(|t| self.on_file(t, file)) {
            match self.thread_at(thread) {
                At::Top(_) => items.extend(
                    (0..self.thread_parts(thread)).map(|n| Item::Thread(index, thread.key, n)),
                ),
                At::Lines(placed, side) => {
                    threads.push((thread.key, self.thread_parts(thread), placed, side))
                }
                At::Away | At::Unknown => {}
            }
        }
        if self.ignore_whitespace && file.whitespace_only {
            items.push(Item::Whitespace(index));
            return none(items);
        }
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(path) else {
            items.push(Item::Note(index));
            return none(items);
        };
        let (under, marks) = under(
            index,
            &threads,
            (self.comments_on(path)).filter_map(|c| Some((c, self.comment_at(c, prepared)?))),
            (self.drafting.as_ref()).and_then(|d| Some((d, self.draft_at(d, path, prepared)?))),
            self.drafting.as_ref().and_then(|d| d.edit),
        );
        let cards = |items: &mut Vec<Item>, rows: [Option<usize>; 2]| {
            let on = (under.iter()).filter(|(at, _)| rows[0] == Some(*at) || rows[1] == Some(*at));
            items.extend(on.map(|(_, item)| *item));
        };
        // Over a hunk that can be discarded is its line, which takes the
        // place of a gap right above it.
        let starts = match self.hunks_of(index) {
            Some(_) => self.hunk_rows(path),
            None => Vec::new(),
        };
        let mut hunks = 0;
        let mut bar = |items: &mut Vec<Item>, row: usize| {
            if starts.get(hunks).is_some_and(|start| *start <= row) {
                items.push(Item::Hunk(index, hunks));
                hunks += 1;
            }
            review::line(prepared, row).is_none() && starts.get(hunks) == Some(&(row + 1))
        };
        let mut pairs = None;
        if self.split_on {
            let split = review::pairs(prepared);
            for (k, pair) in split.iter().enumerate() {
                let first = pair.old.into_iter().chain(pair.new).min();
                if first.is_some_and(|row| bar(&mut items, row)) {
                    continue;
                }
                items.push(Item::Pair(index, k));
                // A comment opens under the pair its last line is in.
                let rows = if pair.old == pair.new {
                    [pair.old, None]
                } else {
                    [pair.old, pair.new]
                };
                cards(&mut items, rows);
            }
            pairs = Some(split);
        } else {
            for row in 0..prepared.rows.len() {
                if bar(&mut items, row) {
                    continue;
                }
                items.push(Item::Row(index, row));
                cards(&mut items, [Some(row), None]);
            }
        }
        if prepared.hidden > 0 {
            items.push(Item::More(index));
        }
        FileItems {
            items,
            marks: Some(marks),
            pairs,
        }
    }

    /// Puts `items` in place of the list's items in `range`, keeping the
    /// row at the top where it is; `pairs` brings the pairs up to date
    /// with them.
    pub(super) fn replace(
        &mut self,
        range: Range<usize>,
        items: Vec<Item>,
        pairs: impl FnOnce(&mut HashMap<String, Vec<review::Pair>>),
    ) {
        // Only the items between the ends they share change.
        let old = &self.items[range.clone()];
        let head = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
        let tail = (old[head..].iter().rev())
            .zip(items[head..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let gone = range.start + head..range.end - tail;
        let changed = &items[head..items.len() - tail];
        // The row at the top stays there, as its own item or its pair's
        // when side by side turned on or off. A pair is found by its row:
        // its index may now be another pair's, in the ends shared.
        let top = self.list.logical_scroll_top();
        let row_of = |item: Item, pairs: &HashMap<String, Vec<review::Pair>>| match item {
            Item::Row(f, r) => Some((f, r)),
            Item::Pair(f, k) => {
                let pair = pairs.get(&self.files().get(f)?.path)?.get(k)?;
                Some((f, pair.new.or(pair.old)?))
            }
            _ => None,
        };
        let was = (self.items.get(top.item_ix)).filter(|_| gone.contains(&top.item_ix));
        let was_row = was.and_then(|item| row_of(*item, &self.pairs));
        let was = was.copied();
        pairs(&mut self.pairs);
        let kept = was.and_then(|item| {
            let row = || {
                let (f, r) = was_row?;
                let path = &self.files().get(f)?.path;
                let k = (self.pairs.get(path))
                    .and_then(|p| p.iter().position(|p| p.old == Some(r) || p.new == Some(r)));
                (items.iter())
                    .position(|i| *i == Item::Row(f, r) || Some(*i) == k.map(|k| Item::Pair(f, k)))
            };
            row().or_else(|| items.iter().position(|i| *i == item))
        });
        if gone.is_empty() && changed.is_empty() {
            return;
        }
        if self.items.is_empty() {
            // A list filling from empty starts at its top: the list would
            // keep a scroll at its start after the items put there.
            self.list.reset(0);
        }
        let focus = self.editor_focus.clone();
        self.list.splice_focusable(
            gone.clone(),
            (changed.iter()).map(|item| matches!(item, Item::Draft(_)).then(|| focus.clone())),
        );
        if let Some(at) = kept {
            self.list.scroll_to(ListOffset {
                item_ix: range.start + at,
                offset_in_item: top.offset_in_item,
            });
        }
        self.items.splice(gone, changed.iter().copied());
    }

    /// The item drawing row `row` of the file at `index`, `path`: its own,
    /// or side by side, its pair's.
    pub(super) fn item_of(&self, index: usize, path: &str, row: usize) -> Option<usize> {
        let pair = (self.pairs.get(path)).and_then(|pairs| {
            pairs
                .iter()
                .position(|p| p.old == Some(row) || p.new == Some(row))
        });
        (self.items.iter()).position(|i| match *i {
            Item::Row(f, r) => f == index && r == row,
            Item::Pair(f, k) => f == index && Some(k) == pair,
            _ => false,
        })
    }
}

/// The review `threads`, each with how many items it takes, the saved comments and the comment being written
/// on the diff of the file at `index`, by the row they go under; and where
/// they are.
#[allow(clippy::type_complexity)]
fn under<'a>(
    index: usize,
    threads: &[(u64, usize, Placed, Side)],
    comments: impl Iterator<Item = (&'a Comment, Placed)>,
    draft: Option<(&Drafting, Placed)>,
    editing: Option<u64>,
) -> (Vec<(usize, Item)>, Vec<(Placed, Option<Side>, On)>) {
    let mut under = Vec::new();
    let mut marks = Vec::new();
    for (key, parts, placed, side) in threads {
        under.extend((0..*parts).map(|n| (placed.b, Item::Thread(index, *key, n))));
        marks.push((*placed, Some(*side), On::Thread));
    }
    for (c, placed) in comments.filter(|(c, p)| Some(c.id) != editing && !p.stale) {
        under.push((placed.b, Item::Card(index, c.id)));
        marks.push((placed, c.anchor.side, On::Comment));
    }
    if let Some((drafting, placed)) = draft {
        under.push((placed.b, Item::Draft(index)));
        marks.push((placed, drafting.anchor.side, On::Draft));
    }
    // Stable: threads in their order, comments in the order written, the
    // draft after them.
    under.sort_by_key(|(row, _)| *row);
    (under, marks)
}
