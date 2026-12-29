//! Keeping what is read in the diff where it is on screen while the list
//! or a patch under it is read again.
//!
//! Before a change, [`ChangesView::reading`] notes what is in view: whose
//! file each thing is and which line of it. After, [`ChangesView::resume`]
//! puts the first text line still there back at the height it was. A line
//! is followed by its text among its neighbours ([`carry`]), since its
//! number and its row both change with the lines above it. When nothing in
//! view is left, the nearest line of the same file takes its place, then
//! the file's header, then the nearest file's.

use super::*;

/// Things noted at most. A view as tall as a large display shows fewer.
const MOST: usize = 200;

/// Pairs of rows compared to align a patch with the one before. Past them,
/// only lines with a text of their own and those next to them are followed.
const ALIGN_MAX: usize = 250_000;

/// What was in view of the diff.
pub(super) struct Reading {
    /// How far the first is scrolled past the top.
    offset: Pixels,
    /// What was in view, from the top.
    spots: Vec<Spot>,
    /// Every file listed, by path, in the order shown.
    files: Vec<String>,
    /// It was noted before the last change was drawn.
    settling: bool,
}

/// One item in view.
struct Spot {
    path: String,
    item: Item,
    /// The rows of the patch it draws: the new side's first.
    rows: [Option<usize>; 2],
    /// It is a line of text, not the gap between hunks.
    line: bool,
    /// Its top and bottom, from the top of the view.
    top: Pixels,
    bottom: Pixels,
}

/// A patch read again: its file, and where each row of the one before is.
pub(super) struct Reread<'a> {
    pub path: &'a str,
    pub rows: &'a [Option<usize>],
}

impl Reading {
    /// Follows the files `renamed`, from their old paths to their new.
    pub(super) fn rename(&mut self, renamed: &HashMap<String, String>) {
        let paths = (self.spots.iter_mut().map(|s| &mut s.path)).chain(&mut self.files);
        for path in paths {
            if let Some(new) = renamed.get(path) {
                *path = new.clone();
            }
        }
    }

    /// Follows the lines of the file at `path`, `rows` being where each row
    /// of its patch went: one that is gone is taken for the nearest left.
    pub(super) fn follow(&mut self, path: &str, rows: &[Option<usize>]) {
        let now = |row: usize| {
            let (before, after) = rows.split_at(row.min(rows.len()));
            let near = (after.iter().flatten().next()).or(before.iter().rev().flatten().next());
            near.copied()
        };
        for spot in self.spots.iter_mut().filter(|s| s.path == path) {
            spot.rows = spot.rows.map(|row| row.and_then(now));
        }
    }

    /// The file `view` shows nearest to where the one at `path` was.
    pub(super) fn nearest(&self, view: &ChangesView, path: &str) -> Option<usize> {
        view.nearest_file(path, &self.files)
    }
}

impl ChangesView {
    /// Notes what is in view, or nothing while the diff is empty.
    pub(super) fn reading(&self) -> Option<Reading> {
        let at = self.list.logical_scroll_top();
        self.items.get(at.item_ix)?;
        let view = self.list.viewport_bounds();
        let mut spots: Vec<Spot> = Vec::new();
        // What isn't laid out yet is taken to be at the end of what is.
        let mut end = self.settling.unwrap_or(-at.offset_in_item);
        for (ix, &item) in self.items.iter().enumerate().skip(at.item_ix).take(MOST) {
            if view.size.height > px(0.) && end >= view.size.height {
                break;
            }
            let Some(path) = self.path_of(item) else {
                break;
            };
            let top = end;
            // A change not drawn yet left what was in view unmeasured.
            let height = (self.list.bounds_for_item(ix).map(|b| b.size.height)).or_else(|| {
                (self.heights.iter())
                    .find(|(p, i, _)| *p == path && *i == item.of(0))
                    .map(|(.., height)| *height)
            });
            end += height.unwrap_or_default();
            let rows = self.rows_of(item);
            let line = match self.patches.get(&path) {
                Some(Patch::Ready { prepared, .. }) => (rows.iter().flatten())
                    .next()
                    .is_some_and(|row| review::line(prepared, *row).is_some()),
                _ => false,
            };
            spots.push(Spot {
                path,
                item,
                rows,
                line,
                top,
                bottom: end,
            });
        }
        let files = (self.listed_order().into_iter())
            .map(|i| self.files()[i].path.clone())
            .collect();
        Some(Reading {
            offset: at.offset_in_item,
            spots,
            files,
            settling: self.settling.is_some(),
        })
    }

    /// Puts what `reading` noted back where it was, `reread` being the
    /// patch that changed since.
    pub(super) fn resume(&mut self, reading: Option<Reading>, reread: Option<Reread>) {
        let Some(reading) = reading.filter(|r| !r.spots.is_empty()) else {
            return;
        };
        if self.items.is_empty() {
            return;
        }
        let follow = |path: &str, row: usize| match &reread {
            Some(r) if r.path == path => r.rows.get(row).copied().flatten(),
            _ => Some(row),
        };
        let now: Vec<Option<usize>> = (reading.spots.iter())
            .map(|spot| self.spot_now(spot, &follow))
            .collect();
        self.heights = (reading.spots.iter().zip(&now))
            .filter(|(spot, _)| spot.bottom > spot.top)
            .filter_map(|(spot, ix)| {
                let item = *self.items.get((*ix)?)?;
                Some((self.path_of(item)?, item.of(0), spot.bottom - spot.top))
            })
            .collect();
        // The header held at the top covers what is under it.
        let covered = self.headed();
        let read =
            |spot: &Spot| spot.line || matches!(spot.item, Item::Note(_) | Item::Whitespace(_));
        let seen = (reading.spots.iter().enumerate())
            .filter(|(_, s)| read(s) && (s.bottom > covered || s.bottom == s.top));
        // The comment being written is what the user looks at.
        let writing = (reading.spots.iter().enumerate())
            .filter(|(_, s)| matches!(s.item, Item::Draft(_)) && s.bottom > covered)
            .find_map(|(k, s)| Some((k, now[k]?, s.top)));
        let kept = seen.clone().find_map(|(k, s)| Some((k, now[k]?, s.top)));
        let kept = writing.or(kept);
        if let Some((k, ix, top)) = kept {
            // All of it from the top on is as it was: so is the scroll.
            let first = ix.checked_sub(k);
            let same = |first: usize| (0..=k).all(|j| now[j] == Some(first + j));
            if let Some(first) = first.filter(|first| same(*first)) {
                let down = reading.settling.then(|| reading.spots[0].top);
                return self.put(first, reading.offset, down);
            }
            return self.put(ix, px(0.), Some(top));
        }
        // Cards alone were in view.
        let card = |item: Item| {
            matches!(
                item,
                Item::About | Item::Thread(..) | Item::Card(..) | Item::Draft(..)
            )
        };
        let cards = (reading.spots.iter().enumerate())
            .filter(|(_, s)| card(s.item) && (s.bottom > covered || s.bottom == s.top));
        let kept = (cards.filter(|_| seen.clone().next().is_none()))
            .find_map(|(k, s)| Some((k, now[k]?, s.top)));
        if let Some((k, ix, top)) = kept {
            return match k {
                0 => self.put(ix, reading.offset, reading.settling.then_some(top)),
                _ => self.put(ix, px(0.), Some(top)),
            };
        }
        let before = reread.as_ref().map_or(0, |r| r.rows.len());
        let first = seen.map(|(_, s)| s).next().unwrap_or(&reading.spots[0]);
        if let Some(ix) = self.nearest_line(first, before, &follow) {
            return self.put(ix, px(0.), Some(first.top.max(covered)));
        }
        let header = self
            .nearest_file(&first.path, &reading.files)
            .and_then(|index| self.header_of(index));
        self.put(header.unwrap_or(0), px(0.), None);
    }

    /// Scrolls the item at `ix` to the top, `offset` past it, to go
    /// `down` from there once the items above it can be measured.
    fn put(&mut self, ix: usize, offset: Pixels, down: Option<Pixels>) {
        self.list.scroll_to(ListOffset {
            item_ix: ix,
            offset_in_item: offset,
        });
        self.settling = down;
    }

    /// The item that draws what `spot` did.
    fn spot_now(
        &self,
        spot: &Spot,
        follow: &impl Fn(&str, usize) -> Option<usize>,
    ) -> Option<usize> {
        if spot.item.file() == usize::MAX {
            return self.items.iter().position(|i| *i == spot.item);
        }
        let index = self.files().iter().position(|f| f.path == spot.path)?;
        if spot.rows != [None, None] {
            return (spot.rows.iter().flatten())
                .filter_map(|row| follow(&spot.path, *row))
                .find_map(|row| self.item_of(index, &spot.path, row));
        }
        let item = spot.item.of(index);
        let same = self.items.iter().position(|i| *i == item);
        // What stood in for its lines goes as they come.
        let body = || {
            let next = self.header_of(index)? + 1;
            (self.items.get(next)?.file() == index).then_some(next)
        };
        match spot.item {
            Item::Note(_) | Item::Whitespace(_) => same.or_else(body),
            _ => same,
        }
    }

    /// The line nearest `spot` that its file still has, of the `rows` a
    /// patch read again had.
    fn nearest_line(
        &self,
        spot: &Spot,
        rows: usize,
        follow: &impl Fn(&str, usize) -> Option<usize>,
    ) -> Option<usize> {
        let index = self.files().iter().position(|f| f.path == spot.path)?;
        let row = spot.rows.iter().flatten().next().copied()?;
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&spot.path) else {
            return None;
        };
        let now = |row: usize| {
            let row = follow(&spot.path, row)?;
            review::line(prepared, row)?;
            self.item_of(index, &spot.path, row)
        };
        (1..=prepared.rows.len().max(rows))
            .find_map(|far| now(row + far).or_else(|| row.checked_sub(far).and_then(now)))
    }

    /// The file at `path`, else the nearest to where it was in `order`
    /// that is still listed: the next one first.
    pub(super) fn nearest_file(&self, path: &str, order: &[String]) -> Option<usize> {
        let shown = self.listed_order();
        let find = |path: &str| (shown.iter().copied()).find(|i| self.files()[*i].path == path);
        let at = order.iter().position(|p| p == path)?;
        (order[at..].iter())
            .chain(order[..at].iter().rev())
            .find_map(|p| find(p))
    }

    /// The path of the file `item` is of, or an empty one for what is of
    /// none; `None` for a file not listed.
    fn path_of(&self, item: Item) -> Option<String> {
        match item {
            Item::About | Item::Nothing | Item::Next => Some(String::new()),
            _ => Some(self.files().get(item.file())?.path.clone()),
        }
    }

    /// Where the header of the file at `index` is, if it is shown.
    pub(super) fn header_of(&self, index: usize) -> Option<usize> {
        (self.items.iter()).position(|i| *i == Item::Header(index))
    }

    /// The rows of its file's patch that `item` draws, the new side's
    /// first.
    fn rows_of(&self, item: Item) -> [Option<usize>; 2] {
        match item {
            Item::Row(_, row) => [Some(row), None],
            Item::Pair(f, k) => (self.files().get(f))
                .and_then(|f| self.pairs.get(&f.path)?.get(k))
                .map_or([None, None], |pair| [pair.new.or(pair.old), pair.old]),
            _ => [None, None],
        }
    }

    /// Scrolls the diff to `offset`, for something to be shown there
    /// rather than kept there.
    pub(super) fn jump(&mut self, offset: ListOffset) {
        self.settling = None;
        self.list.scroll_to(offset);
    }

    /// Brings the item at the top down to where it is to be, over the
    /// items above it.
    pub(super) fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.heights.clear();
        // A file shown whole covers the diff, which waits.
        if self.whole().is_some() || self.list.viewport_bounds().size.width <= px(0.) {
            return;
        }
        self.follow_height();
        if let Some(down) = self.settling.take()
            && down != px(0.)
        {
            let list = self.list.clone();
            self.scroll_measured(&list, None, -down, window, cx);
        }
        if let Some((key, n)) = self.opened.take() {
            let its = |i: &Item| matches!(i, Item::Thread(_, of, m) if *of == key && n.is_none_or(|n| n == *m));
            let first = self.items.iter().position(its);
            if let Some((first, last)) = first.zip(self.items.iter().rposition(its)) {
                self.reveal(last, Some((first, n.is_none())), window, cx);
            }
        }
        if std::mem::take(&mut self.reveal_draft)
            && let Some(at) = (self.items.iter()).position(|i| matches!(i, Item::Draft(_)))
        {
            self.reveal(at, None, window, cx);
        }
    }

    /// Has the comment being written stay in view, if it is, over a change of
    /// the cards above it that the user makes.
    pub(super) fn keep_writing(&mut self) {
        let (height, end) = self.writing_in;
        self.reveal_draft |= self.drafting.is_some() && end.is_some_and(|end| end <= height);
    }

    /// The comment being written stays in view to its end as the diff gets
    /// lower, such as when the list under it grows.
    fn follow_height(&mut self) {
        let view = self.list.viewport_bounds();
        let (was, end) = std::mem::take(&mut self.writing_in);
        if view.size.height < was && end.is_some_and(|end| end <= was && end > view.size.height) {
            self.reveal_draft = true;
        }
        let draft = (self.items.iter()).position(|i| matches!(i, Item::Draft(_)));
        let end = (draft.and_then(|at| self.list.bounds_for_item(at)))
            .map(|bounds| bounds.bottom() - view.top());
        self.writing_in = (view.size.height, end);
    }

    /// Scrolls the diff down no further than it takes for the item at `at` to
    /// be in view to its end, nor past the start of the one at `from`, to
    /// which it scrolls up if told to.
    fn reveal(
        &mut self,
        at: usize,
        from: Option<(usize, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = self.list.clone();
        let was = list.logical_scroll_top();
        if at < was.item_ix {
            return;
        }
        let height = list.viewport_bounds().size.height;
        list.scroll_to(ListOffset {
            item_ix: at + 1,
            offset_in_item: px(0.),
        });
        self.scroll_measured(&list, None, -height, window, cx);
        let place = |at: ListOffset| (at.item_ix, at.offset_in_item);
        let mut to = list.logical_scroll_top();
        let mut least = was;
        if let Some((item_ix, up)) = from {
            list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
            self.scroll_measured(&list, None, -self.headed(), window, cx);
            let most = list.logical_scroll_top();
            if place(most) < place(to) {
                to = most;
            }
            if up && place(most) < place(was) {
                least = most;
            }
        }
        if place(to) < place(least) {
            to = least;
        }
        list.scroll_to(to);
    }
}

/// Where each row of `old` is in `new`, by its text and its order among
/// the others; none for one that is gone.
pub(super) fn carry(old: &Prepared, new: &Prepared) -> Vec<Option<usize>> {
    let texts = |rows: &'_ Prepared| -> Vec<Option<String>> {
        (0..rows.rows.len())
            .map(|row| rows.text(row).map(str::to_owned))
            .collect()
    };
    align(&texts(old), &texts(new))
}

fn align<T: Eq + std::hash::Hash>(old: &[T], new: &[T]) -> Vec<Option<usize>> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = (old[head..].iter().rev())
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<Option<usize>> = (0..head).map(Some).collect();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let between = match a.len() * b.len() <= ALIGN_MAX {
        true => longest_common(a, b),
        false => unique_runs(a, b),
    };
    out.extend(between.into_iter().map(|at| at.map(|j| head + j)));
    out.extend((0..tail).map(|k| Some(new.len() - tail + k)));
    out
}

/// The longest run of items both have in the same order.
fn longest_common<T: Eq>(a: &[T], b: &[T]) -> Vec<Option<usize>> {
    let wide = b.len() + 1;
    let mut longest = vec![0u32; (a.len() + 1) * wide];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            longest[i * wide + j] = match a[i] == b[j] {
                true => longest[(i + 1) * wide + j + 1] + 1,
                false => longest[(i + 1) * wide + j].max(longest[i * wide + j + 1]),
            };
        }
    }
    let mut out = vec![None; a.len()];
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            out[i] = Some(j);
            (i, j) = (i + 1, j + 1);
        } else if longest[(i + 1) * wide + j] >= longest[i * wide + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// The items each has once, and the equal ones next to those.
fn unique_runs<T: Eq + std::hash::Hash>(a: &[T], b: &[T]) -> Vec<Option<usize>> {
    let once = |items: &[T]| {
        let mut seen: HashMap<u64, Option<usize>> = HashMap::new();
        for (i, item) in items.iter().enumerate() {
            (seen.entry(hash(item)))
                .and_modify(|at| *at = None)
                .or_insert(Some(i));
        }
        seen
    };
    let (in_a, in_b) = (once(a), once(b));
    let mut out = vec![None; a.len()];
    for (key, i) in &in_a {
        if let (Some(i), Some(Some(j))) = (i, in_b.get(key))
            && a[*i] == b[*j]
        {
            out[*i] = Some(*j);
        }
    }
    for i in 1..a.len() {
        if out[i].is_none()
            && let Some(j) = out[i - 1].map(|j: usize| j + 1)
            && b.get(j) == Some(&a[i])
        {
            out[i] = Some(j);
        }
    }
    for i in (1..a.len()).rev() {
        if out[i - 1].is_none()
            && let Some(j) = out[i].and_then(|j: usize| j.checked_sub(1))
            && b[j] == a[i - 1]
        {
            out[i - 1] = Some(j);
        }
    }
    out
}

fn hash<T: std::hash::Hash>(item: &T) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aligned(old: &str, new: &str) -> Vec<Option<usize>> {
        let split = |s: &str| s.chars().collect::<Vec<_>>();
        align(&split(old), &split(new))
    }

    #[test]
    fn a_line_is_followed_among_others_of_the_same_text() {
        // The second `}` stays the second as lines come above, between
        // and below.
        assert_eq!(aligned("a}b}", "xa}b}y"), [1, 2, 3, 4].map(Some));
        assert_eq!(
            aligned("a}b}c", "a}xb}yc"),
            [Some(0), Some(1), Some(3), Some(4), Some(6)]
        );
        assert_eq!(aligned("abc", "ac"), [Some(0), None, Some(1)]);
        assert_eq!(aligned("abc", ""), [None; 3]);
    }

    #[test]
    fn a_long_patch_is_followed_by_its_own_lines() {
        let old: Vec<String> = (0..3000)
            .map(|i| match i % 3 {
                0 => "}".to_owned(),
                _ => format!("line {i}"),
            })
            .collect();
        let mut new = old.clone();
        new[0] = "first".into();
        new[2999] = "last".into();
        new.insert(1500, "new".into());
        let at = align(&old, &new);
        assert_eq!((at[0], at[2999]), (None, None));
        assert!((1..1500).all(|i| at[i] == Some(i)));
        assert!((1500..2999).all(|i| at[i] == Some(i + 1)));
    }
}
