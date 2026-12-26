//! What the user asks of chasmd, and what is on its way.
//!
//! [`Actions`] is an app global. It outlives the views that start actions,
//! so a draft save, a send or an approval still settles after its session
//! is switched away from. It holds each session's [`DraftMachine`], the
//! [`Prompts`] sent but not yet in the transcript, and the actions in
//! flight with what they are about, so views can disable what is already
//! being done. Results come from the hub's [`Acked`] events. It also
//! holds the sidebar's [`FocusActions`]: snoozes and archives, which wait
//! for a session's draft to be saved, and their undo.

pub mod draft;
pub mod focus;
pub mod prompts;
pub mod worktree;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chasm_model::{
    ActionId, Attachment, MAX_ATTACHMENTS, OpenRequest, RequestId, SessionId, TaskId, TurnId,
};
use chasm_protocol::{ActResult, Action, Draft, SendMode};
use gpui::{App, AppContext as _, Context, Entity, Global, Task, Window};

use crate::chat::attachments;
use crate::sync::{Acked, SyncHub};
use draft::{DraftMachine, Effect, Goes, Readiness, describe};
use focus::{FocusActions, FocusOp, Undo};
use prompts::Prompts;

/// How long closing the window waits for drafts to be saved.
const CLOSE_WAIT: Duration = Duration::from_secs(3);

/// What an action in flight is about.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Busy {
    Request(SessionId, RequestId),
    Interrupt(SessionId),
    Stop(SessionId, TaskId),
    /// A Resend or Discard of an outbox row.
    Outbox(SessionId, String),
    /// A Resend, whose prompt shows until it is queued.
    Resend(SessionId, String),
    Seen(SessionId),
    /// An Edit, Send now or Remove of a queued prompt, by its `Send`.
    Queued(SessionId, ActionId),
    /// An undo of a rewind.
    Rewind(SessionId),
    /// Review comments sent as a prompt ([`Actions::send_text`]).
    Comments(SessionId),
    /// A browser page's note sent as a prompt.
    BrowserNote(SessionId),
    /// An answer sent as a prompt, independent of the composer's draft.
    AsyncAnswer(SessionId, String),
    /// A Restore or Delete of a stashed draft, by the action that stashed
    /// it.
    Stashed(SessionId, ActionId),
    /// A change to the session's goal.
    Goal(SessionId),
    /// A side chat of the session asked for, on its way.
    SideChat(SessionId),
    /// A change to one of the session's watches.
    Watch(SessionId, chasm_protocol::WatchId),
}

impl Busy {
    fn session(&self) -> SessionId {
        match self {
            Self::BrowserNote(s) => *s,
            Self::Request(s, _)
            | Self::Interrupt(s)
            | Self::Stop(s, _)
            | Self::Outbox(s, _)
            | Self::Resend(s, _)
            | Self::Seen(s)
            | Self::Queued(s, _)
            | Self::Rewind(s)
            | Self::Comments(s)
            | Self::AsyncAnswer(s, _)
            | Self::Stashed(s, _)
            | Self::Goal(s)
            | Self::SideChat(s)
            | Self::Watch(s, _) => *s,
        }
    }
}

/// What a chat shows of one session's actions: a change to [`Actions`]
/// that leaves this as it was doesn't change the chat.
#[derive(Debug, PartialEq)]
pub struct ChatShown {
    text: Option<String>,
    attachments: Vec<Attachment>,
    importing: bool,
    sending: bool,
    conflict: Option<Draft>,
    error: Option<String>,
    notice: Option<String>,
    /// In order, without marking the session seen, which no chat shows.
    pub busy: Vec<Busy>,
    pub prompts: Vec<prompts::Pending>,
}

pub struct Actions {
    hub: Entity<SyncHub>,
    drafts: HashMap<SessionId, DraftMachine>,
    pub prompts: Prompts,
    busy: HashMap<ActionId, Busy>,
    /// Requests chasmd took an answer to, by session, until their
    /// sessions' `Live` closes them: answered, they are not answered
    /// again.
    answered: HashSet<(SessionId, RequestId)>,
    /// Requests whose latest reply chasmd refused.
    refused: HashSet<(SessionId, RequestId)>,
    /// Why the session's last action failed, until its next one.
    notices: HashMap<SessionId, String>,
    /// The latest turn marked seen, being marked or refused.
    seen: HashMap<SessionId, TurnId>,
    /// Saves the next draft that is due.
    timer: Option<Task<()>>,
    /// The window is closing once drafts are saved.
    closing: bool,
    /// While the window closes, the `DiscardUntouched` sent, until its
    /// result is in (`Some(None)`).
    discarding: Option<Option<ActionId>>,
    /// Why closing was held for drafts chasmd may not have; closing again
    /// discards them.
    close_held: Option<String>,
    focus: FocusActions,
    /// Ends the undo offer when its time is up.
    undo_timer: Option<Task<()>>,
    imports: HashMap<SessionId, Imports>,
    /// By session, the request its user has had time to read, which a
    /// draft begun now answers.
    answerable: HashMap<SessionId, RequestId>,
    /// The sessions with a draft, or one on its way in, and the request
    /// each was begun to answer.
    begun: HashMap<SessionId, Option<RequestId>>,
    launches: HashMap<ActionId, worktree::Launch>,
    /// Sessions to archive once their emptied draft is saved.
    archive_when_saved: HashSet<SessionId>,
    /// By the `StopPrompt` sent, the session and the prompt it stops.
    stopping_prompts: HashMap<ActionId, (SessionId, ActionId)>,
    /// Prompts on their way whose turn chasmd interrupts as soon as it
    /// starts, by session.
    stopped_prompts: HashSet<(SessionId, ActionId)>,
}

/// A session's pastes and drops being read into the attachment store,
/// each added to the draft in the order it came once those before it are.
#[derive(Default)]
struct Imports {
    next: u64,
    /// By intake, what each made once it's done.
    slots: std::collections::BTreeMap<u64, Option<Vec<Result<Attachment, String>>>>,
}

struct GlobalActions(Entity<Actions>);

impl Global for GlobalActions {}

impl Actions {
    pub fn init(cx: &mut App) {
        let hub = SyncHub::global(cx);
        let actions = cx.new(|cx| {
            cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
                this.acked(acked, cx)
            })
            .detach();
            // Reconnected: save what was typed meanwhile.
            cx.observe(&hub, |this, _, cx| this.poll(cx)).detach();
            Self {
                hub: hub.clone(),
                drafts: HashMap::new(),
                prompts: Prompts::default(),
                busy: HashMap::new(),
                answered: HashSet::new(),
                refused: HashSet::new(),
                notices: HashMap::new(),
                seen: HashMap::new(),
                timer: None,
                closing: false,
                discarding: None,
                close_held: None,
                focus: FocusActions::default(),
                undo_timer: None,
                imports: HashMap::new(),
                answerable: HashMap::new(),
                begun: HashMap::new(),
                launches: HashMap::new(),
                archive_when_saved: HashSet::new(),
                stopping_prompts: HashMap::new(),
                stopped_prompts: HashSet::new(),
            }
        });
        cx.set_global(GlobalActions(actions));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalActions>().0.clone()
    }

    /// The app global, where there is one.
    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalActions>().map(|g| g.0.clone())
    }

    fn can_act(&self, cx: &App) -> bool {
        self.hub.read(cx).state().can_act()
    }

    fn connected(&self, cx: &App) -> bool {
        self.hub.read(cx).state().connected()
    }

    pub fn draft(&self, session: SessionId) -> Option<&DraftMachine> {
        self.drafts.get(&session)
    }

    /// The sessions whose draft is being sent.
    pub fn sending(&self) -> impl Iterator<Item = SessionId> + '_ {
        self.drafts
            .iter()
            .filter(|(_, d)| d.sending())
            .map(|(s, _)| *s)
    }

    fn machine(&mut self, session: SessionId) -> &mut DraftMachine {
        self.drafts
            .entry(session)
            .or_insert_with(|| DraftMachine::new(session))
    }

    /// What a chat of `session` shows of the actions.
    pub fn chat_shown(&self, session: SessionId) -> ChatShown {
        let draft = self.drafts.get(&session);
        let mut busy: Vec<Busy> = (self.busy.values())
            .filter(|b| b.session() == session && !matches!(b, Busy::Seen(_)))
            .cloned()
            .collect();
        busy.sort_unstable();
        ChatShown {
            text: draft.map(|d| d.text().to_owned()),
            attachments: draft.map(|d| d.attachments().to_vec()).unwrap_or_default(),
            importing: self.importing(session),
            sending: draft.is_some_and(DraftMachine::sending),
            conflict: draft.and_then(|d| d.conflict().cloned()),
            error: draft.and_then(|d| d.error().map(str::to_owned)),
            notice: self.notice(session).map(str::to_owned),
            busy,
            prompts: self.prompts.all(session).cloned().collect(),
        }
    }

    pub fn notice(&self, session: SessionId) -> Option<&str> {
        self.notices.get(&session).map(String::as_str)
    }

    /// Shows `text` as the session's notice, in place of any other.
    pub fn set_notice(&mut self, session: SessionId, text: String, cx: &mut Context<Self>) {
        self.notices.insert(session, text);
        cx.notify();
    }

    /// Dismisses the session's notice, or retries its failed draft save.
    pub fn dismiss_notice(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if self.notices.remove(&session).is_none()
            && let Some(m) = self.drafts.get_mut(&session)
        {
            m.retry(Instant::now());
            self.poll(cx);
        }
        cx.notify();
    }

    /// Whether an action about `what` is in flight.
    pub fn is_busy(&self, what: &Busy) -> bool {
        self.busy.values().any(|b| b == what)
    }

    /// Whether an action answering a request of the session is in flight,
    /// or chasmd took one and the request is still open.
    pub fn request_busy(&self, session: SessionId, request: &RequestId) -> bool {
        self.is_busy(&Busy::Request(session, request.clone()))
            || self.answered.contains(&(session, request.clone()))
    }

    /// Whether chasmd refused the latest reply to `request`.
    pub fn reply_refused(&self, session: SessionId, request: &RequestId) -> bool {
        self.refused.contains(&(session, request.clone()))
    }

    /// Keeps `text` and `attachments` that were typed for something other
    /// than a prompt and not sent: as the session's draft if `compose` and
    /// it has none, else as a stashed draft.
    pub fn give_back(
        &mut self,
        session: SessionId,
        text: String,
        attachments: Vec<Attachment>,
        compose: bool,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() && attachments.is_empty() {
            return;
        }
        let blank = self.draft(session).is_none_or(DraftMachine::is_blank);
        if compose && blank && !self.importing(session) {
            self.begin_draft(session, None);
            self.edited(session, &text, cx);
            self.set_attachments(session, attachments, cx);
            self.flush(session, cx);
            return;
        }
        let action = Action::StashDraft {
            session,
            text,
            attachments,
            consumes_draft_rev: None,
        };
        self.hub.update(cx, |hub, _| hub.act(action));
        cx.notify();
    }

    /// Forgets the answers taken to requests of `session` not in `open`.
    pub fn closed_requests(&mut self, session: SessionId, open: &[OpenRequest]) {
        self.answered
            .retain(|(s, id)| *s != session || open.iter().any(|r| r.id == *id));
    }

    /// Has a draft of `session` begun from now on answer `request`.
    pub fn set_answerable(&mut self, session: SessionId, request: Option<RequestId>) {
        match request {
            Some(request) => self.answerable.insert(session, request),
            None => self.answerable.remove(&session),
        };
    }

    /// The request the session's draft was begun to answer; without a
    /// draft, the one a draft begun now would answer. One that comes while
    /// a draft is being written isn't that draft's to answer, nor is any
    /// for a draft the user didn't begin here.
    pub fn draft_answers(&self, session: SessionId) -> Option<&RequestId> {
        match self.begun.get(&session) {
            Some(request) => request.as_ref(),
            None => self.answerable.get(&session),
        }
    }

    /// Has the draft about to be put in the empty composer answer
    /// `request`, whatever is answerable now. A draft there keeps its own.
    pub fn begin_draft(&mut self, session: SessionId, request: Option<RequestId>) {
        self.begun.entry(session).or_insert(request);
    }

    fn has_draft(&self, session: SessionId) -> bool {
        self.importing(session) || self.draft(session).is_some_and(|d| !d.is_blank())
    }

    /// Notes that the user changed the session's draft.
    fn draft_typed(&mut self, session: SessionId) {
        if self.has_draft(session) {
            let request = self.answerable.get(&session).cloned();
            self.begin_draft(session, request);
        }
    }

    /// Forgets the drafts that are gone. One that came from elsewhere, such
    /// as chasmd or a refused send, answers nothing.
    fn sweep_begun(&mut self) {
        let mut begun = std::mem::take(&mut self.begun);
        begun.retain(|session, _| self.has_draft(*session));
        let drafts = (self.drafts.iter()).filter(|(_, d)| !d.is_blank());
        for session in drafts.map(|(s, _)| s).chain(self.imports.keys()) {
            begun.entry(*session).or_insert(None);
        }
        self.begun = begun;
    }

    pub fn edited(&mut self, session: SessionId, text: &str, cx: &mut Context<Self>) {
        self.machine(session).edited(text, Instant::now());
        self.draft_typed(session);
        // A changed draft wasn't the one closing was confirmed for.
        self.close_held = None;
        self.poll(cx);
        cx.notify();
    }

    /// The user changed the attachments of the session's draft.
    pub fn set_attachments(
        &mut self,
        session: SessionId,
        attachments: Vec<Attachment>,
        cx: &mut Context<Self>,
    ) {
        self.machine(session)
            .set_attachments(attachments, Instant::now());
        self.draft_typed(session);
        self.close_held = None;
        self.poll(cx);
        cx.notify();
    }

    /// Moves those of `moving` still in the draft of `from` to the end of
    /// `to`'s, or leaves them all where they are, saying so, when they are
    /// more than it takes.
    pub fn move_attachments(
        &mut self,
        from: SessionId,
        to: SessionId,
        moving: &[Attachment],
        cx: &mut Context<Self>,
    ) {
        let list = |a: &Self, session| {
            (a.draft(session))
                .map(|d| d.attachments().to_vec())
                .unwrap_or_default()
        };
        let (moved, left): (Vec<_>, Vec<_>) =
            (list(self, from).into_iter()).partition(|a| moving.contains(a));
        if moved.is_empty() {
            return;
        }
        let mut joined = list(self, to);
        joined.extend(moved);
        if joined.len() > MAX_ATTACHMENTS {
            let text = format!("a prompt takes at most {MAX_ATTACHMENTS} attachments");
            self.set_notice(from, format!("Couldn't move the attachments: {text}"), cx);
            return;
        }
        self.set_attachments(to, joined, cx);
        self.set_attachments(from, left, cx);
    }

    /// Reads `files` into the attachment store off the main thread, then
    /// adds them to the session's draft after what earlier intakes add.
    pub fn import(
        &mut self,
        session: SessionId,
        files: Vec<attachments::Pending>,
        cx: &mut Context<Self>,
    ) {
        let Some(paths) = attachments::paths(cx) else {
            return;
        };
        let task = cx.background_spawn(async move {
            files
                .into_iter()
                .map(|f| attachments::import(&paths, f))
                .collect::<Vec<_>>()
        });
        self.queue_import(session, task, cx);
    }

    /// Reserve the draft's place for an import, including a markup render.
    pub(crate) fn queue_import(
        &mut self,
        session: SessionId,
        task: Task<Vec<Result<Attachment, String>>>,
        cx: &mut Context<Self>,
    ) {
        let imports = self.imports.entry(session).or_default();
        let seq = imports.next;
        imports.next += 1;
        imports.slots.insert(seq, None);
        self.draft_typed(session);
        cx.spawn(async move |this, cx| {
            let made = task.await;
            this.update(cx, |this, cx| this.imported(session, seq, made, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn imported(
        &mut self,
        session: SessionId,
        seq: u64,
        made: Vec<Result<Attachment, String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(imports) = self.imports.get_mut(&session) else {
            return;
        };
        imports.slots.insert(seq, Some(made));
        let mut ready = Vec::new();
        while let Some(entry) = imports.slots.first_entry() {
            if entry.get().is_none() {
                break;
            }
            ready.extend(entry.remove().into_iter().flatten());
        }
        if imports.slots.is_empty() {
            self.imports.remove(&session);
        }
        if ready.is_empty() {
            self.sweep_begun();
            cx.notify();
            return;
        }
        let mut list = self
            .drafts
            .get(&session)
            .map(|d| d.attachments().to_vec())
            .unwrap_or_default();
        let mut failed = Vec::new();
        for result in ready {
            match result {
                Ok(_) if list.len() >= MAX_ATTACHMENTS => failed.push(format!(
                    "a prompt takes at most {MAX_ATTACHMENTS} attachments"
                )),
                Ok(a) => list.push(a),
                Err(e) => failed.push(e),
            }
        }
        failed.dedup();
        self.set_attachments(session, list, cx);
        if !failed.is_empty() {
            self.notices.insert(
                session,
                format!("Couldn't attach that: {}", failed.join("; ")),
            );
        }
        cx.notify();
    }

    /// Whether pastes or drops into the session are still being read.
    pub fn importing(&self, session: SessionId) -> bool {
        self.imports.contains_key(&session)
    }

    /// Makes the session's draft wait on an import that never ends.
    #[cfg(test)]
    pub fn hold_import(&mut self, session: SessionId) {
        let imports = self.imports.entry(session).or_default();
        imports.slots.insert(imports.next, None);
        imports.next += 1;
    }

    /// Whether chasmd has the session's draft as the composer shows it,
    /// with what pastes or drops into it are still reading.
    pub fn readiness(&self, session: SessionId) -> Readiness {
        if self.importing(session) {
            return Readiness::Waiting;
        }
        (self.drafts.get(&session)).map_or(Readiness::Ready, DraftMachine::readiness)
    }

    /// The draft `Live` published for the session.
    pub fn live_draft(&mut self, session: SessionId, draft: &Draft, cx: &mut Context<Self>) {
        let shown = |a: &Self| {
            (a.drafts.get(&session)).map(|m| {
                (
                    m.text().to_owned(),
                    m.attachments().to_vec(),
                    m.conflict().cloned(),
                )
            })
        };
        let before = shown(self);
        self.machine(session).live(draft);
        if before != shown(self) {
            cx.notify();
        }
        self.poll(cx);
    }

    /// Saves the session's edits now rather than after the delay.
    pub fn flush(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if let Some(m) = self.drafts.get_mut(&session) {
            m.flush(Instant::now());
        }
        self.poll(cx);
    }

    fn flush_all(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        for m in self.drafts.values_mut() {
            m.flush(now);
        }
        self.poll(cx);
    }

    pub fn keep_mine(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.machine(session).keep_mine(Instant::now());
        // A changed draft wasn't the one closing was confirmed for.
        self.close_held = None;
        self.poll(cx);
        cx.notify();
    }

    pub fn take_theirs(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.machine(session).take_theirs();
        // A changed draft wasn't the one closing was confirmed for.
        self.close_held = None;
        cx.notify();
    }

    /// Sends the session's composer text. Returns whether it went.
    pub fn send(&mut self, session: SessionId, mode: SendMode, cx: &mut Context<Self>) -> bool {
        self.give_up_draft(session, Goes::Prompt(mode), cx)
    }

    pub fn compact(&mut self, session: SessionId, cx: &mut Context<Self>) -> bool {
        self.give_up_draft(session, Goes::Compact, cx)
    }

    /// Stashes the session's composer text and clears the composer.
    /// Returns whether it went.
    pub fn stash(&mut self, session: SessionId, cx: &mut Context<Self>) -> bool {
        if self.draft(session).is_none_or(DraftMachine::is_blank) {
            let notice = match crate::keymap::composer_shortcut("stash-draft", cx) {
                Some(key) => format!("Nothing to stash: {key} sets aside what you are typing."),
                None => "Nothing to stash.".to_owned(),
            };
            self.notices.insert(session, notice);
            cx.notify();
            return false;
        }
        self.give_up_draft(session, Goes::Stash, cx)
    }

    /// Takes the stashed draft `stash` back into the composer, stashing
    /// what it holds in its place. Waits for the composer's edits to be
    /// saved, as the swap names the draft's revision; whether it can go
    /// now.
    pub fn restore_stashed(
        &mut self,
        session: SessionId,
        stash: ActionId,
        cx: &mut Context<Self>,
    ) -> bool {
        let base_rev = match self.readiness(session) {
            Readiness::Ready => self.draft(session).and_then(DraftMachine::base),
            Readiness::Waiting => {
                self.machine(session).flush(Instant::now());
                self.poll(cx);
                None
            }
            Readiness::Blocked(why) => {
                self.notices
                    .insert(session, format!("Can't restore a stashed draft: {why}."));
                cx.notify();
                return false;
            }
        };
        let Some(base_rev) = base_rev else {
            self.notices.insert(
                session,
                "The draft is still being saved; restore again in a moment.".into(),
            );
            cx.notify();
            return false;
        };
        let action = Action::RestoreStashed {
            session,
            stash,
            base_rev,
        };
        self.act(Busy::Stashed(session, stash), action, cx)
            .is_some()
    }

    /// Hands the session's composer text to `goes`, clearing the composer.
    fn give_up_draft(&mut self, session: SessionId, goes: Goes, cx: &mut Context<Self>) -> bool {
        if !self.can_act(cx) {
            return false;
        }
        // Not without what is still being attached.
        if self.importing(session) {
            return false;
        }
        let Some((captured, effect)) = self
            .machine(session)
            .send(goes, &mut chasm_client::new_action_id)
        else {
            return false;
        };
        self.sweep_begun();
        self.notices.remove(&session);
        if let Goes::Prompt(mode) = captured.goes {
            self.prompts.add(
                session,
                captured.id,
                captured.text,
                captured.attachments,
                mode,
            );
        }
        if let Some(effect) = effect {
            self.apply(session, effect, cx);
        }
        cx.notify();
        true
    }

    pub fn focus(&self) -> &FocusActions {
        &self.focus
    }

    /// Snoozes, wakes, archives or restores the session, `title` naming it
    /// in a notice. A snooze or archive saves its draft first. It waits
    /// until the app can act, as while a chat loads.
    pub fn focus_act(
        &mut self,
        session: SessionId,
        title: String,
        op: FocusOp,
        cx: &mut Context<Self>,
    ) {
        if self.connected(cx) && self.focus.start(session, title, op) {
            self.poll(cx);
        }
        cx.notify();
    }

    /// Asks for `op` on each session as one batch, which one undo undoes;
    /// see [`FocusActions::group`].
    pub fn focus_group(
        &mut self,
        sessions: Vec<(SessionId, String)>,
        op: FocusOp,
        cx: &mut Context<Self>,
    ) {
        if self.connected(cx) {
            self.focus.group(sessions, op);
            self.poll(cx);
            cx.notify();
        }
    }

    /// Undoes the snooze or archive the toast offers, while it offers
    /// `undo`.
    pub fn undo(&mut self, undo: Undo, cx: &mut Context<Self>) {
        if self.can_act(cx) && self.focus.undo(undo, Instant::now()) {
            self.poll(cx);
        }
        cx.notify();
    }

    pub fn dismiss_undo(&mut self, undo: Undo, cx: &mut Context<Self>) {
        self.focus.dismiss_undo(undo);
        cx.notify();
    }

    pub fn dismiss_focus_notice(&mut self, cx: &mut Context<Self>) {
        self.focus.dismiss_notice();
        cx.notify();
    }

    /// Sends the focus actions that are ready, cancelling those that can't
    /// go.
    fn advance_focus(&mut self, cx: &mut Context<Self>) {
        let (connected, can_act) = (self.connected(cx), self.can_act(cx));
        let hub = self.hub.clone();
        let readiness: Vec<_> = (self.focus.waiting())
            .map(|s| (s, self.readiness(s)))
            .collect();
        let before = self.focus.undo_offer().map(|o| o.expires);
        let changed = self.focus.advance(
            connected,
            can_act,
            |s| (readiness.iter().find(|(r, _)| *r == s)).map_or(Readiness::Ready, |(_, r)| *r),
            &mut |action| hub.update(cx, |hub, _| hub.act(action)),
        );
        if before != self.focus.undo_offer().map(|o| o.expires) {
            self.arm_undo(cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// Ends the undo offer once its time is up.
    fn arm_undo(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.focus.undo_offer().map(|o| o.expires) else {
            self.undo_timer = None;
            return;
        };
        self.undo_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(at.saturating_duration_since(Instant::now()))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.focus.expire(Instant::now());
                cx.notify();
            });
        }));
    }

    /// Submits an action about `what`, unless one about it is in flight or
    /// chasmd can't take actions now.
    pub fn act(&mut self, what: Busy, action: Action, cx: &mut Context<Self>) -> Option<ActionId> {
        if !self.can_act(cx) || self.is_busy(&what) {
            return None;
        }
        self.notices.remove(&what.session());
        // Taken out of the queue, it isn't on its way any more.
        if let Action::RemoveQueued { session, prompt }
        | Action::EditQueued {
            session, prompt, ..
        } = &action
        {
            self.prompts.remove(*session, *prompt);
        }
        if let Busy::Request(session, request) = &what {
            self.refused.remove(&(*session, request.clone()));
        }
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.busy.insert(id, what);
        cx.notify();
        Some(id)
    }

    /// Stops the turn the prompt `prompt` is on its way to start, before it
    /// starts. A prompt chasmd hadn't written goes back into the draft, and
    /// is no longer on its way.
    pub fn stop_prompt(&mut self, session: SessionId, prompt: ActionId, cx: &mut Context<Self>) {
        let action = Action::StopPrompt { session, prompt };
        if let Some(id) = self.act(Busy::Interrupt(session), action, cx) {
            self.stopping_prompts.insert(id, (session, prompt));
        }
    }

    /// Whether chasmd stops the turn the prompt `prompt` is on its way to
    /// start as soon as that turn starts.
    pub fn prompt_stopped(&self, session: SessionId, prompt: ActionId) -> bool {
        self.stopped_prompts.contains(&(session, prompt))
    }

    /// Sends `text` to `session` as a prompt of its own, queued while a
    /// turn runs, leaving the composer's draft as it is. `None` if it
    /// can't be sent now, or one is on its way.
    pub fn send_text(
        &mut self,
        session: SessionId,
        text: String,
        cx: &mut Context<Self>,
    ) -> Option<ActionId> {
        self.send_prompt(
            Busy::Comments(session),
            text,
            Vec::new(),
            SendMode::Queue,
            cx,
        )
    }

    pub fn send_prompt(
        &mut self,
        what: Busy,
        text: String,
        attachments: Vec<Attachment>,
        mode: SendMode,
        cx: &mut Context<Self>,
    ) -> Option<ActionId> {
        let session = what.session();
        let action = Action::Send {
            session,
            text: text.clone(),
            attachments: attachments.clone(),
            mode,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        };
        let id = self.act(what, action, cx)?;
        self.prompts.add(session, id, text, attachments, mode);
        Some(id)
    }

    /// Sends the uncertain prompt `intent_id`, of `text` and
    /// `attachments`, again as a new prompt.
    pub fn resend(
        &mut self,
        session: SessionId,
        intent_id: String,
        text: String,
        attachments: Vec<Attachment>,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy(&Busy::Outbox(session, intent_id.clone())) {
            return;
        }
        let what = Busy::Resend(session, intent_id.clone());
        if let Some(id) = self.act(what, Action::Resend { session, intent_id }, cx) {
            // Queued under the Resend's ID.
            self.prompts
                .add(session, id, text, attachments, SendMode::Queue);
        }
    }

    /// Moves the queued prompt `prompt` into the session's draft, after the
    /// draft's text. Waits for the composer's edits to be saved, as the
    /// move names the draft's revision; whether it can go now.
    pub fn edit_queued(
        &mut self,
        session: SessionId,
        prompt: ActionId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(base_rev) = self.draft(session).and_then(DraftMachine::base) else {
            self.notices.insert(
                session,
                "The draft is still being saved; edit again in a moment.".into(),
            );
            cx.notify();
            return false;
        };
        let action = Action::EditQueued {
            session,
            prompt,
            base_rev,
        };
        self.act(Busy::Queued(session, prompt), action, cx)
            .is_some()
    }

    /// Lets [`Self::mark_seen`] mark a turn it marked before again: the
    /// session is selected anew, after it may have been marked unread.
    /// While it stays selected, a turn marked unread isn't marked seen
    /// again.
    pub fn rearm_seen(&mut self, session: SessionId) {
        self.seen.remove(&session);
    }

    /// Marks the session seen up to `turn`, once per selection and turn.
    pub fn mark_seen(&mut self, session: SessionId, turn: TurnId, cx: &mut Context<Self>) {
        if self.seen.get(&session).is_some_and(|t| *t >= turn) || !self.can_act(cx) {
            return;
        }
        self.seen.insert(session, turn);
        let id = self.hub.update(cx, |hub, _| {
            hub.act(Action::MarkSeen {
                session,
                turn: Some(turn),
            })
        });
        self.busy.insert(id, Busy::Seen(session));
    }

    fn apply(&mut self, session: SessionId, effect: Effect, cx: &mut Context<Self>) {
        match effect {
            Effect::Act(id, action) => self.hub.update(cx, |hub, _| hub.act_with_id(id, action)),
            Effect::SendRejected { id, reason, goes } => {
                self.prompts.remove(session, id);
                let not = match goes {
                    Goes::Prompt(_) => "Not sent",
                    Goes::Compact => "Couldn't compact",
                    Goes::Stash => "Not stashed",
                };
                self.notices.insert(
                    session,
                    format!(
                        "{not}: {}. The text is back in the composer.",
                        describe(&reason)
                    ),
                );
            }
        }
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        self.finish_launch(acked.id, Some(&acked.result), cx);
        if let Some(sent) = self.discarding.as_mut().filter(|d| **d == Some(acked.id)) {
            *sent = None;
            return;
        }
        let now = Instant::now();
        let offer = self.focus.undo_offer().map(|o| (o.token(), o.expires));
        if self.focus.acked(acked.id, &acked.result, now) {
            if self.focus.undo_offer().map(|o| (o.token(), o.expires)) != offer {
                self.arm_undo(cx);
            }
            self.poll(cx);
            cx.notify();
            return;
        }
        let owner = self
            .drafts
            .iter_mut()
            .map(|(s, m)| (*s, m.acked(acked.id, &acked.result, now)))
            .find(|(_, effects)| !effects.is_empty());
        if let Some((session, effects)) = owner {
            for effect in effects {
                self.apply(session, effect, cx);
            }
        }
        if matches!(acked.result, ActResult::Done { .. }) {
            self.prompts.taken(acked.id);
        }
        if let Some((session, prompt)) = self.stopping_prompts.remove(&acked.id)
            && let ActResult::Done { draft_rev, .. } = acked.result
        {
            if draft_rev.is_some() {
                self.prompts.remove(session, prompt);
            } else {
                self.stopped_prompts.insert((session, prompt));
            }
            let prompts = &self.prompts;
            self.stopped_prompts
                .retain(|(s, p)| prompts.all(*s).any(|pending| pending.id == *p));
        }
        let what = self.busy.remove(&acked.id);
        if let Some(Busy::Request(session, request)) = &what
            && let ActResult::Done { .. } = acked.result
        {
            self.answered.insert((*session, request.clone()));
        }
        if let Some(what) = what
            && let ActResult::Rejected { reason } = &acked.result
        {
            match what {
                // Not tried again for this turn: the view asks on every
                // render, so trying again would repeat the rejection at
                // once. The session's next turn is marked as usual.
                Busy::Seen(_) => {}
                what => {
                    self.prompts.remove(what.session(), acked.id);
                    if let Busy::Request(session, request) = &what {
                        self.refused.insert((*session, request.clone()));
                    }
                    self.notices
                        .insert(what.session(), capitalized(&describe(reason)));
                }
            }
        }
        if self.unsaved() == 0 {
            self.close_held = None;
        }
        self.poll(cx);
        cx.notify();
    }

    /// Saves the drafts that are due, and arms the timer for the next.
    fn poll(&mut self, cx: &mut Context<Self>) {
        self.sweep_begun();
        let ready = self.connected(cx);
        let now = Instant::now();
        // A snooze or archive doesn't wait out the save delay.
        for session in self.focus.waiting().collect::<Vec<_>>() {
            if let Some(m) = self.drafts.get_mut(&session) {
                m.flush(now);
            }
        }
        let mut effects = Vec::new();
        for (session, m) in &mut self.drafts {
            if let Some(effect) = m.poll(now, ready, &mut chasm_client::new_action_id) {
                effects.push((*session, effect));
            }
        }
        for (session, effect) in effects {
            self.apply(session, effect, cx);
        }
        self.advance_focus(cx);
        self.archive_saved(cx);
        let next = self.drafts.values().filter_map(DraftMachine::due).min();
        self.timer = next.filter(|_| ready).map(|at| {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(at.saturating_duration_since(Instant::now()))
                    .await;
                let _ = this.update(cx, |this, cx| this.poll(cx));
            })
        });
    }

    fn settled(&self) -> bool {
        self.drafts.values().all(DraftMachine::settled)
    }

    /// How many sessions have drafts chasmd may not have.
    fn unsaved(&self) -> usize {
        self.drafts.values().filter(|m| m.unsaved()).count()
    }

    /// Why closing the window was held, until the drafts are saved.
    pub fn close_held(&self) -> Option<&str> {
        self.close_held.as_deref()
    }

    /// Whether the window may close now. Drafts chasmd may not have hold it
    /// once, with a notice; closing again discards them.
    fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        let unsaved = self.unsaved();
        if unsaved == 0 || self.close_held.is_some() {
            return true;
        }
        let drafts = match unsaved {
            1 => "A draft isn't".to_owned(),
            n => format!("{n} drafts aren't"),
        };
        let why = if self.connected(cx) {
            "saved yet"
        } else {
            "saved: chasmd is unreachable"
        };
        self.close_held = Some(format!(
            "{drafts} {why}. Close again to discard, or wait for chasmd."
        ));
        cx.notify();
        false
    }

    /// What chasmd may not have, for the next process to take up with
    /// [`Self::restore`]: the drafts with edits, and the actions it hasn't
    /// acknowledged. Blank tabs being discarded belong to a window closing.
    pub fn to_keep(&self, cx: &App) -> (Vec<DraftMachine>, Vec<(ActionId, serde_json::Value)>) {
        let drafts = (self.drafts.values().filter(|m| m.unsaved())).cloned();
        let acts = (self.hub.read(cx).pending().into_iter())
            .filter(|(_, action)| !matches!(action, Action::DiscardUntouched {}))
            .filter_map(|(id, action)| Some((id, serde_json::to_value(action).ok()?)));
        (drafts.collect(), acts.collect())
    }

    /// Takes up what [`Self::to_keep`] gave in an earlier process. The
    /// actions go again under their IDs, so chasmd does each once.
    pub fn restore(
        &mut self,
        drafts: Vec<DraftMachine>,
        acts: Vec<(ActionId, Action)>,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let of_drafts: HashSet<ActionId> =
            (drafts.iter().filter_map(DraftMachine::in_flight)).collect();
        for mut draft in drafts {
            draft.resume(|id| acts.iter().any(|(act, _)| *act == id), now);
            let session = draft.session();
            if let Some((sent, mode)) = draft.prompt_on_its_way() {
                let (text, attachments) = (sent.text.clone(), sent.attachments.clone());
                self.prompts.add(session, sent.id, text, attachments, mode);
            }
            self.drafts.insert(session, draft);
        }
        for (id, action) in acts {
            if let Action::Send {
                session,
                text,
                attachments,
                mode,
                ..
            } = &action
                && !of_drafts.contains(&id)
            {
                self.prompts
                    .add(*session, id, text.clone(), attachments.clone(), *mode);
                self.busy.insert(id, Busy::Comments(*session));
            }
            self.hub.update(cx, |hub, _| hub.act_with_id(id, action));
        }
        self.poll(cx);
        cx.notify();
    }

    /// Drops the draft of a session that is gone.
    pub fn forget(&mut self, session: SessionId) {
        self.drafts.remove(&session);
        self.begun.remove(&session);
        self.answerable.remove(&session);
    }

    /// Whether pastes or drops into any composer are still being read.
    pub fn any_importing(&self) -> bool {
        !self.imports.is_empty()
    }

    /// Saves every draft now, as closing the window does, and resolves to
    /// how many sessions still have edits chasmd may not have once they are
    /// saved or [`CLOSE_WAIT`] passes: at once if chasmd isn't connected.
    pub fn save_drafts(&mut self, cx: &mut Context<Self>) -> Task<usize> {
        self.flush_all(cx);
        if !self.connected(cx) {
            return Task::ready(self.unsaved());
        }
        cx.spawn(async move |this, cx| {
            let deadline = Instant::now() + CLOSE_WAIT;
            loop {
                // Settled with edits left: a conflict or a failed save
                // waits on the user.
                let settled = this
                    .update(cx, |this, _| {
                        (this.settled() && this.imports.is_empty()).then(|| this.unsaved())
                    })
                    .unwrap_or(Some(0));
                if let Some(unsaved) = settled {
                    return unsaved;
                }
                if Instant::now() >= deadline {
                    return this.read_with(cx, |this, _| this.unsaved()).unwrap_or(0);
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            }
        })
    }

    /// Where closing the window stands; whether it is done waiting. Once
    /// the drafts are saved, chasmd discards the blank tabs they don't keep
    /// (`DiscardUntouched`), as closing each would; the window goes once
    /// that is done.
    fn close_step(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.connected(cx) {
            return true;
        }
        let settled = self.settled() && self.imports.is_empty();
        match self.discarding {
            Some(Some(_)) => false,
            Some(None) => true,
            // A draft chasmd may not have holds the window; nothing goes.
            None if settled && self.unsaved() > 0 && self.close_held.is_none() => true,
            // Closing again discards what isn't saved.
            None if settled || self.close_held.is_some() => {
                let id = (self.hub).update(cx, |hub, _| hub.act(Action::DiscardUntouched {}));
                self.discarding = Some(Some(id));
                false
            }
            None => false,
        }
    }

    pub fn close_window(window: &mut Window, cx: &mut App) {
        if Self::window_should_close(window, cx) {
            window.remove_window();
        }
    }

    /// Asked before the window closes: saves the drafts first, closing the
    /// window once they are saved or [`CLOSE_WAIT`] passes. A draft chasmd
    /// may not have then, whether chasmd is away, the save is slow or a
    /// conflict or failed save waits on the user, keeps the window open
    /// the first time, with a notice.
    pub fn window_should_close(window: &mut Window, cx: &mut App) -> bool {
        let actions = Self::global(cx);
        // Only another process can save them: it takes them up from disk.
        if actions.read(cx).hub.read(cx).state().superseded() {
            let views = crate::shell::typed_in(window, cx);
            match crate::kept::save_closing(views, cx) {
                Ok(()) => return true,
                Err(err) => eprintln!("chasm-app: keep unsaved drafts: {err}"),
            }
        }
        let handle = window.window_handle();
        let close = actions.update(cx, |this, cx| {
            if this.closing {
                return false;
            }
            this.flush_all(cx);
            if !this.connected(cx) {
                return this.may_close(cx);
            }
            this.closing = true;
            cx.spawn(async move |this, cx| {
                let deadline = Instant::now() + CLOSE_WAIT;
                while Instant::now() < deadline {
                    let done = this
                        .update(cx, |this, cx| this.close_step(cx))
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
                let close = this
                    .update(cx, |this, cx| {
                        this.closing = false;
                        this.discarding = None;
                        cx.notify();
                        this.may_close(cx)
                    })
                    .unwrap_or(true);
                if close {
                    let _ = handle.update(cx, |_, window, cx| {
                        crate::shell::leave_answers(window, cx);
                        window.remove_window();
                    });
                }
            })
            .detach();
            false
        });
        if close {
            crate::shell::leave_answers(window, cx);
        }
        close
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect::<String>() + ".",
        None => String::new(),
    }
}
