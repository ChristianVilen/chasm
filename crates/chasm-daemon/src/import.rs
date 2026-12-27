//! The earlier conversation of a session that resumes one its agent ran
//! outside Chasm.
//!
//! A new session resuming session `native` of an agent that no chasm session
//! ran shows that conversation above its own timeline, as a fork shows the
//! one it continues ([`crate::fork::seed`]): timeline items under IDs of
//! their own, then a [`Notice::Imported`] where chasm's part begins.
//!
//! The items are made once, when the session is created, from the agent's
//! own transcript, and kept in `session_imports`. The transcript isn't read
//! again: the resumed runs append to it, and chasm's own events already show
//! what they say, so a later read would show it twice; and the file may be
//! gone by then.
//!
//! Each harness has a reader ([`claude`], [`codex`], [`pi`], [`agy`], [`opencode`]) that
//! rewrites the entries of its transcript's last branch as the lines a live
//! run of the harness exchanges with chasm, and [`replay`] runs them through
//! the harness's mapper and the reducer as a run of their own. Tool cards,
//! thoughts, diffs and plans therefore look as a live run's do, and
//! [`crate::fork::copied`] then keeps what a fork keeps of one.
//!
//! A subagent shows as its card with the result it returned, where the
//! transcript has one; Claude keeps the subagent's own steps in separate
//! files, which aren't read.
//!
//! Only the last [`MAX_BYTES`] of the transcript are read and only its last
//! [`MAX_ENTRIES`] messages shown, from a prompt on, so creating the session
//! stays quick and the items stay small. The note says how many prompts that
//! left out.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chasm_model::{
    CanonicalEvent, Harness, ImageFrom, Item, ItemBody, ItemId, ItemStatus, Notice, RunOutcome,
    RunSeq, ScopeId, SessionId,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::projector::Projector;

mod acp;
pub(crate) mod agy;
mod codex;
mod opencode;
mod pi;

/// The most of a transcript's end that is read.
const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// The most messages of it shown: user and assistant entries, one per
/// content block.
const MAX_ENTRIES: usize = 2500;

/// A line longer than this is skipped, as a live run's is.
const MAX_LINE: usize = chasm_run::lines::MAX_LINE;

/// The earlier conversation of `harness`'s session `native`, as found for
/// a session of `profile`; `None` if there is none to show, or it can't be
/// read, which leaves the session as a resume always was.
pub(crate) fn of(
    shared: &crate::Shared,
    harness: Harness,
    native: &str,
    profile: &crate::profile::Profile,
) -> Option<Vec<Item>> {
    let env = profile.harness_env();
    let found = match harness {
        Harness::Claude => crate::fork::claude_transcript(shared, native, profile)
            .and_then(|path| read(path, claude)),
        Harness::Codex => read(crate::harness::codex::rollout(&env, native), codex::read),
        Harness::Pi => read(crate::harness::pi::session_file(&env, native), pi::read),
        Harness::OpenCode => read(chasm_history::opencode::database(), |path| {
            opencode::read(path, native)
        }),
        Harness::Agy => read(agy::transcript(&env, native), agy::read),
    };
    found.unwrap_or_else(|e| {
        eprintln!("chasmd: cannot show the earlier conversation of {native}: {e}");
        None
    })
}

type Read = io::Result<Option<Vec<Item>>>;

/// What `from` makes of the transcript at `path`, if there is one.
fn read(
    path: Option<PathBuf>,
    from: impl FnOnce(&Path) -> Read,
) -> Result<Option<Vec<Item>>, String> {
    match path {
        Some(path) => from(&path).map_err(|e| format!("cannot read {}: {e}", path.display())),
        None => Ok(None),
    }
}

/// The end of the file at `path` that is read, from the start of a line.
fn tail(path: &Path) -> io::Result<io::BufReader<std::fs::File>> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let cut = len > MAX_BYTES;
    if cut {
        file.seek(SeekFrom::Start(len - MAX_BYTES))?;
    }
    let mut reader = io::BufReader::new(file);
    // The first line of a cut read is a partial one.
    if cut {
        reader.read_until(b'\n', &mut Vec::new())?;
    }
    Ok(reader)
}

/// The items showing the conversation in Claude's transcript at `path`,
/// ending with the note; `None` if it shows nothing.
pub(crate) fn claude(path: &Path) -> Read {
    Ok(claude_from(tail(path)?))
}

/// [`claude`] of the transcript `reader` reads.
pub(crate) fn claude_from(mut reader: impl BufRead) -> Option<Vec<Item>> {
    static PARENT_UUID: LazyLock<memchr::memmem::Finder<'static>> =
        LazyLock::new(|| memchr::memmem::Finder::new(br#""parentUuid""#));
    let mut entries: Vec<Value> = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        // A cheap look first: most lines of a transcript are other kinds.
        if line.len() > MAX_LINE || PARENT_UUID.find(&line).is_none() {
            continue;
        }
        if let Ok(entry) = serde_json::from_slice::<Value>(&line) {
            entries.push(entry);
        }
    }
    let shown = last_branch(&entries);
    let messages: Vec<&Value> = entries
        .iter()
        .enumerate()
        .filter(|(i, e)| shown.contains(i) && is_message(e))
        .map(|(_, e)| e)
        .collect();
    let (messages, omitted) = cap(messages, |e| is_prompt(e));
    let mut questions: HashMap<&str, &Value> = HashMap::new();
    let mut frames = Vec::new();
    for message in &messages {
        let at_ms = message["timestamp"]
            .as_str()
            .and_then(chasm_history::adapters::parse_time);
        let blocks = message["message"]["content"]
            .as_array()
            .into_iter()
            .flatten();
        for block in blocks {
            match block["type"].as_str() {
                Some("tool_use") if block["name"] == "AskUserQuestion" => {
                    if let Some(id) = block["id"].as_str() {
                        questions.insert(id, &block["input"]);
                    }
                }
                Some("tool_result") => {
                    let asked = (block["tool_use_id"].as_str())
                        .and_then(|id| Some((id, questions.remove(id)?)));
                    if let Some((id, input)) = asked {
                        let answered = &message["toolUseResult"];
                        frames.extend(
                            asked_and_answered(id, input, answered)
                                .into_iter()
                                .map(|f| (f, at_ms)),
                        );
                    }
                }
                _ => {}
            }
        }
        if let Some(frame) = frame(message) {
            frames.push((Wire::Out(frame), at_ms));
        }
    }
    finish(Harness::Claude, replay(Harness::Claude, frames), omitted)
}

/// The request a live run sends for `AskUserQuestion` call `id` asking
/// `input`, and the echo of the answer that gave the call its result
/// `answered`, `{"questions", "answers"}`, so an answered question shows
/// as a live run's does. None for a result that answers nothing.
fn asked_and_answered(id: &str, input: &Value, answered: &Value) -> Vec<Wire> {
    if !answered["answers"].is_object() {
        return Vec::new();
    }
    let request_id = format!("import-{id}");
    vec![
        Wire::Out(json!({"type": "control_request", "request_id": request_id,
            "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion",
                "input": input, "tool_use_id": id}})),
        Wire::Out(
            json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": request_id,
            "response": {"behavior": "allow", "updatedInput": answered}}}),
        ),
    ]
}

/// The last [`MAX_ENTRIES`] of `messages`, from a prompt on so no card
/// starts without its call, and the number of prompts left out.
fn cap<T>(mut messages: Vec<T>, is_prompt: impl Fn(&T) -> bool) -> (Vec<T>, u32) {
    if messages.len() <= MAX_ENTRIES {
        return (messages, 0);
    }
    let from = messages.len() - MAX_ENTRIES;
    let start = (from..messages.len()).find(|&i| is_prompt(&messages[i]));
    let start = start.unwrap_or(from);
    let omitted = messages[..start].iter().filter(|e| is_prompt(e)).count() as u32;
    messages.drain(..start);
    (messages, omitted)
}

/// `items` as the earlier conversation of a session resuming one of
/// `harness`, ending with the note saying `omitted` prompts are left out;
/// `None` if there is nothing to show.
fn finish(harness: Harness, items: Vec<Item>, omitted: u32) -> Option<Vec<Item>> {
    let mut items = crate::fork::copied(&items, None);
    if items.is_empty() {
        return None;
    }
    let at_ms = items.last().map_or(0, |i| i.at_ms);
    items.push(Item {
        id: ItemId::fork_note(),
        scope: ScopeId::Main {},
        parent: None,
        turn: None,
        status: ItemStatus::Complete,
        at_ms,
        body: ItemBody::Notice {
            notice: Notice::Imported { harness, omitted },
        },
    });
    Some(items)
}

/// A line a run's agent or chasm wrote, which its mapper reads.
enum Wire {
    /// The agent's stdout.
    Out(Value),
    /// What chasm wrote to the agent.
    In(Value),
}

/// The items of a run of `harness` made of `frames`, each with the time it
/// was written (or the last one's, if it says none), which ended as it was
/// read.
fn replay(harness: Harness, frames: Vec<(Wire, Option<i64>)>) -> Vec<Item> {
    let mut projector = Projector::new(crate::harness::driver(harness));
    projector.begin_run(RunSeq(1));
    let driver = crate::harness::driver(harness);
    let mut items: std::collections::BTreeMap<u64, Item> = Default::default();
    // These lines are in no run to read an image back from.
    let mut keep = |changes: Vec<chasm_model::reducer::ItemChange>, line: &[u8]| {
        for change in changes {
            if let chasm_model::reducer::ItemChange::Upsert { seq, mut item } = change {
                let was = items.get(&seq.0);
                hold_images(&mut item, was, driver, line);
                items.insert(seq.0, item);
            }
        }
    };
    let mut offset = 0;
    let mut writes = 0;
    let mut at_ms = 0;
    for (wire, ms) in frames {
        at_ms = ms.unwrap_or(at_ms);
        let (Wire::Out(frame) | Wire::In(frame)) = &wire;
        let mut bytes = serde_json::to_vec(frame).expect("a frame encodes");
        bytes.push(b'\n');
        let attribute = &mut |_: &mut CanonicalEvent, _| {};
        match wire {
            Wire::Out(_) => {
                let len = bytes.len() as u64;
                let changes = projector.line(offset, &bytes, at_ms, None, attribute);
                keep(changes, &bytes);
                offset += len;
            }
            Wire::In(_) => {
                writes += 1;
                let changes = projector.input(u128::from(writes), &bytes, at_ms, writes, attribute);
                keep(changes, &[]);
            }
        }
    }
    let ended = projector.end(
        RunOutcome::Exited {
            status: None,
            signal: None,
        },
        at_ms,
    );
    keep(ended, &[]);
    items.into_values().collect()
}

/// Makes `item` hold the bytes of the images in its call's result, which
/// `line` has, or `was`, the item before, holds.
fn hold_images(
    item: &mut Item,
    was: Option<&Item>,
    driver: &dyn crate::harness::HarnessDriver,
    line: &[u8],
) {
    let call = item.id.tool_use_id().map(str::to_owned);
    let Some(images) = crate::images::of_mut(item) else {
        return;
    };
    let was = was.map_or(&[][..], crate::images::of);
    for (nth, image) in images.iter_mut().enumerate() {
        let ImageFrom::Output { index, .. } = &image.from else {
            continue;
        };
        let bytes = (call.as_deref())
            .and_then(|call| driver.tool_image(line, call, *index as usize))
            .or_else(|| match &was.get(nth)?.from {
                ImageFrom::Kept { bytes } => Some(bytes.clone()),
                _ => None,
            });
        image.from = ImageFrom::Kept {
            bytes: bytes.unwrap_or_default(),
        };
    }
}

/// A message of the conversation: not a subagent's, a summary's or a
/// hook's.
fn is_message(entry: &Value) -> bool {
    matches!(entry["type"].as_str(), Some("user" | "assistant")) && entry["isSidechain"] != true
}

/// A prompt the user typed, as opposed to a tool's result or a message
/// Claude made up.
fn is_prompt(entry: &Value) -> bool {
    entry["type"] == "user"
        && entry["isMeta"] != true
        && entry["isCompactSummary"] != true
        && !entry["message"]["content"]
            .as_array()
            .is_some_and(|b| b.iter().any(|b| b["type"] == "tool_result"))
}

/// The indexes of the entries on the transcript's last branch, from its
/// last message back: a rewind leaves the entries it dropped in the file,
/// off this branch. A compaction's boundary names its parent as
/// `logicalParentUuid`. A transcript without uuids is all of it.
fn last_branch(entries: &[Value]) -> HashSet<usize> {
    let by_uuid: HashMap<&str, usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| Some((e["uuid"].as_str()?, i)))
        .collect();
    let leaf = entries
        .iter()
        .rposition(|e| is_message(e) && e["uuid"].is_string());
    let Some(mut at) = leaf else {
        return (0..entries.len()).collect();
    };
    let mut branch = HashSet::new();
    while branch.insert(at) {
        let parent = entries[at]["parentUuid"]
            .as_str()
            .or_else(|| entries[at]["logicalParentUuid"].as_str());
        match parent.and_then(|p| by_uuid.get(p)) {
            Some(&next) => at = next,
            None => break,
        }
    }
    branch
}

/// What a transcript entry is as a stream-json frame, if it is one a live
/// run sends: a prompt is the echo of one, and a tool's result names its
/// output the way the stream does.
fn frame(entry: &Value) -> Option<Value> {
    let mut frame = entry.clone();
    let object = frame.as_object_mut()?;
    if entry["type"] == "user" {
        if let Some(result) = object.remove("toolUseResult") {
            object.insert("tool_use_result".to_owned(), result);
        }
        if is_prompt(entry) {
            object.insert("isReplay".to_owned(), json!(true));
            let blocks = (frame.get_mut("message"))
                .and_then(|m| m.get_mut("content"))
                .and_then(Value::as_array_mut);
            if let Some(blocks) = blocks {
                drop_source_lines(blocks);
            }
        }
    }
    Some(frame)
}

/// A Claude prompt's content `blocks` without the texts naming the files
/// of attachments chasm sent. The mapper joins blocks by a line end, so a
/// browser note's text with no comment gets a blank line before it, as a
/// note's layouts have after the blocks before them.
fn drop_source_lines(blocks: &mut Vec<Value>) {
    fn text(b: &Value) -> Option<&str> {
        b["text"].as_str().filter(|_| b["type"] == "text")
    }
    blocks.retain(|b| !text(b).is_some_and(|t| chasm_model::is_source_line(t.trim())));
    for b in blocks.iter_mut().skip(1) {
        if let Some(t) = text(b)
            && chasm_model::browser_note::parse(t).is_some_and(|n| n.comment.is_empty())
        {
            b["text"] = json!(format!("\n{t}"));
        }
    }
}

/// What a chat shows of a prompt a transcript keeps as one text, the lines
/// naming the files of attachments chasm sent with it first: the rest
/// ([`chasm_model::without_leading_source_lines`]), or `[image]`, as a
/// Claude prompt shows an image, if they were all of it.
fn typed(text: &str) -> &str {
    match chasm_model::without_leading_source_lines(text) {
        rest if rest.trim().is_empty() && !text.trim().is_empty() => "[image]",
        rest => rest,
    }
}

/// Records `items` as the earlier conversation of `session`, in `tx`.
pub(crate) fn record(
    tx: &Connection,
    session: SessionId,
    harness: Harness,
    items: &[Item],
) -> rusqlite::Result<()> {
    let items = serde_json::to_string(items).expect("items encode");
    tx.execute(
        "INSERT INTO session_imports (session_id, harness, items) VALUES (?1, ?2, ?3)",
        params![session.to_string(), harness.as_str(), items],
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ToolKind, ToolOutcome};

    fn lines(entries: &[Value]) -> io::Cursor<Vec<u8>> {
        let mut text = String::new();
        for e in entries {
            text.push_str(&e.to_string());
            text.push('\n');
        }
        io::Cursor::new(text.into_bytes())
    }

    fn user(uuid: &str, parent: Option<&str>, text: &str) -> Value {
        json!({"type":"user","uuid":uuid,"parentUuid":parent,"isSidechain":false,
               "timestamp":"2026-01-02T03:04:05.000Z",
               "message":{"role":"user","content":text}})
    }

    fn assistant(uuid: &str, parent: &str, message: &str, block: Value) -> Value {
        json!({"type":"assistant","uuid":uuid,"parentUuid":parent,"isSidechain":false,
               "timestamp":"2026-01-02T03:04:06.000Z",
               "message":{"id":message,"role":"assistant","model":"claude-opus-5-5",
                          "content":[block]}})
    }

    fn result(uuid: &str, parent: &str, call: &str, text: &str) -> Value {
        json!({"type":"user","uuid":uuid,"parentUuid":parent,"isSidechain":false,
               "timestamp":"2026-01-02T03:04:07.000Z",
               "message":{"role":"user","content":[
                   {"type":"tool_result","tool_use_id":call,"content":text}]},
               "toolUseResult":{"stdout":text,"stderr":""}})
    }

    fn conversation() -> Vec<Value> {
        vec![
            json!({"type":"permission-mode","permissionMode":"default"}),
            user("u1", None, "list the files"),
            assistant(
                "a1",
                "u1",
                "m1",
                json!({"type":"thinking","thinking":"I should look","signature":"s"}),
            ),
            assistant(
                "a2",
                "a1",
                "m1",
                json!({"type":"tool_use","id":"t1","name":"Bash",
                       "input":{"command":"ls","description":"List"}}),
            ),
            result("u2", "a2", "t1", "one\ntwo"),
            assistant("a3", "u2", "m2", json!({"type":"text","text":"Two files."})),
        ]
    }

    /// The source line of an attachment chasm sent, and the text of a
    /// browser note it sent with it.
    pub(super) fn sent_note() -> (String, String) {
        let source = format!(
            "[Image: source: /data/chasm/attachments/{}]",
            "ab".repeat(32)
        );
        let layout = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;
        let crop = chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: Some("browser-note.png".into()),
            layout: Some(layout.into()),
            callouts: None,
        };
        let note = chasm_model::browser_note::wire("tighten card", &[crop]).into_owned();
        (source, note)
    }

    /// The texts of the prompts `items` show.
    pub(super) fn prompts(items: &[Item]) -> Vec<&str> {
        (items.iter())
            .filter_map(|i| match &i.body {
                ItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn bodies(items: &[Item]) -> Vec<&ItemBody> {
        items.iter().map(|i| &i.body).collect()
    }

    /// A prompt chasm sent with attachments shows without the lines naming
    /// their files; a line like one the user typed stays.
    #[test]
    fn a_prompt_shows_without_its_attachments_files() {
        let (source, note) = sent_note();
        let image = json!({"type": "image", "source": {"type": "base64",
            "media_type": "image/png", "data": "iVBORw=="}});
        let mut sent = user("u1", None, "");
        sent["message"]["content"] = json!([{"type": "text", "text": source}, image,
            {"type": "text", "text": note}]);
        let mut only = user("u2", Some("u1"), "");
        only["message"]["content"] = json!([{"type": "text", "text": source}, image]);
        let typed = format!("why\n{source}");
        // A note with no comment.
        let empty = note.replacen("tighten card\n\n", "", 1);
        let mut bare = user("u4", Some("u3"), "");
        bare["message"]["content"] = json!([{"type": "text", "text": source}, image,
            {"type": "text", "text": empty}]);
        let items =
            claude_from(lines(&[sent, only, user("u3", Some("u2"), &typed), bare])).unwrap();
        let shown: Vec<&str> = (prompts(&items).into_iter())
            .map(chasm_model::browser_note::shown)
            .collect();
        assert_eq!(
            shown,
            ["[image]\ntighten card", "[image]", &typed, "[image]"]
        );
    }

    /// A conversation shows as a live run's items do: the prompt, the
    /// thought, the tool card with its output, the reply, then the note.
    #[test]
    fn a_transcript_shows_as_a_live_run_does() {
        let items = claude_from(lines(&conversation())).unwrap();
        let bodies = bodies(&items);
        assert_eq!(bodies.len(), 5, "{bodies:#?}");
        assert!(matches!(
            bodies[0],
            ItemBody::UserMessage { text, .. } if text == "list the files"
        ));
        assert!(matches!(bodies[1], ItemBody::Reasoning { .. }));
        let ItemBody::ToolCall {
            tool,
            result: Some(result),
            ..
        } = bodies[2]
        else {
            panic!("{:?}", bodies[2]);
        };
        assert_eq!(*tool, ToolKind::Bash);
        assert_eq!(result.outcome, ToolOutcome::Success);
        assert!(matches!(
            bodies[3],
            ItemBody::AssistantText { text, .. } if text == "Two files."
        ));
        assert!(matches!(
            bodies[4],
            ItemBody::Notice {
                notice: Notice::Imported {
                    harness: Harness::Claude,
                    omitted: 0
                }
            }
        ));
        // Under IDs a live run of the session can't make, in no turn.
        assert!(items.iter().all(|i| i.id.as_str().starts_with("fork:")));
        assert!(items.iter().all(|i| i.turn.is_none()));
        assert_eq!(items[0].at_ms, 1_767_323_045_000);
    }

    /// What a rewind dropped stays in the file but isn't the conversation.
    #[test]
    fn only_the_last_branch_shows() {
        let mut entries = conversation();
        entries.push(user("u3", Some("a3"), "dropped prompt"));
        entries.push(assistant(
            "a4",
            "u3",
            "m3",
            json!({"type":"text","text":"dropped reply"}),
        ));
        entries.push(user("u4", Some("a3"), "kept prompt"));
        let items = claude_from(lines(&entries)).unwrap();
        let texts: Vec<_> = items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["list the files", "kept prompt"]);
    }

    /// A subagent's own messages, hooks and a transcript's other entries
    /// show nothing.
    #[test]
    fn other_entries_show_nothing() {
        let mut entries = conversation();
        entries.insert(
            2,
            json!({"type":"user","uuid":"s1","parentUuid":"u1","isSidechain":true,
                   "message":{"role":"user","content":"subagent prompt"}}),
        );
        entries.push(
            json!({"type":"system","subtype":"stop_hook_summary","uuid":"h1",
                            "parentUuid":"a3"}),
        );
        entries.push(json!({"type":"attachment","uuid":"x1","parentUuid":"h1"}));
        let items = claude_from(lines(&entries)).unwrap();
        assert_eq!(items.len(), 5);
        assert!(claude_from(lines(&[json!({"type":"permission-mode"})])).is_none());
    }

    /// A long transcript shows its last messages from a prompt on, and the
    /// note counts the prompts left out.
    #[test]
    fn a_long_transcript_is_cut_at_a_prompt() {
        let mut entries = Vec::new();
        let mut parent: Option<String> = None;
        for n in 0..(MAX_ENTRIES + 10) {
            let id = format!("u{n}");
            entries.push(user(&id, parent.as_deref(), &format!("prompt {n}")));
            parent = Some(id);
        }
        let items = claude_from(lines(&entries)).unwrap();
        let Some(Item {
            body:
                ItemBody::Notice {
                    notice: Notice::Imported { omitted, .. },
                },
            ..
        }) = items.last()
        else {
            panic!("no note");
        };
        assert_eq!(*omitted, 10);
        assert_eq!(items.len(), MAX_ENTRIES + 1);
        let ItemBody::UserMessage { text, .. } = &items[0].body else {
            panic!()
        };
        assert_eq!(text, "prompt 10");
    }

    /// A call the transcript ends before the result of shows interrupted,
    /// not as running.
    #[test]
    fn an_unfinished_call_isn_t_running() {
        let mut entries = conversation();
        entries.truncate(4);
        let items = claude_from(lines(&entries)).unwrap();
        assert!(items.iter().all(|i| i.status != ItemStatus::Streaming));
        assert!(items.iter().all(|i| !i.subagent_runs()));
    }

    /// Edits keep their diff and a subagent shows as its card with the
    /// result it returned, as in a live run.
    #[test]
    fn an_answered_question_shows_its_answers() {
        let input = json!({"questions": [
            {"question": "Colour?", "options": [{"label": "Red"}, {"label": "Blue"}]},
            {"question": "Name?", "options": [{"label": "Rex"}]}]});
        let ask = json!({"type": "tool_use", "id": "q1", "name": "AskUserQuestion",
            "input": input});
        let mut answered = result("u3", "a2", "q1", "Your questions have been answered");
        answered["toolUseResult"] = json!({"questions": input["questions"],
            "answers": {"Colour?": "Blue", "Name?": "Fido the third"}});
        let entries = vec![
            user("u1", None, "ask me"),
            assistant("a2", "u1", "m1", ask),
            answered,
        ];
        let items = claude_from(lines(&entries)).unwrap();
        let answers = items.iter().find_map(|i| match &i.body {
            ItemBody::Request {
                resolution: Some(chasm_model::Resolution::Answered { answers, .. }),
                ..
            } => Some(answers.clone()),
            _ => None,
        });
        assert_eq!(answers.unwrap(), ["Blue", "Fido the third"]);
        // The call keeps its card.
        assert!(items.iter().any(|i| matches!(&i.body,
            ItemBody::ToolCall { name, result: Some(_), .. } if name == "AskUserQuestion")));
    }

    #[test]
    fn edits_and_subagents_show_as_cards() {
        let entries = [
            user("u1", None, "tidy up"),
            assistant(
                "a1",
                "u1",
                "m1",
                json!({"type":"tool_use","id":"t1","name":"Edit",
                       "input":{"file_path":"/w/a.rs","old_string":"x","new_string":"y"}}),
            ),
            json!({"type":"user","uuid":"u2","parentUuid":"a1","isSidechain":false,
                   "message":{"role":"user","content":[
                       {"type":"tool_result","tool_use_id":"t1","content":"edited"}]},
                   "toolUseResult":{"filePath":"/w/a.rs","oldString":"x","newString":"y",
                       "structuredPatch":[{"oldStart":1,"oldLines":1,"newStart":1,"newLines":1,
                                           "lines":["-x","+y"]}]}}),
            assistant(
                "a2",
                "u2",
                "m2",
                json!({"type":"tool_use","id":"t2","name":"Task",
                       "input":{"description":"Look","prompt":"look around",
                                "subagent_type":"general-purpose"}}),
            ),
            result("u3", "a2", "t2", "Found nothing."),
        ];
        let items = claude_from(lines(&entries)).unwrap();
        let bodies = bodies(&items);
        let ItemBody::ToolCall {
            tool,
            result: Some(r),
            ..
        } = bodies[1]
        else {
            panic!("{bodies:#?}");
        };
        assert_eq!(*tool, ToolKind::Edit);
        assert_eq!(r.patch.len(), 1, "{r:?}");
        let ItemBody::Subagent {
            result: Some(r), ..
        } = bodies[2]
        else {
            panic!("{bodies:#?}");
        };
        assert_eq!(r.outcome, ToolOutcome::Success);
        assert_eq!(r.preview, "Found nothing.");
    }
}
