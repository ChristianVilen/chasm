//! The comments on a worktree's changes that aren't sent, kept while the
//! app starts itself again ([`crate::kept`]).

use chasm_protocol::WorktreeRef;
use gpui::App;
use serde::{Deserialize, Serialize};

use super::comments::Comment;
use super::{ChangesView, Drafting};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeptComments {
    comments: Vec<(WorktreeRef, Vec<Comment>)>,
    /// The comment being written on each worktree, with its text.
    writing: Vec<(WorktreeRef, Drafting, String)>,
    last_id: u64,
    /// Whether the panel showed.
    pub open: bool,
}

impl ChangesView {
    /// The comments not sent, if there are any.
    pub fn kept_comments(&self, open: bool, cx: &App) -> Option<KeptComments> {
        let comments = (self.comments.iter())
            .filter(|(_, list)| !list.is_empty())
            .map(|(worktree, list)| (worktree.clone(), list.clone()));
        let text = self.editor.read(cx).text();
        let shown = (self.worktree.as_ref().zip(self.drafting.as_ref()))
            .filter(|_| !text.trim().is_empty())
            .map(|(worktree, drafting)| (worktree.clone(), drafting.clone(), text.to_owned()));
        let parked = (self.parked.iter())
            .map(|(worktree, (drafting, text))| (worktree.clone(), drafting.clone(), text.clone()));
        let kept = KeptComments {
            comments: comments.collect(),
            writing: shown.into_iter().chain(parked).collect(),
            last_id: self.next_id,
            open,
        };
        (!kept.comments.is_empty() || !kept.writing.is_empty()).then_some(kept)
    }

    /// Takes up what [`Self::kept_comments`] gave in an earlier process,
    /// before the panel is aimed at a worktree, which brings back the
    /// comment being written there.
    pub fn restore_comments(&mut self, kept: KeptComments) {
        self.comments.extend(kept.comments);
        self.parked.extend(
            (kept.writing.into_iter())
                .map(|(worktree, drafting, text)| (worktree, (drafting, text))),
        );
        self.next_id = self.next_id.max(kept.last_id);
    }
}
