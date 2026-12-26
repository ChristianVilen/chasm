//! Where a session's timeline shows a message the history index holds
//! ([`FetchReq::FindMessage`](chasm_protocol::FetchReq::FindMessage)).
//!
//! The index and the timeline name nothing in common: the index reads the
//! harness's transcript, the timeline what the harness told chasm or an
//! import of the transcript, and a fork's items are copies under IDs of
//! their own. What both have is who said it, its text and about when, so
//! that is what a message is found by, in every harness and in an index of
//! any age. Texts are compared without whitespace, which the two trim and
//! join differently.
//!
//! A message a rewind took out of the timeline must not lead to another
//! that says the same, as `continue` does: a short text is taken for the
//! message only when it was said about when the message was.

use std::collections::BTreeMap;

use chasm_model::reducer::ItemSeq;
use chasm_model::{Item, ItemBody, ItemId, ScopeId, async_questions, browser_note};
use chasm_protocol::TimelinePos;
use rusqlite::params;

use super::session::Items;
use crate::cache;

/// An indexed message to find.
pub(crate) struct Wanted {
    pub user: bool,
    pub at_ms: i64,
    /// As indexed: trimmed, and cut to [`chasm_history::MAX_TEXT`].
    pub text: String,
    /// What the search matched in it.
    pub find: Vec<String>,
}

/// How far apart the timeline's time of a message may be from the
/// transcript's: a prompt may have waited for a turn to end.
const APART_MS: i64 = 10 * 60 * 1000;
/// Characters, whitespace aside, of a text that is taken for the message
/// whenever it was said.
const TELLING: usize = 80;

/// How well an item's text is the message's.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Likeness {
    /// One of several items the harness wrote as one message, with a
    /// match in it.
    Part,
    Whole,
}

fn solid(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().filter(|c| !c.is_whitespace())
}

impl Wanted {
    /// Whether an item saying `text` at `at_ms` is the message.
    fn likeness(&self, text: &str, at_ms: i64) -> Option<Likeness> {
        let near = (at_ms - self.at_ms).abs() <= APART_MS;
        // The index holds only the start of a long text.
        let cut = self.text.len() + 4 > chasm_history::MAX_TEXT;
        let mut said = solid(text);
        let mut wanted = solid(&self.text);
        let same = loop {
            match (wanted.next(), said.next()) {
                (None, None) => break true,
                (None, Some(_)) => break cut,
                (a, b) if a == b => {}
                _ => break false,
            }
        };
        if same {
            let telling = near || solid(&self.text).nth(TELLING - 1).is_some();
            return telling.then_some(Likeness::Whole);
        }
        let text = text.trim();
        let part = near
            && !text.is_empty()
            && self.text.contains(text)
            && (self.find.iter()).any(|f| text.to_lowercase().contains(&f.to_lowercase()));
        part.then_some(Likeness::Part)
    }
}

/// What the timeline's `item` says, if it is a prompt, or a reply unless
/// `user`: as sent and as the chat shows it.
fn said(item: &Item, user: bool) -> Vec<String> {
    match &item.body {
        ItemBody::UserMessage {
            text, attachments, ..
        } if user => {
            let mut texts = vec![text.clone(), browser_note::shown(text).to_owned()];
            texts.push(async_questions::shown_with(text, attachments).into_owned());
            texts.dedup();
            texts
        }
        ItemBody::AssistantText { text, .. } if !user => vec![text.clone()],
        _ => Vec::new(),
    }
}

/// The main-scope item of the session `items` holds that shows `wanted`,
/// the nearest in time of those as alike.
pub(super) fn find(
    items: &Items,
    wanted: &Wanted,
) -> Result<Option<(ItemId, TimelinePos)>, String> {
    // A later entry of a seq replaces an earlier one.
    let newer: BTreeMap<ItemSeq, &Item> = (items.newer.iter())
        .filter(|(_, item)| item.scope == ScopeId::Main {})
        .map(|(seq, item)| (*seq, *item))
        .collect();
    let mut best: Option<((Likeness, i64), ItemId, ItemSeq)> = None;
    let mut take = |seq: ItemSeq, item: &Item| {
        let alike = (said(item, wanted.user).iter())
            .filter_map(|text| wanted.likeness(text, item.at_ms))
            .max();
        if let Some(alike) = alike {
            let rank = (alike, -(item.at_ms - wanted.at_ms).abs());
            if best.as_ref().is_none_or(|(b, ..)| rank > *b) {
                best = Some((rank, item.id.clone(), seq));
            }
        }
    };
    // Prompts are `user:` items and replies `msg:` ones, or `text:` of a
    // harness with no message IDs; also as a fork's copies.
    let mut stmt = (items.cache)
        .prepare_cached(
            "SELECT seq, item FROM timeline_items INDEXED BY timeline_items_scope \
             WHERE session_id = ?1 AND scope = ?2 AND CASE WHEN ?3 \
               THEN replace(item_id, 'fork:', '') GLOB 'user:*' \
               ELSE replace(item_id, 'fork:', '') GLOB 'msg:*' \
                 OR replace(item_id, 'fork:', '') GLOB 'text:*' END",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params![
            items.session,
            cache::scope_key(&ScopeId::Main {}),
            wanted.user
        ])
        .map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let seq = ItemSeq(row.get::<_, i64>(0).map_err(|e| e.to_string())? as u64);
        if newer.contains_key(&seq) {
            continue;
        }
        let json = row.get_ref(1).map_err(|e| e.to_string())?;
        let json = json.as_str().map_err(|e| e.to_string())?;
        take(seq, &serde_json::from_str(json).map_err(|e| e.to_string())?);
    }
    for (seq, item) in newer {
        take(seq, item);
    }
    Ok(best.map(|(_, id, seq)| (id, TimelinePos(seq.0))))
}

#[cfg(test)]
mod tests {
    use super::super::peek::tests::{SESSION, cache as fixture, prompt, said, tool};
    use super::*;

    fn at(mut item: Item, at_ms: i64) -> Item {
        item.at_ms = at_ms;
        item
    }

    fn reply(n: u64, text: &str, at_ms: i64) -> Item {
        at(said(n, ScopeId::Main {}, text), at_ms)
    }

    fn found(
        cached: Vec<Item>,
        newer: &[(ItemSeq, &Item)],
        user: bool,
        text: &str,
        at_ms: i64,
        find: &[&str],
    ) -> Option<u64> {
        let (_tmp, cache) = fixture(cached);
        let items = Items {
            observed: None,
            cache: &cache,
            session: SESSION,
            newer: newer.to_vec(),
        };
        let wanted = Wanted {
            user,
            at_ms,
            text: text.into(),
            find: find.iter().map(|f| f.to_string()).collect(),
        };
        super::find(&items, &wanted).unwrap().map(|(_, pos)| pos.0)
    }

    const HOUR: i64 = 3_600_000;

    /// Of messages that say the same, the one said when the message was;
    /// a prompt is never taken for a reply.
    #[test]
    fn the_same_text_is_told_apart_by_time_and_who_said_it() {
        let items = || {
            vec![
                at(prompt(0, "continue"), 0),
                reply(1, "continue", 10),
                tool(2, "continue"),
                at(prompt(3, " continue\n"), HOUR),
                at(prompt(4, "continue"), 2 * HOUR),
            ]
        };
        let prompt_at = |ms| found(items(), &[], true, "continue", ms, &["continue"]);
        assert_eq!(prompt_at(HOUR + 2_000), Some(3));
        assert_eq!(prompt_at(2 * HOUR - 2_000), Some(4));
        assert_eq!(found(items(), &[], false, "continue", 0, &[]), Some(1));
        // One a rewind took out isn't another that says the same.
        assert_eq!(prompt_at(5 * HOUR), None);
    }

    /// A long text is the message whenever chasm saw it, as whitespace and
    /// where the index cut it make no difference.
    #[test]
    fn a_telling_text_is_found_at_any_time() {
        let text = "The retry budget is spent per host, so one bad host \
                    never starves the others of retries they still have.";
        let shown = text.replace(" so ", "\n\nso ");
        assert_eq!(
            found(vec![reply(0, &shown, 0)], &[], false, text, 90 * HOUR, &[]),
            Some(0)
        );
        let long = "word ".repeat(chasm_history::MAX_TEXT);
        let indexed = &long[..chasm_history::MAX_TEXT];
        assert_eq!(
            found(vec![reply(0, &long, 0)], &[], false, indexed, 0, &[]),
            Some(0)
        );
        assert_eq!(
            found(vec![reply(0, &long, 0)], &[], false, "word word", 0, &[]),
            None
        );
    }

    /// A message chasm shows as several items leads to the one with the
    /// match.
    #[test]
    fn a_part_of_the_message_with_the_match_is_found() {
        let items = vec![
            reply(0, "First I looked.", 5),
            reply(1, "Then Zebra ran.", 6),
        ];
        let text = "First I looked.\nThen Zebra ran.";
        assert_eq!(found(items, &[], false, text, 5, &["zebra"]), Some(1));
    }

    /// Items not committed yet are found, and replace the cached ones.
    #[test]
    fn newer_items_replace_and_add() {
        let cached = || vec![at(prompt(0, "old"), 0)];
        let (replaced, added) = (at(prompt(0, "new"), 0), reply(5, "late", 9));
        let newer = [(ItemSeq(0), &replaced), (ItemSeq(3), &added)];
        assert_eq!(found(cached(), &newer, true, "old", 0, &[]), None);
        assert_eq!(found(cached(), &newer, true, "new", 0, &[]), Some(0));
        assert_eq!(found(cached(), &newer, false, "late", 9, &[]), Some(3));
    }
}
