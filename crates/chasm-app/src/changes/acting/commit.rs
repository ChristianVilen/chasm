//! The button and the key that ask the agent to commit what is
//! uncommitted. What was asked is the app's to remember
//! (`crate::actions::commit`): a click in one window shows in the others.

use chasm_model::SessionId;
use chasm_protocol::Topic;
use gpui::{Div, Stateful, Subscription};

use super::bar::small_button;
use super::*;
use crate::changes::timeline::dirty;
use crate::sync::Lease;

#[derive(Default)]
pub(super) struct Commit {
    /// The recipient's `Live`, while the panel shows: whether it was asked
    /// before the app started.
    follows: Option<(SessionId, Lease, Subscription)>,
    /// The agent asked, by name, as drawn.
    asked: Option<&'static str>,
}

/// What the button says.
struct Offer {
    /// The agent was asked, by name.
    asked: Option<&'static str>,
    blocked: Option<Blocked>,
    tip: String,
}

impl ChangesView {
    /// Holds the recipient's `Live` while the panel shows.
    pub(in crate::changes) fn follow_recipient(&mut self, cx: &mut Context<Self>) {
        let to = (self.recipient.as_ref()).filter(|_| self.watching && self.worktree.is_some());
        let to = to.map(|r| r.id);
        if self.acting.commit.follows.as_ref().map(|(id, ..)| *id) != to {
            self.acting.commit.follows = to.map(|session| {
                let topic = Topic::Live { session };
                let lease = self.hub.update(cx, |hub, cx| hub.acquire(topic, cx));
                let observe = cx.observe(lease.cell(), |this, _, cx| this.find_commit(cx));
                (session, lease, observe)
            });
        }
        self.find_commit(cx);
    }

    /// Takes up what the recipient was asked before the app started.
    fn find_commit(&mut self, cx: &mut Context<Self>) {
        let (Some(to), Some(worktree)) = (&self.recipient, &self.worktree) else {
            return;
        };
        let Some(history) = self.timeline.history().filter(|h| dirty(h)) else {
            return;
        };
        let last = history.last_turn.as_ref();
        self.actions.update(cx, |actions, cx| {
            actions.find_commit(worktree, to.id, self.helper(), last, cx)
        });
    }

    /// The history was read.
    pub(in crate::changes) fn commit_told(&mut self, cx: &mut Context<Self>) {
        let clean =
            (self.timeline.history()).is_some_and(|h| h.uncommitted.is_some_and(|u| u.files == 0));
        match (&self.worktree, clean) {
            (Some(worktree), true) => {
                (self.actions).update(cx, |actions, cx| actions.commit_settled(worktree, cx))
            }
            _ => self.find_commit(cx),
        }
    }

    /// Something of the app's actions changed: draws again if the button
    /// says something else.
    pub(in crate::changes) fn commit_changed(&mut self, cx: &mut Context<Self>) {
        let asked = self.commit_asked(cx);
        if std::mem::replace(&mut self.acting.commit.asked, asked) != asked {
            cx.notify();
        }
    }

    /// The agent asked to commit here, by name.
    pub(in crate::changes) fn commit_asked(&self, cx: &App) -> Option<&'static str> {
        let here = |id| {
            self.agents.contains_key(&id) || self.recipient.as_ref().is_some_and(|r| r.id == id)
        };
        self.actions
            .read(cx)
            .commit_asked(self.worktree.as_ref()?, here)
    }

    /// None where there is nothing to commit, or something else is under
    /// way.
    fn commit_offer(&self, cx: &App) -> Option<Offer> {
        let history = self.timeline.history()?;
        let files = history.uncommitted?.files as usize;
        if files == 0 || history.rebase.is_some() || self.under_way().is_some() {
            return None;
        }
        let asked = self.commit_asked(cx);
        let files = plural(files, "file", "files");
        let tip = match (asked, &self.recipient, self.acting.standing.starts) {
            (Some(agent), ..) => format!("{agent} was asked to commit"),
            (None, None, Some(agent)) => format!("Start {agent} to commit {files}"),
            _ => format!("Ask {} to commit {files}", self.helper()),
        };
        let blocked = match asked {
            Some(_) => Some(Blocked {
                short: "asked".into(),
                tip: tip.clone(),
            }),
            None => self
                .acting
                .standing
                .offline
                .then(|| self.held_up())
                .flatten(),
        };
        Some(Offer {
            asked,
            blocked,
            tip,
        })
    }

    pub(in crate::changes) fn commit_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let offer = self.commit_offer(cx)?;
        let (id, label) = match offer.asked {
            Some(_) => ("changes-commit-asked", "Asked"),
            None => ("changes-commit", "Commit"),
        };
        let button = small_button(id, label, false, offer.blocked.as_ref(), String::new());
        let tip = offer.blocked.is_none().then_some(offer.tip);
        Some(
            button
                .when_some(tip, |d, tip| {
                    d.tooltip_beside(move |_, cx| crate::tooltip::keyed(tip.clone(), Some("C"), cx))
                })
                // A press here isn't one on the row, which shows the changes.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.ask_to_commit(cx);
                })),
        )
    }

    /// Asks the agent comments go to to commit what is uncommitted, or has
    /// one started where there is none. False if it didn't.
    pub(in crate::changes) fn ask_to_commit(&mut self, cx: &mut Context<Self>) -> bool {
        if !(self.commit_offer(cx)).is_some_and(|offer| offer.blocked.is_none()) {
            return false;
        }
        let Some(worktree) = self.worktree.clone() else {
            return false;
        };
        let Some(to) = self.recipient.clone() else {
            cx.emit(ChangesEvent::StartToCommit(worktree));
            return true;
        };
        let agent = self.helper();
        let asked = (self.actions).update(cx, |actions, cx| {
            actions.ask_to_commit(worktree, to.id, agent, cx)
        });
        if !asked {
            cx.emit(ChangesEvent::Failed(format!(
                "“{}” can't be asked now.",
                to.title
            )));
        }
        cx.notify();
        asked
    }

    /// The key's, which says so where no button does.
    pub(in crate::changes) fn key_commit(&mut self, cx: &mut Context<Self>) {
        let news = (self.timeline.history())
            .and_then(|h| h.base.as_ref())
            .is_some_and(|b| b.new_total > 0);
        let covered = self.wide() && !self.files().is_empty();
        let unseen = !self.timeline_open() && (news || covered);
        let asks = self.recipient.is_some();
        if self.ask_to_commit(cx) && unseen && asks {
            cx.emit(ChangesEvent::Said {
                text: format!("Asked {} to commit", self.helper()),
                undo: None,
            });
        }
    }
}
