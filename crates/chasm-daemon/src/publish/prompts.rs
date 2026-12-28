//! A session's prompts before a position
//! ([`FetchReq::SessionPrompts`](chasm_protocol::FetchReq::SessionPrompts)),
//! for a chat to list those on pages it hasn't loaded.
//!
//! As the hover preview's search does ([`super::peek`]), SQLite reads the
//! cached items and only prompt and message items are parsed. Alongside
//! attachments and rewind eligibility, SQLite returns the start of each
//! prompt, plus the full message if it may be a browser note or a question
//! reply ([`super::peek::shown_prompt`]). A turn's
//! length runs to its last reply or reasoning, as no other item is
//! parsed.
//!
//! At most [`MAX_PROMPTS`] are listed, the latest, so the answer fits a
//! frame whatever the session's length.

use std::collections::BTreeMap;

use chasm_model::reducer::ItemSeq;
use chasm_model::{Item, ItemBody, ItemStatus, ScopeId, async_questions, browser_note};
use chasm_protocol::{PromptSummary, TimelinePos};
use rusqlite::params;

use super::session::Items;
use crate::cache;

/// The most prompts listed.
pub const MAX_PROMPTS: usize = 4000;

/// What one main-scope item adds to the list.
enum Found {
    Prompt(PromptSummary),
    Reply(i64),
    Other,
}

impl Found {
    fn of(seq: ItemSeq, item: &Item) -> Self {
        match &item.body {
            ItemBody::UserMessage {
                text,
                action,
                attachments,
                source,
                ..
            } => Found::Prompt(PromptSummary {
                id: item.id.clone(),
                pos: TimelinePos(seq.0),
                text: start(&async_questions::shown_with(
                    chasm_model::PromptSource::prompt(source.as_ref(), text),
                    attachments,
                )),
                at_ms: item.at_ms,
                reply_ms: None,
                attachments: attachments.clone(),
                rewindable: action.is_some() && item.status == ItemStatus::Complete,
            }),
            ItemBody::AssistantText { .. } | ItemBody::Reasoning { .. } => Found::Reply(item.at_ms),
            _ => Found::Other,
        }
    }
}

/// The start of a prompt's text, as [`PromptSummary::text`] holds it.
fn start(text: &str) -> String {
    let text = text.trim_start();
    let end = text
        .char_indices()
        .nth(PromptSummary::CHARS)
        .map_or(text.len(), |(i, _)| i);
    text[..end].to_owned()
}

/// The main-scope prompts of the session `items` holds before `before`,
/// oldest first.
pub fn before(items: &Items, before: TimelinePos) -> Result<Vec<PromptSummary>, String> {
    // A later entry of a seq replaces an earlier one.
    let mut newer: BTreeMap<ItemSeq, &Item> = items
        .newer
        .iter()
        .filter(|(seq, item)| item.scope == ScopeId::Main {} && seq.0 < before.0)
        .map(|(seq, item)| (*seq, *item))
        .collect();
    // Prompts are `user:` items; replies and reasoning are `msg:` items,
    // or `text:` and `reasoning:` ones of a harness with no message IDs;
    // also as a fork's copies.
    let mut stmt = items
        .cache
        .prepare_cached(
            "SELECT seq, item_id, \
               CASE WHEN bare GLOB 'user:*' OR reply \
                 THEN json_extract(item, '$.at_ms') END, \
               CASE WHEN bare GLOB 'user:*' \
                 THEN substr(ltrim(COALESCE( \
                     json_extract(item, \
                       '$.body.UserMessage.source.Chasm.reason.Automation.prompt'), \
                     json_extract(item, '$.body.UserMessage.text')), \
                   ' ' || char(9, 10, 13)), 1, ?4) END, \
               reply, \
               CASE WHEN bare GLOB 'user:*' \
                 THEN json_extract(item, '$.body.UserMessage.attachments') END, \
               bare GLOB 'user:*' AND json_extract(item, '$.status') = 'Complete' \
                 AND json_extract(item, '$.body.UserMessage.action') IS NOT NULL, \
               CASE WHEN bare GLOB 'user:*' \
                   AND (instr(json_extract(item, '$.body.UserMessage.text'), ?5) > 0 \
                     OR instr(json_extract(item, '$.body.UserMessage.text'), ?6) > 0) \
                 THEN json_extract(item, '$.body.UserMessage') END \
             FROM (SELECT seq, item_id, bare, item, \
                 bare GLOB 'msg:*' OR bare GLOB 'text:*' OR bare GLOB 'reasoning:*' AS reply \
               FROM (SELECT seq, item_id, replace(item_id, 'fork:', '') AS bare, item \
                 FROM timeline_items INDEXED BY timeline_items_scope \
                 WHERE session_id = ?1 AND scope = ?2 AND seq < ?3 ORDER BY seq DESC)) \
             WHERE bare GLOB 'user:*' OR reply",
        )
        .map_err(|e| e.to_string())?;
    let cached = stmt
        .query_map(
            params![
                items.session,
                cache::scope_key(&ScopeId::Main {}),
                before.0 as i64,
                // `start` trims what's left, as Rust's whitespace is more.
                PromptSummary::CHARS as i64 * 2,
                browser_note::MARKER,
                async_questions::START,
            ],
            |r| {
                let seq = ItemSeq(r.get::<_, i64>(0)? as u64);
                let at_ms = r.get::<_, Option<i64>>(2)?.unwrap_or_default();
                Ok((
                    seq,
                    match (r.get::<_, Option<String>>(3)?, r.get::<_, bool>(4)?) {
                        (Some(text), _) => Found::Prompt(PromptSummary {
                            id: serde_json::from_value(r.get::<_, String>(1)?.into()).map_err(
                                |e| {
                                    rusqlite::Error::FromSqlConversionFailure(
                                        1,
                                        rusqlite::types::Type::Text,
                                        Box::new(e),
                                    )
                                },
                            )?,
                            pos: TimelinePos(seq.0),
                            text: match r.get::<_, Option<String>>(7)?.as_deref() {
                                Some(note) => super::peek::shown_prompt(note, start)
                                    .unwrap_or_else(|| start(&text)),
                                None => start(&text),
                            },
                            at_ms,
                            reply_ms: None,
                            attachments: match r.get::<_, Option<String>>(5)? {
                                Some(json) => serde_json::from_str(&json).map_err(|e| {
                                    rusqlite::Error::FromSqlConversionFailure(
                                        5,
                                        rusqlite::types::Type::Text,
                                        Box::new(e),
                                    )
                                })?,
                                None => Vec::new(),
                            },
                            rewindable: r.get(6)?,
                        }),
                        (None, true) => Found::Reply(at_ms),
                        (None, false) => Found::Other,
                    },
                ))
            },
        )
        .map_err(|e| e.to_string())?;
    // Read from `before` back, so a turn's replies come before its prompt,
    // and stop at the oldest prompt listed.
    let mut prompts: Vec<PromptSummary> = Vec::new();
    let mut reply_ms: Option<i64> = None;
    let mut take = |found: Found| -> bool {
        match found {
            Found::Prompt(mut p) => {
                p.reply_ms = reply_ms.take();
                prompts.push(p);
            }
            Found::Reply(at) => reply_ms = Some(reply_ms.map_or(at, |r| r.max(at))),
            Found::Other => {}
        }
        prompts.len() < MAX_PROMPTS
    };
    'scan: {
        for row in cached {
            let (seq, found) = row.map_err(|e| e.to_string())?;
            // Newer items after this one, and this one if `newer` replaces it.
            let mut replaced = false;
            while let Some(entry) = newer.last_entry()
                && *entry.key() >= seq
            {
                let (at, item) = entry.remove_entry();
                replaced |= at == seq;
                if !take(Found::of(at, item)) {
                    break 'scan;
                }
            }
            if !replaced && !take(found) {
                break 'scan;
            }
        }
        for (seq, item) in newer.into_iter().rev() {
            if !take(Found::of(seq, item)) {
                break;
            }
        }
    }
    prompts.reverse();
    Ok(prompts)
}

#[cfg(test)]
mod tests {
    use chasm_model::ItemId;

    use super::super::peek::tests::{
        SESSION, cache as fixture, crop, old_note, prompt, question_reply, said, sent, tool,
    };
    use super::*;

    fn listed(
        cache: &rusqlite::Connection,
        newer: &[(ItemSeq, &Item)],
        upto: u64,
    ) -> Vec<(String, u64, i64, Option<i64>)> {
        let items = Items {
            observed: None,
            cache,
            session: SESSION,
            newer: newer.to_vec(),
        };
        before(&items, TimelinePos(upto))
            .unwrap()
            .into_iter()
            .map(|p| (p.text, p.pos.0, p.at_ms, p.reply_ms))
            .collect()
    }

    /// Prompts before the bound, oldest first, each with its turn's last
    /// reply; tool calls aren't parsed, and a turn ends at the bound.
    #[test]
    fn prompts_before_a_position_with_their_last_replies() {
        let big = "x".repeat(1 << 20);
        let (_tmp, cache) = fixture(vec![
            prompt(0, "  first\nprompt"),
            said(1, ScopeId::Main {}, "a"),
            tool(2, &big),
            said(3, ScopeId::Main {}, "b"),
            prompt(4, "second"),
            tool(5, &big),
            prompt(6, &"é".repeat(PromptSummary::CHARS + 10)),
            said(7, ScopeId::Main {}, "c"),
            said(8, ScopeId::Main {}, "beyond the bound"),
        ]);
        let got = listed(&cache, &[], 8);
        assert_eq!(
            got[..2],
            [
                ("first\nprompt".to_owned(), 0, 0, Some(3)),
                ("second".to_owned(), 4, 4, None),
            ]
        );
        assert_eq!(got[2].0.chars().count(), PromptSummary::CHARS);
        assert_eq!((got[2].1, got[2].3), (6, Some(7)));
        assert_eq!(listed(&cache, &[], 4).len(), 1);
        // Leading blank lines don't use up the start read.
        let (_tmp2, blank) = fixture(vec![prompt(
            0,
            &format!("{}hello", "\n".repeat(PromptSummary::CHARS * 3)),
        )]);
        assert_eq!(listed(&blank, &[], 1)[0].0, "hello");
        let items = Items {
            observed: None,
            cache: &cache,
            session: SESSION,
            newer: Vec::new(),
        };
        let ids: Vec<ItemId> = (before(&items, TimelinePos(8)).unwrap().into_iter())
            .map(|p| p.id)
            .collect();
        assert_eq!(
            ids,
            [ItemId::user("u0"), ItemId::user("u4"), ItemId::user("u6")]
        );
    }

    /// A browser note is listed by its comment, however long its layout,
    /// cached or newer. A note whose crop carries its layout lists all its
    /// text.
    #[test]
    fn a_browser_note_is_listed_by_its_comment() {
        let ItemBody::UserMessage { text: quoted, .. } = old_note(0, "old note").body else {
            unreachable!()
        };
        let quote = format!("why this?\n\n{quoted}");
        let (_tmp, cache) = fixture(vec![
            old_note(0, "tighten card"),
            sent(1, &quote, vec![crop(1)]),
            old_note(2, ""),
        ]);
        let newer = old_note(3, "newer note");
        let got: Vec<String> = (listed(&cache, &[(ItemSeq(3), &newer)], 10).into_iter())
            .map(|p| p.0)
            .collect();
        assert_eq!(got, ["tighten card", &start(&quote), "", "newer note"]);
    }

    /// A question reply is listed as the chat shows it, cached or newer.
    #[test]
    fn a_question_reply_is_listed_by_its_question_and_answer() {
        let (_tmp, cache) = fixture(vec![question_reply(0)]);
        let newer = question_reply(1);
        let got: Vec<String> = (listed(&cache, &[(ItemSeq(1), &newer)], 10).into_iter())
            .map(|p| p.0)
            .collect();
        let shown = "> Which CI action?\n\nRerun failed jobs";
        assert_eq!(got, [shown, shown]);
    }

    /// Past the limit the latest prompts are listed, each with its reply.
    #[test]
    fn only_the_latest_prompts_are_listed() {
        let mut cached = Vec::new();
        for i in 0..MAX_PROMPTS as u64 + 2 {
            cached.push(prompt(2 * i, &format!("p{i}")));
            cached.push(said(2 * i + 1, ScopeId::Main {}, "r"));
        }
        let (_tmp, cache) = fixture(cached);
        let last = said(3 * MAX_PROMPTS as u64, ScopeId::Main {}, "late");
        let mut added = prompt(3 * MAX_PROMPTS as u64 + 1, "added");
        added.id = ItemId::user("u-added");
        let newer = [
            (ItemSeq(2 * MAX_PROMPTS as u64 + 3), &last),
            (ItemSeq(2 * MAX_PROMPTS as u64 + 4), &added),
        ];
        let got = listed(&cache, &newer, u64::MAX >> 1);
        assert_eq!(got.len(), MAX_PROMPTS);
        assert_eq!(got[0], ("p3".to_owned(), 6, 6, Some(7)));
        let n = 2 * MAX_PROMPTS as u64 + 2;
        assert_eq!(
            got[MAX_PROMPTS - 2],
            (
                format!("p{}", MAX_PROMPTS + 1),
                n,
                n as i64,
                Some(3 * MAX_PROMPTS as i64)
            )
        );
        assert_eq!(
            got[MAX_PROMPTS - 1],
            ("added".to_owned(), n + 2, 3 * MAX_PROMPTS as i64 + 1, None)
        );
    }

    /// A complete prompt chasm sent can be rewound to, cached or not, and
    /// each carries its attachments; one chasm didn't send or that didn't
    /// complete can't.
    #[test]
    fn prompts_say_whether_they_can_be_rewound_to() {
        let sent = |n: u64, status: ItemStatus, attachments: Vec<chasm_model::Attachment>| {
            let mut item = prompt(n, &format!("p{n}"));
            item.status = status;
            if let ItemBody::UserMessage {
                action,
                attachments: carried,
                ..
            } = &mut item.body
            {
                *action = Some("01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap());
                *carried = attachments;
            }
            item
        };
        let pasted = chasm_model::Attachment::Text {
            blob: "a".repeat(64).parse().unwrap(),
            bytes: 6,
            lines: 1,
            terminal: None,
        };
        let (_tmp, cache) = fixture(vec![
            sent(0, ItemStatus::Complete, vec![pasted.clone()]),
            prompt(1, "typed in the agent"),
            sent(2, ItemStatus::Interrupted, Vec::new()),
        ]);
        let mut added = sent(4, ItemStatus::Complete, vec![pasted.clone()]);
        added.id = ItemId::user("u-added");
        let newer = [(ItemSeq(3), &added)];
        let items = Items {
            observed: None,
            cache: &cache,
            session: SESSION,
            newer: newer.to_vec(),
        };
        let got: Vec<(bool, Vec<chasm_model::Attachment>)> = before(&items, TimelinePos(10))
            .unwrap()
            .into_iter()
            .map(|p| (p.rewindable, p.attachments))
            .collect();
        assert_eq!(
            got,
            [
                (true, vec![pasted.clone()]),
                (false, Vec::new()),
                (false, Vec::new()),
                (true, vec![pasted]),
            ]
        );
    }

    /// Uncommitted items replace the cached ones of their seq and add
    /// their own.
    #[test]
    fn newer_items_replace_and_add() {
        let (_tmp, cache) = fixture(vec![prompt(0, "cached"), said(1, ScopeId::Main {}, "a")]);
        let replaced = prompt(0, "replaced");
        let reply = said(5, ScopeId::Main {}, "b");
        let mut added = prompt(6, "added");
        added.id = ItemId::user("u-added");
        let newer = [
            (ItemSeq(0), &replaced),
            (ItemSeq(2), &reply),
            (ItemSeq(3), &added),
        ];
        assert_eq!(
            listed(&cache, &newer, 10),
            [
                ("replaced".to_owned(), 0, 0, Some(5)),
                ("added".to_owned(), 3, 6, None),
            ]
        );
    }
}
