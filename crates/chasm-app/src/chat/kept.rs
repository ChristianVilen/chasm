//! The answers being written in a chat, kept while the app starts itself
//! again ([`crate::kept`]).

use std::collections::HashMap;

use chasm_model::RequestId;
use gpui::{App, Context};
use serde::{Deserialize, Serialize};

use super::ChatView;
use super::dock::{Form, Picks};

/// Answers to a session's open requests and questions, none of them sent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeptAnswers {
    picks: Vec<(RequestId, Picks)>,
    forms: Vec<(RequestId, Form)>,
    /// The feedback a denial is to carry.
    feedback: Vec<(RequestId, String)>,
    /// By question, the answers to the ones asked inline.
    inline: HashMap<String, String>,
    /// The blank session was to start in a new worktree.
    worktree: Option<super::launch::KeptForm>,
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
            .filter(|(_, form)| form.open.is_some() || form.own.iter().any(|a| !a.is_blank()))
            .map(|(id, form)| (id.clone(), form.clone()));
        let kept = KeptAnswers {
            picks: picks.collect(),
            forms: forms.collect(),
            feedback: (self.denial_feedback.iter())
                .map(|(id, editor)| (id.clone(), editor.read(cx).text().to_owned()))
                .collect(),
            inline,
            worktree: self.kept_worktree_form(cx),
        };
        (kept != KeptAnswers::default()).then_some(kept)
    }

    /// Takes up what [`Self::kept_answers`] gave in an earlier process.
    /// Answers to requests no longer open go once the session's state is
    /// known, as they do in a chat that stays.
    pub(super) fn restore_answers(&mut self, kept: KeptAnswers, cx: &mut Context<Self>) {
        self.picks.extend(kept.picks);
        self.forms.extend(kept.forms);
        for (id, text) in kept.feedback {
            let editor = super::approval::card_editor(&text, cx);
            self.denial_feedback.insert(id, editor);
        }
        self.kept_inline = kept.inline;
        self.kept_form = kept.worktree;
    }

    /// Whether files dropped into an answer are still being read.
    pub(crate) fn answer_importing(&self) -> bool {
        (self.forms.values()).any(|form| form.own.iter().any(|a| a.importing > 0))
    }
}
