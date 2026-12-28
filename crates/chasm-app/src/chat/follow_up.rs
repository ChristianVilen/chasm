//! What the composer's send does when it isn't just a prompt: saves the
//! queued prompt being edited, or while the agent waits on a request,
//! answers or denies it. The composer's button, placeholder and tooltip and
//! the send itself all take it from [`ChatView::on_send`], so what they say
//! is what a send does.
//!
//! An edit of a queued prompt answers nothing, whatever is open: a request
//! waits for the follow-up, which comes back once the edit ends.
//!
//! A follow-up answers only the request it was begun for: one that had
//! been in view for [`SETTLE`] when the empty composer got its first text
//! or file ([`Actions::draft_answers`]). One there as the chat comes on
//! screen counts as read: the composer says from the start what it does.
//! A request that comes later, or takes the place of that one, stays open.
//!
//! [`Actions::draft_answers`]: crate::actions::Actions::draft_answers

use std::time::Instant;

use chasm_model::{Harness, LiveState, OpenRequest, Question, Request, RequestId};
use gpui::{App, Context, SharedString, Task};

use super::ChatView;
use super::approval_keys::SETTLE;
use super::dock::{OwnAnswer, key_target, pick_target};

/// The request a follow-up begun now would be for, as the chat draws it.
#[derive(Default)]
pub(super) struct Shown {
    request: Option<RequestId>,
    /// Since when it has been in view; `None` while it is out of it.
    since: Option<Instant>,
    /// It was in view for [`SETTLE`], or as the chat came on screen.
    settled: bool,
    /// The chat was drawn since it came on screen.
    drawn: bool,
    /// Draws the chat again until it has settled.
    timer: Option<Task<()>>,
}

/// What a send does besides sending a prompt, or instead of it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum OnSend {
    /// Saves the queued prompt being edited, in its place.
    SaveEdit,
    /// Does `does` to the request it is for.
    Request { request: RequestId, does: Does },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Does {
    /// Answers its lone question in the user's own words.
    Answer { questions: Vec<Question>, qi: usize },
    /// Turns it down. With `reason` the text goes with the denial, else it
    /// goes as a prompt after it.
    Deny { plan: bool, reason: bool },
}

impl OnSend {
    /// What it does to a request, if it is for one.
    pub fn does(&self) -> Option<&Does> {
        match self {
            Self::SaveEdit => None,
            Self::Request { does, .. } => Some(does),
        }
    }

    /// The composer's button.
    pub fn label(&self) -> &'static str {
        match self.does() {
            None => "Save",
            Some(Does::Answer { .. }) => "Answer",
            // As the plan's card says it.
            Some(Does::Deny { plan: true, .. }) => "Keep planning",
            Some(Does::Deny { .. }) => "Deny",
        }
    }

    /// The empty composer's text. Beside the workers' requests it names
    /// `agent`, whose request it is for.
    pub fn placeholder(&self, agent: Option<&str>) -> String {
        if let Some(agent) = agent
            && let Some(does) = self.does()
        {
            return match does {
                Does::Answer { questions, qi } => match questions.get(*qi) {
                    Some(q) if q.options.is_empty() => format!("Type your answer to {agent}"),
                    _ => format!("Type your own answer to {agent}"),
                },
                Does::Deny { plan: true, .. } => format!("Say what to change in {agent}'s plan"),
                Does::Deny { .. } => {
                    format!("Deny {agent}'s request and say what to do instead")
                }
            };
        }
        let text = match self.does() {
            None => "Edit the queued prompt",
            Some(Does::Answer { questions, qi }) => match questions.get(*qi) {
                Some(q) if q.options.is_empty() => "Type your answer",
                _ => "Type your own answer",
            },
            Some(Does::Deny { plan: true, .. }) => "Say what to change in the plan",
            Some(Does::Deny { .. }) => "Deny and say what to do instead",
        };
        text.to_owned()
    }

    /// What the button's label leaves out.
    pub fn tip(&self, harness: Harness) -> String {
        let agent = crate::harness::short_name(harness);
        match self.does() {
            None => "Saves the queued prompt in its place.".to_owned(),
            Some(Does::Answer { .. }) => format!("Answers {agent}'s question with your message."),
            Some(Does::Deny { plan, reason }) => {
                let denies = if *plan {
                    "Turns the plan down"
                } else {
                    "Denies the request"
                };
                if *reason {
                    format!("{denies}. {agent} gets your message as the reason.")
                } else {
                    format!("{denies}, then sends your message.")
                }
            }
        }
    }
}

/// The request a follow-up begun now is for: the first question, else the
/// first approval that keeps the agent itself waiting.
fn wanted(state: &LiveState) -> Option<&OpenRequest> {
    key_target(&state.open_requests).or_else(|| {
        (state.open_requests.iter())
            .find(|r| matches!(r.req, Request::Approval { .. }) && state.blocks_agent(&r.req))
    })
}

impl ChatView {
    /// The request the follow-up was begun to answer, or would be if begun
    /// now, whether or not it is still open. An edit of a queued prompt
    /// answers none.
    pub(super) fn follow_up_answers<'a>(&'a self, cx: &'a App) -> Option<&'a RequestId> {
        if self.editing.is_some() {
            return None;
        }
        if self.recall.walking() {
            return self.recalled_for.as_ref();
        }
        self.actions.read(cx).draft_answers(self.session)
    }

    /// Notes the request this frame draws, and once the user has had time
    /// to read it, has the next draft answer it.
    pub(super) fn note_request(&mut self, cx: &mut Context<Self>) {
        // Rewind stands where the cards would.
        let hidden = self.archived || self.rewinding() || self.approval_keys.off_screen;
        let request = (self.live_ref(cx).filter(|_| !hidden))
            .and_then(|live| wanted(&live.state))
            .map(|open| &open.id)
            .filter(|id| !self.answer_taken(id, cx))
            .cloned();
        let now = cx.background_executor().now();
        if self.request_shown.request != request {
            let opened = !self.request_shown.drawn;
            let settled =
                opened && (request.as_ref()).is_some_and(|id| self.request_in_view(id, cx));
            self.request_shown = Shown {
                since: request.is_some().then_some(now),
                request,
                settled,
                ..Shown::default()
            };
            if !settled {
                self.wake_to_settle(cx);
            }
        } else if let Some(id) = &request
            && !self.request_shown.settled
        {
            let in_view = self.request_in_view(id, cx);
            match self.request_shown.since {
                _ if !in_view => self.request_shown.since = None,
                None => self.request_shown.since = Some(now),
                Some(since) => {
                    self.request_shown.settled = now.duration_since(since) >= SETTLE;
                }
            }
        }
        self.request_shown.drawn |= !hidden && self.live_ref(cx).is_some();
        if self.mode == super::Mode::Active {
            let shown = &self.request_shown;
            let read = shown.request.clone().filter(|_| shown.settled);
            let session = self.session;
            (self.actions).update(cx, |a, _| a.set_answerable(session, read));
        }
    }

    /// Notes that the user took `request` up, however new it is.
    pub(super) fn request_read(&mut self, request: &RequestId) {
        if self.request_shown.request.as_ref() == Some(request) {
            self.request_shown.settled = true;
        }
    }

    /// Whether the composer has a draft that wasn't begun for `request`, or
    /// an edit of a queued prompt.
    pub(super) fn writing_beside(&self, request: &RequestId, cx: &App) -> bool {
        let actions = self.actions.read(cx);
        (self.editing.is_some() || !self.blank_follow_up(cx) || actions.importing(self.session))
            && self.follow_up_answers(cx) != Some(request)
    }

    /// Gives the composer back to the follow-up if the form it answers
    /// only just took it: what comes now was on its way before the form.
    pub(super) fn leave_unread_form(&mut self) {
        let Some((request, _)) = &self.answering else {
            return;
        };
        if self.request_shown.settled || self.request_shown.request.as_ref() != Some(request) {
            return;
        }
        if let Some(form) = self.forms.get_mut(request) {
            form.open = None;
        }
        self.answering = None;
        self.follow_up_caret = None;
    }

    /// Draws the chat again as the request settles. Scrolling draws no
    /// frame after the one that moves the card, so one out of view is
    /// looked for until it shows.
    fn wake_to_settle(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.request_shown.request.clone() else {
            return;
        };
        self.request_shown.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SETTLE).await;
                let wait = this.update(cx, |this, cx| {
                    if this.request_in_view(&id, cx) {
                        cx.notify();
                    }
                    !this.request_shown.settled
                });
                if !wait.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Whether any of `request`'s card shows. The dock's cards always do;
    /// a question's can be scrolled out of the transcript.
    fn request_in_view(&self, request: &RequestId, cx: &App) -> bool {
        let row = (self.asked_rows(cx).into_iter()).find(|(_, id)| id == request);
        let Some((ix, _)) = row else {
            return true;
        };
        self.row_in_view(ix)
    }

    /// Whether any of the transcript's row `ix` shows, one that is at the
    /// end of a list that follows its tail: that says no row's place.
    pub(super) fn row_in_view(&self, ix: usize) -> bool {
        if self.list.is_following_tail() {
            return true;
        }
        let view = self.list.viewport_bounds();
        (self.list.bounds_for_item(ix))
            .is_some_and(|card| card.top() < view.bottom() && card.bottom() > view.top())
    }

    /// What sending what the composer writes now does; `None` if it is a
    /// prompt like any other. For an empty composer, what sending a text
    /// begun now would do.
    pub(super) fn on_send(&self, cx: &App) -> Option<OnSend> {
        if self.answering.is_some() {
            return None;
        }
        if self.editing.is_some() {
            return Some(OnSend::SaveEdit);
        }
        let id = self.follow_up_answers(cx)?;
        let state = &self.live_ref(cx)?.state;
        let open = state.open_requests.iter().find(|r| r.id == *id)?;
        // Nothing is sent beside a request Chasm can't show.
        let unsupported =
            (state.open_requests.iter()).any(|r| matches!(r.req, Request::Unsupported { .. }));
        if unsupported || self.answer_taken(id, cx) {
            return None;
        }
        let does = match &open.req {
            Request::Question { questions } if questions.len() == 1 && !self.is_form(questions) => {
                let qi = pick_target(questions, self.picks.get(id), self.forms.get(id));
                let own = (questions.get(qi)).is_some_and(|q| self.harness().takes_own_answer(q));
                if own {
                    Does::Answer {
                        questions: questions.clone(),
                        qi,
                    }
                } else {
                    Does::Deny {
                        plan: false,
                        reason: false,
                    }
                }
            }
            Request::Approval { .. } if state.blocks_agent(&open.req) => Does::Deny {
                plan: self.is_plan(open),
                // A denial's reason is text alone.
                reason: self.is_claude() && self.draft_attachments(cx).is_empty(),
            },
            _ => return None,
        };
        Some(OnSend::Request {
            request: id.clone(),
            does,
        })
    }

    /// Has the follow-up do to an open request what
    /// [`Self::on_send`] says. Whether that took the follow-up; if
    /// not, it still goes as a prompt.
    pub(super) fn follow_up_to_request(&mut self, cx: &mut Context<Self>) -> bool {
        // It stays in the composer while nothing can be sent.
        if !self.hub.read(cx).state().can_act() {
            return false;
        }
        let text = self.draft_text(cx);
        let attachments = self.draft_attachments(cx);
        if text.trim().is_empty() && attachments.is_empty() {
            return false;
        }
        let Some(OnSend::Request { request, does }) = self.on_send(cx) else {
            return false;
        };
        match does {
            Does::Answer { questions, qi } => {
                // One chasmd refused is still there.
                if let Some(form) = self.forms.get_mut(&request) {
                    form.put_aside(qi);
                }
                *self.own_mut(&request, qi) = OwnAnswer {
                    text,
                    attachments,
                    ..OwnAnswer::default()
                };
                self.own_replaces_pick(&request, qi, cx);
                self.clear_follow_up(cx);
                self.advance(&request, &questions, cx);
                true
            }
            Does::Deny { reason: true, .. } => {
                if self.deny(&request, Some(text.trim().to_owned()), cx) {
                    self.clear_follow_up(cx);
                }
                true
            }
            Does::Deny { reason: false, .. } => {
                self.deny(&request, None, cx);
                false
            }
        }
    }

    /// The agent's name while the strip of its workers' requests shows, so
    /// that what the composer says can't be read as about one of those.
    pub(super) fn beside_workers(&self) -> Option<&'static str> {
        (self.workers_shown).then(|| crate::harness::short_name(self.harness()))
    }

    /// [`OnSend::tip`], with the key that stops the turn, if one does.
    pub(super) fn send_tip(
        &self,
        on_send: Option<&OnSend>,
        stop: Option<String>,
    ) -> Option<SharedString> {
        let stop = stop.map(|stop| format!("Stop the turn with {stop}."));
        let tip = match on_send {
            Some(on_send) => Some(on_send.tip(self.harness())),
            None => (self.beside_workers())
                .map(|agent| format!("Goes to {agent}, the lead. Workers' requests stay open.")),
        };
        let parts: Vec<String> = tip.into_iter().chain(stop).collect();
        (!parts.is_empty()).then(|| parts.join(" ").into())
    }
}
