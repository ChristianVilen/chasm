//! Answering an approval from the keyboard: which of the chat's requests
//! the keys answer, why they can't now, and the keys its card shows. The
//! host decides which chat they go to.
//!
//! The keys answer only a request the user can have read: its card has
//! been drawn for [`SETTLE`] and is in view. A request that takes the
//! place of an answered one waits as long again.

use std::time::{Duration, Instant};

use chasm_model::{OpenRequest, Request, RequestId};
use chasm_protocol::Action;
use gpui::{App, Context, Pixels, ScrollHandle, SharedString, px};

use super::ChatView;
use super::dock::Outcome;
use crate::actions::Busy;

#[cfg(test)]
mod tests;

/// How long a request's card has been drawn before the keys answer it, so
/// a press meant for the request before it doesn't.
pub(crate) const SETTLE: Duration = Duration::from_millis(500);

/// An answer the keys give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalReply {
    Allow,
    Deny,
}

/// The keys that answer the chat's request now, as its card shows them;
/// `None` for one no key gives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplyKeys {
    pub allow: Option<SharedString>,
    pub deny: Option<SharedString>,
}

/// The request the keys would answer changed, or there is one no more.
pub struct ApprovalChanged;

impl gpui::EventEmitter<ApprovalChanged> for ChatView {}

/// What the chat keeps for the keys.
#[derive(Default)]
pub(super) struct ApprovalKeys {
    /// The keys, while they go to this chat.
    keys: Option<ReplyKeys>,
    /// The host doesn't draw the chat, though it keeps it.
    pub off_screen: bool,
    /// The request the keys answer, and when its card was first drawn.
    drawn: Option<(RequestId, Instant)>,
    /// The dock's scroll, and the place in it of the request's card.
    pub scroll: ScrollHandle,
    pub card: std::cell::Cell<Option<usize>>,
}

impl ChatView {
    /// The request the keys answer: the first open approval that has no
    /// answer yet.
    fn keyed_approval<'a>(&self, cx: &'a App) -> Option<&'a OpenRequest> {
        (self.live_ref(cx)?.state.open_requests.iter())
            .find(|r| matches!(r.req, Request::Approval { .. }) && !self.answer_taken(&r.id, cx))
    }

    /// The id of [`Self::keyed_approval`].
    pub(super) fn first_approval<'a>(&self, cx: &'a App) -> Option<&'a RequestId> {
        self.keyed_approval(cx).map(|r| &r.id)
    }

    /// Whether `open` is a plan, which has more than one way to approve it.
    pub(super) fn is_plan(&self, open: &OpenRequest) -> bool {
        self.is_claude()
            && matches!(&open.req, Request::Approval { tool, .. } if tool == "ExitPlanMode")
    }

    /// Whether an approval waits for the user.
    pub fn approval_waits(&self, cx: &App) -> bool {
        !self.archived && self.keyed_approval(cx).is_some()
    }

    /// Why the keys can't answer a request now, in a sentence; `None` if
    /// there is one to answer.
    pub fn reply_blocked(&self, reply: ApprovalReply, cx: &App) -> Option<&'static str> {
        self.reply_target(reply, cx).err()
    }

    fn reply_target(&self, reply: ApprovalReply, cx: &App) -> Result<RequestId, &'static str> {
        if self.archived {
            return Err("The session is archived.");
        }
        if !self.hub.read(cx).state().can_act() {
            return Err("chasmd isn't connected.");
        }
        let live = self.live_ref(cx).ok_or("The session is still loading.")?;
        let open = (self.keyed_approval(cx)).ok_or("The agent isn't waiting for approval.")?;
        if self.rewinding() {
            return Err("Rewind covers the request. Esc closes it.");
        }
        if self.is_plan(open) {
            return Err("A plan is answered on its card.");
        }
        if self.denial_feedback.contains_key(&open.id) {
            return Err("Send or cancel the feedback on the request first.");
        }
        let unsupported =
            (live.state.open_requests.iter()).any(|r| matches!(r.req, Request::Unsupported { .. }));
        if reply == ApprovalReply::Allow && unsupported {
            return Err("The agent also asked something Chasm can't show. Deny that first.");
        }
        Ok(open.id.clone())
    }

    /// Answers the request as its card's Allow or Deny does, or says why
    /// not. One out of view is scrolled to instead, for the next press to
    /// answer.
    pub fn reply(
        &mut self,
        reply: ApprovalReply,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let request = self.reply_target(reply, cx)?;
        let now = cx.background_executor().now();
        let settled = (self.approval_keys.drawn.as_ref())
            .is_some_and(|(id, since)| *id == request && now.duration_since(*since) >= SETTLE);
        if !settled {
            return Err("The request only just appeared. Read it, then press again.");
        }
        if !self.approval_in_view() {
            if let Some(ix) = self.approval_keys.card.get() {
                self.approval_keys.scroll.scroll_to_item(ix);
            }
            cx.notify();
            return Err("Scrolled to the request. Press again to answer it.");
        }
        match reply {
            ApprovalReply::Allow => self.approve(&request, None, cx),
            ApprovalReply::Deny => self.deny(&request, None, cx),
        };
        Ok(())
    }

    /// Whether the request's card shows whole in the dock, or fills it.
    fn approval_in_view(&self) -> bool {
        let scroll = &self.approval_keys.scroll;
        let Some(card) = (self.approval_keys.card.get()).and_then(|ix| scroll.bounds_for_item(ix))
        else {
            return false;
        };
        let (view, offset) = (scroll.bounds(), scroll.offset().y);
        let top = (card.top() + offset).max(view.top());
        let bottom = (card.bottom() + offset).min(view.bottom());
        let slack: Pixels = px(1.);
        bottom - top + slack >= card.size.height.min(view.size.height)
    }

    /// Sends `request`'s approval, as its card's buttons do.
    pub(super) fn approve(
        &mut self,
        request: &RequestId,
        mode: Option<chasm_model::AgentMode>,
        cx: &mut Context<Self>,
    ) -> bool {
        let session = self.session;
        let action = Action::Approve {
            session,
            request: request.clone(),
            mode,
            from: None,
            chat: None,
        };
        let sent = self
            .actions
            .update(cx, |a, cx| {
                a.act(Busy::Request(session, request.clone()), action, cx)
            })
            .is_some();
        if sent {
            self.note_answer(request, Outcome::Allowed, cx);
        }
        sent
    }

    /// Tells the chat whether it is on screen, and which keys answer its
    /// request while they go to it.
    pub fn set_reply_keys(
        &mut self,
        on_screen: bool,
        keys: Option<ReplyKeys>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.approval_keys;
        if state.off_screen == on_screen {
            state.off_screen = !on_screen;
            // Back on screen, its request is new to the user again.
            state.drawn = None;
            self.request_shown = Default::default();
            let session = self.session;
            (self.actions).update(cx, |a, _| a.set_answerable(session, None));
            cx.notify();
        }
        let state = &mut self.approval_keys;
        if state.keys != keys {
            state.keys = keys;
            cx.notify();
        }
    }

    /// Notes the request this frame draws.
    pub(super) fn note_approval(&mut self, cx: &mut Context<Self>) {
        // Rewind stands where the card would.
        let id = (self.first_approval(cx).filter(|_| !self.rewinding())).cloned();
        if self.approval_keys.drawn.as_ref().map(|(id, _)| id) != id.as_ref() {
            let now = cx.background_executor().now();
            self.approval_keys.drawn = id.map(|id| (id, now));
            cx.emit(ApprovalChanged);
        }
    }

    /// The keys `open`'s card shows on its buttons, if they answer it.
    pub(super) fn reply_keys(&self, open: &OpenRequest, cx: &App) -> ReplyKeys {
        let Some(keys) = &self.approval_keys.keys else {
            return ReplyKeys::default();
        };
        let shown = |reply, key: &Option<SharedString>| {
            (self.reply_target(reply, cx).as_ref() == Ok(&open.id))
                .then(|| key.clone())
                .flatten()
        };
        ReplyKeys {
            allow: shown(ApprovalReply::Allow, &keys.allow),
            deny: shown(ApprovalReply::Deny, &keys.deny),
        }
    }
}
