//! The answers being written in a chat, kept while the app starts itself
//! again, by the app, which installs [`AnswerStore`].

use std::collections::HashMap;

use chasm_model::{RequestId, SessionId};
use gpui::{App, Context};
use serde::{Deserialize, Serialize};

use super::ChatView;
use super::dock::{Form, Picks, Reply};

/// Answers to a session's open requests and questions, none of them sent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeptAnswers {
    picks: Vec<(RequestId, Picks)>,
    forms: Vec<(RequestId, Form)>,
    /// The feedback a denial is to carry.
    feedback: Vec<(RequestId, String)>,
    /// What was sent to requests still open.
    replied: Vec<(RequestId, Reply)>,
    /// By question, the answers to the ones asked inline.
    inline: HashMap<String, String>,
    /// The blank session was to start in a new worktree.
    worktree: Option<super::launch::KeptForm>,
}

/// Where the answers left by a closed chat wait for the session's next one.
#[derive(Clone, Copy)]
pub struct AnswerStore {
    /// The answers left for a chat of the session, which has them from now on.
    pub take: fn(SessionId, &mut App) -> Option<KeptAnswers>,
    /// Leaves answers for the next chat of the session.
    pub leave: fn(SessionId, KeptAnswers, &mut App),
}

impl gpui::Global for AnswerStore {}

pub(super) fn take_answers(session: SessionId, cx: &mut App) -> Option<KeptAnswers> {
    let store = cx.try_global::<AnswerStore>().copied()?;
    (store.take)(session, cx)
}

impl ChatView {
    /// The answers being written, if there are any.
    pub(crate) fn kept_answers(&self, cx: &App) -> Option<KeptAnswers> {
        let mut inline = self.kept_inline.clone();
        for (id, editor) in &self.async_answers {
            inline.insert(id.clone(), editor.read(cx).text().to_owned());
        }
        inline.retain(|_, text| !text.trim().is_empty());
        let picks = (self.picks.iter())
            .filter(|(_, picks)| picks.iter().any(|p| !p.is_empty()))
            .map(|(id, picks)| (id.clone(), picks.clone()));
        let forms = (self.forms.iter())
            .filter(|(_, form)| {
                let mut typed = form.own.iter().chain(&form.aside);
                form.open.is_some() || typed.any(|a| !a.is_blank())
            })
            .map(|(id, form)| (id.clone(), form.clone()));
        let kept = KeptAnswers {
            picks: picks.collect(),
            forms: forms.collect(),
            feedback: (self.denial_feedback.iter())
                .map(|(id, editor)| (id.clone(), editor.read(cx).text().to_owned()))
                .collect(),
            replied: (self.replied.iter())
                .map(|(id, reply)| (id.clone(), reply.clone()))
                .collect(),
            inline,
            worktree: self.kept_worktree_form(cx),
        };
        (kept != KeptAnswers::default()).then_some(kept)
    }

    /// Leaves the answers being written for the session's next chat, as
    /// this one closes.
    pub(crate) fn leave_answers(&self, cx: &mut App) {
        if let Some(answers) = self.answers_to_leave(cx)
            && let Some(store) = cx.try_global::<AnswerStore>().copied()
        {
            (store.leave)(self.session, answers, cx);
        }
    }

    /// The form of a new worktree goes with the chat, unless the user left
    /// it to set the project's worktrees up and means to come back.
    pub(super) fn answers_to_leave(&self, cx: &App) -> Option<KeptAnswers> {
        let mut kept = self.kept_answers(cx)?;
        if !self.setting_up_worktrees() {
            kept.worktree = None;
        }
        (kept != KeptAnswers::default()).then_some(kept)
    }

    /// Takes up what [`Self::kept_answers`] gave in an earlier process, or
    /// [`Self::leave_answers`] in an earlier chat. Text typed for requests
    /// no longer open is given back once the session's state is known, as
    /// it is in a chat that stays.
    pub(super) fn restore_answers(&mut self, kept: KeptAnswers, cx: &mut Context<Self>) {
        self.picks.extend(kept.picks);
        self.forms.extend(kept.forms);
        self.replied.extend(kept.replied);
        for (id, text) in kept.feedback {
            let editor = super::approval::card_editor(&text, cx);
            self.denial_feedback.insert(id, editor);
        }
        self.kept_inline = kept.inline;
        self.kept_form = kept.worktree;
    }

    /// Whether files dropped into an answer are still being read.
    pub(crate) fn answer_importing(&self) -> bool {
        (self.forms.values()).any(|form| form.own.iter().any(|a| !a.imports.is_empty()))
    }
}
