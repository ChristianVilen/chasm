//! A watch's finding cards in the chat, decided without GPUI.
//!
//! `Live` carries the session's latest cards; older ones page in from
//! [`FetchReq::WatchFindings`](chasm_protocol::FetchReq::WatchFindings)
//! while the oldest card shown is in view and the transcript loaded
//! reaches back past it. Cards show among the transcript's items by time,
//! as CI notices do.

use std::collections::BTreeMap;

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
            self.cards.clear();
            self.fetching = None;
        }
        for card in cards {
            self.upsert(card.clone());
        }
        // What paging found below these says whether older ones remain.
        if !(adjoins && paged_below) {
            self.older = older;
        }
    }

    /// A card doesn't change once made, so the copy held stays.
    fn upsert(&mut self, card: WatchFinding) {
        self.cards.entry(card.id).or_insert(card);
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
/// before the first row whose time (`at`) is later, or the status row
/// that ends the transcript, and after the rows of its own time. Rows
/// without a time, such as a running turn's latest call, stay after the
/// row before them. Rows of one time keep `extra`'s order.
pub(super) fn place(
    rows: &mut Vec<Row>,
    extra: impl IntoIterator<Item = (i64, Row)>,
    at: impl Fn(&RowKey) -> Option<i64>,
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
            RowKey::Status => Some(i64::MAX),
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

/// Whether `card`'s watch, among the session's `watches`, still runs, so
/// the card offers to stop it.
pub(super) fn stoppable(card: &WatchFinding, watches: &[WatchSummary]) -> bool {
    !card.ended && watches.iter().any(|w| w.id == card.watch && runs(w))
}

/// How many items `card` found: those it lists and those it counts.
pub(super) fn found(card: &WatchFinding) -> usize {
    card.items.len() + card.more as usize
}

/// "1 new match", "3 new matches".
pub(crate) fn matches_label(n: usize) -> String {
    match n {
        1 => "1 new match".into(),
        n => format!("{n} new matches"),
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
            title: "Tori".into(),
            items: (0..items)
                .map(|n| FindingItem {
                    key: WatchKey {
                        source: "tori".into(),
                        id: format!("{id}-{n}"),
                    },
                    summary: format!("listing {id}-{n}"),
                    reason: "Listed as available.".into(),
                    link: None,
                })
                .collect(),
            more: 0,
            ended: false,
        }
    }

    fn ids(log: &FindingLog, floor: Option<i64>) -> Vec<i64> {
        log.shown(floor).iter().map(|c| c.id.0).collect()
    }

    #[test]
    fn equal_times_order_by_id() {
        let mut log = FindingLog::default();
        log.apply_live(&[card(3, 100, 1), card(2, 100, 1), card(1, 50, 1)], false);
        assert_eq!(ids(&log, None), [1, 2, 3]);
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
