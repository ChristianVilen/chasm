//! What the agents this chat's agent started wait on the user for, in a
//! strip above the composer: each request with Allow and Deny, or Open for
//! one only its own chat can answer. The transcript's reports on such
//! requests say from here how each was answered.
//!
//! The workers are the sessions the `Index` names this one the parent of,
//! as the sidebar nests them, neither archived nor snoozed, as such raise
//! no alert. A worker's own workers are its chat's to show. What a request
//! asks never changes, so it is fetched once, and a worker's other work
//! draws nothing here.
//!
//! No key answers anything here, and no draft: only a click, on a button
//! that has stood still under its request for [`SETTLE`]. A click names
//! the request it was for, so one that takes another's place is never
//! answered by it, and an answered request says so in its place before the
//! next one comes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use chasm_client::View;
use chasm_model::{ActionId, Harness, Request, RequestId, Resolution, SessionId};
use chasm_protocol::{
    ActResult, Action, AnsweredBy, AttentionReason, FetchBody, FetchError, FetchReq, Key,
    Rejection, RequestOutcome, Row, SessionSummary, Topic, WorktreeRef,
};
use chasm_ui::tokens::motion;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, MouseButton,
    Pixels, Point, Rgba, ScrollHandle, SharedString, Stateful, Subscription, Task, Window, div,
    prelude::*, relative,
};

use super::approval_keys::SETTLE;
use super::rows::ellipsis;
use super::ui::{self, Tone};
use super::{dock, facts, sender};
use crate::actions::{Actions, Busy};
use crate::icons::{Icon, icon};
use crate::style::{self, Typed as _};
use crate::sync::{Acked, Lease, SyncHub};

#[cfg(test)]
mod tests;

/// How long a request answered elsewhere says so before it leaves: longer
/// than one answered here, which the user knows of.
const HOLD_ELSEWHERE: Duration = Duration::from_millis(1500);
/// What the row of a request nobody answered says.
const NOT_WAITING: &str = "No longer waiting";
/// How long a row says why a click on it did nothing.
const NOTE_SHOWN: Duration = Duration::from_millis(1800);
/// A command longer than this is cut, with a button that shows it whole.
const LONG_LINES: usize = 5;
const LONG_CHARS: usize = 400;
/// How often what became of a request is asked again while chasmd hasn't
/// read the answer yet, and how many times.
const ASK_AGAIN: Duration = Duration::from_millis(200);
const ASKS: u8 = 8;

/// What a worker waits for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Ask {
    Request(RequestId),
    /// Private input for a command, by its attention cause.
    Secret(String),
}

type AskKey = (SessionId, Ask);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Reply {
    Allow,
    Deny,
}

/// What a request asks, as its row says it.
#[derive(Clone, Debug, PartialEq)]
struct Body {
    question: bool,
    /// What the worker does, after its name.
    wants: String,
    text: Text,
    /// Allow and Deny answer it.
    answerable: bool,
    /// Chasm can't show it, and so nothing else its agent asks is allowed.
    unsupported: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Text {
    Command { shell: bool, text: String },
    Words(String),
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Open,
    /// Answered here, and chasmd hasn't said that it took the answer.
    Sent,
    /// Closed, and what became of it is being asked.
    Closing,
    Gone(Gone),
}

#[derive(Clone, Debug, PartialEq)]
struct Gone {
    says: String,
    allowed: bool,
    since: Instant,
    hold: Duration,
}

struct Waiting {
    key: AskKey,
    name: String,
    opened_ms: i64,
    body: Body,
    state: State,
    /// Why chasmd didn't take the last answer.
    refused: Option<String>,
}

impl Waiting {
    fn is_open(&self) -> bool {
        matches!(self.state, State::Open | State::Sent)
    }
}

/// What a report's line in the transcript is told of its request.
#[derive(Default)]
struct Told {
    outcome: Option<RequestOutcome>,
    asking: bool,
    asked: u8,
    /// chasmd doesn't have the request any more.
    missing: bool,
}

/// What the transcript draws for a report on a request.
pub(super) enum Line {
    Loading,
    /// Nothing is known of the request.
    Missing,
    Known(Box<RequestOutcome>),
}

/// When a button was last found somewhere else than where it is now.
type Still = HashMap<(AskKey, Reply), (Point<Pixels>, Instant)>;

pub(super) struct Workers {
    lead: SessionId,
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    index: Lease,
    /// Oldest first; new ones go last.
    rows: Vec<Waiting>,
    /// Requests on their way from chasmd.
    asking: HashSet<AskKey>,
    /// Closed ones that left, which the `Index` may still list.
    left: HashSet<AskKey>,
    sent: HashMap<ActionId, (AskKey, Reply)>,
    /// Every request shows, not only the oldest.
    open: bool,
    hovered: bool,
    /// The rows whose long command shows whole.
    whole: HashSet<AskKey>,
    still: Rc<RefCell<Still>>,
    /// The button the mouse went down on once it had settled.
    pressed: Option<(AskKey, Reply)>,
    /// The row that says it only just appeared.
    noted: Option<(AskKey, Task<()>)>,
    told: HashMap<(SessionId, RequestId), Told>,
    created: Instant,
    scroll: ScrollHandle,
    _observed: [Subscription; 3],
}

/// The strip came or went, or a report's line changed what it is.
pub(super) struct Changed;

impl EventEmitter<Changed> for Workers {}
impl EventEmitter<super::ShowSession> for Workers {}
impl EventEmitter<super::ShowSending> for Workers {}

impl Workers {
    /// The strip of a chat whose agent and workers are on the machine of
    /// `hub` and `actions`.
    pub fn new(
        lead: SessionId,
        hub: Entity<SyncHub>,
        actions: Entity<Actions>,
        cx: &mut Context<Self>,
    ) -> Self {
        let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        let mut could_act = hub.read(cx).state().can_act();
        let mut told_as_of = hub.read(cx).as_of();
        let observed = [
            cx.observe(index.cell(), |this, _, cx| this.sync(cx)),
            // Its buttons work while chasmd takes actions, and what it
            // couldn't be asked is asked once it is back.
            cx.observe(&hub, move |this, hub, cx| {
                let can_act = hub.read(cx).state().can_act();
                let as_of = hub.read(cx).as_of();
                if (can_act, as_of) != (could_act, told_as_of) {
                    (could_act, told_as_of) = (can_act, as_of);
                    this.sync(cx);
                    if this.shows() {
                        cx.notify();
                    }
                }
            }),
            cx.subscribe(&hub, |this, _, acked: &Acked, cx| this.acked(acked, cx)),
        ];
        let mut this = Self {
            lead,
            hub,
            actions,
            index,
            rows: Vec::new(),
            asking: HashSet::new(),
            left: HashSet::new(),
            sent: HashMap::new(),
            open: false,
            hovered: false,
            whole: HashSet::new(),
            still: Rc::default(),
            pressed: None,
            noted: None,
            told: HashMap::new(),
            created: cx.background_executor().now(),
            scroll: ScrollHandle::new(),
            _observed: observed,
        };
        this.sync(cx);
        this
    }

    /// Whether the strip has anything to show.
    pub fn shows(&self) -> bool {
        !self.rows.is_empty()
    }

    /// The least height it stays usable at: of one request, no more than it
    /// takes, or a gap would open under it.
    pub fn least_height(&self) -> gpui::Rems {
        crate::style::r(if self.rows.len() > 1 { 96. } else { 72. })
    }

    /// The strip comes on screen: its buttons are new to the user.
    pub fn unsettle(&mut self) {
        self.still.borrow_mut().clear();
        self.pressed = None;
        self.hovered = false;
    }

    fn index_rows<'a>(&self, cx: &'a App) -> Option<&'a HashMap<Key, Row>> {
        match self.hub.read(cx).view(&self.index)? {
            (View::Index(rows), _) => Some(rows),
            _ => None,
        }
    }

    /// Takes what the `Index` now says the workers wait for.
    fn sync(&mut self, cx: &mut Context<Self>) {
        // Not loaded: what is known stays.
        let Some(rows) = self.index_rows(cx) else {
            return;
        };
        let lead = self.lead;
        let mut listed: Vec<(AskKey, String, i64)> = Vec::new();
        let mut names = HashMap::new();
        for worker in rows.values().filter_map(|row| worker_of(row, lead)) {
            let name = name(rows, worker, lead);
            let mut asks: Vec<(Ask, i64)> = (worker.open_request_ids.iter())
                .map(|id| (Ask::Request(id.clone()), 0))
                .collect();
            if let Some(cause) = &worker.effective_attention
                && cause.reason == (AttentionReason::Secret {})
            {
                asks.push((Ask::Secret(cause.cause_id.clone()), cause.cause_ms));
            }
            listed.extend((asks.into_iter()).map(|(ask, at)| ((worker.id, ask), name.clone(), at)));
            names.insert(worker.id, name);
        }
        let unsettled: Vec<(SessionId, RequestId)> = (self.told.iter())
            .filter(|(at, told)| {
                !told.asking
                    && !told.missing
                    && told.asked < ASKS
                    && (told.outcome.as_ref()).is_none_or(|o| o.resolution.is_none())
                    && !lists(rows, at)
            })
            .map(|(at, _)| at.clone())
            .collect();

        let is_listed = |key: &AskKey| listed.iter().any(|(k, ..)| k == key);
        self.left.retain(&is_listed);
        let mut changed = false;
        let mut closed = Vec::new();
        for row in &mut self.rows {
            if let Some(name) = names.get(&row.key.0)
                && *name != row.name
            {
                row.name.clone_from(name);
                changed = true;
            }
            // One answered here goes by chasmd's reply.
            if row.state == State::Open && !is_listed(&row.key) {
                closed.push(row.key.clone());
            }
        }
        let new: Vec<_> = (listed.into_iter())
            .filter(|(key, ..)| {
                !self.left.contains(key)
                    && !self.asking.contains(key)
                    && !self.rows.iter().any(|row| row.key == *key)
            })
            .collect();
        for key in closed {
            // One set aside with its request open has no answer to tell.
            if names.contains_key(&key.0) {
                self.close(&key, NOT_WAITING, cx);
            } else {
                self.gone(&key, NOT_WAITING.to_owned(), false, HOLD_ELSEWHERE, cx);
            }
            changed = true;
        }
        for (key, name, at) in new {
            match key.1.clone() {
                Ask::Request(request) => self.ask(key.0, request, cx),
                Ask::Secret(_) => {
                    let body = Body {
                        question: true,
                        wants: "needs private input".to_owned(),
                        text: Text::Words(
                            "Type it in its chat, where only the command gets it.".into(),
                        ),
                        answerable: false,
                        unsupported: false,
                    };
                    self.insert(key, name, at, body, cx);
                    changed = true;
                }
            }
        }
        for at in unsettled {
            self.ask_outcome(at, cx);
        }
        if changed {
            self.changed(cx);
        }
    }

    /// Asks chasmd what `request` of `worker` asks, for its row.
    fn ask(&mut self, worker: SessionId, request: RequestId, cx: &mut Context<Self>) {
        let key = (worker, Ask::Request(request.clone()));
        self.asking.insert(key.clone());
        let what = FetchReq::RequestOutcome {
            session: worker,
            request,
            whole: true,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |this, _, body, cx| {
                this.asking.remove(&key);
                let Ok(FetchBody::RequestOutcome(outcome)) = body else {
                    // Asked again with the next change of the `Index`.
                    return;
                };
                let Some((name, body)) = this.described(&key, &outcome.req, cx) else {
                    return;
                };
                if outcome.resolution.is_none() {
                    this.insert(key, name, outcome.opened_ms, body, cx);
                    this.changed(cx);
                }
            })
        });
    }

    /// The name and the row's words of `req`, while the `Index` lists it.
    fn described(&self, key: &AskKey, req: &Request, cx: &App) -> Option<(String, Body)> {
        let rows = self.index_rows(cx)?;
        let row = rows.get(&Key::Session { id: key.0 })?;
        let worker = worker_of(row, self.lead)?;
        let Ask::Request(id) = &key.1 else {
            return None;
        };
        worker.open_request_ids.contains(id).then(|| {
            let mut dirs = vec![worker.cwd.clone()];
            dirs.extend(worker.worktree.as_ref().map(|w| w.path.clone()));
            (
                name(rows, worker, self.lead),
                body(req, worker.harness, &dirs),
            )
        })
    }

    fn insert(
        &mut self,
        key: AskKey,
        name: String,
        opened_ms: i64,
        body: Body,
        cx: &mut Context<Self>,
    ) {
        if self.rows.iter().any(|row| row.key == key) {
            return;
        }
        let row = Waiting {
            key,
            name,
            opened_ms,
            body,
            state: State::Open,
            refused: None,
        };
        // Those that waited before the chat opened come one by one; no
        // button works before they are all in their places.
        let now = cx.background_executor().now();
        let at = if now.duration_since(self.created) < SETTLE {
            (self.rows.iter()).position(|other| other.opened_ms > opened_ms)
        } else {
            None
        };
        self.rows.insert(at.unwrap_or(self.rows.len()), row);
    }

    fn row_mut(&mut self, key: &AskKey) -> Option<&mut Waiting> {
        self.rows.iter_mut().find(|row| row.key == *key)
    }

    /// `key` was answered elsewhere or withdrawn: its row stays to say
    /// how, once chasmd tells; `else_says` if it can't.
    fn close(&mut self, key: &AskKey, else_says: &'static str, cx: &mut Context<Self>) {
        let Some(row) = self.row_mut(key) else {
            return;
        };
        row.state = State::Closing;
        match &key.1 {
            Ask::Request(request) => {
                self.ask_how(key.clone(), request.clone(), else_says, ASKS, cx);
            }
            Ask::Secret(_) => self.gone(key, else_says.to_owned(), false, HOLD_ELSEWHERE, cx),
        }
    }

    fn ask_how(
        &mut self,
        key: AskKey,
        request: RequestId,
        else_says: &'static str,
        left: u8,
        cx: &mut Context<Self>,
    ) {
        let what = FetchReq::RequestOutcome {
            session: key.0,
            request: request.clone(),
            whole: false,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |this, _, body, cx| {
                let outcome = match body {
                    Ok(FetchBody::RequestOutcome(outcome)) if outcome.resolution.is_some() => {
                        Some(outcome)
                    }
                    // The `Index` can be ahead of the transcript.
                    Ok(_) if left > 1 => {
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(ASK_AGAIN).await;
                            let _ = this.update(cx, |this, cx| {
                                this.ask_how(key, request, else_says, left - 1, cx)
                            });
                        })
                        .detach();
                        return;
                    }
                    _ => None,
                };
                let (says, allowed) = outcome
                    .and_then(|o| this.answered_elsewhere(&o, cx))
                    .unwrap_or_else(|| (else_says.to_owned(), false));
                this.gone(&key, says, allowed, HOLD_ELSEWHERE, cx);
                this.changed(cx);
            })
        });
    }

    /// What the row of a request answered as `outcome` says.
    fn answered_elsewhere(&self, outcome: &RequestOutcome, cx: &App) -> Option<(String, bool)> {
        let verb = verb(outcome.resolution.as_ref()?)?;
        let says = match outcome.by {
            None => format!("{verb} in its chat"),
            // In another pane that shows this chat.
            Some(AnsweredBy::Chat { session }) if session == self.lead => verb.to_owned(),
            Some(AnsweredBy::Chat { session }) => {
                format!("{verb} in {}'s chat", self.session_name(session, cx))
            }
            Some(AnsweredBy::Agent { session }) => {
                format!("{verb} by {}", self.session_name(session, cx))
            }
        };
        Some((says, verb != "Denied"))
    }

    fn gone(
        &mut self,
        key: &AskKey,
        says: String,
        allowed: bool,
        hold: Duration,
        cx: &mut Context<Self>,
    ) {
        let since = cx.background_executor().now();
        let Some(row) = self.row_mut(key) else {
            return;
        };
        row.state = State::Gone(Gone {
            says,
            allowed,
            since,
            hold,
        });
        self.wake(hold, cx);
        self.wake(hold + motion::LEAVE_FADE, cx);
    }

    /// Whether the answered rows of an open list stay for now: the pointer
    /// is on it, and what is left would move under it.
    fn holds_still(&self) -> bool {
        self.open && self.hovered && self.rows.iter().any(Waiting::is_open)
    }

    /// Lets go of the rows that said how they were answered long enough.
    fn sweep(&mut self, cx: &mut Context<Self>) {
        if self.holds_still() {
            return;
        }
        let now = cx.background_executor().now();
        let over = |row: &Waiting| match &row.state {
            State::Gone(gone) => now.duration_since(gone.since) >= gone.hold + motion::LEAVE_FADE,
            _ => false,
        };
        let before = self.rows.len();
        self.left
            .extend(self.rows.iter().filter(|r| over(r)).map(|r| r.key.clone()));
        self.rows.retain(|row| !over(row));
        if self.rows.len() == before {
            return;
        }
        self.whole
            .retain(|key| self.rows.iter().any(|row| row.key == *key));
        if self.rows.len() < 2 {
            self.open = false;
        }
        self.changed(cx);
    }

    /// Draws again `after` a while, for what then ends or begins to work.
    fn wake(&self, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |this, cx| {
                this.sweep(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn session_name(&self, session: SessionId, cx: &App) -> String {
        let rows = self.index_rows(cx);
        rows.and_then(|rows| match rows.get(&Key::Session { id: session })? {
            Row::Session(row) if row.parent == Some(self.lead) => Some(name(rows, row, self.lead)),
            _ => None,
        })
        .unwrap_or_else(|| sender::name(rows, session))
    }
}

/// Answering.
impl Workers {
    fn settled(&self, key: &AskKey, reply: Reply, cx: &App) -> bool {
        let now = cx.background_executor().now();
        (self.still.borrow().get(&(key.clone(), reply)))
            .is_some_and(|(_, since)| now.duration_since(*since) >= SETTLE)
    }

    fn press(&mut self, key: &AskKey, reply: Reply, cx: &mut Context<Self>) {
        if self.settled(key, reply, cx) {
            self.pressed = Some((key.clone(), reply));
            return;
        }
        self.pressed = None;
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTE_SHOWN).await;
            let _ = this.update(cx, |this, cx| {
                this.noted = None;
                cx.notify();
            });
        });
        self.noted = Some((key.clone(), timer));
        cx.notify();
    }

    fn answer(&mut self, key: &AskKey, reply: Reply, cx: &mut Context<Self>) {
        if self.pressed.take().as_ref() != Some(&(key.clone(), reply)) {
            return;
        }
        let (session, lead) = (key.0, self.lead);
        let Ask::Request(request) = key.1.clone() else {
            return;
        };
        if !(self.rows.iter()).any(|row| row.key == *key && row.state == State::Open) {
            return;
        }
        let action = match reply {
            Reply::Allow => Action::Approve {
                session,
                request: request.clone(),
                mode: None,
                from: None,
                chat: Some(lead),
            },
            Reply::Deny => Action::Deny {
                session,
                request: request.clone(),
                message: None,
                from: None,
                chat: Some(lead),
            },
        };
        let sent = (self.actions).update(cx, |a, cx| {
            a.act(Busy::Request(session, request), action, cx)
        });
        if let Some(id) = sent {
            self.sent.insert(id, (key.clone(), reply));
            if let Some(row) = self.row_mut(key) {
                row.state = State::Sent;
                row.refused = None;
            }
            cx.notify();
        }
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Some((key, reply)) = self.sent.remove(&acked.id) else {
            return;
        };
        let reason = match &acked.result {
            ActResult::Done { .. } => {
                let (says, allowed) = match reply {
                    Reply::Allow => ("Allowed", true),
                    Reply::Deny => ("Denied", false),
                };
                self.gone(&key, says.to_owned(), allowed, motion::LEAVE_HOLD, cx);
                self.changed(cx);
                return;
            }
            ActResult::Rejected { reason } => reason,
        };
        let closed = match reason {
            Rejection::AlreadyResolved {} => Some("Already answered"),
            Rejection::Expired {} | Rejection::NotFound {} => Some(NOT_WAITING),
            _ => None,
        };
        match closed {
            Some(says) => self.close(&key, says, cx),
            None => {
                if let Some(row) = self.row_mut(&key) {
                    row.state = State::Open;
                }
            }
        }
        // The refusal is told here, where the answer was given, and not in
        // the worker's chat, whose notices it went to.
        let me = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = me.update(cx, |this, cx| {
                let worker = key.0;
                let notice = this.actions.read(cx).notice(worker).map(str::to_owned);
                if notice.is_some() {
                    (this.actions).update(cx, |a, cx| a.dismiss_notice(worker, cx));
                }
                if let Some(row) = this.row_mut(&key).filter(|r| r.state == State::Open) {
                    row.refused = notice;
                }
                this.changed(cx);
            });
        });
    }
}

/// How reports' requests were answered.
impl Workers {
    /// What `request` of `session` asked and became, asked of chasmd the
    /// first time.
    pub fn line(
        &mut self,
        session: SessionId,
        request: &RequestId,
        cx: &mut Context<Self>,
    ) -> Line {
        let at = (session, request.clone());
        if !self.told.contains_key(&at) {
            self.ask_outcome(at.clone(), cx);
        }
        match &self.told[&at] {
            Told { missing: true, .. } => Line::Missing,
            Told {
                outcome: Some(outcome),
                ..
            } => Line::Known(Box::new(outcome.clone())),
            _ => Line::Loading,
        }
    }

    /// Whether the report on `request` draws as a line.
    pub fn draws_line(&self, session: SessionId, request: &RequestId) -> bool {
        (self.told.get(&(session, request.clone()))).is_none_or(|told| !told.missing)
    }

    fn ask_outcome(&mut self, at: (SessionId, RequestId), cx: &mut Context<Self>) {
        let told = self.told.entry(at.clone()).or_default();
        if told.asking {
            return;
        }
        told.asking = true;
        told.asked += 1;
        let what = FetchReq::RequestOutcome {
            session: at.0,
            request: at.1.clone(),
            whole: false,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |this, _, body, cx| {
                let open = this.index_rows(cx).is_some_and(|rows| lists(rows, &at));
                let told = this.told.entry(at.clone()).or_default();
                told.asking = false;
                match body {
                    Ok(FetchBody::RequestOutcome(outcome)) => {
                        // While it waits, asking is no retry.
                        if open {
                            told.asked = 0;
                        }
                        let behind = outcome.resolution.is_none() && !open && told.asked < ASKS;
                        told.outcome = Some(*outcome);
                        if behind {
                            cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(ASK_AGAIN).await;
                                let _ = this.update(cx, |this, cx| this.ask_outcome(at, cx));
                            })
                            .detach();
                        }
                    }
                    Err(FetchError::NotFound {}) => told.missing = true,
                    // Asked again with the next change of the `Index`.
                    _ => {
                        told.asked -= 1;
                        return;
                    }
                }
                cx.emit(Changed);
            })
        });
    }

    /// The words of a report's line before its worker's name, and after it.
    fn line_words(
        &self,
        outcome: Option<&RequestOutcome>,
        harness: Harness,
        cx: &App,
    ) -> (String, String) {
        let question = outcome.is_some_and(asks);
        let resolution = outcome.and_then(|o| o.resolution.as_ref());
        let granted = (outcome.zip(resolution))
            .and_then(|(o, how)| chasm_model::SessionGrant::answered(&o.req, how));
        let kept = if granted.is_some() {
            " for session"
        } else {
            ""
        };
        match (outcome, resolution) {
            (None, _) => (String::new(), " asked for you".to_owned()),
            (Some(_), None) if question => (String::new(), " asks".to_owned()),
            (Some(_), None) => (String::new(), " waits for approval".to_owned()),
            (Some(o), Some(r)) => match (verb(r), o.by) {
                (None, _) => (String::new(), " stopped waiting".to_owned()),
                (Some(verb), None) => (format!("{verb}{kept} in "), "'s chat".to_owned()),
                (Some(verb), Some(AnsweredBy::Chat { session })) if session == self.lead => {
                    (format!("You {} ", verb.to_lowercase()), kept.to_owned())
                }
                (Some(verb), Some(AnsweredBy::Chat { session })) => {
                    let chat = self.session_name(session, cx);
                    (
                        format!("You {} ", verb.to_lowercase()),
                        format!("{kept} in {chat}'s chat"),
                    )
                }
                (Some(verb), Some(AnsweredBy::Agent { session })) => {
                    let agent = match session == self.lead {
                        true => crate::harness::short_name(harness).to_owned(),
                        false => self.session_name(session, cx),
                    };
                    (format!("{agent} {} ", verb.to_lowercase()), kept.to_owned())
                }
            },
        }
    }

    /// The line report `prompt` on a request draws: who waits for what, and once
    /// it is answered, how.
    pub fn report_line(
        &self,
        session: SessionId,
        prompt: Option<ActionId>,
        outcome: Option<&RequestOutcome>,
        harness: Harness,
        cx: &mut Context<Self>,
    ) -> Div {
        let worker = self.session_name(session, cx);
        let question = outcome.is_some_and(asks);
        let resolution = outcome.and_then(|o| o.resolution.as_ref());
        let (before, after) = self.line_words(outcome, harness, cx);
        let (glyph, tone) = match resolution {
            None if question => (Icon::StatusAsk, style::ask()),
            None => (Icon::StatusApproval, style::wait()),
            Some(Resolution::Approved { .. }) => (Icon::Shield, style::run()),
            Some(Resolution::Denied { .. }) => (Icon::ShieldX, style::fail()),
            Some(Resolution::Answered { .. }) => (Icon::Check, style::run()),
            Some(_) => (Icon::X, style::faint()),
        };
        let what = outcome.map(|o| match body(&o.req, Harness::Claude, &[]).text {
            Text::Command { text, .. } => ellipsis(one_line(&text)).ty(style::ty::CODE),
            Text::Words(text) => ellipsis(one_line(&text)),
        });
        div()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .min_w_0()
            .ty(style::ty::UI)
            .text_color(style::muted())
            .child(icon(glyph, style::icon::I13).flex_none().text_color(tone))
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.7))
                    .flex()
                    .whitespace_nowrap()
                    .when(!before.is_empty(), |d| {
                        d.child(div().flex_none().child(before))
                    })
                    .child(
                        ellipsis(worker)
                            .id("report-worker")
                            .text_color(style::text2())
                            .cursor_pointer()
                            .hover(|s| s.text_color(style::strong()).underline())
                            .tooltip(|_, cx| crate::tooltip::text("Go to the request", cx))
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                sender::show(session, prompt, cx);
                            })),
                    )
                    .when(!after.is_empty(), |d| {
                        d.child(div().flex_none().child(after))
                    }),
            )
            .children(what.map(|what| what.flex_1().text_color(style::soft())))
    }
}

/// Drawing.
impl Workers {
    fn row(&self, row: &Waiting, can_act: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = &row.key;
        let now = cx.background_executor().now();
        let gone = match &row.state {
            State::Gone(gone) => Some(gone),
            _ => None,
        };
        let opacity = gone
            .filter(|_| !self.holds_still())
            .and_then(|gone| {
                let fading = now.duration_since(gone.since).checked_sub(gone.hold)?;
                Some(1. - fading.as_secs_f32() / motion::LEAVE_FADE.as_secs_f32())
            })
            .filter(|_| !cx.reduce_motion())
            .map_or(1., |o| o.clamp(0., 1.));
        let (glyph, tone) = match row.body.question {
            true => (Icon::StatusAsk, style::ask()),
            false => (Icon::StatusApproval, style::wait()),
        };
        let noted = self.noted.as_ref().is_some_and(|(noted, _)| noted == key);
        let aside = if noted {
            div()
                .debug_selector(|| "worker-note".into())
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::wait())
                .child("Just appeared. Read it, then click.")
                .into_any_element()
        } else {
            dock::elapsed(
                &format!("worker-{key:?}"),
                self.hub.read(cx).as_of(),
                row.opened_ms,
            )
        };
        let head = div()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::height::H20)
            .child(icon(glyph, style::icon::I13).flex_none().text_color(tone))
            .child(self.worker_name(row, cx))
            .child(
                ellipsis(row.body.wants.clone())
                    .flex_1()
                    .text_color(style::muted()),
            )
            .child(aside);
        // Side by side while both fit, else the buttons under the text.
        let body = div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_end()
            .gap(style::space::S10)
            .mt(style::space::S5)
            .pl(style::icon::I13 + style::space::S8)
            .child(
                div()
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .flex_basis(style::r(300.))
                    .min_w_0()
                    .when(gone.is_some(), |d| d.opacity(0.5))
                    .child(self.text(row, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(style::space::S6)
                    .min_w(style::r(112.))
                    .min_h(style::height::H26)
                    .children(self.actions(row, can_act, cx)),
            );
        div()
            .debug_selector(|| "worker-request".into())
            .flex_none()
            .opacity(opacity)
            .pt(style::space::S7)
            .pb(style::space::S8)
            .pl(style::space::S12)
            .pr(style::space::S8)
            .child(head)
            .child(body)
            .children(row.refused.clone().map(|why| {
                div()
                    .pt(style::space::S4)
                    .pl(style::icon::I13 + style::space::S8)
                    .ty(style::ty::CAPTION)
                    .text_color(style::fail())
                    .child(SharedString::from(why))
            }))
            .into_any_element()
    }

    fn worker_name(&self, row: &Waiting, cx: &mut Context<Self>) -> Stateful<Div> {
        let session = row.key.0;
        ellipsis(row.name.clone())
            .id(SharedString::from(format!("worker-name-{:?}", row.key)))
            .debug_selector(|| "worker-name".into())
            .flex_none()
            .max_w(relative(0.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(style::strong())
            .cursor_pointer()
            .hover(|s| s.underline())
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(super::ShowSession(session));
            }))
    }

    fn text(&self, row: &Waiting, cx: &mut Context<Self>) -> Div {
        let (shell, text) = match &row.body.text {
            Text::Words(text) => {
                return div()
                    .py(style::r(3.))
                    .ty(style::ty::UI)
                    .text_color(style::text())
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(SharedString::from(text.clone()));
            }
            Text::Command { shell, text } => (*shell, text),
        };
        let lines = text.lines().count();
        let long = lines > LONG_LINES || text.chars().count() > LONG_CHARS;
        let whole = self.whole.contains(&row.key);
        let id = format!("{:?}", row.key);
        let command = div()
            .flex()
            .gap(style::space::S9)
            .px(style::space::S9)
            .py(style::r(3.))
            .when(shell, |d| {
                d.child(div().flex_none().text_color(style::faint()).child("$"))
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(SharedString::from(text.clone())),
            );
        let command = match (long, whole) {
            (false, _) => command.into_any_element(),
            (true, false) => div()
                .debug_selector(|| "worker-command-cut".into())
                .max_h(style::r(78.))
                .overflow_hidden()
                .child(command)
                .into_any_element(),
            (true, true) => chasm_ui::scroll_edges::shaded(
                div()
                    .id(SharedString::from(format!("worker-command-{id}")))
                    .debug_selector(|| "worker-command-whole".into())
                    .max_h(style::r(220.))
                    .overflow_y_scroll()
                    .child(command),
            )
            .into_any_element(),
        };
        let toggle = long.then(|| {
            let key = row.key.clone();
            div()
                .id(SharedString::from(format!("worker-all-{id}")))
                .debug_selector(|| "worker-show-all".into())
                .relative()
                .px(style::space::S9)
                .pt(style::r(2.))
                .pb(style::r(3.))
                .border_t_1()
                .border_color(style::border())
                .ty(style::ty::CAPTION)
                .text_color(style::accent())
                .cursor_pointer()
                // Inside the well's border, which doesn't clip its corners.
                .rounded_b(style::r(5.))
                .hover(|s| s.bg(style::hover()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if !this.whole.remove(&key) {
                        this.whole.insert(key.clone());
                    }
                    cx.notify();
                }))
                .children(crate::control::maybe_target(|| "worker-show-all"))
                .child(match (whole, lines) {
                    (true, _) => "Show less".to_owned(),
                    (false, 0..=1) => "Show all".to_owned(),
                    (false, lines) => format!("Show all {lines} lines"),
                })
        });
        div()
            .rounded(style::radius::R6)
            .overflow_hidden()
            .border_1()
            .border_color(style::border())
            .bg(style::well())
            .ty(style::ty::CODE)
            .text_color(style::text())
            .child(command)
            .children(toggle)
    }

    /// What stands beside a request: its buttons, or how it was answered.
    fn actions(&self, row: &Waiting, can_act: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match &row.state {
            State::Closing => return Vec::new(),
            State::Gone(gone) => {
                let color = match gone.allowed {
                    true => style::run(),
                    false => style::muted(),
                };
                return vec![outcome(gone, color).into_any_element()];
            }
            State::Open | State::Sent => {}
        }
        let blocked =
            (self.rows.iter()).any(|r| r.key.0 == row.key.0 && r.body.unsupported && r.is_open());
        if !row.body.answerable || blocked {
            let session = row.key.0;
            return vec![
                ui::button(
                    format!("worker-open-{:?}", row.key),
                    "Open",
                    Tone::Secondary,
                    true,
                )
                .relative()
                .debug_selector(|| "worker-open".into())
                .children(crate::control::maybe_target(|| "worker-open"))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(super::ShowSession(session));
                }))
                .into_any_element(),
            ];
        }
        let busy = match &row.key.1 {
            Ask::Request(request) => self.actions.read(cx).request_busy(row.key.0, request),
            Ask::Secret(_) => false,
        };
        let enabled = can_act && row.state == State::Open && !busy;
        [(Reply::Allow, "Allow"), (Reply::Deny, "Deny")]
            .map(|(reply, label)| {
                self.reply_button(&row.key, reply, label, enabled, cx)
                    .into_any_element()
            })
            .into()
    }

    fn reply_button(
        &self,
        key: &AskKey,
        reply: Reply,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = match reply {
            Reply::Allow => "worker-allow",
            Reply::Deny => "worker-deny",
        };
        let ready = enabled && self.settled(key, reply, cx);
        let (still, me) = (self.still.clone(), cx.weak_entity());
        let at = (key.clone(), reply);
        let place = gpui::canvas(
            move |bounds, _, cx| {
                let now = cx.background_executor().now();
                let mut places = still.borrow_mut();
                let stood = (places.get(&at)).is_some_and(|(place, _)| *place == bounds.origin);
                if !stood {
                    places.insert(at, (bounds.origin, now));
                    drop(places);
                    let _ = me.update(cx, |this, cx| this.wake(SETTLE, cx));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let (down, up) = (key.clone(), key.clone());
        // Its look is dimmed until a click works; the click that comes
        // before says why it did nothing.
        ui::button(format!("{selector}-{key:?}"), label, Tone::Secondary, ready)
            .relative()
            .debug_selector(move || selector.into())
            .child(place)
            .children(
                ready
                    .then(|| crate::control::maybe_target(|| selector))
                    .flatten(),
            )
            .when(enabled, |b| {
                b.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.press(&down, reply, cx)),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.answer(&up, reply, cx);
                }))
            })
    }

    /// The strip's last line: how many more wait and whose, or how to have
    /// only the oldest again.
    fn more(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (first, rest) = self.rows.split_first()?;
        let waiting: Vec<&Waiting> = rest.iter().filter(|r| r.is_open()).collect();
        if !self.open && waiting.is_empty() || rest.is_empty() {
            return None;
        }
        let label = if self.open {
            div().flex_1().child("Show only the oldest")
        } else {
            let from = if waiting.iter().all(|r| r.key.0 == first.key.0) {
                "the same worker".to_owned()
            } else {
                let mut names: Vec<&str> = Vec::new();
                for row in &waiting {
                    if !names.contains(&row.name.as_str()) {
                        names.push(&row.name);
                    }
                }
                names.join(", ")
            };
            let glyphs = waiting.iter().take(6).map(|row| {
                let (glyph, tone) = match row.body.question {
                    true => (Icon::StatusAsk, style::ask()),
                    false => (Icon::StatusApproval, style::wait()),
                };
                icon(glyph, style::icon::I12).text_color(tone)
            });
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(style::space::S4)
                        .children(glyphs),
                )
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(style::text2())
                        .child(format!("{} more", waiting.len())),
                )
                .child(ellipsis(format!("from {from}")))
        };
        let chevron = match self.open {
            true => Icon::ChevronDown,
            false => Icon::ChevronUp,
        };
        Some(
            div()
                .id("workers-more")
                .debug_selector(|| "workers-more".into())
                .relative()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .h(style::height::H28)
                .pl(style::space::S12)
                .pr(style::space::S10)
                .border_t_1()
                .border_color(style::border())
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .cursor_pointer()
                // Inside the strip's border, which doesn't clip its corners.
                .rounded_b(style::radius::R7)
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.open = !this.open;
                    this.sweep(cx);
                    cx.notify();
                }))
                .children(crate::control::maybe_target(|| "workers-more"))
                .child(label)
                .child(
                    icon(chevron, style::icon::I12)
                        .flex_none()
                        .text_color(style::faint()),
                ),
        )
    }
}

impl Render for Workers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = cx.background_executor().now();
        let can_act = self.hub.read(cx).state().can_act();
        let shown = if self.open { self.rows.len() } else { 1 };
        let shown = &self.rows[..shown.min(self.rows.len())];
        // A button that leaves and comes back stands still anew.
        self.still
            .borrow_mut()
            .retain(|(key, _), _| (shown.iter()).any(|row| row.key == *key && row.is_open()));
        let fading = shown.iter().any(|row| match &row.state {
            State::Gone(gone) => now.duration_since(gone.since) >= gone.hold,
            _ => false,
        });
        if fading && !self.holds_still() {
            window.request_animation_frame();
        }
        let rows: Vec<AnyElement> = (shown.iter().enumerate())
            .map(|(n, row)| {
                div()
                    .flex_none()
                    .when(n > 0, |d| d.border_t_1().border_color(style::border()))
                    .child(self.row(row, can_act, cx))
                    .into_any_element()
            })
            .collect();
        dock::strip()
            .id("workers")
            .debug_selector(|| "workers".into())
            .min_h_0()
            // The caret stays in the composer.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.hovered = *over;
                if !*over {
                    this.release_gone(cx);
                }
            }))
            .child(
                chasm_ui::scroll_edges::shaded(
                    div()
                        .id("workers-list")
                        .debug_selector(|| "workers-list".into())
                        .flex_shrink(1.)
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .tracked_by(&self.scroll),
            )
            .children(self.more(cx))
    }
}

impl Workers {
    /// The pointer left an open list: the answered rows it kept fade now.
    fn release_gone(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let mut kept = false;
        for row in &mut self.rows {
            if let State::Gone(gone) = &mut row.state
                && now.duration_since(gone.since) >= gone.hold
                && let Some(since) = now.checked_sub(gone.hold)
            {
                gone.since = since;
                kept = true;
            }
        }
        if kept {
            self.wake(motion::LEAVE_FADE, cx);
            cx.notify();
        }
    }
}

fn outcome(gone: &Gone, color: Rgba) -> Div {
    div()
        .debug_selector(|| "worker-outcome".into())
        .flex()
        .items_center()
        .gap(style::space::S6)
        .pr(style::space::S4)
        .ty(style::ty::LABEL)
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .text_color(color)
        .when(gone.allowed, |d| {
            d.child(icon(Icon::Check, style::icon::I13).text_color(color))
        })
        .child(SharedString::from(gone.says.clone()))
}

/// The session of `row` if it is a worker of `lead` the user is told of.
fn worker_of(row: &Row, lead: SessionId) -> Option<&SessionSummary> {
    match row {
        Row::Session(s)
            if s.parent == Some(lead) && !s.role.is_side_chat() && s.disposition.is_none() =>
        {
            Some(s)
        }
        _ => None,
    }
}

fn lists(rows: &HashMap<Key, Row>, (session, request): &(SessionId, RequestId)) -> bool {
    matches!(
        rows.get(&Key::Session { id: *session }),
        Some(Row::Session(s)) if s.open_request_ids.contains(request)
    )
}

/// What the sidebar calls `worker`: the branch of its worktree, unless it
/// shares that with its lead or another of the lead's workers, whom only
/// its title tells it from.
fn name(rows: &HashMap<Key, Row>, worker: &SessionSummary, lead: SessionId) -> String {
    let shares = |at: &WorktreeRef| {
        rows.values().any(|row| {
            matches!(row, Row::Session(s)
                if s.id != worker.id
                    && s.worktree.as_ref() == Some(at)
                    && s.disposition.is_none()
                    && (s.id == lead || s.parent == Some(lead)))
        })
    };
    let branch = (worker.worktree.as_ref())
        .filter(|at| !shares(at))
        .and_then(|at| {
            let key = Key::Worktree {
                project: at.project.clone(),
                path: at.path.clone(),
            };
            match rows.get(&key)? {
                Row::Worktree(w) if !w.main => w.branch.clone(),
                _ => None,
            }
        });
    branch
        .or_else(|| facts::sender_name(rows, worker.id))
        .unwrap_or_else(|| "another agent".to_owned())
}

fn asks(outcome: &RequestOutcome) -> bool {
    matches!(
        outcome.req,
        Request::Question { .. } | Request::Interactive {}
    )
}

/// What an answer did, or `None` if nobody gave one.
fn verb(resolution: &Resolution) -> Option<&'static str> {
    match resolution {
        Resolution::Approved { .. } => Some("Allowed"),
        Resolution::Denied { .. } => Some("Denied"),
        Resolution::Answered { .. } => Some("Answered"),
        Resolution::Refused {} | Resolution::Cancelled {} | Resolution::Expired {} => None,
    }
}

fn body(req: &Request, harness: Harness, dirs: &[String]) -> Body {
    let open = |question, wants: &str, text: String| Body {
        question,
        wants: wants.to_owned(),
        text: Text::Words(text),
        answerable: false,
        unsupported: false,
    };
    match req {
        Request::Approval { tool, input, .. }
            if tool == "ExitPlanMode" && harness == Harness::Claude =>
        {
            let plan = input.get("plan").and_then(|p| p.as_str()).unwrap_or("");
            let first = (plan.lines())
                .map(|line| line.trim_start_matches('#').trim())
                .find(|line| !line.is_empty());
            let text = first.unwrap_or("Read the plan in its chat.").to_owned();
            open(false, "wants its plan approved", text)
        }
        Request::Approval {
            tool,
            input,
            subagent,
            ..
        } => {
            let title = super::rows::tool_title(tool);
            let (verb, text) = dock::approval_text(tool, input, dirs);
            let mut wants = match (tool.as_str(), verb) {
                ("Bash", _) => "wants to run a command".to_owned(),
                ("Edit", _) => "wants to change a file".to_owned(),
                ("Write", _) => "wants to write a file".to_owned(),
                ("WebFetch", _) => "wants to fetch a page".to_owned(),
                (_, dock::GENERIC_VERB) => format!("wants to use {title}"),
                _ => "wants to edit files".to_owned(),
            };
            if subagent.is_some() {
                wants.push_str(" in a subagent");
            }
            let (shell, text) = text.unwrap_or((false, title));
            Body {
                question: false,
                wants,
                text: Text::Command { shell, text },
                answerable: true,
                unsupported: false,
            }
        }
        Request::Question { questions } => {
            let text = match questions.as_slice() {
                [one] => super::asked::Asked::of(&one.question).heading,
                [first, rest @ ..] => format!(
                    "{} (+{} more)",
                    super::asked::Asked::of(&first.question).heading,
                    rest.len()
                ),
                [] => "Read the question in its chat.".to_owned(),
            };
            open(true, "asks", text)
        }
        Request::Interactive {} => open(
            true,
            "has a private request",
            "Answer it in its chat.".to_owned(),
        ),
        Request::Unsupported { subtype, .. } => Body {
            unsupported: true,
            ..open(
                true,
                "asked something Chasm can't show",
                format!("{subtype} request"),
            )
        },
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
