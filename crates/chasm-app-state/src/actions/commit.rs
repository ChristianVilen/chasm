//! Asking a worktree's agent to commit what is uncommitted, once at a time.
//!
//! The prompt is an ordinary one. That it was asked holds while the prompt
//! waits or its turn runs, and goes by the agent's `Live` alone: removed
//! from the queue, refused, stopped, failed or finished, it is over. The
//! asks are the app's, not a panel's, so every window shows the same one.
//! An app started since finds the prompt again ([`Actions::find_commit`]) by
//! its ID, which [`FILE`] keeps, as its text is the user's to choose and to
//! change.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chasm_client::View;
use chasm_model::{ActionId, RunState, SessionId, TurnCause, TurnId, TurnState, prompt_title};
use chasm_protocol::{
    ActResult, Action, Created, LastTurn, LiveSnapshot, SendMode, Topic, WorktreeRef,
};
use gpui::{App, Context, Global, Subscription};
use serde::{Deserialize, Serialize};

use super::prompts::needs_recovery;
use super::{Acked, Actions};
use crate::sync::Lease;
use crate::times::now_ms;

/// What Commit sends unless the user set their own.
const PROMPT: &str = chasm_config::Changes::COMMIT_PROMPT;

/// What versions sent that kept no [`FILE`].
const UNKEPT_PROMPT: &str = "Commit what is uncommitted, following the project's commit \
     conventions, in separate commits where the changes are unrelated. Don't merge, push or open \
     a pull request. Leave out what looks unintended, such as secrets or build output, and say so.";

/// `changes.commit_prompt` in this machine's config, which also goes to
/// agents on a server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitPrompt(pub Option<String>);

impl Global for CommitPrompt {}

/// The user's own text.
fn own_prompt(cx: &App) -> Option<&str> {
    cx.try_global::<CommitPrompt>()?.0.as_deref()
}

/// The prompts asked and not known to be over, in the channel's data
/// directory.
pub const FILE: &str = "commit-prompts.json";

/// A prompt that asks to commit, as it was sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Asked {
    prompt: ActionId,
    text: String,
}

struct Kept {
    dir: PathBuf,
    /// The latest of each session.
    asked: BTreeMap<SessionId, Asked>,
}

impl Global for Kept {}

/// Reads what was kept in `data_dir`.
pub fn init(data_dir: &Path, cx: &mut App) {
    let asked = (std::fs::read(data_dir.join(FILE)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let dir = data_dir.to_owned();
    cx.set_global(Kept { dir, asked });
}

impl Kept {
    fn write(&self) {
        let written = serde_json::to_vec(&self.asked)
            .map_err(std::io::Error::other)
            .and_then(|bytes| chasm_run::session_dir::write_atomic(&self.dir, FILE, &bytes));
        if let Err(err) = written {
            eprintln!("chasm-app: save {FILE}: {err}");
        }
    }
}

fn keep(session: SessionId, asked: Asked, cx: &mut App) {
    if cx.has_global::<Kept>() {
        let kept = cx.global_mut::<Kept>();
        kept.asked.insert(session, asked);
        kept.write();
    }
}

/// The prompt of `ask` is over.
fn forget(ask: &Ask, cx: &mut App) {
    let of = |kept: &Kept| kept.asked.get(&ask.session).map(|a| a.prompt);
    if cx.try_global::<Kept>().and_then(of) == Some(ask.track.prompt) {
        let kept = cx.global_mut::<Kept>();
        kept.asked.remove(&ask.session);
        kept.write();
    }
}

/// Where the prompt is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Sent, and not seen in `Live` yet.
    Sent,
    /// In the queue or being written, `last` the latest turn to start by
    /// then. A steer goes into the turn that runs.
    Waiting { steer: bool, last: Option<TurnId> },
    /// Written, and its turn hasn't started.
    Written { last: Option<TurnId> },
    /// In this turn.
    In(TurnId),
}

#[derive(Clone, Debug)]
struct Track {
    prompt: ActionId,
    text: String,
    sent_ms: i64,
    stage: Stage,
}

fn action_of(cause: &TurnCause) -> Option<ActionId> {
    match cause {
        TurnCause::Prompt { action, .. } | TurnCause::Steer { action } => *action,
        _ => None,
    }
}

/// Whether `draft` has the prompt `text` back, which stands between blank
/// lines there: a short one can also be part of what the user types.
fn in_draft(draft: &str, text: &str) -> bool {
    format!("\n\n{draft}\n\n").contains(&format!("\n\n{text}\n\n"))
}

impl Track {
    /// Brings it up to date with `live`; false once it is over.
    fn follow(&mut self, live: &LiveSnapshot) -> bool {
        match self.next(live) {
            Some(stage) => {
                self.stage = stage;
                true
            }
            None => false,
        }
    }

    fn next(&self, live: &LiveSnapshot) -> Option<Stage> {
        let state = &live.state;
        let last = state.last_turn;
        let running = match &state.turn {
            TurnState::Running { turn, cause, .. } => Some((*turn, action_of(cause))),
            TurnState::Idle {} => None,
        };
        if let Some(queued) = live.queued.iter().find(|q| q.action == self.prompt) {
            let steer = queued.mode == SendMode::Steer;
            return Some(Stage::Waiting { steer, last });
        }
        if let Some(row) = live.outbox.iter().find(|r| r.action == Some(self.prompt)) {
            // One that may not have arrived is the user's to send again.
            let steer = running.is_some();
            return (!needs_recovery(row)).then_some(Stage::Waiting { steer, last });
        }
        if let Some((turn, _)) = running.filter(|(_, cause)| *cause == Some(self.prompt)) {
            return Some(Stage::In(turn));
        }
        let steered = (state.pending_steers.iter()).find(|s| s.action == self.prompt);
        if let Some(steer) = steered {
            return Some(Stage::In(steer.turn));
        }
        let run_over = matches!(state.run, RunState::Ended { at_ms, .. } if at_ms >= self.sent_ms);
        // Stopped before it was written, it is in the draft again.
        let gone = run_over || in_draft(&live.draft.text, &self.text);
        let written = |before: Option<TurnId>| match running {
            // The turn of another prompt: this one was taken out.
            Some((_, Some(_))) => None,
            Some((turn, None)) => (last != before).then_some(Stage::In(turn)),
            None => (last == before && !gone).then_some(Stage::Written { last: before }),
        };
        match self.stage {
            Stage::Sent => Some(Stage::Sent),
            Stage::Waiting { steer: true, last } => match running {
                Some((turn, _)) if Some(turn) == last => Some(Stage::In(turn)),
                _ => written(last),
            },
            Stage::Waiting { steer: false, last } | Stage::Written { last } => written(last),
            Stage::In(turn) => running
                .is_some_and(|(now, _)| now == turn)
                .then_some(Stage::In(turn)),
        }
    }
}

/// The prompt that asks to commit, where `live` still has it: waiting, or
/// in the running turn, which `last` tells of. It is the one `kept`, else one
/// found by its text, `own` being what the user set.
fn find(
    live: &LiveSnapshot,
    last: Option<&LastTurn>,
    kept: Option<&Asked>,
    own: Option<&str>,
) -> Option<Track> {
    let track = |prompt, text: &str, stage| Track {
        prompt,
        text: text.to_owned(),
        sent_ms: now_ms(),
        stage,
    };
    if let Some(Asked { prompt, text }) = kept {
        let sent = track(*prompt, text, Stage::Sent);
        if let Some(stage) = sent.next(live).filter(|stage| *stage != Stage::Sent) {
            return Some(Track { stage, ..sent });
        }
    }
    let asks = |text: &str| [PROMPT, UNKEPT_PROMPT].contains(&text) || own == Some(text);
    let turn = live.state.last_turn;
    if let Some(queued) = live.queued.iter().find(|q| asks(&q.text)) {
        let steer = queued.mode == SendMode::Steer;
        let stage = Stage::Waiting { steer, last: turn };
        return Some(track(queued.action, &queued.text, stage));
    }
    let running = match &live.state.turn {
        TurnState::Running { turn, cause, .. } => Some((*turn, action_of(cause)?)),
        TurnState::Idle {} => None,
    };
    let sent = live.outbox.iter().filter(|r| !needs_recovery(r));
    let mut sent = sent.filter_map(|r| Some((r.action?, r.text.as_deref()?)));
    if let Some((action, text)) = sent.find(|(_, text)| asks(text)) {
        let steer = running.is_some();
        return Some(track(action, text, Stage::Waiting { steer, last: turn }));
    }
    let (turn, action) = running?;
    let last = last.filter(|l| l.prompt == action)?;
    // Other prompts can share the title of the user's own text.
    let text = [PROMPT, UNKEPT_PROMPT]
        .into_iter()
        .find(|text| prompt_title(text).as_ref() == Some(&last.title))?;
    Some(track(action, text, Stage::In(turn)))
}

struct Ask {
    session: SessionId,
    /// Its agent, by name.
    agent: &'static str,
    track: Track,
    live: Lease,
    _observe: Subscription,
}

#[derive(Default)]
pub(super) struct Commits {
    asks: HashMap<WorktreeRef, Ask>,
    /// The agents being started to commit, by their `NewSession`.
    starting: HashMap<ActionId, (WorktreeRef, &'static str)>,
    /// The prompts being taken out of the queue, by their `RemoveQueued`.
    removing: HashMap<ActionId, ActionId>,
    /// Prompts whose changes were all committed while their turn went on.
    settled: HashSet<ActionId>,
}

impl Actions {
    /// The agent asked to commit in `worktree`, by name, until that is
    /// over. `here` tells whether an agent still works there.
    pub fn commit_asked(
        &self,
        worktree: &WorktreeRef,
        here: impl Fn(SessionId) -> bool,
    ) -> Option<&'static str> {
        let starting = (self.commits.starting.values()).find(|(w, _)| w == worktree);
        starting.map(|(_, agent)| *agent).or_else(|| {
            let ask = self.commits.asks.get(worktree)?;
            (ask.track.stage == Stage::Sent || here(ask.session)).then_some(ask.agent)
        })
    }

    /// Asks `session`, whose agent goes by `agent`, to commit what is
    /// uncommitted in `worktree`. False if it can't be asked now.
    pub fn ask_to_commit(
        &mut self,
        worktree: WorktreeRef,
        session: SessionId,
        agent: &'static str,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = own_prompt(cx).unwrap_or(PROMPT).to_owned();
        let Some(prompt) = self.send_text(session, text.clone(), cx) else {
            return false;
        };
        let asked = Asked {
            prompt,
            text: text.clone(),
        };
        keep(session, asked, cx);
        let track = Track {
            prompt,
            text,
            sent_ms: now_ms(),
            stage: Stage::Sent,
        };
        self.follow_commit(worktree, session, agent, track, cx);
        true
    }

    /// Starts an agent with `action`, a `NewSession`, that is asked to
    /// commit in `worktree` once it is there. `None` if one is on its way.
    pub fn start_to_commit(
        &mut self,
        worktree: WorktreeRef,
        agent: &'static str,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Option<ActionId> {
        if !self.can_act(cx) || self.commit_asked(&worktree, |_| true).is_some() {
            return None;
        }
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.commits.starting.insert(id, (worktree, agent));
        cx.notify();
        Some(id)
    }

    fn follow_commit(
        &mut self,
        worktree: WorktreeRef,
        session: SessionId,
        agent: &'static str,
        track: Track,
        cx: &mut Context<Self>,
    ) {
        let hub = self.hub.clone();
        let live = hub.update(cx, |hub, cx| hub.acquire(Topic::Live { session }, cx));
        let of = worktree.clone();
        let observe = cx.observe(live.cell(), move |this, _, cx| this.commit_moved(&of, cx));
        let ask = Ask {
            session,
            agent,
            track,
            live,
            _observe: observe,
        };
        self.commits.asks.insert(worktree, ask);
        cx.notify();
    }

    fn commit_moved(&mut self, worktree: &WorktreeRef, cx: &mut Context<Self>) {
        let Some(ask) = self.commits.asks.get_mut(worktree) else {
            return;
        };
        let Some((View::Live(live), true)) = self.hub.read(cx).view(&ask.live) else {
            return;
        };
        // None once the session is deleted.
        if !live.as_ref().is_some_and(|live| ask.track.follow(live)) {
            self.commit_over(worktree, cx);
        }
    }

    /// What was asked in `worktree` is over.
    fn commit_over(&mut self, worktree: &WorktreeRef, cx: &mut Context<Self>) -> Option<Ask> {
        let ask = self.commits.asks.remove(worktree)?;
        forget(&ask, cx);
        cx.notify();
        Some(ask)
    }

    /// Takes up a prompt to commit that `session`, whose `Live` some view
    /// holds, has from before this app started. `last` is its latest turn.
    pub fn find_commit(
        &mut self,
        worktree: &WorktreeRef,
        session: SessionId,
        agent: &'static str,
        last: Option<&LastTurn>,
        cx: &mut Context<Self>,
    ) {
        if self.commits.asks.contains_key(worktree) {
            return;
        }
        let found = match self.hub.read(cx).followed_view(&Topic::Live { session }) {
            Some(View::Live(Some(live))) => {
                let kept = (cx.try_global::<Kept>()).and_then(|kept| kept.asked.get(&session));
                find(live, last, kept, own_prompt(cx))
            }
            _ => None,
        };
        if let Some(track) = found.filter(|t| !self.commits.settled.contains(&t.prompt)) {
            self.follow_commit(worktree.clone(), session, agent, track, cx);
        }
    }

    /// Nothing is uncommitted in `worktree`: a turn that was asked to
    /// commit has, and what it changes from here on is new.
    pub fn commit_settled(&mut self, worktree: &WorktreeRef, cx: &mut Context<Self>) {
        let done = |ask: &Ask| matches!(ask.track.stage, Stage::In(_));
        if self.commits.asks.get(worktree).is_some_and(done)
            && let Some(ask) = self.commit_over(worktree, cx)
        {
            self.commits.settled.insert(ask.track.prompt);
        }
    }

    /// The prompt `prompt` is being taken out of the queue by `id`.
    pub(super) fn commit_removing(&mut self, id: ActionId, prompt: ActionId) {
        if (self.commits.asks.values()).any(|ask| ask.track.prompt == prompt) {
            self.commits.removing.insert(id, prompt);
        }
    }

    /// The prompt `id` was taken back.
    pub(super) fn commit_dropped(&mut self, id: ActionId, cx: &mut Context<Self>) {
        let of = (self.commits.asks.iter()).find(|(_, ask)| ask.track.prompt == id);
        if let Some(worktree) = of.map(|(worktree, _)| worktree.clone()) {
            self.commit_over(&worktree, cx);
        }
    }

    pub(super) fn commit_acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if let Some((worktree, agent)) = self.commits.starting.remove(&acked.id) {
            if let ActResult::Done {
                created: Some(Created::Session { session }),
                ..
            } = acked.result
            {
                self.ask_to_commit(worktree, session, agent, cx);
            }
            cx.notify();
            return;
        }
        if let Some(prompt) = self.commits.removing.remove(&acked.id) {
            if let ActResult::Done { .. } = acked.result {
                self.commit_dropped(prompt, cx);
            }
            return;
        }
        let ask = (self.commits.asks.iter_mut()).find(|(_, ask)| ask.track.prompt == acked.id);
        let Some((worktree, ask)) = ask else {
            return;
        };
        let worktree = worktree.clone();
        match acked.result {
            ActResult::Rejected { .. } => {
                self.commit_over(&worktree, cx);
            }
            // chasmd tells what became of it before it answers, so `Live`
            // has had it from here on.
            ActResult::Done { .. } if ask.track.stage == Stage::Sent => {
                let last = match self.hub.read(cx).view(&ask.live) {
                    Some((View::Live(Some(live)), _)) => live.state.last_turn,
                    _ => None,
                };
                ask.track.stage = Stage::Waiting { steer: false, last };
                self.commit_moved(&worktree, cx);
            }
            ActResult::Done { .. } => {}
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{PendingSteer, RunOutcome, RunSeq, WorkClock};
    use chasm_protocol::{OutboxRow, OutboxStatus, QueuedPrompt};

    use super::*;

    fn id(n: usize) -> ActionId {
        format!("{n:026}").parse().unwrap()
    }

    fn turn(n: u32) -> TurnId {
        TurnId { run: RunSeq(1), n }
    }

    /// An agent whose latest turn, the `n`th, is over.
    fn idle(n: u32) -> LiveSnapshot {
        let mut live = crate::fixtures::live(1, "");
        live.state.run = RunState::Running { run: RunSeq(1) };
        live.state.last_turn = Some(turn(n));
        live
    }

    /// One in its `n`th turn, of the prompt `action`.
    fn running(n: u32, action: Option<ActionId>) -> LiveSnapshot {
        let mut live = idle(n);
        live.state.turn = TurnState::Running {
            turn: turn(n),
            cause: TurnCause::Prompt {
                action,
                message: None,
            },
            since_ms: 0,
            work: WorkClock::start(0),
        };
        live
    }

    fn queued(mut live: LiveSnapshot, mode: SendMode) -> LiveSnapshot {
        live.queued.push(QueuedPrompt {
            source: None,
            editable: true,
            attachments: Vec::new(),
            action: id(1),
            text: PROMPT.into(),
            mode,
            queued_ms: 0,
        });
        live
    }

    fn writing(mut live: LiveSnapshot, status: OutboxStatus) -> LiveSnapshot {
        live.outbox.push(OutboxRow {
            attachments: Vec::new(),
            intent_id: "i".into(),
            kind: "user".into(),
            status,
            created_ms: 0,
            text: Some(PROMPT.into()),
            action: Some(id(1)),
        });
        live
    }

    /// Whether it is still asked after each of `lives` in turn.
    fn follow(lives: &[LiveSnapshot]) -> Vec<bool> {
        let mut track = Track {
            prompt: id(1),
            text: PROMPT.into(),
            sent_ms: 100,
            stage: Stage::Waiting {
                steer: false,
                last: lives[0].state.last_turn,
            },
        };
        let mut on = true;
        (lives.iter())
            .map(|live| {
                on = on && track.follow(live);
                on
            })
            .collect()
    }

    #[test]
    fn asked_lasts_from_the_queue_to_the_end_of_the_turn() {
        let idle_agent = [
            queued(idle(1), SendMode::Queue),
            idle(1),
            running(2, Some(id(1))),
            idle(2),
        ];
        assert_eq!(follow(&idle_agent), [true, true, true, false]);
        let at_work = [
            queued(running(1, Some(id(7))), SendMode::Queue),
            queued(idle(1), SendMode::Queue),
            running(2, Some(id(1))),
            running(3, Some(id(8))),
        ];
        assert_eq!(follow(&at_work), [true, true, true, false]);
        // An agent that doesn't say which prompt its turn is of.
        let unnamed = [idle(1), running(2, None), idle(2)];
        assert_eq!(follow(&unnamed), [true, true, false]);
        // The turn came and went unseen.
        let missed = [queued(idle(1), SendMode::Queue), idle(2)];
        assert_eq!(follow(&missed), [true, false]);
    }

    #[test]
    fn the_prompt_of_a_version_that_kept_none_is_found_by_its_text() {
        let mut waits = queued(idle(1), SendMode::Queue);
        waits.queued[0].text = UNKEPT_PROMPT.into();
        assert_eq!(find(&waits, None, None, None).unwrap().prompt, id(1));
        let mut last = LastTurn {
            prompt: id(1),
            title: prompt_title(UNKEPT_PROMPT).unwrap(),
            at_ms: 0,
            changed: None,
            unavailable: None,
        };
        let live = running(2, Some(id(1)));
        assert!(find(&live, Some(&last), None, None).is_some());
        last.title = "Fix it".into();
        assert!(find(&live, Some(&last), None, None).is_none());
    }

    #[test]
    fn a_prompt_sent_into_the_running_turn_is_over_with_it() {
        let work = || running(1, Some(id(7)));
        let sent_now = [
            queued(work(), SendMode::Queue),
            queued(work(), SendMode::Steer),
            work(),
            idle(1),
        ];
        assert_eq!(follow(&sent_now), [true, true, true, false]);
        let mut pending = work();
        pending.state.pending_steers.push(PendingSteer {
            turn: turn(1),
            action: id(1),
            since_ms: 0,
        });
        let steered = [queued(work(), SendMode::Queue), pending, work(), idle(1)];
        assert_eq!(follow(&steered), [true, true, true, false]);
    }

    #[test]
    fn a_prompt_that_never_gets_its_turn_is_not_asked() {
        // Taken out of the queue while another turn runs.
        let removed = [
            queued(running(1, Some(id(7))), SendMode::Queue),
            running(1, Some(id(7))),
        ];
        assert_eq!(follow(&removed), [true, false]);
        // Stopped before it was written, which gives it back.
        let mut draft = idle(1);
        draft.draft.text = format!("{PROMPT}\n\nand this");
        assert_eq!(
            follow(&[queued(idle(1), SendMode::Queue), draft]),
            [true, false]
        );
        // The agent's process went.
        let mut ended = idle(1);
        ended.state.run = RunState::Ended {
            run: RunSeq(1),
            outcome: RunOutcome::Exited {
                status: Some(1),
                signal: None,
            },
            at_ms: 200,
            cut_turn: None,
            cut_tasks: false,
        };
        assert_eq!(follow(&[idle(1), ended]), [true, false]);
        // It may not have arrived.
        let lost = [
            writing(idle(1), OutboxStatus::Pending),
            writing(idle(1), OutboxStatus::Uncertain),
        ];
        assert_eq!(follow(&lost), [true, false]);
    }
}
