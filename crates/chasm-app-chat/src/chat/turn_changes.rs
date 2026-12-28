//! What the card of a turn's files opens in the changes panel.
//!
//! The panel shows a turn from the checkpoint before its prompt to the one
//! before the next, which can be gone or never taken, as in a removed
//! worktree or outside git. The card therefore asks chasmd for the turn's
//! changes as the panel would, and leads there only if there are any.

use std::collections::{HashMap, HashSet};

use chasm_client::TimelineView;
use chasm_model::{ActionId, ItemBody, SessionId, TurnId};
use chasm_protocol::{ChangeScope, FetchBody, FetchError, FetchReq, WorktreeRef};
use gpui::{App, Context};

use super::ChatView;
use super::facts::Place;

/// The chat asks its host to show what the turn of `prompt` changed in the
/// changes panel, at `file` if given.
pub struct OpenTurnChanges {
    pub worktree: WorktreeRef,
    pub session: SessionId,
    pub prompt: ActionId,
    /// Relative to the worktree, `/`-separated.
    pub file: Option<String>,
}

impl gpui::EventEmitter<OpenTurnChanges> for ChatView {}

/// When an answer was asked for: another worktree, turn or end of one can
/// change it.
#[derive(Clone, PartialEq)]
struct Asked {
    worktree: WorktreeRef,
    latest: Option<TurnId>,
    running: bool,
}

#[derive(Default)]
struct Answer {
    asked: Option<Asked>,
    /// The worktree the files are in, and their paths from it.
    files: Option<(WorktreeRef, HashSet<String>)>,
}

/// The files the panel lists for each turn a card was drawn of, by its
/// prompt.
#[derive(Default)]
pub(super) struct TurnChanges(HashMap<ActionId, Answer>);

/// A turn the panel can show.
#[derive(Clone)]
pub(super) struct Shows {
    pub worktree: WorktreeRef,
    pub prompt: ActionId,
}

/// The prompt whose changes `turn`'s are among: the one that started it, or
/// for a turn the agent began itself, the last one before it. A prompt that
/// steers a turn starts none.
fn prompt_of(view: &TimelineView, turn: TurnId) -> Option<ActionId> {
    let mut started = None;
    let mut prompted = None;
    let mut found = None;
    for row in view.rows.values() {
        if let ItemBody::UserMessage {
            action: Some(action),
            steers: None,
            ..
        } = row.item.body
            && (row.item.turn.is_none() || row.item.turn != prompted)
        {
            started = Some(action);
            prompted = row.item.turn;
        }
        if row.item.turn == Some(turn) {
            found = started;
        }
    }
    found
}

impl ChatView {
    /// The changes of `turn`, if the panel can show them as far as known,
    /// asking for them when that may have changed.
    pub(super) fn turn_shown(&mut self, turn: TurnId, cx: &mut Context<Self>) -> Option<Shows> {
        let facts = self.facts.as_ref()?;
        if matches!(facts.place, Some(Place::Folder | Place::Home)) {
            return None;
        }
        let worktree = self.worktree()?;
        let (prompt, latest) = {
            let view = super::timeline_view(self.hub.read(cx), &self.main)?;
            let latest = view.rows.values().rev().find_map(|r| r.item.turn);
            (prompt_of(view, turn)?, latest)
        };
        let running = (self.live_ref(cx))
            .is_some_and(|l| matches!(l.state.turn, chasm_model::TurnState::Running { .. }));
        let now = Asked {
            worktree: worktree.clone(),
            latest,
            running,
        };
        let answer = self.turn_changes.0.entry(prompt).or_default();
        // What was told stands until the new answer is in.
        let shown = (answer.files.as_ref()).is_some_and(|(at, _)| *at == worktree);
        if answer.asked.as_ref() != Some(&now) {
            answer.asked = Some(now.clone());
            self.ask_turn_changes(prompt, now, cx);
        }
        shown.then_some(Shows { worktree, prompt })
    }

    fn ask_turn_changes(&self, prompt: ActionId, asked: Asked, cx: &mut Context<Self>) {
        let session = self.session;
        let what = FetchReq::Changes {
            worktree: asked.worktree.clone(),
            scope: ChangeScope::Turn { session, prompt },
            turns_of: Some(session),
            ignore_whitespace: false,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |chat: &mut Self, _, body, cx| {
                let Some(answer) = chat.turn_changes.0.get_mut(&prompt) else {
                    return;
                };
                if answer.asked.as_ref() != Some(&asked) {
                    return;
                }
                answer.files = match body {
                    Ok(FetchBody::Changes { changes })
                        if !changes.turn_gone
                            && changes.unavailable.is_none()
                            && !changes.files.is_empty() =>
                    {
                        let files = changes.files.into_iter().map(|f| f.path).collect();
                        Some((asked.worktree, files))
                    }
                    Ok(_) | Err(FetchError::NotFound {}) => None,
                    // Not connected, say: the next draw asks again.
                    Err(_) => {
                        answer.asked = None;
                        return;
                    }
                };
                cx.notify();
            })
        });
    }

    /// The file an edit names at `path`, from the worktree, if the panel
    /// lists it in the turn `shows`.
    pub(super) fn file_shown(&self, shows: &Shows, path: &str, cx: &App) -> Option<String> {
        let file = self.file_target(path, None, cx)?.path;
        let (_, files) = self.turn_changes.0.get(&shows.prompt)?.files.as_ref()?;
        files.contains(&file).then_some(file)
    }

    pub(super) fn open_turn_changes(
        &self,
        shows: Shows,
        file: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(OpenTurnChanges {
            worktree: shows.worktree,
            session: self.session,
            prompt: shows.prompt,
            file,
        });
    }
}
