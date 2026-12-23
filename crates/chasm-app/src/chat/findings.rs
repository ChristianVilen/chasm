//! A watch's finding cards in the chat, decided without GPUI.
//!
//! `Live` carries the session's latest cards; older ones page in from
//! [`FetchReq::WatchFindings`](chasm_protocol::FetchReq::WatchFindings)
//! while the oldest card shown is in view and the transcript loaded
//! reaches back past it. Cards show among the transcript's items by time,
//! as CI notices do.

use std::collections::{BTreeMap, HashSet};

use chasm_protocol::{FindingId, WatchFinding, WatchState, WatchSummary};

use super::model::{Row, RowKey};

/// Cards asked for in one page.
pub(super) const PAGE: u32 = 20;

/// The items a card lists; the rest it counts.
pub(super) const SHOWN_ITEMS: usize = 3;

#[derive(Debug, Default)]
pub(super) struct FindingLog {
    cards: BTreeMap<FindingId, WatchFinding>,
    /// Cards older than the oldest held remain.
    older: bool,
    /// The `before` of the page on its way.
    fetching: Option<FindingId>,
    /// The cards the user opened to list every item.
    expanded: HashSet<FindingId>,
    /// The cards whose every item is on its way.
    fetching_full: HashSet<FindingId>,
}

impl FindingLog {
    /// Takes `Live`'s latest `cards`, oldest first, and whether older ones
    /// remain. Paged cards older than them stay while they adjoin; after
    /// a gap, as when a reconnect brings a window with none of the held
    /// cards, they page in again.
    pub(super) fn apply_live(&mut self, cards: &[WatchFinding], older: bool) {
        let Some(floor) = cards.first().map(|c| c.id) else {
            *self = Self::default();
            return;
        };
        let adjoins = older && cards.iter().any(|c| self.cards.contains_key(&c.id));
        let paged_below = self.cards.range(..floor).next().is_some();
        if adjoins {
            self.cards
                .retain(|id, _| *id < floor || cards.iter().any(|c| c.id == *id));
        } else {
            // Only those listed stay, as fetched in full if they were.
            self.cards.retain(|id, _| cards.iter().any(|c| c.id == *id));
            self.fetching = None;
        }
        let held =
            |id: &FindingId| self.cards.contains_key(id) || cards.iter().any(|c| c.id == *id);
        self.expanded.retain(held);
        for card in cards {
            self.upsert(card.clone());
        }
        // What paging found below these says whether older ones remain.
        if !(adjoins && paged_below) {
            self.older = older;
        }
    }

    /// A card doesn't change once made, so the copy held stays, unless
    /// this one lists more of its items.
    fn upsert(&mut self, card: WatchFinding) {
        match self.cards.get_mut(&card.id) {
            Some(held) if held.items.len() < card.items.len() => *held = card,
            Some(_) => {}
            None => {
                self.cards.insert(card.id, card);
            }
        }
    }

    /// Opens `id` to list every item. Returns whether its full copy must
    /// be fetched, marking it on its way: the copy held lacks some and
    /// none is on its way.
    pub(super) fn expand(&mut self, id: FindingId) -> bool {
        let Some(card) = self.cards.get(&id) else {
            return false;
        };
        self.expanded.insert(id);
        card.items.len() < found(card) && self.fetching_full.insert(id)
    }

    /// `id`'s full copy came, `card` if it was found. A card dropped
    /// meanwhile stays dropped.
    pub(super) fn apply_full(&mut self, id: FindingId, card: Option<WatchFinding>) {
        if !self.fetching_full.remove(&id) || !self.cards.contains_key(&id) {
            return;
        }
        if let Some(card) = card.filter(|c| c.id == id) {
            self.upsert(card);
        }
    }

    /// Whether `id` lists every item it holds.
    pub(super) fn is_expanded(&self, id: FindingId) -> bool {
        self.expanded.contains(&id)
    }

    /// The page fetched with `before`, newest first, and whether older ones
    /// remain. Returns whether it was the page on its way.
    pub(super) fn apply_page(
        &mut self,
        before: FindingId,
        page: Vec<WatchFinding>,
        more: bool,
    ) -> bool {
        if self.fetching != Some(before) {
            return false;
        }
        self.fetching = None;
        self.older = more;
        for card in page {
            self.upsert(card);
        }
        true
    }

    /// The page on its way, `before`, failed: it may be asked again.
    pub(super) fn page_failed(&mut self, before: FindingId) {
        self.fetching.take_if(|f| *f == before);
    }

    /// The `before` of the page to fetch now, if one is due: older cards
    /// remain and the transcript reaches back to the oldest held one.
    /// `floor` is when the transcript's first loaded item was, while older
    /// ones remain to load, and `None` once all are. Marks it on its way.
    pub(super) fn want_older(&mut self, floor: Option<i64>) -> Option<FindingId> {
        let oldest = self.cards.values().next()?;
        let reached = floor.is_none_or(|f| oldest.at_ms >= f);
        if !self.older || !reached || self.fetching.is_some() {
            return None;
        }
        self.fetching = Some(oldest.id);
        self.fetching
    }

    /// The cards to show, by time and ID: those within the transcript
    /// loaded, which begins at `floor` while older items remain.
    pub(super) fn shown(&self, floor: Option<i64>) -> Vec<&WatchFinding> {
        let mut shown: Vec<_> = (self.cards.values())
            .filter(|c| floor.is_none_or(|f| c.at_ms >= f))
            .collect();
        shown.sort_by_key(|c| (c.at_ms, c.id));
        shown
    }

    pub(super) fn get(&self, id: FindingId) -> Option<&WatchFinding> {
        self.cards.get(&id)
    }

    /// Cards older than those held remain, and none are on their way.
    pub(super) fn may_page(&self) -> bool {
        self.older && self.fetching.is_none()
    }
}

/// Merges `extra` rows, each with its time, into `rows` by time: each
/// before the first row whose time (`at`) is later, and after the rows of
/// its own time. Rows without a time, such as a running turn's latest
/// call, stay after the row before them. Rows of one time keep `extra`'s
/// order. The status row is at `footer_at`: the end of the transcript
/// while a turn runs or waits, the latest turn's end once it has ended,
/// so rows from after that go below its footer.
pub(super) fn place(
    rows: &mut Vec<Row>,
    extra: impl IntoIterator<Item = (i64, Row)>,
    at: impl Fn(&RowKey) -> Option<i64>,
    footer_at: i64,
) {
    let mut extra: Vec<_> = extra.into_iter().collect();
    if extra.is_empty() {
        return;
    }
    extra.sort_by_key(|(t, _)| *t);
    let mut extra = extra.into_iter().peekable();
    let mut merged = Vec::with_capacity(rows.len() + extra.len());
    for row in rows.drain(..) {
        let before = match &row.key {
            RowKey::Status => Some(footer_at),
            key => at(key),
        };
        if let Some(before) = before {
            while let Some((_, extra_row)) = extra.next_if(|(t, _)| *t < before) {
                merged.push(extra_row);
            }
        }
        merged.push(row);
    }
    merged.extend(extra.map(|(_, row)| row));
    *rows = merged;
}

/// Whether `watch` still runs: active or paused.
pub(super) fn runs(watch: &WatchSummary) -> bool {
    matches!(
        watch.state,
        WatchState::Active {} | WatchState::Paused { .. }
    )
}

/// What a card offers to do with its watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Offers {
    /// It still runs, so it can stop.
    pub stop: bool,
    /// It is still paused for what the card says, and can go on.
    pub resume: bool,
}

/// What `card` offers to do with its watch, among the session's `watches`.
pub(super) fn offers(card: &WatchFinding, watches: &[WatchSummary]) -> Offers {
    let watch = (watches.iter()).find(|w| w.id == card.watch && runs(w));
    let paused = |w: &WatchSummary| match &w.state {
        WatchState::Paused { reason, .. } => card.paused.as_ref() == Some(reason),
        _ => false,
    };
    Offers {
        stop: !card.ended && watch.is_some(),
        resume: watch.is_some_and(paused),
    }
}

/// How many of `card`'s items show: all it holds once `expanded`.
pub(super) fn shown_items(card: &WatchFinding, expanded: bool) -> usize {
    match expanded {
        true => card.items.len(),
        false => card.items.len().min(SHOWN_ITEMS),
    }
}

/// How many items `card` found: those it lists and those it counts.
pub(super) fn found(card: &WatchFinding) -> usize {
    card.items.len() + card.more as usize
}

/// "1 match", "3 matches", or of a card of changes, "1 change", "3
/// changes".
pub(crate) fn matches_label(card: &WatchFinding) -> String {
    let (one, many) = match card.changed {
        true => ("change", "changes"),
        false => ("match", "matches"),
    };
    match found(card) {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use chasm_protocol::{FindingItem, WatchId, WatchKey, WatchRunId};

    use super::*;

    pub(crate) fn card(id: i64, at_ms: i64, items: usize) -> WatchFinding {
        WatchFinding {
            id: FindingId(id),
            watch: WatchId("w1".into()),
            run: WatchRunId(id),
            at_ms,
            title: "Issues".into(),
            items: (0..items)
                .map(|n| FindingItem {
                    key: WatchKey {
                        source: "issues".into(),
                        id: format!("{id}-{n}"),
                    },
                    summary: format!("issue {id}-{n}"),
                    reason: "Reports a crash.".into(),
                    link: None,
                })
                .collect(),
            more: 0,
            changed: false,
            ended: false,
            paused: None,
        }
    }

    fn ids(log: &FindingLog, floor: Option<i64>) -> Vec<i64> {
        log.shown(floor).iter().map(|c| c.id.0).collect()
    }

    #[test]
    fn expanding_fetches_a_trimmed_card_once_and_keeps_the_full_copy() {
        let mut log = FindingLog::default();
        let mut trimmed = card(1, 100, 3);
        trimmed.more = 2;
        log.apply_live(&[trimmed.clone()], false);
        assert!(!log.is_expanded(FindingId(1)));
        assert!(log.expand(FindingId(1)));
        assert!(!log.expand(FindingId(1)));
        log.apply_full(FindingId(1), Some(card(1, 100, 5)));
        assert_eq!(log.get(FindingId(1)).unwrap().items.len(), 5);
        // `Live` again keeps the full copy, and it stays open.
        log.apply_live(&[trimmed], false);
        assert_eq!(log.get(FindingId(1)).unwrap().items.len(), 5);
        assert!(log.is_expanded(FindingId(1)));
        // A card that holds every item opens without a fetch.
        log.apply_live(&[card(2, 200, 4)], false);
        assert!(!log.expand(FindingId(2)));
        assert!(log.is_expanded(FindingId(2)));
        // A copy for a card dropped while it was on its way, or one never
        // asked for, isn't kept.
        let mut other = card(3, 300, 1);
        other.more = 2;
        log.apply_live(&[other], false);
        assert!(log.expand(FindingId(3)));
        log.apply_live(&[card(2, 200, 4)], false);
        log.apply_full(FindingId(3), Some(card(3, 300, 3)));
        assert!(log.get(FindingId(3)).is_none());
        log.apply_full(FindingId(9), Some(card(9, 900, 3)));
        assert!(log.get(FindingId(9)).is_none());
    }

    #[test]
    fn a_card_counts_matches_or_changes() {
        let mut c = card(1, 100, 1);
        assert_eq!(matches_label(&c), "1 match");
        c.more = 2;
        assert_eq!(matches_label(&c), "3 matches");
        c.changed = true;
        assert_eq!(matches_label(&c), "3 changes");
        c.more = 0;
        assert_eq!(matches_label(&c), "1 change");
    }

    #[test]
    fn a_pause_s_card_offers_to_resume_while_it_holds() {
        use chasm_protocol::WatchPause;
        let blocked = WatchPause::Blocked {
            detail: "sign in".into(),
        };
        let mut c = card(1, 100, 0);
        c.paused = Some(blocked.clone());
        let on = |state| {
            let watch = crate::chat::watches::tests::summary("w1", state);
            offers(&c, &[watch])
        };
        let paused = |reason| WatchState::Paused {
            reason,
            since_ms: 0,
        };
        let both = |stop, resume| Offers { stop, resume };
        assert_eq!(on(paused(blocked)), both(true, true));
        assert_eq!(on(paused(WatchPause::User {})), both(true, false));
        assert_eq!(on(WatchState::Active {}), both(true, false));
        assert_eq!(offers(&c, &[]), both(false, false));
    }

    #[test]
    fn older_pages_load_while_the_transcript_reaches_them() {
        let mut log = FindingLog::default();
        log.apply_live(&[card(10, 1000, 1), card(11, 1100, 1)], true);
        // The transcript loaded begins after the oldest card: hidden, and
        // nothing older is needed yet.
        assert_eq!(ids(&log, Some(1050)), [11]);
        assert_eq!(log.want_older(Some(1050)), None);
        // Reaching back past it asks for the page before it, once.
        assert_eq!(log.want_older(Some(900)), Some(FindingId(10)));
        assert_eq!(log.want_older(Some(900)), None);
        // A stale page is dropped.
        assert!(!log.apply_page(FindingId(5), vec![card(4, 10, 1)], false));
        assert!(log.apply_page(FindingId(10), vec![card(8, 950, 1), card(7, 800, 1)], true));
        assert_eq!(ids(&log, Some(900)), [8, 10, 11]);
        assert_eq!(log.want_older(None), Some(FindingId(7)));
        log.page_failed(FindingId(7));
        assert_eq!(log.want_older(None), Some(FindingId(7)));
        assert!(log.apply_page(FindingId(7), vec![], false));
        assert_eq!(log.want_older(None), None);
        assert_eq!(ids(&log, None), [7, 8, 10, 11]);
    }

    #[test]
    fn a_reconnect_keeps_adjoining_pages_and_drops_a_gap() {
        let mut log = FindingLog::default();
        log.apply_live(&[card(10, 1000, 3), card(11, 1100, 1)], true);
        log.want_older(None);
        log.apply_page(FindingId(10), vec![card(9, 900, 1)], false);
        // The same window again: no duplicates, paged cards kept, and
        // what paging found stands.
        log.apply_live(&[card(10, 1000, 3), card(11, 1100, 1)], true);
        assert_eq!(ids(&log, None), [9, 10, 11]);
        assert_eq!(log.want_older(None), None);
        // A window with none of the held cards starts over.
        log.apply_live(&[card(30, 3000, 1)], true);
        assert_eq!(ids(&log, None), [30]);
        assert_eq!(log.want_older(None), Some(FindingId(30)));
    }
}
