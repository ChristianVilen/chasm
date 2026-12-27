//! Metadata for scripts/compaction. Replay the shim logs without opening a
//! daemon, rebuilding its cache or emitting prompts, tool data or session IDs.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use chasm_model::{
    ActionId, CanonicalEvent as Event, Harness, ItemKind, RunEvidence, RunMapper, ScopeId,
    SessionId, TurnCause, TurnOutcome,
};
use chasm_run::session_dir::{IN_LOG, IdxRecord, InRecord, OUT, OUT_IDX, scan_log};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Prompt {
    queued: i64,
    user: bool,
}

fn visible(kind: &ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::AssistantText {} | ItemKind::ToolCall { .. } | ItemKind::Subagent {}
    )
}

// Only inspect provider-specific metadata when a mapper reports a compaction.
fn trigger(harness: Harness, msg: &Value) -> Option<&'static str> {
    let reason = match harness {
        Harness::Claude => &msg["compact_metadata"]["trigger"],
        Harness::Pi => &msg["reason"],
        _ => return None,
    };
    match reason.as_str()? {
        "auto" | "threshold" | "overflow" => Some("auto"),
        "manual" => Some("manual"),
        _ => None,
    }
}

struct Replay<'a> {
    harness: Harness,
    mapper: Box<dyn RunMapper>,
    prompts: &'a HashMap<String, Prompt>,
    events: Vec<Value>,
    responded: bool,
}

impl Replay<'_> {
    fn feed(&mut self, evidence: RunEvidence<'_>) {
        let (ms, line) = match evidence {
            RunEvidence::In { at_ms, bytes, .. } => (at_ms, bytes),
            RunEvidence::Out { at_ms, line, .. } => (at_ms, line),
        };
        for event in self.mapper.evidence(evidence) {
            let row = match event {
                Event::TurnStarted {
                    cause: TurnCause::Steer { .. },
                    ..
                } => continue,
                Event::TurnStarted { cause, .. } => {
                    self.responded = false;
                    let (origin, queued) = match cause {
                        TurnCause::Prompt { action, message } => {
                            let key = action.map(ActionId::user_uuid).or(message);
                            match key.as_ref().and_then(|k| self.prompts.get(k)) {
                                Some(p) => (if p.user { "user" } else { "system" }, Some(p.queued)),
                                None => ("unknown", None),
                            }
                        }
                        _ => ("system", None),
                    };
                    json!(["start", ms, origin, queued])
                }
                Event::TurnEnded { outcome, .. } => {
                    json!(["end", ms, matches!(outcome, TurnOutcome::Completed {})])
                }
                Event::ItemStarted {
                    kind,
                    scope: ScopeId::Main {},
                    ..
                } if !self.responded && visible(&kind) => self.response(ms),
                Event::ItemCompleted { item }
                    if !self.responded
                        && matches!(item.scope, ScopeId::Main {})
                        && visible(&item.body.kind()) =>
                {
                    self.response(ms)
                }
                Event::Context { tokens, window, .. } => json!(["context", ms, tokens, window]),
                Event::ContextSplit { tokens, window, .. } => {
                    json!(["split", ms, tokens, window])
                }
                Event::ContextReset { .. } => json!(["reset", ms]),
                Event::Compacting {} => {
                    // Codex's explicit thread/compact/start is input evidence.
                    let cause = if self.harness == Harness::Codex {
                        Some(if matches!(evidence, RunEvidence::In { .. }) {
                            "manual"
                        } else {
                            "auto"
                        })
                    } else {
                        trigger(
                            self.harness,
                            &serde_json::from_slice(line).unwrap_or_default(),
                        )
                    };
                    json!(["compacting", ms, cause])
                }
                Event::Compacted {
                    pre_tokens,
                    post_tokens,
                } => {
                    let msg: Value = serde_json::from_slice(line).unwrap_or_default();
                    json!([
                        "compacted",
                        ms,
                        trigger(self.harness, &msg),
                        pre_tokens,
                        post_tokens,
                        msg["compact_metadata"]["duration_ms"].as_u64()
                    ])
                }
                Event::CompactFailed { .. } => json!(["failed", ms]),
                _ => continue,
            };
            self.events.push(row);
        }
    }

    fn response(&mut self, ms: i64) -> Value {
        self.responded = true;
        json!(["response", ms])
    }

    fn run(mut self, dir: &Path) -> Result<Vec<Value>> {
        // Snapshot output first so all earlier accepted writes are visible.
        let index = scan_log::<IdxRecord>(&dir.join(OUT_IDX))?;
        let input = scan_log::<InRecord>(&dir.join(IN_LOG))?;
        let written: HashSet<_> = input
            .records
            .iter()
            .filter_map(|r| match r {
                InRecord::Written { req_id, .. } => Some(*req_id),
                _ => None,
            })
            .collect();
        let mut writes = input
            .records
            .into_iter()
            .filter_map(|r| match r {
                InRecord::Accepted {
                    req_id,
                    obs_seq,
                    payload,
                    wall_ms,
                    ..
                } if written.contains(&req_id) => Some((obs_seq, req_id, payload, wall_ms)),
                _ => None,
            })
            .peekable();
        let len = chasm_daemon::spool::out_stat(dir)?.len;
        let file = File::open(chasm_daemon::spool::out_path(dir))?;
        let mut out: Box<dyn BufRead> = match dir.join(OUT).exists() {
            true => Box::new(BufReader::new(file)),
            false => Box::new(BufReader::new(zstd::Decoder::new(file)?)),
        };
        let mut offset = 0;
        let mut line = Vec::new();
        for idx in index.records {
            if idx.out_offset > len {
                return Err("short stdout spool".into());
            }
            while let Some((_, req_id, bytes, ms)) = writes.next_if(|w| w.0 < idx.obs_seq) {
                self.feed(RunEvidence::In {
                    req_id,
                    bytes: &bytes,
                    at_ms: ms as i64,
                });
            }
            let size = idx
                .out_offset
                .checked_sub(offset)
                .ok_or("unordered index")?;
            if size > chasm_run::lines::MAX_LINE as u64 {
                std::io::copy(&mut out.by_ref().take(size), &mut std::io::sink())?;
                offset = idx.out_offset;
                continue;
            }
            line.resize(size as usize, 0);
            out.read_exact(&mut line)?;
            self.feed(RunEvidence::Out {
                offset,
                line: &line,
                at_ms: idx.wall_ms as i64,
            });
            offset = idx.out_offset;
        }
        for (_, req_id, bytes, ms) in writes {
            self.feed(RunEvidence::In {
                req_id,
                bytes: &bytes,
                at_ms: ms as i64,
            });
        }
        Ok(self.events)
    }
}

fn main() -> Result<()> {
    use chasm_core::channel::{Channel, ChannelPaths};
    let root = match std::env::args_os().nth(1) {
        Some(dir) => std::path::PathBuf::from(dir),
        None => ChannelPaths::for_channel(Channel::parse("stable")?)?.data_dir,
    };
    let db =
        Connection::open_with_flags(root.join("chasm.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut sessions =
        db.prepare("SELECT session_id, harness FROM sessions WHERE current_run IS NOT NULL")?;
    let mut prompts =
        db.prepare("SELECT action_id, queued_at, source IS NULL FROM prompts WHERE session_id=?1")?;
    let mut ended =
        db.prepare("SELECT max(ended_at) FROM runs WHERE session_id=?1 AND run_id=?2")?;
    let rows = sessions
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, name) in rows {
        id.parse::<SessionId>()?;
        let harness = name.parse::<Harness>()?;
        if matches!(harness, Harness::Agy | Harness::OpenCode) {
            continue;
        }
        let mut times = HashMap::new();
        let mut entries = prompts.query([&id])?;
        while let Some(p) = entries.next()? {
            let action = p.get::<_, String>(0)?.parse::<ActionId>()?;
            times.insert(
                action.user_uuid(),
                Prompt {
                    queued: p.get(1)?,
                    user: p.get(2)?,
                },
            );
        }
        let dir = root.join("sessions").join(&id).join("runs");
        let mut runs = Vec::new();
        for entry in fs::read_dir(&dir)? {
            if let Some(run) =
                chasm_daemon::source::parse_run(&entry?.file_name().to_string_lossy())
            {
                runs.push(run);
            }
        }
        runs.sort();
        let mut history = Vec::new();
        for run in runs {
            let mapper: Box<dyn RunMapper> = match harness {
                Harness::Claude => Box::new(chasm_claude::Mapper::new(run)),
                Harness::Codex => Box::new(chasm_codex::mapper(run)),
                Harness::Pi => Box::new(chasm_pi::mapper(run)),
                Harness::Agy | Harness::OpenCode => unreachable!(),
            };
            let replay = Replay {
                harness,
                mapper,
                prompts: &times,
                events: Vec::new(),
                responded: false,
            };
            let end: Option<i64> = ended.query_row([&id, &run.to_string()], |r| r.get(0))?;
            let events = replay.run(&dir.join(run.to_string()))?;
            history.push(json!({"end": end, "events": events}));
        }
        println!("{}", json!({"harness":harness.as_str(), "runs":history}));
    }
    Ok(())
}

#[test]
fn replay_recovers_trigger_and_duration_without_exposing_messages_or_repairing_logs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let output = concat!(
        "{\"type\":\"system\",\"subtype\":\"status\",\"status\":\"compacting\"}\n",
        "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"compact_metadata\":",
        "{\"trigger\":\"auto\",\"duration_ms\":90,\"pre_tokens\":100,\"post_tokens\":10},",
        "\"summary\":\"private\"}\n"
    );
    fs::write(root.join(OUT), output).unwrap();
    let mut index = Vec::new();
    let mut offset = 0;
    for (n, line) in output.split_inclusive('\n').enumerate() {
        offset += line.len() as u64;
        index.extend(
            chasm_shim_protocol::encode_msg(&IdxRecord {
                out_offset: offset,
                obs_seq: n as u64 + 1,
                wall_ms: n as u64 * 100,
                mono_ns: 0,
            })
            .unwrap(),
        );
    }
    index.push(1);
    fs::write(root.join(OUT_IDX), &index).unwrap();
    let replay = Replay {
        harness: Harness::Claude,
        mapper: Box::new(chasm_claude::Mapper::new(chasm_model::RunSeq(1))),
        prompts: &HashMap::new(),
        events: Vec::new(),
        responded: false,
    };
    assert_eq!(
        replay.run(root).unwrap(),
        [
            json!(["compacting", 0, null]),
            json!(["compacted", 100, "auto", 100, 10, 90])
        ]
    );
    assert_eq!(fs::read(root.join(OUT_IDX)).unwrap(), index);
}
