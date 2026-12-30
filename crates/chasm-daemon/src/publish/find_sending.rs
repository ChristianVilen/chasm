//! Where a session's timeline shows what sent a prompt to another session
//! ([`FetchReq::FindSending`](chasm_protocol::FetchReq::FindSending)): the
//! command of its agent that sent a message, or the turn a report is on.
//!
//! Nothing records the call a message came from. chasmd knows when it took
//! the message, and the command that sent it was running then. Of several
//! that ran, the one that says the message, sends messages at all or names
//! the receiver is taken. A command that went on in the background after its
//! call returned is known by the message it says. If no call is found, the
//! prompt of the turn that ran then stands in for it.

use std::collections::BTreeMap;

use chasm_model::reducer::ItemSeq;
use chasm_model::{ActionId, ChasmSource, Item, ItemBody, ItemId, PromptSource, ScopeId, TurnId};
use chasm_protocol::{FetchBody, FetchError, TimelinePos};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::session::Items;
use crate::cache;

/// How far a call's times may be off: some harnesses tell of a call only
/// after it began.
const SLACK_MS: i64 = 1000;
/// How long before a message the command that sent it may have begun.
const LONGEST_MS: i64 = 60 * 60 * 1000;
/// Letters and digits of a line that tell it from others.
const TELLING: usize = 8;

/// A message chasmd took.
struct Sent {
    /// The receiver's session, and the name of its folder.
    to: [String; 2],
    text: String,
    at_ms: i64,
}

pub(super) fn read(
    items: &Items,
    db: &Connection,
    prompt: ActionId,
) -> Result<FetchBody, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let row = db
        .query_row(
            "SELECT p.session_id, coalesce(s.cwd, ''), p.text, p.queued_at, p.source \
             FROM prompts p LEFT JOIN sessions s ON s.session_id = p.session_id \
             WHERE p.action_id = ?1",
            [prompt.to_string()],
            |r| {
                let cwd: String = r.get(1)?;
                let folder = cwd.rsplit('/').next().unwrap_or_default().to_owned();
                let sent = Sent {
                    to: [r.get(0)?, folder],
                    text: r.get(2)?,
                    at_ms: r.get(3)?,
                };
                Ok((sent, r.get::<_, Option<String>>(4)?))
            },
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?;
    let Some((sent, Some(source))) = row else {
        return Err(FetchError::NotFound {});
    };
    let place = match crate::prompts::source(&source) {
        Some(PromptSource::Agent { session, .. }) if session.to_string() == items.session => {
            sending(items, &sent)
        }
        Some(PromptSource::Chasm {
            reason: ChasmSource::Report { session, request },
        }) if session.to_string() == items.session => match request {
            Some(request) => located(items, &ItemId::request(&request)),
            None => reported(items, sent.at_ms),
        },
        _ => Ok(None),
    };
    match place.map_err(internal)? {
        Some((item, seq)) => Ok(FetchBody::FindMessage {
            item,
            pos: TimelinePos(seq.0),
        }),
        None => Err(FetchError::NotFound {}),
    }
}

type Place = Option<(ItemId, ItemSeq)>;

/// What tells whether to read the rest of an item.
#[derive(serde::Deserialize)]
struct Head {
    at_ms: i64,
    scope: ScopeId,
    #[serde(default)]
    turn: Option<TurnId>,
}

impl Head {
    fn of(item: &Item) -> Self {
        Self {
            at_ms: item.at_ms,
            scope: item.scope.clone(),
            turn: item.turn,
        }
    }
}

/// Calls `visit` with each item of the session, the newest first, until it
/// returns `false`: with its head, and what reads it whole.
fn newest_first(
    items: &Items,
    mut visit: impl FnMut(ItemSeq, Head, &dyn Fn() -> Result<Item, String>) -> Result<bool, String>,
) -> Result<(), String> {
    // A later entry of a seq replaces an earlier one.
    let newer: BTreeMap<ItemSeq, &Item> = (items.newer.iter())
        .map(|(seq, item)| (*seq, *item))
        .collect();
    let mut waiting = newer.iter().rev().peekable();
    let mut stmt = (items.cache)
        .prepare_cached(
            "SELECT seq, item FROM timeline_items WHERE session_id = ?1 ORDER BY seq DESC",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params![items.session])
        .map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let seq = ItemSeq(row.get::<_, i64>(0).map_err(|e| e.to_string())? as u64);
        while let Some((at, item)) = waiting.next_if(|(at, _)| **at >= seq) {
            if !visit(*at, Head::of(item), &|| Ok((*item).clone()))? {
                return Ok(());
            }
        }
        if newer.contains_key(&seq) {
            continue;
        }
        let json = row.get_ref(1).map_err(|e| e.to_string())?;
        let json = json.as_str().map_err(|e| e.to_string())?;
        let head = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let whole = || chasm_protocol::wire::from_json_str(json).map_err(|e| e.to_string());
        if !visit(seq, head, &whole)? {
            return Ok(());
        }
    }
    for (seq, item) in waiting {
        if !visit(*seq, Head::of(item), &|| Ok((*item).clone()))? {
            break;
        }
    }
    Ok(())
}

/// The call that sent `sent`, else the prompt of the turn that ran then.
fn sending(items: &Items, sent: &Sent) -> Result<Place, String> {
    let at_ms = sent.at_ms;
    let lines = telling_lines(chasm_model::without_agent_header(&sent.text));
    let mut best: Option<(Rank, Item, ItemSeq)> = None;
    // The turn of what came next.
    let mut after: Option<TurnId> = None;
    let mut prompt: Place = None;
    newest_first(items, |seq, head, whole| {
        let main = head.scope == ScopeId::Main {};
        if head.at_ms > at_ms + SLACK_MS {
            after = head.turn.filter(|_| main).or(after);
            return Ok(true);
        }
        // What a rewind took out has no turn that goes on past it.
        let running = main && head.turn.is_some() && head.turn == after;
        let early = head.at_ms < at_ms - LONGEST_MS;
        if early && (best.is_some() || prompt.is_some() || (main && !running)) {
            return Ok(false);
        }
        if early && !main {
            return Ok(true);
        }
        let item = whole()?;
        if running && prompt.is_none() && matches!(item.body, ItemBody::UserMessage { .. }) {
            prompt = Some((item.id.clone(), seq));
        }
        if let Some(rank) = rank(&item, sent, &lines)
            && best.as_ref().is_none_or(|(b, ..)| rank > *b)
        {
            best = Some((rank, item, seq));
        }
        Ok(true)
    })?;
    let Some((_, item, seq)) = best else {
        return Ok(prompt);
    };
    if item.scope == (ScopeId::Main {}) {
        return Ok(Some((item.id, seq)));
    }
    // A subagent sent it: the main transcript shows its launch, or that of
    // the one that launched it.
    let mut parent = item.parent;
    while let Some(id) = parent.take() {
        let Some(launch) = items.item(&id)? else {
            break;
        };
        if launch.scope == (ScopeId::Main {}) {
            return located(items, &id);
        }
        parent = launch.parent.clone();
    }
    Ok(prompt)
}

/// How likely a call sent a message: the greater, the likelier.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// It ran when chasmd took the message.
    ran: bool,
    says: bool,
    sends: bool,
    names: bool,
    /// How far outside its times that was, negated.
    off: i64,
    began: i64,
}

fn rank(item: &Item, sent: &Sent, lines: &[String]) -> Option<Rank> {
    let ItemBody::ToolCall {
        input,
        result,
        ended_ms,
        ..
    } = &item.body
    else {
        return None;
    };
    let at_ms = sent.at_ms;
    if item.at_ms > at_ms + SLACK_MS || item.at_ms < at_ms - LONGEST_MS {
        return None;
    }
    let off = (item.at_ms - at_ms)
        .max(ended_ms.map_or(0, |end| at_ms - end))
        .max(0);
    let mut said = String::new();
    texts(input, &mut said);
    let solid = solid(&said);
    let says = lines.iter().any(|line| solid.contains(line.as_str()));
    let sends = ["agent send", "agent new"].iter().any(|c| said.contains(c));
    let ran = off <= SLACK_MS;
    if !ran && !(says && sends) {
        return None;
    }
    let printed = result.as_ref().map_or("", |r| r.preview.as_str());
    let names = (sent.to.iter())
        .any(|name| !name.is_empty() && (said.contains(name) || printed.contains(name)));
    Some(Rank {
        ran,
        says,
        sends,
        names,
        off: -off,
        began: item.at_ms,
    })
}

/// Every text in `value`, a line each.
fn texts(value: &Value, out: &mut String) {
    match value {
        Value::String(text) => {
            out.push_str(text);
            out.push('\n');
        }
        Value::Array(list) => list.iter().for_each(|v| texts(v, out)),
        Value::Object(map) => map.values().for_each(|v| texts(v, out)),
        _ => {}
    }
}

/// The letters and digits of `text`, which quoting for a shell leaves as
/// they are.
fn solid(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The longest lines of a message, as [`solid`] has them. More than one, as
/// a shell may have filled in part of a line.
fn telling_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = (text.lines().map(solid))
        .filter(|line| line.chars().count() >= TELLING)
        .collect();
    lines.sort_by_key(|line| std::cmp::Reverse(line.len()));
    lines.truncate(3);
    lines
}

/// The end of the turn chasm reported on at `at_ms`: its last reply, or its
/// prompt if it gave none.
fn reported(items: &Items, at_ms: i64) -> Result<Place, String> {
    let mut found = None;
    newest_first(items, |seq, head, whole| {
        if head.at_ms > at_ms || head.scope != (ScopeId::Main {}) {
            return Ok(true);
        }
        let item = whole()?;
        let ends = match item.body {
            ItemBody::AssistantText { .. } | ItemBody::AsyncQuestions { .. } => true,
            // One that waited for the turn to end goes out as the report
            // does.
            ItemBody::UserMessage { .. } => item.at_ms < at_ms - 2 * SLACK_MS,
            _ => false,
        };
        if ends {
            found = Some((item.id, seq));
        }
        Ok(!ends)
    })?;
    Ok(found)
}

/// Item `id` and where it is, if the main transcript has it.
fn located(items: &Items, id: &ItemId) -> Result<Place, String> {
    let newer = (items.newer.iter().rev()).find(|(_, item)| item.id == *id);
    if let Some((seq, _)) = newer {
        return Ok(Some((id.clone(), *seq)));
    }
    let cached = cache::item(items.cache, items.session, id.as_str())?;
    Ok(cached.map(|(seq, _)| (id.clone(), seq)))
}

#[cfg(test)]
mod tests {
    use chasm_model::{RunSeq, TaskId};

    use super::super::peek::tests::{SESSION, cache as fixture, prompt, said, tool};
    use super::*;

    const MIN: i64 = 60_000;

    fn at(mut item: Item, at_ms: i64, turn: u32) -> Item {
        item.at_ms = at_ms;
        item.turn = Some(TurnId {
            run: RunSeq(1),
            n: turn,
        });
        item
    }

    /// A command that ran from `from` to `to`.
    fn ran(n: u64, command: &str, from: i64, to: i64) -> Item {
        let mut item = at(tool(n, command), from, 1);
        if let ItemBody::ToolCall { ended_ms, .. } = &mut item.body {
            *ended_ms = Some(to);
        }
        item
    }

    fn found(cached: Vec<Item>, newer: &[Item], text: &str, at_ms: i64) -> Option<u64> {
        let (_tmp, cache) = fixture(cached.clone());
        let items = Items {
            observed: None,
            cache: &cache,
            session: SESSION,
            newer: (newer.iter().enumerate())
                .map(|(n, item)| (ItemSeq((cached.len() + n) as u64), item))
                .collect(),
        };
        let sent = Sent {
            to: ["01WORKER".into(), "fix-tabs".into()],
            text: text.into(),
            at_ms,
        };
        sending(&items, &sent).unwrap().map(|(_, seq)| seq.0)
    }

    /// Of a long turn's commands, the one running when the message was
    /// taken; of several, the one that says it, however it was quoted, else
    /// the one that names the receiver.
    #[test]
    fn the_command_that_sent_a_message_is_found() {
        let turn = || {
            vec![
                at(prompt(0, "Fix them all"), 0, 1),
                ran(1, "chasm agent new --file a.md", 10, 5 * MIN),
                ran(
                    2,
                    "chasm agent send fix-tabs 'It isn'\\''t the tabs'",
                    20,
                    5 * MIN,
                ),
                ran(
                    3,
                    "chasm agent new --branch fix-tabs --file b.md",
                    30,
                    5 * MIN,
                ),
                ran(4, "chasm agent new --branch other --file c.md", 40, 5 * MIN),
                ran(5, "sleep 400", 50, 9 * MIN),
                ran(6, "chasm agent send all 'Rebase now'", 6 * MIN, 7 * MIN),
                at(said(7, ScopeId::Main {}, "Done"), 10 * MIN, 1),
                at(prompt(8, "Thanks"), 20 * MIN, 2),
            ]
        };
        let find = |text, at| found(turn(), &[], text, at);
        assert_eq!(find("It isn't the tabs", MIN), Some(2));
        assert_eq!(find("What the file says", MIN), Some(3));
        assert_eq!(find("Rebase now", 6 * MIN + 5), Some(6));
        // The same words as an earlier command, sent by a later one.
        assert_eq!(find("It isn't the tabs", 6 * MIN + 5), Some(6));
        // What isn't written yet counts, and a call told of a bit late.
        let newer = [ran(9, "chasm agent send x 'Stop'", 21 * MIN + 90, 22 * MIN)];
        assert_eq!(found(turn(), &newer, "Stop", 21 * MIN), Some(9));
    }

    /// Without its command, a message leads to the turn that ran then, and
    /// one of a turn a rewind took out to none.
    #[test]
    fn a_message_without_its_command_leads_to_its_turn_only() {
        let turn = |n, from| {
            [
                at(prompt(n, "Go on"), from, n as u32),
                at(said(n, ScopeId::Main {}, "On it"), from + 10, n as u32),
                at(
                    said(n + 50, ScopeId::Main {}, "Done"),
                    from + 90 * MIN,
                    n as u32,
                ),
            ]
        };
        let items = || [turn(1, 0), turn(2, 200 * MIN), turn(3, 400 * MIN)].concat();
        assert_eq!(found(items(), &[], "Hello there", 280 * MIN), Some(3));
        assert_eq!(found(items(), &[], "Hello there", 150 * MIN), None);
        assert_eq!(found(items(), &[], "Hello there", 900 * MIN), None);
    }

    /// The main transcript shows a subagent's launch, not its commands.
    #[test]
    fn a_message_a_subagent_sent_leads_to_its_launch() {
        let launch = at(tool(1, "launch"), 5, 1);
        let mut call = ran(2, "chasm agent send x 'Look here'", 10, 20);
        call.scope = ScopeId::Agent {
            task: TaskId("t".into()),
        };
        call.parent = Some(launch.id.clone());
        let mut done = launch.clone();
        if let ItemBody::ToolCall { ended_ms, .. } = &mut done.body {
            *ended_ms = Some(6);
        }
        let items = vec![at(prompt(0, "Go"), 0, 1), done, call];
        assert_eq!(found(items, &[], "Look here", 15), Some(1));
    }

    /// A report leads to the last reply before it, though the next prompt
    /// went out first.
    #[test]
    fn a_report_leads_to_the_reply_it_is_on() {
        let (_tmp, cache) = fixture(vec![
            at(prompt(0, "Go"), 0, 1),
            at(said(1, ScopeId::Main {}, "Fixed"), MIN, 1),
            at(prompt(2, "Next"), 2 * MIN - 5, 2),
            at(said(3, ScopeId::Main {}, "Also fixed"), 3 * MIN, 2),
        ]);
        let items = Items {
            observed: None,
            cache: &cache,
            session: SESSION,
            newer: Vec::new(),
        };
        let place = |at| reported(&items, at).unwrap().map(|(_, seq)| seq.0);
        assert_eq!(place(2 * MIN), Some(1));
        assert_eq!(place(4 * MIN), Some(3));
    }
}
