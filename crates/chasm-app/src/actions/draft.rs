//! A session's composer draft against chasmd's copy, without GPUI.
//!
//! The text the user edits is local first. chasmd keeps the draft under a
//! revision that every change compares and sets: a save (`SetDraft`) names
//! the revision it replaces, and a `Send` names the revision it clears. At
//! most one of them is in flight per session; edits wait [`SAVE_DELAY`]
//! before they are saved, unless flushed (blur, session switch, quit).
//!
//! A draft changed elsewhere while this one has unsaved edits is a
//! conflict: both texts are kept, and saving and sending stop until the
//! user picks one. A rejected send puts its text back in the composer.
//!
//! Stashing the draft (`StashDraft`) takes it out of the composer as a send
//! does, into the session's stash instead of the agent.
//!
//! A draft's attachments go with its text: saved, compared, sent and put
//! back together.
//!
//! An edit of a queued prompt ([`DraftMachine::editing`]) is kept the same
//! way, as chasmd's `edit` instead of its draft. It is sent to the prompt it
//! edits ([`Goes::QueuedEdit`]).

use std::time::{Duration, Instant};

use chasm_model::{ActionId, Attachment, SessionId};
use chasm_protocol::{ActResult, Action, Draft, DraftRev, QueuedEdit, Rejection, SendMode};
use serde::{Deserialize, Serialize};

/// How long edits wait before they are saved, so typing saves once.
pub const SAVE_DELAY: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftMachine {
    session: SessionId,
    /// The edit of a queued prompt it holds, rather than the draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit: Option<ActionId>,
    /// chasmd's draft as last heard: from `Live`, an ack or a conflict.
    server: Option<Draft>,
    /// What the composer shows.
    body: Body,
    /// `body` differs from what is saved or being saved.
    dirty: bool,
    /// When the edits are saved.
    #[serde(skip)]
    due: Option<Instant>,
    flight: Option<Flight>,
    /// A send made while a save was in flight, sent once it settles.
    deferred: Option<Captured>,
    /// chasmd's draft, changed elsewhere while `text` had unsaved edits.
    conflict: Option<Draft>,
    /// Why the last save failed; saving waits for the next edit.
    #[serde(skip)]
    error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Flight {
    id: ActionId,
    kind: FlightKind,
    /// chasmd's revision when it was submitted.
    base: Option<DraftRev>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum FlightKind {
    Save { body: Body },
    Send(Captured),
}

/// A draft's content: its text and attachments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl Body {
    fn of(draft: &Draft) -> Self {
        Self {
            text: draft.text.clone(),
            attachments: draft.attachments.clone(),
        }
    }

    /// `bodies` as one: their texts as paragraphs, and all attachments.
    fn joined(bodies: Vec<Self>) -> Self {
        let mut joined = Self::default();
        for body in bodies {
            if !joined.text.is_empty() && !body.text.is_empty() {
                joined.text.push_str("\n\n");
            }
            joined.text.push_str(&body.text);
            joined.attachments.extend(body.attachments);
        }
        joined
    }

    pub(super) fn is_empty(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty()
    }

    fn is(&self, draft: &Draft) -> bool {
        self.text == draft.text && self.attachments == draft.attachments
    }

    fn draft(self, rev: DraftRev) -> Draft {
        Draft {
            rev,
            text: self.text,
            attachments: self.attachments,
        }
    }
}

/// A draft as it was when the user sent or stashed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Captured {
    pub id: ActionId,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub goes: Goes,
}

impl From<Captured> for Body {
    fn from(sent: Captured) -> Self {
        Self {
            text: sent.text,
            attachments: sent.attachments,
        }
    }
}

/// Where the composer's draft goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Goes {
    /// To the agent, as a prompt.
    Prompt(SendMode),
    /// A native command consumes the draft without a prompt echo.
    Compact,
    /// Onto the session's stash.
    Stash,
    /// Into the queued prompt it edits.
    QueuedEdit,
}

/// Whether chasmd has the composer's text: see [`DraftMachine::readiness`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// A save or send is on its way, or edits wait to be saved.
    Waiting,
    /// It won't be saved without the user: why.
    Blocked(&'static str),
}

/// What the machine asks of its owner. One is made at a time and acted on
/// at once, so its size costs nothing.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Effect {
    /// Submit this action under this ID.
    Act(ActionId, Action),
    /// A send or stash was rejected; its text is back in the composer.
    SendRejected {
        id: ActionId,
        reason: Rejection,
        goes: Goes,
        /// The edit it was, if not the draft.
        edit: Option<ActionId>,
    },
}

impl DraftMachine {
    pub fn new(session: SessionId) -> Self {
        Self {
            session,
            edit: None,
            server: None,
            body: Body::default(),
            dirty: false,
            due: None,
            flight: None,
            deferred: None,
            conflict: None,
            error: None,
        }
    }

    /// An edit of a queued prompt, as chasmd has it.
    pub fn editing(session: SessionId, edit: &QueuedEdit) -> Self {
        Self {
            edit: Some(edit.id),
            server: Some(edit.draft.clone()),
            body: Body::of(&edit.draft),
            ..Self::new(session)
        }
    }

    /// The edit of a queued prompt it holds, if not the draft.
    pub fn edit(&self) -> Option<ActionId> {
        self.edit
    }

    pub fn session(&self) -> SessionId {
        self.session
    }

    /// Takes up a machine read back from disk in a new process. `resent`
    /// is whether its action in flight is submitted again under its ID,
    /// whose result then settles it. Without that the action's outcome is
    /// unknown: a save is made again against the same revision, so a draft
    /// changed since is a conflict, and a send puts its text back.
    pub(super) fn resume(&mut self, resent: impl Fn(ActionId) -> bool, now: Instant) {
        if let Some(flight) = self.flight.take_if(|f| !resent(f.id)) {
            let mut bodies: Vec<Body> = Vec::new();
            if let FlightKind::Send(sent) = flight.kind {
                bodies.push(sent.into());
            }
            bodies.extend(self.deferred.take().map(Body::from));
            bodies.push(std::mem::take(&mut self.body));
            self.body = Body::joined(bodies);
        }
        if self.conflict.is_none() {
            self.update_dirty(now);
        }
        self.flush(now);
    }

    pub fn text(&self) -> &str {
        &self.body.text
    }

    /// Its action whose result isn't known.
    pub(super) fn in_flight(&self) -> Option<ActionId> {
        self.flight.as_ref().map(|f| f.id)
    }

    /// The prompt it is sending, which the transcript shows on its way.
    pub(super) fn prompt_on_its_way(&self) -> Option<(&Captured, SendMode)> {
        let sent = match &self.flight {
            Some(Flight {
                kind: FlightKind::Send(sent),
                ..
            }) => Some(sent),
            _ => self.deferred.as_ref(),
        }?;
        match sent.goes {
            Goes::Prompt(mode) => Some((sent, mode)),
            Goes::Compact | Goes::Stash | Goes::QueuedEdit => None,
        }
    }

    /// Whether the action `id` in flight sends it, rather than saves it.
    pub(super) fn sends(&self, id: ActionId) -> bool {
        matches!(&self.flight, Some(f) if f.id == id && matches!(f.kind, FlightKind::Send(_)))
    }

    pub fn attachments(&self) -> &[Attachment] {
        &self.body.attachments
    }

    pub(super) fn body(&self) -> &Body {
        &self.body
    }

    /// A worktree took this prompt while the composer could be reopened
    /// and edited. Clear both parts together, leaving any later draft alone.
    pub(super) fn clear_if_unchanged(&mut self, sent: &Body, now: Instant) -> bool {
        if self.body != *sent || self.conflict.is_some() || self.sending() {
            return false;
        }
        self.body = Body::default();
        self.changed(now);
        true
    }

    /// Whether it has nothing to send.
    pub fn is_blank(&self) -> bool {
        self.body.text.trim().is_empty() && self.body.attachments.is_empty()
    }

    /// chasmd's draft that differs from the composer's unsaved text.
    pub fn conflict(&self) -> Option<&Draft> {
        self.conflict.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether chasmd may not have the composer's text: it has edits not
    /// saved, or an action in flight whose result isn't known.
    pub fn unsaved(&self) -> bool {
        self.dirty || self.flight.is_some() || self.deferred.is_some()
    }

    /// Whether a send is in flight or waiting for a save.
    pub fn sending(&self) -> bool {
        self.deferred.is_some()
            || matches!(&self.flight, Some(f) if matches!(f.kind, FlightKind::Send(_)))
    }

    /// Nothing is in flight and nothing that can be saved is unsaved: a
    /// conflict or a failed save waits for the user, and a draft never
    /// heard from chasmd has no revision to save against.
    pub fn settled(&self) -> bool {
        self.flight.is_none()
            && self.deferred.is_none()
            && (!self.dirty
                || self.conflict.is_some()
                || self.error.is_some()
                || self.server.is_none())
    }

    /// Whether chasmd has the composer's text, for an action that must not
    /// overtake it: once a save or send in flight settles and the edits
    /// are saved. A conflict or failed save waits on the user, and edits
    /// made before chasmd's draft is known have no revision to save on.
    pub fn readiness(&self) -> Readiness {
        if self.conflict.is_some() {
            Readiness::Blocked("its draft changed elsewhere; pick a version first")
        } else if self.error.is_some() {
            Readiness::Blocked("its draft couldn't be saved")
        } else if self.flight.is_some() || self.deferred.is_some() {
            Readiness::Waiting
        } else if self.dirty && self.server.is_none() {
            Readiness::Blocked("its draft isn't loaded from chasmd yet")
        } else if self.dirty {
            Readiness::Waiting
        } else {
            Readiness::Ready
        }
    }

    /// The revision of chasmd's draft, if it is also the composer's: an
    /// action that changes the draft on chasmd's side names it, and the
    /// composer then takes the result from `Live`.
    pub fn base(&self) -> Option<DraftRev> {
        (self.readiness() == Readiness::Ready)
            .then(|| self.server.as_ref().map(|s| s.rev))
            .flatten()
    }

    /// When [`Self::poll`] has a save to make.
    pub fn due(&self) -> Option<Instant> {
        self.due.filter(|_| self.can_save())
    }

    /// What is saved, or will be once the action in flight is.
    fn saved(&self) -> Body {
        match &self.flight {
            Some(Flight {
                kind: FlightKind::Save { body },
                ..
            }) => body.clone(),
            Some(Flight {
                kind: FlightKind::Send(_),
                ..
            }) => Body::default(),
            None => self.server.as_ref().map(Body::of).unwrap_or_default(),
        }
    }

    fn can_save(&self) -> bool {
        self.dirty
            && self.flight.is_none()
            && self.conflict.is_none()
            && self.error.is_none()
            && self.server.is_some()
    }

    fn update_dirty(&mut self, now: Instant) {
        self.dirty = self.body != self.saved();
        if !self.dirty {
            self.due = None;
        } else if self.due.is_none() {
            self.due = Some(now);
        }
    }

    /// The user changed the text.
    pub fn edited(&mut self, text: &str, now: Instant) {
        if text == self.body.text {
            return;
        }
        self.body.text = text.to_owned();
        self.changed(now + SAVE_DELAY);
    }

    /// The user added or removed attachments: saved at once, as a whole.
    pub fn set_attachments(&mut self, attachments: Vec<Attachment>, now: Instant) {
        if attachments == self.body.attachments {
            return;
        }
        self.body.attachments = attachments;
        self.changed(now);
    }

    /// The body changed by the user; saved at `due`.
    fn changed(&mut self, due: Instant) {
        self.error = None;
        if self.conflict.as_ref().is_some_and(|c| self.body.is(c)) {
            // Edited into the other draft: nothing competes any more.
            self.take_theirs();
            return;
        }
        self.dirty = self.body != self.saved();
        self.due = self.dirty.then_some(due);
    }

    /// Takes `draft` as chasmd's, unless a newer one is known.
    fn adopt(&mut self, draft: Draft) {
        if self.server.as_ref().is_none_or(|s| draft.rev >= s.rev) {
            self.server = Some(draft);
        }
    }

    /// Settles the composer against chasmd's draft once an action is acked.
    /// `saved` is the draft the action left; `local` is the composer's
    /// body that counts as unedited since. Returns whether chasmd's draft
    /// changed elsewhere meanwhile.
    fn settle(&mut self, saved: &Body, local: &Body, now: Instant) -> bool {
        let Some(server) = self.server.clone() else {
            self.update_dirty(now);
            return false;
        };
        let elsewhere = !saved.is(&server);
        if self.body.is(&server) {
            self.dirty = false;
            self.due = None;
            self.conflict = None;
        } else if !elsewhere {
            self.update_dirty(now);
        } else if self.body == *local {
            self.body = Body::of(&server);
            self.dirty = false;
            self.due = None;
        } else {
            self.dirty = true;
            self.due = None;
            self.conflict = Some(server);
        }
        elsewhere
    }

    /// Clears a failed save's error and saves again.
    pub fn retry(&mut self, now: Instant) {
        if self.error.take().is_some() {
            self.update_dirty(now);
        }
    }

    /// Saves the edits at the next [`Self::poll`], without waiting.
    pub fn flush(&mut self, now: Instant) {
        if self.dirty {
            self.due = Some(self.due.map_or(now, |d| d.min(now)));
        }
    }

    /// The draft `Live` published.
    pub fn live(&mut self, draft: &Draft) {
        if self.server.as_ref().is_some_and(|s| draft.rev <= s.rev) {
            return;
        }
        let first = self.server.is_none();
        self.server = Some(draft.clone());
        // The action in flight settles against it when it is acked.
        if self.flight.is_some() {
            return;
        }
        if !self.dirty {
            self.body = Body::of(draft);
            self.conflict = None;
        } else if self.body.is(draft) {
            self.dirty = false;
            self.due = None;
            self.conflict = None;
        } else if !(first && Body::of(draft).is_empty()) {
            // Typed before chasmd's draft was known, over an empty one,
            // the edits are saved; otherwise they compete with it.
            self.conflict = Some(draft.clone());
        }
    }

    /// Keeps the composer's text over the conflicting draft, saving it
    /// against that draft's revision.
    pub fn keep_mine(&mut self, now: Instant) {
        if let Some(theirs) = self.conflict.take() {
            self.server = Some(theirs);
            self.update_dirty(now);
            self.flush(now);
        }
    }

    /// Takes the conflicting draft into the composer.
    pub fn take_theirs(&mut self) {
        if let Some(theirs) = self.conflict.take() {
            self.body = Body::of(&theirs);
            self.server = Some(theirs);
            self.dirty = false;
            self.due = None;
        }
    }

    /// Saves the edits if they are due and nothing is in flight. `ready`
    /// is whether actions may be sent now.
    pub fn poll(
        &mut self,
        now: Instant,
        ready: bool,
        new_id: &mut dyn FnMut() -> ActionId,
    ) -> Option<Effect> {
        if !ready || !self.can_save() || self.due.is_none_or(|d| d > now) {
            return None;
        }
        let base = self.server.as_ref()?.rev;
        let id = new_id();
        let body = self.body.clone();
        self.due = None;
        self.flight = Some(Flight {
            id,
            kind: FlightKind::Save { body: body.clone() },
            base: Some(base),
        });
        Some(Effect::Act(id, self.save(body, base)))
    }

    /// Saves `body` over chasmd's revision `base_rev`.
    fn save(&self, body: Body, base_rev: DraftRev) -> Action {
        let session = self.session;
        let Body { text, attachments } = body;
        match self.edit {
            Some(edit) => Action::SetQueuedEdit {
                session,
                edit,
                text,
                attachments,
                base_rev,
            },
            None => Action::SetDraft {
                session,
                text,
                attachments,
                base_rev,
            },
        }
    }

    /// Saves what chasmd may not have, whatever is in flight: for an edit
    /// that ended, whose text chasmd then stashes.
    pub(super) fn save_rest(&self) -> Option<Action> {
        let base = self.server.as_ref()?.rev;
        (self.dirty).then(|| self.save(self.body.clone(), base))
    }

    /// Sends the composer's text and clears the composer, or with
    /// [`Goes::Stash`] stashes it. Nothing happens if it is blank, a send is
    /// already on its way, or a conflict waits for the user. The send waits
    /// for a save in flight, so it clears the revision that save makes.
    pub fn send(
        &mut self,
        goes: Goes,
        new_id: &mut dyn FnMut() -> ActionId,
    ) -> Option<(Captured, Option<Effect>)> {
        if self.is_blank() || self.sending() || self.conflict.is_some() {
            return None;
        }
        let body = std::mem::take(&mut self.body);
        let captured = Captured {
            id: new_id(),
            text: body.text,
            attachments: body.attachments,
            goes,
        };
        self.error = None;
        self.dirty = false;
        self.due = None;
        if self.flight.is_some() {
            self.deferred = Some(captured.clone());
            return Some((captured, None));
        }
        let effect = self.start_send(captured.clone(), true);
        Some((captured, Some(effect)))
    }

    /// `consume`: clear chasmd's draft, which is the one the user saw.
    fn start_send(&mut self, captured: Captured, consume: bool) -> Effect {
        let session = self.session;
        let consumes_draft_rev = self.server.as_ref().filter(|_| consume).map(|d| d.rev);
        let send = |mode| Action::Send {
            session,
            text: captured.text.clone(),
            attachments: captured.attachments.clone(),
            mode,
            consumes_draft_rev,
            from: None,
            no_report: false,
        };
        let action = match captured.goes {
            Goes::Prompt(mode) => send(mode),
            Goes::Compact => send(SendMode::Queue),
            Goes::Stash => Action::StashDraft {
                session,
                text: captured.text.clone(),
                attachments: captured.attachments.clone(),
                consumes_draft_rev,
            },
            // An edit is made of what chasmd has, so it has a revision.
            Goes::QueuedEdit => Action::SaveQueuedEdit {
                session,
                edit: self.edit.unwrap_or(captured.id),
                text: captured.text.clone(),
                attachments: captured.attachments.clone(),
                base_rev: self.server.as_ref().map_or(DraftRev(0), |d| d.rev),
            },
        };
        let id = captured.id;
        self.flight = Some(Flight {
            id,
            kind: FlightKind::Send(captured),
            base: self.server.as_ref().map(|d| d.rev),
        });
        Effect::Act(id, action)
    }

    /// An action's result. Returns what to do next if it was this
    /// machine's.
    pub fn acked(&mut self, id: ActionId, result: &ActResult, now: Instant) -> Vec<Effect> {
        let Some(flight) = self.flight.take_if(|f| f.id == id) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        // Whether chasmd's draft is still the one the user last saw.
        let mut seen = true;
        // A send waiting on this save took the composer's text with it.
        let local_after_send = self.deferred.is_some();
        match (flight.kind, result) {
            (FlightKind::Save { body }, ActResult::Done { draft_rev, .. }) => {
                if let Some(rev) = draft_rev {
                    self.adopt(body.clone().draft(*rev));
                }
                let local = if local_after_send {
                    Body::default()
                } else {
                    body.clone()
                };
                seen = !self.settle(&body, &local, now);
            }
            (FlightKind::Save { .. }, ActResult::Rejected { reason }) => match reason {
                Rejection::DraftConflict { current } => {
                    seen = false;
                    self.adopt(current.clone());
                    let theirs = self.server.clone().unwrap_or_else(|| current.clone());
                    if self.body.is(&theirs) {
                        self.dirty = false;
                        self.due = None;
                    } else if local_after_send && self.body.is_empty() {
                        // The send leaves chasmd's draft, so the composer
                        // shows it.
                        self.body = Body::of(&theirs);
                        self.dirty = false;
                        self.due = None;
                    } else {
                        self.dirty = true;
                        self.due = None;
                        self.conflict = Some(theirs);
                    }
                }
                other => {
                    self.error = Some(describe(other));
                    self.update_dirty(now);
                }
            },
            (FlightKind::Send(_), ActResult::Done { draft_rev, .. }) => {
                if let Some(rev) = draft_rev {
                    self.adopt(Body::default().draft(*rev));
                }
                self.settle(&Body::default(), &Body::default(), now);
            }
            (FlightKind::Send(captured), ActResult::Rejected { reason }) => {
                let goes = captured.goes;
                if let Rejection::DraftConflict { current } = reason {
                    self.adopt(current.clone());
                }
                let since = std::mem::take(&mut self.body);
                self.body = Body::joined(vec![captured.into(), since]);
                // chasmd's draft changed since the send: keep both rather
                // than save the restored text over it.
                match self.server.clone() {
                    Some(theirs)
                        if Some(theirs.rev) > flight.base
                            && !Body::of(&theirs).is_empty()
                            && !self.body.is(&theirs) =>
                    {
                        self.dirty = true;
                        self.due = None;
                        self.conflict = Some(theirs);
                    }
                    _ => self.update_dirty(now),
                }
                effects.push(Effect::SendRejected {
                    id,
                    reason: reason.clone(),
                    goes,
                    edit: self.edit,
                });
            }
        }
        match self.deferred.take() {
            // The prompt isn't given an edit over one made elsewhere that
            // the user hasn't seen.
            Some(captured) if captured.goes == Goes::QueuedEdit && !seen => {
                self.body = captured.into();
                self.conflict = self.server.clone().filter(|theirs| !self.body.is(theirs));
                self.dirty = self.conflict.is_some();
                self.due = None;
            }
            Some(captured) => effects.push(self.start_send(captured, seen)),
            None => {}
        }
        effects
    }
}

/// A rejection in words, for the user.
pub fn describe(reason: &Rejection) -> String {
    match reason {
        Rejection::NotReady {} => "chasmd isn't ready yet".into(),
        Rejection::DaemonFailed {} => {
            "chasmd hit errors and needs a restart: `chasm ctl restart`".into()
        }
        Rejection::InProgress {} => "it is still under way; try again once it is done".into(),
        Rejection::RunUnavailable {} => {
            "the agent can't take this right now; try again once it reconnects".into()
        }
        Rejection::PayloadMismatch {} => "the action was already used for something else".into(),
        Rejection::NotFound {} => "it no longer exists".into(),
        Rejection::AlreadyResolved {} => "it was already answered".into(),
        Rejection::Expired {} => "the run it belonged to has ended".into(),
        Rejection::NotCurrentTurn {} => "that turn is over".into(),
        Rejection::TaskNotRunning {} => "the task isn't running".into(),
        Rejection::DraftConflict { .. } => "the draft changed elsewhere".into(),
        Rejection::UnsupportedRequest {} => {
            "the agent is waiting on a request Chasm doesn't understand: deny it or interrupt"
                .into()
        }
        Rejection::Unsupported {} => "chasmd doesn't support this".into(),
        Rejection::WrongStore {} => "that request belongs to a different server".into(),
        Rejection::BadAttachment { reason }
        | Rejection::BadProjectIcon { reason }
        | Rejection::BadAutomation { reason }
        | Rejection::BadHeartbeat { reason }
        | Rejection::BadStatusItem { reason }
        | Rejection::BadWatch { reason } => reason.clone(),
        Rejection::HarnessUnavailable { reason, .. } => reason.clone(),
        Rejection::AutomationChanged {} => "it was changed meanwhile".into(),
        Rejection::ProjectCloseChanged {} => {
            "its work changed. Review the project and try closing it again".into()
        }
        Rejection::LayoutConflict { .. } => "the layout changed elsewhere".into(),
        Rejection::AlreadyPlaced {} => "it is already shown in a pane".into(),
        Rejection::NotPlaceable {} => "it can't be shown in this worktree".into(),
        Rejection::LayoutLimit {} => "the layout is too large".into(),
        Rejection::StaleRun { .. } => "it was already reopened".into(),
        Rejection::CannotChangeProfile { reason } => reason.clone(),
        Rejection::ProfileRequired { path } => format!("{path} has no profile yet; choose one"),
        Rejection::RunNotEnded {} => "it is still running".into(),
        Rejection::CwdGone { path, .. } => format!("{path} no longer exists"),
        Rejection::NotARepository { path, .. } => {
            format!(
                "{} isn't a folder Chasm can open",
                crate::paths::tilde(path)
            )
        }
        Rejection::CreateProjectFailed { message, .. } => message.clone(),
        Rejection::WorktreeFailed(f) => f.message.clone(),
        Rejection::Device(problem) => problem.message.clone(),
        Rejection::WorktreeChanged { changes, .. } => {
            format!("the worktree changed: {}", changes.join("; "))
        }
        Rejection::Git(refused) => refused.to_string(),
        Rejection::RebaseStopped {
            onto, conflicts, ..
        } => format!(
            "the rebase onto {onto} stopped at a conflict in {}",
            conflicts.join(", ")
        ),
        Rejection::MergeConflict { into, conflicts } => format!(
            "rebasing it onto {into} conflicts in {}, so nothing changed",
            conflicts.join(", ")
        ),
        Rejection::WorktreeBusy {} => "the worktree is busy being created or removed".into(),
        Rejection::Archived {} => "the session is archived; restore it first".into(),
        Rejection::Busy { reason, .. } => match reason {
            chasm_protocol::BusyReason::Turn {} => "a turn is running".into(),
            chasm_protocol::BusyReason::Request {} => "a request is waiting for you".into(),
            chasm_protocol::BusyReason::Prompt {} => "a prompt is on its way".into(),
            chasm_protocol::BusyReason::Task {} => "a command it started is running".into(),
            chasm_protocol::BusyReason::AlreadyRan {} => {
                "the session has already run, so it can't change this".into()
            }
        },
        Rejection::StopPending {} => "its run is still stopping".into(),
        Rejection::CannotFork { reason }
        | Rejection::CannotRewind { reason }
        | Rejection::CannotDelete { reason }
        | Rejection::CannotWriteConfig { reason }
        | Rejection::BadProjectRoot { reason }
        | Rejection::CannotHandOver { reason }
        | Rejection::CannotMove { reason } => reason.clone(),
        Rejection::Internal { message } => message.clone(),
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::DraftRev;

    use super::*;

    const SESSION: &str = "01JEB6Q8Z3M4N5P6Q7R8S9T0VW";

    struct Ids;

    impl Ids {
        fn next(&mut self) -> ActionId {
            chasm_client::new_action_id()
        }
    }

    fn machine() -> (DraftMachine, Ids) {
        (DraftMachine::new(SESSION.parse().unwrap()), Ids)
    }

    fn draft(rev: u64, text: &str) -> Draft {
        Draft {
            attachments: Vec::new(),
            rev: DraftRev(rev),
            text: text.into(),
        }
    }

    fn done(rev: u64) -> ActResult {
        ActResult::Done {
            created: None,
            draft_rev: Some(DraftRev(rev)),
        }
    }

    fn poll(m: &mut DraftMachine, ids: &mut Ids, now: Instant) -> Option<(ActionId, Action)> {
        match m.poll(now, true, &mut || ids.next())? {
            Effect::Act(id, action) => Some((id, action)),
            other => panic!("{other:?}"),
        }
    }

    fn set_draft(text: &str, base: u64) -> Action {
        Action::SetDraft {
            attachments: Vec::new(),
            session: SESSION.parse().unwrap(),
            text: text.into(),
            base_rev: DraftRev(base),
        }
    }

    #[test]
    fn edits_save_once_after_the_delay() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(3, "saved"));
        assert_eq!(m.text(), "saved");
        m.edited("saved a", t0);
        m.edited("saved ab", t0 + Duration::from_millis(100));
        assert_eq!(m.due(), Some(t0 + Duration::from_millis(100) + SAVE_DELAY));
        assert_eq!(
            poll(&mut m, &mut ids, t0 + Duration::from_millis(200)),
            None
        );
        let (id, action) = poll(&mut m, &mut ids, t0 + Duration::from_millis(400)).unwrap();
        assert_eq!(action, set_draft("saved ab", 3));
        assert!(!m.settled());
        // One save at a time.
        m.edited("saved abc", t0 + Duration::from_millis(450));
        assert_eq!(poll(&mut m, &mut ids, t0 + Duration::from_secs(5)), None);
        assert_eq!(m.due(), None);

        // The ack lets the newer edit go, against the new revision.
        assert!(m.acked(id, &done(4), t0).is_empty());
        let (_, action) = poll(&mut m, &mut ids, t0 + Duration::from_secs(5)).unwrap();
        assert_eq!(action, set_draft("saved abc", 4));
    }

    #[test]
    fn a_flush_saves_now_and_nothing_saves_while_not_ready() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(0, ""));
        m.edited("hi", t0);
        m.flush(t0);
        assert_eq!(m.poll(t0, false, &mut || ids.next()), None);
        assert!(!m.settled());
        let (id, action) = poll(&mut m, &mut ids, t0).unwrap();
        assert_eq!(action, set_draft("hi", 0));
        m.acked(id, &done(1), t0);
        assert!(m.settled());
    }

    #[test]
    fn readiness_waits_for_every_save_and_stops_at_what_needs_the_user() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        // Typed before chasmd's draft is known: no revision to save on.
        m.edited("early", t0);
        assert!(matches!(m.readiness(), Readiness::Blocked(_)));
        m.live(&draft(1, "early"));
        assert_eq!(m.readiness(), Readiness::Ready);
        m.edited("a", t0);
        assert_eq!(m.readiness(), Readiness::Waiting);
        m.flush(t0);
        let (id, action) = poll(&mut m, &mut ids, t0).unwrap();
        assert_eq!(action, set_draft("a", 1));
        // Typed again while it saves: that save too.
        m.edited("ab", t0);
        m.acked(id, &done(2), t0);
        assert_eq!(m.readiness(), Readiness::Waiting);
        m.flush(t0);
        let (id, action) = poll(&mut m, &mut ids, t0).unwrap();
        assert_eq!(action, set_draft("ab", 2));
        assert_eq!(m.readiness(), Readiness::Waiting);
        m.acked(id, &done(3), t0);
        assert_eq!(m.readiness(), Readiness::Ready);
        // A conflict waits on the user.
        m.edited("mine", t0);
        m.flush(t0);
        let (id, _) = poll(&mut m, &mut ids, t0).unwrap();
        let theirs = ActResult::Rejected {
            reason: Rejection::DraftConflict {
                current: draft(4, "theirs"),
            },
        };
        m.acked(id, &theirs, t0);
        assert!(matches!(m.readiness(), Readiness::Blocked(_)));
    }

    /// Switching away, blurring the composer and quitting all flush;
    /// a draft the user didn't edit must never be saved over.
    #[test]
    fn flushing_an_unedited_draft_saves_nothing() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        // Before chasmd's draft is known, an empty composer saves nothing.
        m.edited("", t0);
        m.flush(t0);
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY), None);
        m.live(&draft(3, "kept"));
        // A recreated composer echoes the draft's own text back.
        m.edited("kept", t0);
        m.flush(t0);
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY), None);
        assert_eq!(m.text(), "kept");
        assert!(m.settled() && !m.unsaved());
    }

    #[test]
    fn its_own_save_echoed_by_live_before_the_ack_is_no_conflict() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("a", t0);
        let (id, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        m.edited("ab", t0 + SAVE_DELAY);
        m.live(&draft(2, "a"));
        assert_eq!(m.text(), "ab");
        assert!(m.conflict().is_none());
        m.acked(id, &done(2), t0);
        // A replayed older Live changes nothing.
        m.live(&draft(1, ""));
        assert_eq!(m.text(), "ab");
        let (_, action) = poll(&mut m, &mut ids, t0 + SAVE_DELAY * 3).unwrap();
        assert_eq!(action, set_draft("ab", 2));
    }

    #[test]
    fn a_draft_is_unsaved_until_its_save_is_acknowledged() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(0, ""));
        assert!(!m.unsaved());
        // Edits made before chasmd is heard from have nothing to save
        // against, so they are settled but not saved.
        let (mut offline, _) = machine();
        offline.edited("typed offline", t0);
        assert!(offline.settled() && offline.unsaved());
        m.edited("hi", t0);
        assert!(m.unsaved());
        let (id, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        assert!(m.unsaved(), "the save is in flight");
        m.acked(id, &done(1), t0);
        assert!(!m.unsaved());
    }

    #[test]
    fn a_clean_composer_follows_live() {
        let (mut m, _) = machine();
        m.live(&draft(1, "one"));
        m.live(&draft(2, "two"));
        assert_eq!(m.text(), "two");
        assert!(m.settled());
    }

    #[test]
    fn a_draft_changed_elsewhere_while_editing_is_a_conflict() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, "base"));
        m.edited("mine", t0);
        m.live(&draft(2, "theirs"));
        assert_eq!(m.text(), "mine");
        assert_eq!(m.conflict(), Some(&draft(2, "theirs")));
        // Saving waits for the user.
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY), None);
        assert!(m.settled());

        m.keep_mine(t0);
        let (_, action) = poll(&mut m, &mut ids, t0).unwrap();
        assert_eq!(action, set_draft("mine", 2));
    }

    #[test]
    fn a_save_rejected_as_a_conflict_keeps_both() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, "base"));
        m.edited("mine", t0);
        let (id, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        let reason = Rejection::DraftConflict {
            current: draft(5, "theirs"),
        };
        assert!(m.acked(id, &ActResult::Rejected { reason }, t0).is_empty());
        assert_eq!(m.text(), "mine");
        assert_eq!(m.conflict(), Some(&draft(5, "theirs")));
        m.take_theirs();
        assert_eq!(m.text(), "theirs");
        assert!(m.settled());
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY * 2), None);
    }

    #[test]
    fn typing_before_live_over_an_empty_draft_saves() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.edited("offline", t0);
        // No revision to save against yet.
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY), None);
        assert!(m.settled());
        m.live(&draft(7, ""));
        assert_eq!(m.text(), "offline");
        let (_, action) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        assert_eq!(action, set_draft("offline", 7));

        // Over a draft with text, it is a conflict.
        let (mut m, _) = machine();
        m.edited("offline", t0);
        m.live(&draft(7, "kept"));
        assert_eq!(m.conflict(), Some(&draft(7, "kept")));
    }

    #[test]
    fn send_clears_the_draft_it_was_typed_over() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(4, ""));
        m.edited("do it", t0);
        let (captured, effect) = m
            .send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
            .unwrap();
        assert_eq!(captured.text, "do it");
        assert_eq!(m.text(), "");
        assert_eq!(
            effect,
            Some(Effect::Act(
                captured.id,
                Action::Send {
                    attachments: Vec::new(),
                    session: SESSION.parse().unwrap(),
                    text: "do it".into(),
                    mode: SendMode::Queue,
                    consumes_draft_rev: Some(DraftRev(4)),
                    from: None,
                    no_report: false,
                }
            ))
        );
        // No save of the cleared composer, and one send at a time.
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY), None);
        m.edited("next", t0);
        assert!(
            m.send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
                .is_none()
        );
        assert!(m.acked(captured.id, &done(5), t0).is_empty());
        let (_, action) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        assert_eq!(action, set_draft("next", 5));
    }

    #[test]
    fn a_send_waits_for_the_save_in_flight() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("draft", t0);
        let (save, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        m.edited("draft more", t0 + SAVE_DELAY);
        let (captured, effect) = m
            .send(Goes::Prompt(SendMode::Steer), &mut || ids.next())
            .unwrap();
        assert_eq!(effect, None);
        assert!(m.sending());
        let effects = m.acked(save, &done(2), t0);
        assert_eq!(
            effects,
            [Effect::Act(
                captured.id,
                Action::Send {
                    attachments: Vec::new(),
                    session: SESSION.parse().unwrap(),
                    text: "draft more".into(),
                    mode: SendMode::Steer,
                    consumes_draft_rev: Some(DraftRev(2)),
                    from: None,
                    no_report: false,
                }
            )]
        );
    }

    #[test]
    fn a_stash_takes_unsaved_edits_and_waits_for_the_save_in_flight() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        // Typed, not saved yet: the stash takes it at once.
        m.edited("long prompt", t0);
        let (captured, effect) = m.send(Goes::Stash, &mut || ids.next()).unwrap();
        assert_eq!(m.text(), "");
        assert_eq!(
            effect,
            Some(Effect::Act(
                captured.id,
                Action::StashDraft {
                    attachments: Vec::new(),
                    session: SESSION.parse().unwrap(),
                    text: "long prompt".into(),
                    consumes_draft_rev: Some(DraftRev(1)),
                }
            ))
        );
        assert!(m.acked(captured.id, &done(2), t0).is_empty());
        assert!(!m.unsaved());

        // Behind a save in flight, it clears the revision that save makes.
        m.edited("more", t0);
        let (save, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        m.edited("more text", t0);
        let (captured, effect) = m.send(Goes::Stash, &mut || ids.next()).unwrap();
        assert_eq!(effect, None);
        assert!(matches!(
            &m.acked(save, &done(3), t0)[..],
            [Effect::Act(id, Action::StashDraft { text, consumes_draft_rev: Some(DraftRev(3)), .. })]
                if *id == captured.id && text == "more text"
        ));

        // Rejected, it comes back to the composer.
        let rejected = ActResult::Rejected {
            reason: Rejection::NotFound {},
        };
        assert_eq!(
            m.acked(captured.id, &rejected, t0),
            [Effect::SendRejected {
                id: captured.id,
                reason: Rejection::NotFound {},
                goes: Goes::Stash,
                edit: None,
            }]
        );
        assert_eq!(m.text(), "more text");
    }

    #[test]
    fn a_send_behind_a_conflicting_save_leaves_the_other_draft() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("mine", t0);
        let (save, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        let (captured, _) = m
            .send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
            .unwrap();
        let reason = Rejection::DraftConflict {
            current: draft(3, "theirs"),
        };
        let effects = m.acked(save, &ActResult::Rejected { reason }, t0);
        assert!(matches!(
            &effects[..],
            [Effect::Act(id, Action::Send { consumes_draft_rev: None, .. })] if *id == captured.id
        ));
        // chasmd's draft is now the composer's, not lost.
        assert_eq!(m.text(), "theirs");
    }

    #[test]
    fn a_rejected_send_comes_back_to_the_composer() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("prompt", t0);
        let (captured, _) = m
            .send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
            .unwrap();
        let rejected = ActResult::Rejected {
            reason: Rejection::Expired {},
        };
        assert_eq!(
            m.acked(captured.id, &rejected, t0),
            [Effect::SendRejected {
                id: captured.id,
                reason: Rejection::Expired {},
                goes: Goes::Prompt(SendMode::Queue),
                edit: None,
            }]
        );
        assert_eq!(m.text(), "prompt");
        // Restored text is unsaved again.
        let (_, action) = poll(&mut m, &mut ids, t0).unwrap();
        assert_eq!(action, set_draft("prompt", 1));

        // Typed meanwhile, both are kept.
        let (mut m, mut ids) = machine();
        m.live(&draft(1, ""));
        m.edited("prompt", t0);
        let (captured, _) = m
            .send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
            .unwrap();
        m.edited("next", t0);
        m.acked(captured.id, &rejected, t0);
        assert_eq!(m.text(), "prompt\n\nnext");
    }

    #[test]
    fn a_failed_save_waits_for_the_next_edit() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("x", t0);
        let (id, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        let failed = ActResult::Rejected {
            reason: Rejection::Internal {
                message: "disk full".into(),
            },
        };
        m.acked(id, &failed, t0);
        assert_eq!(m.error(), Some("disk full"));
        assert!(m.settled());
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY * 4), None);
        m.edited("xy", t0);
        assert!(poll(&mut m, &mut ids, t0 + SAVE_DELAY).is_some());
    }

    #[test]
    fn a_send_rejected_as_a_conflict_keeps_both_and_saves_nothing() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("mine", t0);
        let (sent, _) = m
            .send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
            .unwrap();
        let theirs = draft(2, "theirs");
        m.acked(
            sent.id,
            &ActResult::Rejected {
                reason: Rejection::DraftConflict {
                    current: theirs.clone(),
                },
            },
            t0,
        );
        assert_eq!(m.text(), "mine");
        assert_eq!(m.conflict(), Some(&theirs));
        assert_eq!(poll(&mut m, &mut ids, t0 + SAVE_DELAY), None);
        // Nor is it sent over theirs until the user picks.
        assert!(
            m.send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
                .is_none()
        );
        assert!(m.unsaved() && m.settled());
    }

    #[test]
    fn an_ack_older_than_live_does_not_roll_the_draft_back() {
        // No edits since the save: the composer follows the newer draft.
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("a", t0);
        let (id, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        m.live(&draft(3, "b"));
        m.acked(id, &done(2), t0);
        assert_eq!(m.text(), "b");
        assert!(m.settled());
        m.edited("bc", t0);
        let (_, action) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        assert_eq!(action, set_draft("bc", 3));

        // Edited since: both are kept.
        let (mut m, mut ids) = machine();
        m.live(&draft(1, ""));
        m.edited("a", t0);
        let (id, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        m.edited("ab", t0);
        m.live(&draft(3, "b"));
        m.acked(id, &done(2), t0);
        assert_eq!(m.text(), "ab");
        assert_eq!(m.conflict(), Some(&draft(3, "b")));
    }

    #[test]
    fn a_rejected_save_keeps_text_edited_back_to_what_was_saving() {
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        m.edited("a", t0);
        let (id, _) = poll(&mut m, &mut ids, t0 + SAVE_DELAY).unwrap();
        m.edited("ab", t0);
        m.edited("a", t0);
        let reason = Rejection::DraftConflict {
            current: draft(2, "theirs"),
        };
        m.acked(id, &ActResult::Rejected { reason }, t0);
        assert_eq!(m.text(), "a");
        assert_eq!(m.conflict(), Some(&draft(2, "theirs")));
    }

    #[test]
    fn editing_into_the_other_draft_ends_the_conflict() {
        let (mut m, _) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, "base"));
        m.edited("mine", t0);
        m.live(&draft(2, "theirs"));
        assert!(m.conflict().is_some());
        m.edited("theirs", t0);
        assert!(m.conflict().is_none());
        assert!(m.settled());
    }

    #[test]
    fn blank_text_is_not_sent() {
        let (mut m, mut ids) = machine();
        m.live(&draft(1, ""));
        m.edited("  \n", Instant::now());
        assert!(
            m.send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
                .is_none()
        );
        assert_eq!(m.text(), "  \n");
    }

    #[test]
    fn attachments_save_send_and_come_back_with_the_text() {
        let pasted = Attachment::Text {
            blob: "a".repeat(64).parse().unwrap(),
            bytes: 3,
            lines: 1,
            terminal: None,
        };
        let (mut m, mut ids) = machine();
        let t0 = Instant::now();
        m.live(&draft(1, ""));
        // Attaching saves at once, with the text.
        m.set_attachments(vec![pasted.clone()], t0);
        let (id, action) = poll(&mut m, &mut ids, t0).unwrap();
        let Action::SetDraft {
            attachments, text, ..
        } = action
        else {
            panic!("{action:?}")
        };
        assert_eq!((attachments, text.as_str()), (vec![pasted.clone()], ""));
        m.acked(id, &done(2), t0);

        // An attachment alone sends.
        let (captured, effect) = m
            .send(Goes::Prompt(SendMode::Queue), &mut || ids.next())
            .unwrap();
        assert_eq!(captured.attachments, std::slice::from_ref(&pasted));
        assert!(m.attachments().is_empty());
        assert!(matches!(
            effect,
            Some(Effect::Act(_, Action::Send { ref attachments, .. })) if attachments == &captured.attachments
        ));
        // Rejected, it comes back before what was attached meanwhile.
        let other = Attachment::Text {
            blob: "b".repeat(64).parse().unwrap(),
            bytes: 3,
            lines: 1,
            terminal: None,
        };
        m.set_attachments(vec![other.clone()], t0);
        m.acked(
            captured.id,
            &ActResult::Rejected {
                reason: Rejection::Expired {},
            },
            t0,
        );
        assert_eq!(m.attachments(), [pasted, other]);
        assert_eq!(m.text(), "");
    }
}
