//! The comments on a worktree's changes that aren't sent, kept while the
//! app is closed or starts itself again, and should it crash, by the app,
//! which installs [`CommentStore`].

use chasm_protocol::WorktreeRef;
use gpui::{App, Context};
use serde::{Deserialize, Serialize};

use super::comments::{self, Comment};
use super::{ChangesView, Drafting, SendTo, Sending};
use crate::hosts::HostId;

/// Where the unsent comments of a changes panel are kept on disk.
#[derive(Clone, Copy)]
pub struct CommentStore {
    /// Has the file hold the panel's comments before returning.
    pub keep_now: fn(&HostId, Option<KeptComments>, &mut App),
}

impl gpui::Global for CommentStore {}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeptComments {
    comments: Vec<(WorktreeRef, Vec<Comment>)>,
    /// The comment being written on each worktree, with its text.
    writing: Vec<(WorktreeRef, Drafting, String)>,
    /// Who was picked to get them.
    picked: Vec<(WorktreeRef, SendTo)>,
    /// What chasmd hasn't acknowledged. It may have it, so it goes again under
    /// its ID, which chasmd does once.
    sending: Option<Sending>,
    last_id: u64,
    /// Whether the panel showed.
    pub open: bool,
}

impl ChangesView {
    /// The comments not sent, if there are any.
    pub fn kept_comments(&self, open: bool, cx: &App) -> Option<KeptComments> {
        let mut unsent = self.comments.clone();
        // The chat they go to starts without them: only this view knows
        // they were for it.
        let (sending, starting) = match &self.sending {
            Some(sending) if sending.to.is_none() => (None, Some(sending)),
            sending => (sending.clone(), None),
        };
        if let Some(sending) = starting {
            let list = unsent.entry(sending.worktree.clone()).or_default();
            comments::put_back(list, sending.comments.clone());
        }
        unsent.retain(|_, list| !list.is_empty());
        let text = self.editor.read(cx).text();
        let shown = (self.worktree.as_ref().zip(self.drafting.as_ref()))
            .filter(|_| !text.trim().is_empty())
            .map(|(worktree, drafting)| (worktree.clone(), drafting.clone(), text.to_owned()));
        let parked = (self.parked.iter())
            .map(|(worktree, (drafting, text))| (worktree.clone(), drafting.clone(), text.clone()));
        let mut comments: Vec<_> = unsent.into_iter().collect();
        let mut picked = self.picked_recipients();
        let mut writing: Vec<_> = shown.into_iter().chain(parked).collect();
        // The same comments are the same file.
        comments.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
        picked.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
        writing.sort_by(|(a, ..), (b, ..)| a.path.cmp(&b.path));
        let kept = KeptComments {
            comments,
            picked,
            writing,
            // It comes back to learn what became of what is on its way.
            open: open || sending.is_some(),
            sending,
            last_id: self.next_id,
        };
        let none = kept.comments.is_empty()
            && kept.writing.is_empty()
            && kept.sending.is_none()
            && kept.picked.is_empty();
        (!none).then_some(kept)
    }

    /// Has all of it on disk before a send leaves: whenever the app ends, the
    /// next process has it and goes on with it.
    pub(super) fn keep_now(&self, cx: &mut App) {
        let Some(store) = cx.try_global::<CommentStore>().copied() else {
            return;
        };
        let (host, kept) = (
            self.hub.read(cx).host().clone(),
            self.kept_comments(true, cx),
        );
        (store.keep_now)(&host, kept, cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn drop_comments_for_test(&mut self) {
        self.comments.clear();
    }

    /// The editor of the comment being written, which changes without this
    /// view.
    pub fn editor(&self) -> gpui::Entity<chasm_editor::Editor> {
        self.editor.clone()
    }

    /// Takes up what [`Self::kept_comments`] gave in an earlier process,
    /// before the panel is aimed at a worktree, which brings back the
    /// comment being written there.
    pub fn restore_comments(&mut self, kept: KeptComments, cx: &mut Context<Self>) {
        self.comments.extend(kept.comments);
        for (worktree, to) in kept.picked {
            self.pick_recipient(worktree, to);
        }
        self.parked.extend(
            (kept.writing.into_iter())
                .map(|(worktree, drafting, text)| (worktree, (drafting, text))),
        );
        self.next_id = self.next_id.max(kept.last_id);
        if let Some(sending) = kept.sending
            && let Some(to) = sending.to
        {
            let (text, threads) = (sending.text.clone(), sending.threads.clone());
            self.hub.update(cx, |hub, _| {
                if hub.pending().iter().all(|(id, _)| *id != sending.id) {
                    let action = crate::actions::comments_action(to, text, threads);
                    hub.act_with_id(sending.id, action);
                }
            });
            self.sending = Some(sending);
        }
    }
}
