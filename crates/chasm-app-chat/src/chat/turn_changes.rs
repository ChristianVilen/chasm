//! What the card of a turn's files opens in the changes panel, and the
//! frozen git-snapshot file list merged into the card.
//!
//! The panel shows a turn from the checkpoint before its prompt to its
//! end-of-turn checkpoint (or the next prompt's start), which can be gone
//! or never taken, as in a removed worktree or outside git. The card asks
//! chasmd for the turn's changes, uses them to show files edited via shell
//! commands when the turn has a frozen, non-shared snapshot, and loads a
//! file's full patch lazily only when its row is opened.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use chasm_client::TimelineView;
use chasm_model::{ActionId, ItemBody, SessionId, TurnId};
use chasm_protocol::{
    ChangeScope, ChangedFile, FetchBody, FetchError, FetchReq, FilePatch, WorktreeRef,
};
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

pub(super) enum LazyPatch {
    Loading,
    Ready(FilePatch),
    Failed,
}

#[derive(Default)]
struct Answer {
    asked: Option<Asked>,
    /// The worktree the files are in, and their paths from it (for "Show
    /// changes" and "Open diff" in the Changes panel).
    files: Option<(WorktreeRef, HashSet<String>)>,
    /// Frozen, non-shared git-snapshot files for merging into the chat card.
    card: Option<(WorktreeRef, Vec<ChangedFile>)>,
    /// Lazily loaded patches for files opened in the card, keyed by
    /// worktree-relative path.
    patches: HashMap<String, LazyPatch>,
    /// Incremented whenever a lazy patch finishes loading so the card row
    /// remeasures.
    patch_rev: u64,
}

/// The files the panel lists for each turn a card was drawn of, by its
/// prompt.
#[derive(Default)]
pub(super) struct TurnChanges(HashMap<ActionId, Answer>);

#[cfg(test)]
impl TurnChanges {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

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

/// Maps each prompt in `view` to the last finished root turn belonging to it
/// (excluding `running` and a turn cut by `view.older`).
fn last_finished_turns(view: &TimelineView, running: Option<TurnId>) -> Vec<(ActionId, TurnId)> {
    let mut steer_root: HashMap<TurnId, TurnId> = HashMap::new();
    for row in view.rows.values() {
        if let ItemBody::UserMessage {
            steers: Some(of), ..
        } = row.item.body
            && let Some(turn) = row.item.turn
        {
            let root = steer_root.get(&of).copied().unwrap_or(of);
            steer_root.insert(turn, root);
        }
    }
    let root = |t: TurnId| steer_root.get(&t).copied().unwrap_or(t);
    let running = running.map(root);
    let cut = view
        .older
        .as_ref()
        .and_then(|_| view.rows.values().next()?.item.turn)
        .map(root);

    let mut started = None;
    let mut prompted = None;
    let mut order: Vec<ActionId> = Vec::new();
    let mut last_turn: HashMap<ActionId, TurnId> = HashMap::new();
    let mut has_work: HashSet<ActionId> = HashSet::new();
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
        if let (Some(action), Some(turn)) = (started, row.item.turn) {
            let turn = root(turn);
            if Some(turn) != running && Some(turn) != cut {
                if !last_turn.contains_key(&action) {
                    order.push(action);
                }
                last_turn.insert(action, turn);
                if matches!(
                    row.item.body,
                    ItemBody::ToolCall { .. }
                        | ItemBody::Subagent { .. }
                        | ItemBody::TurnDiff { .. }
                ) {
                    has_work.insert(action);
                }
            }
        }
    }
    order
        .into_iter()
        .filter(|action| has_work.contains(action))
        .filter_map(|action| Some((action, *last_turn.get(&action)?)))
        .collect()
}

impl ChatView {
    /// Ensures turn changes have been requested for every finished prompt in
    /// the visible timeline (including turns that only ran shell commands)
    /// and returns a version hash per turn that has frozen git-changed files
    /// to show in its card.
    pub(super) fn sync_turn_changes(
        &mut self,
        running: Option<TurnId>,
        cx: &mut Context<Self>,
    ) -> HashMap<TurnId, u64> {
        let mut git_files = HashMap::new();
        let Some(facts) = self.facts.as_ref() else {
            return git_files;
        };
        if matches!(facts.place, Some(Place::Folder | Place::Home)) {
            return git_files;
        }
        let Some(worktree) = self.worktree() else {
            return git_files;
        };
        let (finished, latest) = {
            let Some(view) = super::timeline_view(self.hub.read(cx), &self.main) else {
                return git_files;
            };
            let latest = view.rows.values().rev().find_map(|r| r.item.turn);
            (last_finished_turns(view, running), latest)
        };
        let now = Asked {
            worktree: worktree.clone(),
            latest,
            running: running.is_some(),
        };
        for (prompt, turn) in finished {
            let answer = self.turn_changes.0.entry(prompt).or_default();
            if let Some((at, files)) = &answer.card
                && *at == worktree
                && !files.is_empty()
            {
                let mut h = DefaultHasher::new();
                for f in files {
                    f.path.hash(&mut h);
                    f.old_path.hash(&mut h);
                    f.status.hash(&mut h);
                    f.lines.hash(&mut h);
                }
                answer.patch_rev.hash(&mut h);
                git_files.insert(turn, h.finish());
            }
            if answer.asked.as_ref() != Some(&now) {
                answer.asked = Some(now.clone());
                self.ask_turn_changes(prompt, now.clone(), cx);
            }
        }
        git_files
    }

    /// The frozen, non-shared git-snapshot files for `turn`, if `turn` is
    /// the last finished turn of its prompt and chasmd has returned them.
    pub(super) fn turn_card_files(
        &self,
        turn: TurnId,
        cx: &App,
    ) -> Option<(ActionId, WorktreeRef, Vec<ChangedFile>)> {
        let facts = self.facts.as_ref()?;
        if matches!(facts.place, Some(Place::Folder | Place::Home)) {
            return None;
        }
        let worktree = self.worktree()?;
        let running = match self.live_ref(cx).map(|l| &l.state.turn) {
            Some(chasm_model::TurnState::Running { turn, .. }) => Some(*turn),
            _ => None,
        };
        let view = super::timeline_view(self.hub.read(cx), &self.main)?;
        let (prompt, _) = last_finished_turns(view, running)
            .into_iter()
            .find(|(_, t)| *t == turn)?;
        let answer = self.turn_changes.0.get(&prompt)?;
        let (at, files) = answer.card.as_ref()?;
        if *at != worktree || files.is_empty() {
            return None;
        }
        Some((prompt, worktree, files.clone()))
    }

    /// Returns the lazily loaded patch for `file` in `prompt`, starting a
    /// `FetchReq::ChangedFile` on first open.
    pub(super) fn ensure_file_patch(
        &mut self,
        prompt: ActionId,
        worktree: &WorktreeRef,
        file: &ChangedFile,
        cx: &mut Context<Self>,
    ) -> &LazyPatch {
        let need_fetch = !self
            .turn_changes
            .0
            .get(&prompt)
            .is_some_and(|a| a.patches.contains_key(&file.path));
        if need_fetch {
            self.fetch_file_patch(prompt, worktree, file, cx);
        }
        self.turn_changes
            .0
            .get(&prompt)
            .and_then(|a| a.patches.get(&file.path))
            .expect("inserted above")
    }

    /// Starts a `FetchReq::ChangedFile` for `file` in `prompt`, replacing any
    /// previous failed state, and settles any pending card diff copy once it
    /// arrives.
    pub(super) fn fetch_file_patch(
        &mut self,
        prompt: ActionId,
        worktree: &WorktreeRef,
        file: &ChangedFile,
        cx: &mut Context<Self>,
    ) {
        let answer = self.turn_changes.0.entry(prompt).or_default();
        answer.patches.insert(file.path.clone(), LazyPatch::Loading);
        let session = self.session;
        let path = file.path.clone();
        let what = FetchReq::ChangedFile {
            worktree: worktree.clone(),
            scope: ChangeScope::Turn { session, prompt },
            path: path.clone(),
            old_path: file.old_path.clone(),
            ignore_whitespace: false,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |chat: &mut Self, _, body, cx| {
                let Some(answer) = chat.turn_changes.0.get_mut(&prompt) else {
                    return;
                };
                let state = match body {
                    Ok(FetchBody::ChangedFile { patch }) => LazyPatch::Ready(patch),
                    _ => LazyPatch::Failed,
                };
                answer.patches.insert(path, state);
                answer.patch_rev = answer.patch_rev.wrapping_add(1);
                chat.finish_diff_copy(cx);
                chat.invalidate(cx);
            })
        });
    }

    /// Returns the current lazy patch state for `path` in `prompt`, without
    /// triggering a fetch.
    pub(super) fn file_patch_state(&self, prompt: ActionId, path: &str) -> Option<&LazyPatch> {
        self.turn_changes.0.get(&prompt)?.patches.get(path)
    }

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
            turns_of: None,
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
                match body {
                    Ok(FetchBody::Changes { changes })
                        if !changes.turn_gone
                            && changes.unavailable.is_none()
                            && !changes.files.is_empty() =>
                    {
                        let paths: HashSet<String> =
                            changes.files.iter().map(|f| f.path.clone()).collect();
                        answer.files = Some((asked.worktree.clone(), paths));
                        // Only a verified, non-shared end-of-turn snapshot populates the card.
                        if changes.end_snapshot && !changes.live && !changes.shared {
                            answer.card = Some((asked.worktree, changes.files));
                        } else {
                            answer.card = None;
                        }
                    }
                    Ok(_) | Err(FetchError::NotFound {}) => {
                        answer.files = None;
                        answer.card = None;
                    }
                    // Not connected, say: the next draw asks again.
                    Err(_) => {
                        answer.asked = None;
                        return;
                    }
                }
                chat.finish_diff_copy(cx);
                chat.invalidate(cx);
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
