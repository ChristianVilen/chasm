//! A session's hover preview: its latest prompt and assistant text, found
//! by a bounded backwards search of its main scope, and what blocks it.
//!
//! The search reads the projection only, so it holds no subscription and
//! marks nothing seen. It visits at most [`SEARCH_ROWS`] main-scope items,
//! newest first, and stops once it has both excerpts. SQLite reads the
//! cached items, so only the start of a message is decoded here, and only
//! prompt and message items are parsed at all.

use std::collections::BTreeMap;
use std::iter::Peekable;

use chasm_model::reducer::ItemSeq;
use chasm_model::{
    Attachment, InterruptReason, Item, ItemBody, LiveState, PromptSource, RunOutcome, RunState,
    ScopeId, TurnState, async_questions, browser_note,
};
use chasm_protocol::{Excerpt, PeekPreview};
use rusqlite::params;

use super::request_line;
use super::session::Items;
use crate::cache;

/// Main-scope items the search visits at most.
const SEARCH_ROWS: usize = 128;
/// UTF-8 bytes of an excerpt at most.
const EXCERPT_BYTES: usize = 512;
/// Lines of an excerpt at most, blank ones left out.
const EXCERPT_LINES: usize = 4;
/// UTF-8 bytes of the reason at most.
const REASON_BYTES: usize = 256;
/// Characters of a message read for its excerpt, leaving room for markup
/// and blank lines the excerpt drops.
const READ_CHARS: usize = 4 * EXCERPT_BYTES;
/// The whitespace a message's leading run of is skipped; SQLite's `ltrim`
/// below skips the same.
const LEADING_SPACE: [char; 4] = [' ', '\t', '\n', '\r'];

/// What the search found at one position.
enum Found {
    Prompt(Prefix, Option<Box<PromptSource>>),
    Assistant(Prefix),
    Other,
}

/// The start of a message, leading whitespace skipped: at most one
/// character more than [`READ_CHARS`], which tells that it goes on.
struct Prefix {
    text: String,
    at_ms: i64,
}

impl Prefix {
    fn of(text: &str, at_ms: i64) -> Self {
        let text = text.trim_start_matches(LEADING_SPACE);
        let end = text
            .char_indices()
            .nth(READ_CHARS + 1)
            .map_or(text.len(), |(i, _)| i);
        Self {
            text: text[..end].to_owned(),
            at_ms,
        }
    }

    /// `text` is all of the message.
    fn whole(&self) -> bool {
        self.text.chars().count() <= READ_CHARS
    }
}

impl Found {
    fn of(item: &Item) -> Self {
        match &item.body {
            ItemBody::UserMessage {
                text,
                attachments,
                source,
                ..
            } => Found::Prompt(
                Prefix::of(&async_questions::shown_with(text, attachments), item.at_ms),
                source.clone().map(Box::new),
            ),
            ItemBody::AssistantText { text, .. } => Found::Assistant(Prefix::of(text, item.at_ms)),
            _ => Found::Other,
        }
    }
}

/// The preview of the session `items` holds, whose live state is `live`.
pub fn preview(items: &Items, live: &LiveState) -> Result<PeekPreview, String> {
    let mut preview = PeekPreview {
        reason: reason(live),
        ..PeekPreview::default()
    };
    // A later entry of a seq replaces an earlier one.
    let newer: BTreeMap<ItemSeq, &Item> = items
        .newer
        .iter()
        .filter(|(_, item)| item.scope == ScopeId::Main {})
        .map(|(seq, item)| (*seq, *item))
        .collect();
    let mut newer = newer.into_iter().rev().peekable();
    // Prompts are `user:` items and assistant text `msg:` ones
    // (`ItemId::user`, `ItemId::message_block`), also as a fork's copies
    // (`ItemId::forked`); no other item is parsed, as a tool call or
    // request may carry a large input. The scope index keeps the scan off
    // other scopes' items.
    let mut stmt = items
        .cache
        .prepare_cached(
            "SELECT seq, \
               CASE WHEN item_id GLOB 'user:*' OR item_id GLOB 'msg:*' \
                 THEN json_extract(item, '$.at_ms') END, \
               CASE WHEN item_id GLOB 'user:*' \
                 THEN substr(ltrim(json_extract(item, '$.body.UserMessage.text'), \
                   ' ' || char(9, 10, 13)), 1, ?4) END, \
               CASE WHEN item_id GLOB 'msg:*' \
                 THEN substr(ltrim(json_extract(item, '$.body.AssistantText.text'), \
                   ' ' || char(9, 10, 13)), 1, ?4) END, \
               CASE WHEN item_id GLOB 'user:*' \
                   AND (instr(json_extract(item, '$.body.UserMessage.text'), ?5) > 0 \
                     OR instr(json_extract(item, '$.body.UserMessage.text'), ?6) > 0) \
                 THEN json_extract(item, '$.body.UserMessage') END, \
               CASE WHEN item_id GLOB 'user:*' \
                 THEN json_extract(item, '$.body.UserMessage.source') END \
             FROM (SELECT seq, replace(item_id, 'fork:', '') AS item_id, item \
               FROM timeline_items INDEXED BY timeline_items_scope \
               WHERE session_id = ?1 AND scope = ?2 ORDER BY seq DESC LIMIT ?3)",
        )
        .map_err(|e| e.to_string())?;
    let mut cached = stmt
        .query_map(
            params![
                items.session,
                cache::scope_key(&ScopeId::Main {}),
                SEARCH_ROWS as i64,
                READ_CHARS as i64 + 1,
                browser_note::MARKER,
                async_questions::START,
            ],
            |r| {
                let at_ms = r.get::<_, Option<i64>>(1)?.unwrap_or_default();
                let prefix = |text| Prefix { text, at_ms };
                let note = r.get::<_, Option<String>>(4)?;
                let found = match (r.get::<_, Option<String>>(2)?, r.get(3)?) {
                    (Some(text), _) => {
                        let shown = note.and_then(|n| shown_prompt(&n, |t| Prefix::of(t, at_ms)));
                        let source = (r.get::<_, Option<String>>(5)?)
                            .and_then(|s| serde_json::from_str(&s).ok());
                        Found::Prompt(shown.unwrap_or_else(|| prefix(text)), source)
                    }
                    (None, Some(text)) => Found::Assistant(prefix(text)),
                    (None, None) => Found::Other,
                };
                Ok((ItemSeq(r.get::<_, i64>(0)? as u64), found))
            },
        )
        .map_err(|e| e.to_string())?
        .peekable();
    for _ in 0..SEARCH_ROWS {
        let Some(found) = next(&mut newer, &mut cached)? else {
            break;
        };
        match found {
            Found::Prompt(p, source) if preview.prompt.is_none() => {
                preview.prompt = excerpt(&p, false).map(|e| Excerpt { source, ..e });
            }
            Found::Assistant(p) if preview.assistant.is_none() => {
                preview.assistant = excerpt(&p, true);
            }
            _ => {}
        }
        if preview.prompt.is_some() && preview.assistant.is_some() {
            break;
        }
    }
    Ok(preview)
}

/// `start` of the text a chat shows of the prompt whose cached
/// `UserMessage` is `body` ([`async_questions::shown_with`]): of a question
/// reply its questions and answers, of a browser note its comment. Only a
/// text holding [`browser_note::MARKER`] or [`async_questions::START`] is
/// read whole for it, as any other shows as it is.
pub(super) fn shown_prompt<T>(body: &str, start: impl FnOnce(&str) -> T) -> Option<T> {
    #[derive(serde::Deserialize)]
    struct Body {
        text: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
    }
    let body: Body = serde_json::from_str(body).ok()?;
    Some(start(&async_questions::shown_with(
        &body.text,
        &body.attachments,
    )))
}

/// The newest item not visited yet: from `newer` if it holds that seq,
/// else from the cache.
fn next<'a>(
    newer: &mut Peekable<impl Iterator<Item = (ItemSeq, &'a Item)>>,
    cached: &mut Peekable<impl Iterator<Item = rusqlite::Result<(ItemSeq, Found)>>>,
) -> Result<Option<Found>, String> {
    let cached_seq = match cached.peek() {
        Some(Ok((seq, _))) => Some(*seq),
        Some(Err(_)) => {
            let e = cached.next().and_then(Result::err);
            return Err(e.map(|e| e.to_string()).unwrap_or_default());
        }
        None => None,
    };
    let newer_seq = newer.peek().map(|(seq, _)| *seq);
    if newer_seq.is_some_and(|n| cached_seq.is_none_or(|c| n >= c)) {
        if cached_seq == newer_seq {
            cached.next();
        }
        return Ok(newer.next().map(|(_, item)| Found::of(item)));
    }
    Ok(cached.next().and_then(Result::ok).map(|(_, found)| found))
}

/// The excerpt of a message, if it shows anything: its first few nonblank
/// lines, and for Markdown their plain text.
fn excerpt(prefix: &Prefix, markdown: bool) -> Option<Excerpt> {
    let mut fenced = false;
    let mut lines = prefix.text.lines().filter_map(|line| {
        if markdown {
            plain_line(line, &mut fenced)
        } else {
            let line = line.trim();
            (!line.is_empty()).then(|| line.to_owned())
        }
    });
    let mut text = String::new();
    let mut truncated = !prefix.whole();
    for (n, line) in lines.by_ref().enumerate() {
        if n == EXCERPT_LINES {
            truncated = true;
            break;
        }
        if n > 0 {
            text.push('\n');
        }
        text.push_str(&line);
        if text.len() > EXCERPT_BYTES {
            text.truncate(text.floor_char_boundary(EXCERPT_BYTES));
            truncated = true;
            break;
        }
    }
    let text = text.trim_end().to_owned();
    (!text.is_empty()).then_some(Excerpt {
        text,
        truncated,
        at_ms: prefix.at_ms,
        source: None,
    })
}

/// A Markdown line as plain text, or `None` if it shows nothing. Fences
/// are dropped and code kept as written; outside code, heading and quote
/// markers and bold markers go.
fn plain_line(line: &str, fenced: &mut bool) -> Option<String> {
    let mut line = line.trim();
    if line.starts_with("```") || line.starts_with("~~~") {
        *fenced = !*fenced;
        return None;
    }
    if !*fenced {
        let hashes = line.len() - line.trim_start_matches('#').len();
        if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
            line = line[hashes..].trim_start();
        }
        if let Some(quoted) = line.strip_prefix('>') {
            line = quoted.trim_start();
        }
    }
    let plain = if *fenced {
        line.to_owned()
    } else {
        // Odd pieces are code spans.
        line.split('`')
            .enumerate()
            .map(|(n, piece)| {
                if n % 2 == 0 {
                    piece.replace("**", "")
                } else {
                    piece.to_owned()
                }
            })
            .collect()
    };
    let plain = plain.trim();
    (!plain.is_empty()).then(|| plain.to_owned())
}

/// One line on what blocks the session or why it failed: its oldest open
/// request, with what an approval's call acts on, a run that failed to
/// start, the error its latest turn ended with, or a run that ended badly.
fn reason(live: &LiveState) -> Option<String> {
    let ended = match &live.run {
        RunState::Ended { outcome, .. } => Some(outcome),
        _ => None,
    };
    let reason = if let Some(request) = live.open_requests.first() {
        match &request.req {
            chasm_model::Request::Approval { input, .. } => {
                match crate::carry::subject(input).as_str() {
                    "" => request_line(&request.req),
                    subject => format!("{}: {subject}", request_line(&request.req)),
                }
            }
            req => request_line(req),
        }
    } else if let Some(RunOutcome::SpawnFailed { message }) = ended {
        format!("failed to start: {message}")
    } else if let (TurnState::Idle {}, Some(error)) = (&live.turn, &live.last_turn_error) {
        error.clone()
    } else {
        match ended? {
            RunOutcome::Exited {
                status: Some(status),
                ..
            } if *status != 0 => format!("exited with status {status}"),
            RunOutcome::Interrupted {
                reason: InterruptReason::HostRestart,
            } => "run lost when the machine restarted".to_owned(),
            RunOutcome::Interrupted {
                reason: InterruptReason::ShimCrash,
            } => "run lost: its chasm-shim crashed".to_owned(),
            _ => return None,
        }
    };
    let mut line = reason
        .lines()
        .find(|l| !l.trim().is_empty())?
        .trim()
        .to_owned();
    line.truncate(line.floor_char_boundary(REASON_BYTES));
    Some(line)
}

#[cfg(test)]
pub(in crate::publish) mod tests {
    use std::time::{Duration, Instant};

    use chasm_model::{ItemId, ItemStatus, OpenRequest, RequestId, RunSeq, TaskId, TurnId};
    use rusqlite::Connection;

    use super::*;

    pub(in crate::publish) const SESSION: &str = "S";

    pub(in crate::publish) fn item(id: ItemId, scope: ScopeId, at_ms: i64, body: ItemBody) -> Item {
        Item {
            id,
            scope,
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms,
            body,
        }
    }

    pub(in crate::publish) fn prompt(n: u64, text: &str) -> Item {
        let body = ItemBody::UserMessage {
            attachments: Vec::new(),
            text: text.into(),
            action: None,
            source: None,
            steers: None,
        };
        item(
            ItemId::user(&format!("u{n}")),
            ScopeId::Main {},
            n as i64,
            body,
        )
    }

    pub(in crate::publish) fn said(n: u64, scope: ScopeId, text: &str) -> Item {
        let body = ItemBody::AssistantText {
            text: text.into(),
            resume_at: None,
        };
        item(
            ItemId::message_block(RunSeq(1), &format!("m{n}"), 0),
            scope,
            n as i64,
            body,
        )
    }

    pub(in crate::publish) fn tool(n: u64, input: &str) -> Item {
        let body = ItemBody::ToolCall {
            tool: chasm_model::ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": input }),
            result: None,
            ended_ms: None,
            live_tail: None,
        };
        item(
            ItemId::tool(RunSeq(1), &format!("t{n}")),
            ScopeId::Main {},
            n as i64,
            body,
        )
    }

    /// A browser crop carrying a layout of `elements` long selectors,
    /// longer than any preview reads.
    pub(in crate::publish) fn crop(elements: usize) -> chasm_model::Attachment {
        let element = format!(
            r#"{{"selector":"main > {}","bounds":[1,2,3,4]}}"#,
            "div ".repeat(40)
        );
        let layout = format!(
            r#"{{"viewport":[800,600],"region":[0,0,10,10],"elements":[{}]}}"#,
            vec![element; elements].join(",")
        );
        assert!(chasm_model::browser_note::is_layout(&layout));
        chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: Some("browser-note.png".into()),
            layout: Some(layout),
            callouts: None,
        }
    }

    /// Prompt `n` of `text` with `attachments`.
    pub(in crate::publish) fn sent(
        n: u64,
        text: &str,
        attachments: Vec<chasm_model::Attachment>,
    ) -> Item {
        let mut item = prompt(n, text);
        if let ItemBody::UserMessage { attachments: a, .. } = &mut item.body {
            *a = attachments;
        }
        item
    }

    /// A browser note stored as its text was sent, with its layout after
    /// the comment and its crop as a plain image, as a transcript holds
    /// one that chasm couldn't match to the prompt it sent.
    pub(in crate::publish) fn old_note(n: u64, comment: &str) -> Item {
        let mut crop = crop(12);
        let text = chasm_model::browser_note::wire(comment, std::slice::from_ref(&crop));
        let text = text.into_owned();
        if let chasm_model::Attachment::Image { layout, .. } = &mut crop {
            *layout = None;
        }
        sent(n, &text, vec![crop])
    }

    fn thought(n: u64, text: &str) -> Item {
        let body = ItemBody::Reasoning { text: text.into() };
        item(
            ItemId::message_block(RunSeq(1), &format!("r{n}"), 0),
            ScopeId::Main {},
            n as i64,
            body,
        )
    }

    fn approval(n: u64, input: &str) -> Item {
        let id = RequestId {
            run: RunSeq(1),
            provider: format!("p{n}"),
        };
        let body = ItemBody::Request {
            id: id.clone(),
            req: chasm_model::Request::Approval {
                tool: "Write".into(),
                input: serde_json::json!({ "content": input }),
                item: None,
                always: None,
                options: None,
                subagent: None,
                flagged: None,
            },
            resolution: None,
        };
        item(ItemId::request(&id), ScopeId::Main {}, n as i64, body)
    }

    fn agent() -> ScopeId {
        ScopeId::Agent {
            task: TaskId("task".into()),
        }
    }

    /// A cache holding `items`, numbered in order.
    pub(in crate::publish) fn cache(items: Vec<Item>) -> (tempfile::TempDir, Connection) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(cache::CACHE_FILE);
        let writer = cache::Writer::spawn(cache::open(&path, "1").unwrap());
        let rows = items
            .into_iter()
            .enumerate()
            .map(|(n, item)| (ItemSeq(n as u64), item))
            .collect();
        let at = cache::Checkpoint {
            run: RunSeq(1),
            offset: 0,
            ended: true,
            state: "{}".into(),
        };
        writer
            .commit(SESSION, std::sync::Arc::new(rows), at, None, true)
            .recv()
            .unwrap()
            .unwrap();
        let reader = cache::open_reader(&path).unwrap();
        (tmp, reader)
    }

    fn peek(cache: &Connection, newer: &[(ItemSeq, &Item)]) -> PeekPreview {
        let items = Items {
            observed: None,
            cache,
            session: SESSION,
            newer: newer.to_vec(),
        };
        preview(&items, &LiveState::default()).unwrap()
    }

    fn text(e: &Option<Excerpt>) -> Option<&str> {
        e.as_ref().map(|e| e.text.as_str())
    }

    /// A long, tool-heavy transcript: the excerpts come from the main
    /// scope's messages, within their limits, past tools, reasoning and
    /// subagent text, without decoding the big tool inputs.
    #[test]
    fn a_tool_heavy_transcript_previews_its_messages_within_limits() {
        let big = "x".repeat(1 << 20);
        let long_reply = format!(
            "# Findings\n\n**Three** tests fail:\n```rust\nlet x = 1;\n```\n\n- `parse` panics\n- {}\n- more\n",
            "é✓😀".repeat(200)
        );
        let mut items = vec![prompt(0, "first prompt")];
        for n in 1..60 {
            items.push(said(n, ScopeId::Main {}, "old reply"));
        }
        items.push(prompt(60, "\n\n  Run the 😀 tests\r\nand report"));
        items.push(said(61, ScopeId::Main {}, &long_reply));
        for n in 62..122 {
            items.push(match n % 4 {
                0 => tool(n, &big),
                1 => thought(n, "SECRET reasoning"),
                2 => approval(n, &big),
                _ => said(n, agent(), "SECRET subagent"),
            });
        }
        let (_tmp, cache) = cache(items);
        let started = Instant::now();
        let got = peek(&cache, &[]);
        let took = started.elapsed();

        let prompt = got.prompt.unwrap();
        assert_eq!(prompt.text, "Run the 😀 tests\nand report");
        assert!(!prompt.truncated);
        assert_eq!(prompt.at_ms, 60);
        let reply = got.assistant.unwrap();
        assert!(reply.truncated);
        assert!(reply.text.len() <= EXCERPT_BYTES);
        assert_eq!(reply.text.lines().count(), EXCERPT_LINES);
        assert!(
            reply
                .text
                .starts_with("Findings\nThree tests fail:\nlet x = 1;\n- parse panics")
        );
        assert!(!reply.text.contains("SECRET"));
        assert_eq!(got.reason, None);
        assert!(took < Duration::from_secs(1), "took {took:?}");
    }

    /// The search visits [`SEARCH_ROWS`] main-scope items: a message
    /// further back is left out. Subagent items don't count.
    #[test]
    fn a_message_beyond_the_search_is_left_out() {
        let fixture = |tools: u64| {
            let mut items = vec![prompt(0, "the prompt")];
            for n in 1..=tools {
                items.push(tool(n, "ls"));
                items.push(said(n, agent(), "subagent text"));
            }
            cache(items)
        };
        let (_tmp, inside) = fixture(SEARCH_ROWS as u64 - 1);
        assert_eq!(text(&peek(&inside, &[]).prompt), Some("the prompt"));
        let (_tmp, beyond) = fixture(SEARCH_ROWS as u64);
        assert_eq!(peek(&beyond, &[]), PeekPreview::default());
    }

    /// Uncommitted items replace the cached ones of their seq, and a blank
    /// message, such as a reply just starting to stream, shows nothing.
    #[test]
    fn newer_items_replace_cached_ones() {
        let (_tmp, cache) = cache(vec![
            prompt(0, "old prompt"),
            said(1, ScopeId::Main {}, "committed reply"),
            prompt(2, "cached version"),
        ]);
        let edited = prompt(2, "newer version");
        let streaming = said(3, ScopeId::Main {}, "  ");
        let newer = [(ItemSeq(2), &edited), (ItemSeq(3), &streaming)];
        let got = peek(&cache, &newer);
        assert_eq!(text(&got.prompt), Some("newer version"));
        assert_eq!(text(&got.assistant), Some("committed reply"));
    }

    /// A browser note's preview shows its comment, never its layout,
    /// however long the layout and wherever the note is read from. A note
    /// whose crop carries its layout shows all its text, a quoted note too.
    #[test]
    fn a_browser_note_previews_its_comment() {
        let ItemBody::UserMessage { text: quoted, .. } = old_note(0, "old note").body else {
            unreachable!()
        };
        let quote = format!("why this?\n{quoted}");
        let whole = Excerpt {
            text: "tighten card".into(),
            truncated: false,
            at_ms: 0,
            source: None,
        };
        let quoting = excerpt(&Prefix::of(&quote, 0), false);
        assert!(
            quoting
                .as_ref()
                .unwrap()
                .text
                .starts_with("why this?\nold note\nBrowser crop")
        );
        for (item, expected) in [
            (old_note(0, "tighten card"), Some(whole)),
            (old_note(0, ""), None),
            (sent(0, &quote, vec![crop(1)]), quoting),
        ] {
            let (_tmp, empty) = cache(Vec::new());
            assert_eq!(peek(&empty, &[(ItemSeq(0), &item)]).prompt, expected);
            let (_tmp, cached) = cache(vec![item]);
            assert_eq!(peek(&cached, &[]).prompt, expected);
        }
    }

    /// A question reply, sent as an envelope, previews as the chat shows
    /// it: the question quoted, then the answer. An envelope longer than
    /// the start read is decoded too, cached or newer.
    pub(in crate::publish) fn question_reply(n: u64) -> Item {
        let id = r#"[\"request_user_input_async\", \"call_1\",0]"#;
        let text = format!(
            "{}\n[{{\"questionItemId\":\"{id}\",\"question\":\"Which CI action?\",\"answer\":\"Rerun failed jobs\"}}{}]\n</send_user_message_question_reply>",
            chasm_model::async_questions::START,
            " ".repeat(READ_CHARS),
        );
        prompt(n, &text)
    }

    #[test]
    fn a_question_reply_previews_its_question_and_answer() {
        let item = question_reply(0);
        let (_tmp, empty) = cache(Vec::new());
        let newer = peek(&empty, &[(ItemSeq(0), &item)]).prompt;
        let (_tmp, cached) = cache(vec![item]);
        let cached = peek(&cached, &[]).prompt;
        assert_eq!(text(&cached), Some("> Which CI action?\nRerun failed jobs"));
        assert_eq!(newer, cached);
    }

    /// A prompt says who sent it, cached or newer.
    #[test]
    fn a_prompt_previews_with_its_sender() {
        let agent = PromptSource::Agent {
            session: "01JEB6Q8Z3M4N5P6Q7R8S9T0A1".parse().unwrap(),
            no_report: false,
        };
        let chasm = PromptSource::Chasm {
            reason: chasm_model::ChasmSource::Ci {},
        };
        for sender in [None, Some(agent), Some(chasm)] {
            let mut item = prompt(0, "do it");
            if let ItemBody::UserMessage { source, .. } = &mut item.body {
                *source = sender.clone();
            }
            let (_tmp, empty) = cache(Vec::new());
            let newer = peek(&empty, &[(ItemSeq(0), &item)]).prompt.unwrap();
            let (_tmp, cached) = cache(vec![item]);
            assert_eq!(peek(&cached, &[]).prompt.unwrap(), newer);
            assert_eq!(newer.source.as_deref(), sender.as_ref());
        }
    }

    #[test]
    fn excerpts_cut_at_character_boundaries() {
        for pad in 0..4 {
            let text = format!("{}{}", "a".repeat(pad), "é✓😀".repeat(100));
            let got = excerpt(&Prefix::of(&text, 0), true).unwrap();
            assert!(got.truncated);
            assert!(got.text.len() <= EXCERPT_BYTES);
            assert!(got.text.len() > EXCERPT_BYTES - 4);
            assert!(text.starts_with(&got.text));
        }
        let whole = excerpt(&Prefix::of(&"é".repeat(256), 0), true).unwrap();
        assert_eq!((whole.text.len(), whole.truncated), (512, false));
        assert_eq!(excerpt(&Prefix::of("```\n```\n\n> \n", 0), true), None);
    }

    /// An item shows the same excerpt before and after it is committed.
    #[test]
    fn excerpts_match_across_the_cache() {
        let long = "a".repeat(EXCERPT_BYTES + 1);
        let exact = "b".repeat(READ_CHARS);
        let over = "c".repeat(READ_CHARS + 1);
        let texts = ["\u{2003}x", " \n\tshort", long.as_str(), &exact, &over];
        for text in texts {
            let items = vec![prompt(0, text), said(1, ScopeId::Main {}, text)];
            let (_tmp, empty) = cache(Vec::new());
            let newer: Vec<_> = items
                .iter()
                .enumerate()
                .map(|(n, i)| (ItemSeq(n as u64), i))
                .collect();
            let live = peek(&empty, &newer);
            let (_tmp, committed) = cache(items.clone());
            assert_eq!(peek(&committed, &[]), live, "{text:?}");
        }
        let (_tmp, cache) = cache(vec![said(0, ScopeId::Main {}, &long)]);
        let got = peek(&cache, &[]).assistant.unwrap();
        assert_eq!((got.text.len(), got.truncated), (EXCERPT_BYTES, true));
    }

    /// Markup goes from assistant text, while code and prompts stay as
    /// written.
    #[test]
    fn only_markup_is_stripped() {
        let reply = "## Plan\n> **Fix** `src/**/*.rs` and __init__.py\n```c\n#include <stdio.h>\n```\n#hashtag";
        let got = excerpt(&Prefix::of(reply, 0), true).unwrap();
        assert_eq!(
            got.text,
            "Plan\nFix src/**/*.rs and __init__.py\n#include <stdio.h>\n#hashtag"
        );
        let prompt = "# **literal** `x`";
        assert_eq!(excerpt(&Prefix::of(prompt, 0), false).unwrap().text, prompt);
    }

    #[test]
    fn the_reason_is_a_request_a_failed_start_or_a_turn_error() {
        let approval = OpenRequest {
            id: RequestId {
                run: RunSeq(1),
                provider: "r".into(),
            },
            req: chasm_model::Request::Approval {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                item: None,
                always: None,
                options: None,
                subagent: None,
                flagged: None,
            },
            opened_ms: 0,
        };
        let failed = LiveState {
            run: RunState::Ended {
                run: RunSeq(1),
                outcome: RunOutcome::SpawnFailed {
                    message: "no claude\nat all".into(),
                },
                at_ms: 0,
                cut_turn: None,
                cut_tasks: false,
            },
            ..LiveState::default()
        };
        let errored = LiveState {
            last_turn: Some(TurnId {
                run: RunSeq(1),
                n: 1,
            }),
            last_turn_error: Some("x".repeat(1000)),
            ..LiveState::default()
        };
        let blocked = LiveState {
            open_requests: vec![approval],
            ..errored.clone()
        };
        assert_eq!(reason(&blocked).as_deref(), Some("approve Bash"));
        let mut command = blocked.clone();
        if let chasm_model::Request::Approval { input, .. } = &mut command.open_requests[0].req {
            *input = serde_json::json!({ "command": "git push\n  origin main" });
        }
        assert_eq!(
            reason(&command).as_deref(),
            Some("approve Bash: git push origin main")
        );
        assert_eq!(
            reason(&failed).as_deref(),
            Some("failed to start: no claude")
        );
        assert_eq!(reason(&errored).map(|r| r.len()), Some(REASON_BYTES));
        assert_eq!(reason(&LiveState::default()), None);
        let exited = |status| LiveState {
            run: RunState::Ended {
                run: RunSeq(1),
                outcome: RunOutcome::Exited {
                    status: Some(status),
                    signal: None,
                },
                at_ms: 0,
                cut_turn: None,
                cut_tasks: false,
            },
            ..LiveState::default()
        };
        assert_eq!(reason(&exited(1)).as_deref(), Some("exited with status 1"));
        assert_eq!(reason(&exited(0)), None);
    }
}
