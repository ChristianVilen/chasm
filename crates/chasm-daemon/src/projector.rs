//! The pure core of a session's projection: the agent's stdout lines
//! through its harness's [`RunMapper`], chasm's own additions, and the
//! reducer.
//!
//! A [`Projector`] holds one session's reducer state and the position it
//! has decoded to, run by run. It reads no files and no clock; the session
//! actor ([`crate::session`]) feeds it lines with their times from
//! `out.idx`, so feeding the same evidence gives the same items whether it
//! arrives live, in a replay or in a rebuild.
//!
//! # Checkpoints
//!
//! [`Projector::checkpoint`] serializes the reducer state, the position and
//! the echo index below, never the mapper. A projector restored from one
//! gets its mapper back by decoding the current run's lines before the
//! position again with [`Projector::warm`], discarding the events: the
//! mapper is a function of the run's lines, so it ends in the state it had.
//!
//! # Echoes across runs
//!
//! A user message is the item `user:<uuid>`, and chasm sets the uuid: the
//! action ID ([`chasm_model::ActionId::user_uuid`]). The same message can be
//! echoed by more than one run: chasm sends it again after a crash, or a
//! resumed Claude replays it. A `user:` item belongs to the run that first
//! showed it, and keeps its place, time and turn; events of the same item in
//! a later run are dropped before the reducer, which would otherwise give it
//! a second ordinal. The turn the later echo starts still runs; only the
//! duplicate row goes. Other provider IDs (`msg:`, `tool:`) are new for every
//! model call, and request and position IDs carry their run, so they can't
//! repeat across runs.

use std::collections::BTreeMap;

use chasm_model::reducer::{Evidence, ItemChange, ItemSeq, State};
use chasm_model::{
    CanonicalEvent, Item, ItemId, LiveState, RunEvidence, RunMapper, RunOutcome, RunSeq, SpoolFile,
    SpoolPos,
};
use serde::{Deserialize, Serialize};

use crate::harness::HarnessDriver;

/// What a checkpoint holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    reducer: State,
    /// The run decoded last, if any.
    run: Option<RunSeq>,
    /// The next line of `run`'s stdout.
    offset: u64,
    /// `run` has ended.
    ended: bool,
    /// Every `user:` item, by the run that first showed it.
    users: BTreeMap<ItemId, u32>,
}

/// One session's projection. See the module docs.
pub struct Projector {
    /// The session's harness, whose mappers decode its runs.
    driver: &'static dyn HarnessDriver,
    saved: Saved,
    /// The current run's mapper; `None` before a run, once it ended, and
    /// after a restore until [`Projector::warm`] has rebuilt it.
    mapper: Option<Box<dyn RunMapper>>,
}

/// Where a projector stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub run: Option<RunSeq>,
    pub offset: u64,
    pub ended: bool,
}

impl Projector {
    /// A projector of a session of `driver`'s harness with nothing decoded.
    pub(crate) fn new(driver: &'static dyn HarnessDriver) -> Self {
        Self {
            driver,
            saved: Saved::default(),
            mapper: None,
        }
    }

    /// A projector restored from [`Projector::checkpoint`]'s JSON. If its
    /// run hasn't ended, call [`Projector::warm`] before feeding it more.
    pub(crate) fn restore(driver: &'static dyn HarnessDriver, json: &str) -> Result<Self, String> {
        let saved: Saved = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Ok(Self {
            driver,
            saved,
            mapper: None,
        })
    }

    pub(crate) fn driver(&self) -> &'static dyn HarnessDriver {
        self.driver
    }

    pub fn checkpoint(&self) -> String {
        serde_json::to_string(&self.saved).expect("the projection serializes")
    }

    pub fn cursor(&self) -> Cursor {
        Cursor {
            run: self.saved.run,
            offset: self.saved.offset,
            ended: self.saved.ended,
        }
    }

    pub fn live(&self) -> &LiveState {
        self.saved.reducer.live()
    }

    pub fn open_items(&self) -> impl Iterator<Item = (ItemSeq, &Item)> {
        self.saved.reducer.open_items()
    }

    /// No item is streaming: a checkpoint may be taken.
    pub fn at_watermark(&self) -> bool {
        self.saved.reducer.at_watermark()
    }

    /// Whether the mapper of an unended run has to be rebuilt first.
    pub fn needs_warm(&self) -> bool {
        self.saved.run.is_some() && !self.saved.ended && self.mapper.is_none()
    }

    /// Starts decoding `run`, which must come after the current one.
    pub fn begin_run(&mut self, run: RunSeq) {
        assert!(self.saved.run < Some(run), "run {run} doesn't come next");
        self.saved.run = Some(run);
        self.saved.offset = 0;
        self.saved.ended = false;
        self.mapper = Some(self.driver.mapper(run));
    }

    /// Rebuilds the mapper of a restored, unended run from the run's line
    /// at `offset`, one of those before the cursor, in order from the first.
    pub fn warm(&mut self, offset: u64, line: &[u8], at_ms: i64) {
        let run = self.saved.run.expect("a run to warm");
        let driver = self.driver;
        let mapper = self.mapper.get_or_insert_with(|| driver.mapper(run));
        mapper.evidence(RunEvidence::Out {
            offset,
            line,
            at_ms,
        });
    }

    /// Marks the mapper rebuilt, also when the run had no lines before the
    /// cursor.
    pub fn warmed(&mut self) {
        if let Some(run) = self.saved.run {
            let driver = self.driver;
            self.mapper.get_or_insert_with(|| driver.mapper(run));
        }
    }

    /// Decodes the current run's line at `offset`, which must be the cursor,
    /// read at `at_ms`. `attribute` fills in the chasm actions events leave
    /// out.
    pub fn line(
        &mut self,
        offset: u64,
        line: &[u8],
        at_ms: i64,
        attribute: &mut dyn FnMut(&mut CanonicalEvent),
    ) -> Vec<ItemChange> {
        assert_eq!(offset, self.saved.offset, "lines are decoded in order");
        let run = self.saved.run.expect("a run");
        let events =
            self.mapper
                .as_mut()
                .expect("a run being decoded")
                .evidence(RunEvidence::Out {
                    offset,
                    line,
                    at_ms,
                });
        self.saved.offset += line.len() as u64;
        let ev = Evidence {
            pos: SpoolPos {
                run,
                file: SpoolFile::Out,
                offset,
                len: line.len() as u64,
            },
            at_ms,
        };
        self.apply(run, &ev, events, attribute)
    }

    /// Ends the current run as `outcome`, after its last line; `at_ms` is
    /// the time of its last evidence.
    pub fn end(&mut self, outcome: RunOutcome, at_ms: i64) -> Vec<ItemChange> {
        let run = self.saved.run.expect("a run");
        let driver = self.driver;
        let events = self
            .mapper
            .get_or_insert_with(|| driver.mapper(run))
            .end(outcome);
        let ev = Evidence {
            pos: SpoolPos {
                run,
                file: SpoolFile::Out,
                offset: self.saved.offset,
                len: 0,
            },
            at_ms,
        };
        let changes = self.apply(run, &ev, events, &mut |_| {});
        self.saved.ended = true;
        self.mapper = None;
        changes
    }

    fn apply(
        &mut self,
        run: RunSeq,
        ev: &Evidence,
        events: Vec<CanonicalEvent>,
        attribute: &mut dyn FnMut(&mut CanonicalEvent),
    ) -> Vec<ItemChange> {
        let mut changes = Vec::new();
        for mut event in events {
            if self.is_echo(run, &event) {
                continue;
            }
            attribute(&mut event);
            changes.extend(self.saved.reducer.apply(ev, event));
        }
        changes
    }

    /// Whether `event` is about a user message an earlier run showed.
    fn is_echo(&mut self, run: RunSeq, event: &CanonicalEvent) -> bool {
        let id = match event {
            CanonicalEvent::ItemStarted { id, .. }
            | CanonicalEvent::ItemDelta { id, .. }
            | CanonicalEvent::ItemResult { id, .. } => id,
            CanonicalEvent::ItemCompleted { item } => &item.id,
            _ => return false,
        };
        if !id.as_str().starts_with("user:") {
            return false;
        }
        match self.saved.users.get(id) {
            Some(first) => *first < run.0,
            None => {
                self.saved.users.insert(id.clone(), run.0);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{ActionId, ItemBody};

    use super::*;
    use crate::harness::claude::Claude;

    /// The stdout lines of a fake-claude scenario script.
    fn script_lines(script: &str) -> Vec<Vec<u8>> {
        script
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(">>>"))
            .map(|l| format!("{l}\n").into_bytes())
            .collect()
    }

    const APPROVAL: &str =
        include_str!("../../chasm-claude-rpc/scenarios/approval-pending/script-0");
    const RESUME_1: &str = include_str!("../../chasm-claude-rpc/scenarios/resume/script-0");
    const RESUME_2: &str = include_str!("../../chasm-claude-rpc/scenarios/resume/script-1");
    const TASKS_1: &str = include_str!("../../chasm-claude-rpc/scenarios/task-list/script-0");
    const TASKS_2: &str = include_str!("../../chasm-claude-rpc/scenarios/task-list/script-1");

    type Items = BTreeMap<ItemSeq, Item>;

    fn collect(items: &mut Items, changes: Vec<ItemChange>) {
        for change in changes {
            if let ItemChange::Upsert { seq, item } = change {
                items.insert(seq, item);
            }
        }
    }

    /// Feeds `lines` of run `run` from line `from`, ending the run if `end`.
    fn feed(p: &mut Projector, items: &mut Items, run: RunSeq, lines: &[Vec<u8>], end: bool) {
        if p.cursor().run != Some(run) {
            p.begin_run(run);
        }
        let mut offset = p.cursor().offset;
        let skip = lines
            .iter()
            .scan(0u64, |at, l| {
                let start = *at;
                *at += l.len() as u64;
                Some(start)
            })
            .take_while(|start| *start < offset)
            .count();
        for (n, line) in lines.iter().enumerate().skip(skip) {
            collect(items, p.line(offset, line, n as i64, &mut |_| {}));
            offset += line.len() as u64;
        }
        if end {
            let outcome = RunOutcome::Exited {
                status: Some(0),
                signal: None,
            };
            collect(items, p.end(outcome, 99));
        }
    }

    #[test]
    fn a_checkpoint_at_any_watermark_resumes_to_the_same_items() {
        let lines = script_lines(APPROVAL);
        let run = RunSeq(1);
        let mut whole = Projector::new(&Claude);
        let mut want = Items::new();
        feed(&mut whole, &mut want, run, &lines, true);
        assert!(
            want.values()
                .any(|i| matches!(i.body, ItemBody::Request { .. }))
        );

        let mut checked = 0;
        for cut in 0..=lines.len() {
            let mut first = Projector::new(&Claude);
            let mut got = Items::new();
            feed(&mut first, &mut got, run, &lines[..cut], false);
            if !first.at_watermark() {
                continue;
            }
            checked += 1;
            let mut restored = Projector::restore(&Claude, &first.checkpoint()).unwrap();
            assert!(restored.needs_warm());
            let mut offset = 0;
            for (n, line) in lines[..cut].iter().enumerate() {
                restored.warm(offset, line, n as i64);
                offset += line.len() as u64;
            }
            restored.warmed();
            feed(&mut restored, &mut got, run, &lines, true);
            assert_eq!(got, want, "cut at line {cut}");
            assert_eq!(restored.live(), whole.live(), "cut at line {cut}");
        }
        assert!(checked > 3, "{checked}");
    }

    /// The task list, model and context carry across runs and through a
    /// checkpoint at any watermark of either run.
    #[test]
    fn live_facts_survive_checkpoints_and_runs() {
        let runs = [script_lines(TASKS_1), script_lines(TASKS_2)];
        let feed_all = |p: &mut Projector, items: &mut Items, from: usize| {
            for (n, lines) in runs.iter().enumerate().skip(from) {
                feed(p, items, RunSeq(n as u32 + 1), lines, true);
            }
        };
        let mut whole = Projector::new(&Claude);
        let mut want = Items::new();
        feed_all(&mut whole, &mut want, 0);
        let live = whole.live();
        let steps: Vec<_> = live
            .todos
            .iter()
            .map(|t| (t.id.as_deref(), t.content.as_str(), t.status))
            .collect();
        use chasm_model::TodoStatus::{Completed, InProgress};
        assert_eq!(
            steps,
            [
                (Some("1"), "write tests", Completed),
                (Some("2"), "ship it", InProgress)
            ]
        );
        assert!(live.todos[0].started_ms.is_some() && live.todos[0].ended_ms.is_some());
        assert_eq!(live.model.as_deref(), Some("claude-opus-5-5"));
        let context = live.context.as_ref().unwrap();
        assert_eq!(
            (context.tokens, context.window),
            (Some(26453), Some(200000))
        );

        let mut checked = 0;
        for (n, lines) in runs.iter().enumerate() {
            let run = RunSeq(n as u32 + 1);
            for cut in 0..=lines.len() {
                let mut first = Projector::new(&Claude);
                let mut got = Items::new();
                for (m, earlier) in runs[..n].iter().enumerate() {
                    feed(&mut first, &mut got, RunSeq(m as u32 + 1), earlier, true);
                }
                feed(&mut first, &mut got, run, &lines[..cut], false);
                if !first.at_watermark() {
                    continue;
                }
                checked += 1;
                let mut restored = Projector::restore(&Claude, &first.checkpoint()).unwrap();
                let mut offset = 0;
                for (i, line) in lines[..cut].iter().enumerate() {
                    restored.warm(offset, line, i as i64);
                    offset += line.len() as u64;
                }
                restored.warmed();
                feed_all(&mut restored, &mut got, n);
                assert_eq!(got, want, "run {run} cut at line {cut}");
                assert_eq!(restored.live(), whole.live(), "run {run} cut at line {cut}");
            }
        }
        assert!(checked > 10, "{checked}");
    }

    #[test]
    fn a_message_echoed_again_by_a_later_run_is_one_item() {
        let first = script_lines(RESUME_1);
        let mut second = script_lines(RESUME_2);
        // The resumed run replays the first run's prompt before its own.
        let echo = first
            .iter()
            .find(|l| l.windows(10).any(|w| w == b"\"isReplay\""))
            .unwrap()
            .clone();
        second.insert(2, echo);
        let mut p = Projector::new(&Claude);
        let mut items = Items::new();
        feed(&mut p, &mut items, RunSeq(1), &first, true);
        // Restored between the runs, as a restart would.
        let mut p = Projector::restore(&Claude, &p.checkpoint()).unwrap();
        assert!(!p.needs_warm());
        feed(&mut p, &mut items, RunSeq(2), &second, true);
        let users: Vec<&str> = items
            .values()
            .filter_map(|i| match &i.body {
                ItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            users,
            ["run sleep 60 && echo done", "what happened to the command?"]
        );
    }

    #[test]
    fn attribution_fills_in_the_action() {
        let lines = script_lines(APPROVAL);
        let action: ActionId = "01JF0000000000000000000000".parse().unwrap();
        let mut p = Projector::new(&Claude);
        p.begin_run(RunSeq(1));
        let mut items = Items::new();
        let mut offset = 0;
        for line in &lines {
            let changes = p.line(offset, line, 0, &mut |event| {
                if let CanonicalEvent::ItemCompleted { item } = event
                    && let ItemBody::UserMessage { action: slot, .. } = &mut item.body
                {
                    *slot = Some(action);
                }
            });
            collect(&mut items, changes);
            offset += line.len() as u64;
        }
        assert!(items.values().any(|i| matches!(
            i.body,
            ItemBody::UserMessage { action: Some(a), .. } if a == action
        )));
    }
}
