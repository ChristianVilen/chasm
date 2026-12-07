//! The changes panel: a worktree's changed files as a tree beside the
//! tabs, one file's diff, and comments on its lines sent to an agent as
//! one prompt.
//!
//! It shows one of three scopes ([`ChangeScope`]): the branch's changes
//! since its base, the uncommitted ones, or one turn of the agent it
//! sends to, stepped through with ‹ and ›. chasmd lists the files and,
//! for the selected one, reads its patch; the panel draws it as the chat
//! draws an edit ([`crate::chat::diff`]), in a list that lays out only
//! the rows in view.
//!
//! A click on a line opens a comment on it under the diff; Enter adds it,
//! Esc drops it. Comments are kept per worktree until sent: "Send N
//! comments" sends them as one prompt ([`comments::prompt`]) to the agent,
//! queued while it works, without touching its composer.

pub mod comments;
pub mod tree;

use std::collections::HashMap;
use std::ops::Range;

use chasm_editor::{Editor, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, ChangeScope, ChangedFile, Changes, FetchBody, FetchId, FetchReq, FilePatch,
    TurnSummary, WorktreeRef,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    SharedString, UniformListScrollHandle, Window, actions, div, prelude::*, px, relative,
    uniform_list,
};

use self::comments::Comment;
use self::tree::TreeRow;
use crate::actions::Actions;
use crate::chat::diff::{self, Prepared, Row};
use crate::remove_worktree::{Look, button, fetch_error};
use crate::style;
use crate::sync::{Acked, Fetched, SyncHub};

/// The key context of the panel, and of its comment's editor.
pub const KEY_CONTEXT: &str = "Changes";
const COMMENT_CONTEXT: &str = "ChangesComment";

/// How long the panel waits to ask again for the files to change after
/// asking failed.
const WATCH_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

actions!(changes, [Close, AddComment, CancelComment]);

pub fn init(cx: &mut App) {
    let comment = format!("{COMMENT_CONTEXT} > Editor");
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", AddComment, Some(comment.as_str())),
        KeyBinding::new("escape", CancelComment, Some(comment.as_str())),
    ]);
}

/// What the panel asks of the shell.
pub enum ChangesEvent {
    Close,
}

/// The agent comments go to, whose turns the panel offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipient {
    pub id: SessionId,
    pub title: String,
    /// Its agent is in a turn.
    pub working: bool,
}

/// The list of changed files.
enum Listing {
    Loading,
    Ready(Changes),
    Failed(String),
}

/// The selected file's diff.
enum Shown {
    None,
    Loading,
    /// The rows of the file at `path`, ready to draw.
    Diff {
        path: String,
        prepared: Box<Prepared>,
    },
    /// Why there is no diff to show.
    Note(String),
}

/// A comment being written, on a row of the shown diff.
struct Drafting {
    path: String,
    line: Option<u32>,
    removed: bool,
    excerpt: String,
    /// Its row in the diff, if the diff shown still has it.
    row: Option<usize>,
}

/// Comments sent and not yet acknowledged.
struct Sending {
    id: ActionId,
    worktree: WorktreeRef,
    to: String,
    comments: Vec<Comment>,
}

pub struct ChangesView {
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    worktree: Option<WorktreeRef>,
    recipient: Option<Recipient>,
    scope: ChangeScope,
    listing: Listing,
    /// The list asked for and not answered yet: one at a time.
    listing_req: Option<(FetchId, FetchReq)>,
    /// The list changed after `listing_req` was asked: asks again.
    listing_dirty: bool,
    /// The recipient's turns in the worktree, the latest first.
    turns: Vec<TurnSummary>,
    rows: Vec<TreeRow>,
    /// The selected file, by its index in the listing.
    selected: Option<usize>,
    shown: Shown,
    /// The patch asked for and not answered yet: one at a time.
    shown_req: Option<(FetchId, FetchReq)>,
    /// The patch changed after `shown_req` was asked: asks again.
    shown_dirty: bool,
    /// The panel shows, so it reads the changes again as the files change.
    watching: bool,
    /// chasmd's count of the worktree's changes as last answered.
    moved: Option<u64>,
    /// The wait for the worktree's files to change, while watching.
    watch_req: Option<(FetchId, FetchReq)>,
    /// The changes moved while a comment was being written: read again
    /// once it is added or dropped, so its line can't go from under it.
    held: bool,
    /// Comments not sent yet, by worktree.
    comments: HashMap<WorktreeRef, Vec<Comment>>,
    drafting: Option<Drafting>,
    editor: Entity<Editor>,
    sending: Option<Sending>,
    /// What the last send came to.
    outcome: Option<(String, bool)>,
    /// The panel takes the keys back at the next render, the comment's
    /// editor having gone.
    refocus: bool,
    diff_scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<ChangesEvent> for ChangesView {}

impl Focusable for ChangesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChangesView {
    pub fn new(actions: Entity<Actions>, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, fetched: &Fetched, cx| {
            this.fetched(fetched, cx)
        })
        .detach();
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_markdown(false, cx);
            chasm_ui::theme::follow_zoom(&mut editor, |_| comment_style(), cx);
            editor
        });
        Self {
            hub,
            actions,
            worktree: None,
            recipient: None,
            scope: ChangeScope::Branch {},
            listing: Listing::Loading,
            listing_req: None,
            listing_dirty: false,
            turns: Vec::new(),
            rows: Vec::new(),
            selected: None,
            shown: Shown::None,
            shown_req: None,
            shown_dirty: false,
            watching: false,
            moved: None,
            watch_req: None,
            held: false,
            comments: HashMap::new(),
            drafting: None,
            editor,
            sending: None,
            outcome: None,
            refocus: false,
            diff_scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Shows `worktree`'s changes, commenting to `recipient`, and asks
    /// for them if they aren't what it shows; true if it asked. A new
    /// worktree starts on its branch's changes; a turn of an agent no
    /// longer the recipient goes back to them too.
    pub fn set_target(
        &mut self,
        worktree: Option<WorktreeRef>,
        recipient: Option<Recipient>,
        cx: &mut Context<Self>,
    ) -> bool {
        if worktree == self.worktree && recipient == self.recipient {
            return false;
        }
        let moved = worktree != self.worktree;
        let turn_gone = match &self.scope {
            ChangeScope::Turn { session, .. } => {
                recipient.as_ref().is_none_or(|r| r.id != *session)
            }
            _ => false,
        };
        let other_agent = recipient.as_ref().map(|r| r.id) != self.recipient.as_ref().map(|r| r.id);
        // A turn starting or ending changes the turns, and the files of one
        // that ended may have settled since chasmd last said they changed.
        let turn_moved = !other_agent
            && recipient.as_ref().map(|r| r.working) != self.recipient.as_ref().map(|r| r.working);
        self.worktree = worktree;
        self.recipient = recipient;
        if other_agent {
            self.turns.clear();
        }
        if moved {
            self.outcome = None;
            self.moved = None;
            self.unwatch(cx);
            self.watch(cx);
        }
        if moved || turn_gone {
            self.scope = ChangeScope::Branch {};
            self.clear();
        }
        cx.notify();
        if moved || turn_gone || other_agent {
            self.refresh(cx);
            return true;
        }
        if turn_moved {
            self.moved_on(cx);
            return true;
        }
        false
    }

    /// The changes moved: reads them again, or once the comment being
    /// written is added or dropped.
    fn moved_on(&mut self, cx: &mut Context<Self>) {
        if self.drafting.is_some() {
            self.held = true;
        } else {
            self.refresh(cx);
        }
    }

    /// Starts or stops reading the changes again as the worktree's files
    /// change, as the panel shows or hides.
    pub fn set_watching(&mut self, watching: bool, cx: &mut Context<Self>) {
        self.watching = watching;
        if !watching {
            self.unwatch(cx);
            self.moved = None;
        }
        self.watch(cx);
    }

    /// Ends the wait for the files to change, if one is out. Its answer
    /// is ignored.
    fn unwatch(&mut self, cx: &mut Context<Self>) {
        if let Some((req, _)) = self.watch_req.take() {
            self.hub
                .update(cx, |hub, _| hub.fetch(FetchReq::FilesMovedEnd { req }));
        }
    }

    /// Asks chasmd to answer once the worktree's files change, unless it
    /// was asked already.
    fn watch(&mut self, cx: &mut Context<Self>) {
        if !self.watching || self.watch_req.is_some() {
            return;
        }
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        let what = FetchReq::FilesMoved {
            worktree,
            seen: self.moved.unwrap_or(0),
        };
        let id = self.hub.update(cx, |hub, _| hub.fetch(what.clone()));
        self.watch_req = Some((id, what));
    }

    /// The worktree's files changed, or didn't, as `body` says: reads the
    /// changes again if they did, and waits for the next change.
    fn files_moved(
        &mut self,
        body: &Result<FetchBody, chasm_protocol::FetchError>,
        cx: &mut Context<Self>,
    ) {
        match body {
            Ok(FetchBody::FilesMoved { moved }) => {
                // The first answer may follow a change the list read before
                // it missed.
                if self.moved.replace(*moved) != Some(*moved) {
                    self.moved_on(cx);
                }
                self.watch(cx);
            }
            // Not connected, or the worktree is gone for now: asks again
            // in a while rather than at once.
            _ => {
                let asked = self.worktree.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(WATCH_RETRY).await;
                    this.update(cx, |this, cx| {
                        if this.worktree == asked {
                            this.watch(cx);
                        }
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// Forgets what was listed and shown, which was of another target.
    fn clear(&mut self) {
        self.listing = Listing::Loading;
        self.rows.clear();
        self.selected = None;
        self.shown = Shown::None;
        self.drop_draft();
    }

    fn drop_draft(&mut self) {
        if self.drafting.take().is_some() {
            self.refocus = true;
        }
    }

    /// Reads the changes held back while a comment was written.
    fn release(&mut self, cx: &mut Context<Self>) {
        if self.drafting.is_none() && std::mem::take(&mut self.held) {
            self.refresh(cx);
        }
    }

    /// The list the panel shows.
    fn listing_want(&self) -> Option<FetchReq> {
        Some(FetchReq::Changes {
            worktree: self.worktree.clone()?,
            scope: self.scope.clone(),
            turns_of: self.recipient.as_ref().map(|r| r.id),
        })
    }

    /// Asks for the scope's files again, once the list asked for before
    /// is answered.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.held = false;
        let Some(what) = self.listing_want() else {
            self.listing = Listing::Failed("No worktree is selected.".into());
            self.turns.clear();
            self.rows.clear();
            self.selected = None;
            self.shown = Shown::None;
            return cx.notify();
        };
        if self.listing_req.is_some() {
            // Its answer, if no longer wanted or older than a change,
            // asks again.
            self.listing_dirty = true;
            return;
        }
        if matches!(self.listing, Listing::Failed(_)) {
            self.listing = Listing::Loading;
        }
        let id = self.hub.update(cx, |hub, _| hub.fetch(what.clone()));
        self.listing_req = Some((id, what));
        cx.notify();
    }

    fn set_scope(&mut self, scope: ChangeScope, cx: &mut Context<Self>) {
        if scope == self.scope {
            return self.refresh(cx);
        }
        self.scope = scope;
        self.clear();
        self.refresh(cx);
    }

    /// The turn the scope shows, by its index in `turns`.
    fn turn_index(&self) -> Option<usize> {
        let ChangeScope::Turn { prompt, .. } = &self.scope else {
            return None;
        };
        self.turns.iter().position(|t| t.prompt == *prompt)
    }

    fn show_turn(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(turn), Some(recipient)) = (self.turns.get(index), &self.recipient) else {
            return;
        };
        let scope = ChangeScope::Turn {
            session: recipient.id,
            prompt: turn.prompt,
        };
        self.set_scope(scope, cx);
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if self
            .listing_req
            .as_ref()
            .is_some_and(|(id, _)| *id == fetched.req)
        {
            let (_, asked) = self.listing_req.take().expect("checked");
            let dirty = std::mem::take(&mut self.listing_dirty);
            if Some(&asked) != self.listing_want().as_ref() {
                return self.refresh(cx);
            }
            match &fetched.body {
                Ok(FetchBody::Changes { changes }) => self.listed(changes.clone(), cx),
                Ok(other) => self.listing = Listing::Failed(format!("chasmd answered {other:?}")),
                Err(e) => self.listing = Listing::Failed(fetch_error(e)),
            }
            if dirty {
                self.refresh(cx);
            }
            cx.notify();
        } else if self
            .shown_req
            .as_ref()
            .is_some_and(|(id, _)| *id == fetched.req)
        {
            let (_, asked) = self.shown_req.take().expect("checked");
            let dirty = std::mem::take(&mut self.shown_dirty);
            if Some(&asked) != self.patch_want().as_ref() {
                return self.fetch_patch(cx);
            }
            self.shown = match &fetched.body {
                Ok(FetchBody::ChangedFile { patch }) => self.prepare(patch),
                Ok(other) => Shown::Note(format!("chasmd answered {other:?}")),
                Err(e) => Shown::Note(format!("It can't be shown: {}", fetch_error(e))),
            };
            self.place_draft();
            if dirty {
                self.fetch_patch(cx);
            }
            cx.notify();
        } else if self
            .watch_req
            .as_ref()
            .is_some_and(|(id, _)| *id == fetched.req)
        {
            self.watch_req = None;
            self.files_moved(&fetched.body, cx);
        }
    }

    fn listed(&mut self, changes: Changes, cx: &mut Context<Self>) {
        self.turns = changes.turns.clone();
        if changes.turn_gone {
            // A rewind discarded the turn shown: the latest left, else the
            // branch's changes.
            let latest = self.turns.first().zip(self.recipient.as_ref());
            let scope = latest.map_or(ChangeScope::Branch {}, |(turn, to)| ChangeScope::Turn {
                session: to.id,
                prompt: turn.prompt,
            });
            return self.set_scope(scope, cx);
        }
        // The file shown stays shown while it is still listed.
        let path = self.selected_file().map(|f| f.path.clone());
        let paths: Vec<&str> = changes.files.iter().map(|f| f.path.as_str()).collect();
        self.rows = tree::rows(&paths);
        let again = path.and_then(|p| changes.files.iter().position(|f| f.path == p));
        let first = self.rows.iter().find_map(|r| match r {
            TreeRow::File { index, .. } => Some(*index),
            TreeRow::Dir { .. } => None,
        });
        self.listing = Listing::Ready(changes);
        // `select` reads the file by index: point it at the new list.
        self.selected = again;
        self.select(again.or(first), cx);
    }

    fn files(&self) -> &[ChangedFile] {
        match &self.listing {
            Listing::Ready(changes) => &changes.files,
            _ => &[],
        }
    }

    fn selected_file(&self) -> Option<&ChangedFile> {
        self.files().get(self.selected?)
    }

    /// Shows the file at `index` of the list, reading its patch again. A
    /// comment being written stays if the file does.
    fn select(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let same = index.is_some() && index == self.selected;
        self.selected = index;
        if !same {
            self.drop_draft();
            self.shown = Shown::None;
            self.diff_scroll
                .scroll_to_item(0, gpui::ScrollStrategy::Top);
        }
        match self.selected_file() {
            None => self.shown = Shown::None,
            Some(file) if file.lines.is_none() => {
                self.shown = Shown::Note("A binary file: its changes aren't shown.".into());
            }
            Some(_) => {
                if !matches!(self.shown, Shown::Diff { .. }) {
                    self.shown = Shown::Loading;
                }
                self.fetch_patch(cx);
            }
        }
        cx.notify();
    }

    /// The patch the panel shows.
    fn patch_want(&self) -> Option<FetchReq> {
        let file = self.selected_file().filter(|f| f.lines.is_some())?;
        Some(FetchReq::ChangedFile {
            worktree: self.worktree.clone()?,
            scope: self.scope.clone(),
            path: file.path.clone(),
            old_path: file.old_path.clone(),
        })
    }

    /// Asks for the selected file's patch, once the one asked for before
    /// is answered.
    fn fetch_patch(&mut self, cx: &mut Context<Self>) {
        let Some(what) = self.patch_want() else {
            return;
        };
        if self.shown_req.is_some() {
            // Its answer, if no longer wanted or older than a change,
            // asks again.
            self.shown_dirty = true;
            return;
        }
        let id = self.hub.update(cx, |hub, _| hub.fetch(what.clone()));
        self.shown_req = Some((id, what));
    }

    fn prepare(&self, patch: &FilePatch) -> Shown {
        let path = self.selected_file().map_or("", |f| f.path.as_str());
        match patch {
            FilePatch::Hunks { hunks, truncated } => {
                let mut prepared = Prepared::capped(path, &diff::patch_hunks(hunks), usize::MAX);
                if *truncated {
                    // The cut-off lines aren't counted, only said to be.
                    prepared.hidden = prepared.hidden.max(1);
                }
                Shown::Diff {
                    path: path.to_owned(),
                    prepared: Box::new(prepared),
                }
            }
            FilePatch::Binary {} => Shown::Note("A binary file: its changes aren't shown.".into()),
            FilePatch::TooLarge {} => Shown::Note("Its changes are too large to show.".into()),
            FilePatch::Unchanged {} => {
                Shown::Note("Its content is the same; only its mode or path changed.".into())
            }
        }
    }

    /// Finds the comment being written's line in the diff shown again.
    fn place_draft(&mut self) {
        let (Some(drafting), Shown::Diff { path, prepared }) = (&mut self.drafting, &self.shown)
        else {
            return;
        };
        drafting.row = (*path == drafting.path)
            .then(|| {
                prepared.rows.iter().enumerate().position(|(i, row)| {
                    matches!(row, Row::Line { sign, number, .. }
                        if *number == drafting.line
                            && (*sign == diff::Sign::Removed) == drafting.removed
                            && prepared.line(i).as_ref() == Some(&drafting.excerpt))
                })
            })
            .flatten();
    }

    /// Starts a comment on row `row` of the shown diff.
    fn draft(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Diff { path, prepared } = &self.shown else {
            return;
        };
        let Some(Row::Line { sign, number, .. }) = prepared.rows.get(row) else {
            return;
        };
        self.drafting = Some(Drafting {
            path: path.clone(),
            line: *number,
            removed: *sign == diff::Sign::Removed,
            excerpt: prepared.line(row).unwrap_or_default(),
            row: Some(row),
        });
        self.refocus = false;
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        window.focus(&self.editor.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().trim().to_owned();
        let (Some(drafting), Some(worktree)) = (self.drafting.take(), self.worktree.clone()) else {
            return;
        };
        if text.is_empty() {
            self.drafting = Some(drafting);
            return;
        }
        let comment = Comment {
            scope: self.scope_label(),
            path: drafting.path,
            line: drafting.line,
            removed: drafting.removed,
            excerpt: drafting.excerpt,
            text,
        };
        self.comments.entry(worktree).or_default().push(comment);
        self.outcome = None;
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        window.focus(&self.focus, cx);
        self.release(cx);
        cx.notify();
    }

    fn cancel_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drafting = None;
        window.focus(&self.focus, cx);
        self.release(cx);
        cx.notify();
    }

    fn remove_comment(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(list) = self
            .worktree
            .as_ref()
            .and_then(|w| self.comments.get_mut(w))
            && index < list.len()
        {
            list.remove(index);
        }
        cx.notify();
    }

    /// The comments on this worktree, not sent yet.
    fn pending(&self) -> &[Comment] {
        (self.worktree.as_ref())
            .and_then(|w| self.comments.get(w))
            .map_or(&[], Vec::as_slice)
    }

    /// Sends this worktree's comments as one prompt. They leave the list
    /// while on their way, and come back if chasmd refuses them.
    fn send(&mut self, cx: &mut Context<Self>) {
        let (Some(recipient), Some(worktree)) = (self.recipient.clone(), self.worktree.clone())
        else {
            return;
        };
        if self.pending().is_empty() || self.sending.is_some() {
            return;
        }
        let comments = self.comments.remove(&worktree).unwrap_or_default();
        let text = comments::prompt(&comments);
        let id = self
            .actions
            .update(cx, |a, cx| a.send_text(recipient.id, text, cx));
        match id {
            Some(id) => {
                self.sending = Some(Sending {
                    id,
                    worktree,
                    to: recipient.title,
                    comments,
                });
            }
            None => {
                self.comments.insert(worktree, comments);
                self.outcome = Some(("They can't be sent now.".into(), false));
            }
        }
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Some(sending) = self.sending.take_if(|s| s.id == acked.id) else {
            return;
        };
        let outcome = match &acked.result {
            ActResult::Done { .. } => (
                format!(
                    "Sent {} to {}.",
                    plural(sending.comments.len(), "comment"),
                    sending.to
                ),
                true,
            ),
            ActResult::Rejected { reason } => {
                let list = self.comments.entry(sending.worktree.clone()).or_default();
                list.splice(0..0, sending.comments);
                (
                    format!("Not sent: {}", crate::actions::draft::describe(reason)),
                    false,
                )
            }
        };
        if self.worktree.as_ref() == Some(&sending.worktree) {
            self.outcome = Some(outcome);
        }
        cx.notify();
    }

    /// The scope as a comment's prompt names it.
    fn scope_label(&self) -> String {
        match &self.scope {
            ChangeScope::Branch {} => "the branch's changes".into(),
            ChangeScope::Uncommitted {} => "the uncommitted changes".into(),
            ChangeScope::Turn { .. } => match self.turn_index().map(|i| &self.turns[i]) {
                Some(turn) => format!("the changes of the turn “{}”", turn.title),
                None => "the changes of one turn".into(),
            },
        }
    }

    /// This scope's comments on the file at `path`.
    fn comments_on<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Comment> + 'a {
        let scope = self.scope_label();
        (self.pending().iter()).filter(move |c| c.path == path && c.scope == scope)
    }
}

fn plural(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

/// Rendering.
impl ChangesView {
    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .px(style::space::S8)
                .h(style::height::H22)
                .flex()
                .items_center()
                .rounded(style::radius::R4)
                .text_size(style::size::S12)
                .text_color(if on { style::strong() } else { style::muted() })
                .when(on, |d| d.bg(style::panel2()))
                .when(!on, |d| d.hover(|d| d.bg(style::hover())).cursor_pointer())
                .child(label)
        };
        let scope = &self.scope;
        let turns = !self.turns.is_empty();
        let tabs = div()
            .flex()
            .gap(style::space::S2)
            .child(
                tab("changes-branch", "Branch", *scope == ChangeScope::Branch {}).on_click(
                    cx.listener(|this, _, _, cx| this.set_scope(ChangeScope::Branch {}, cx)),
                ),
            )
            .child(
                tab(
                    "changes-uncommitted",
                    "Uncommitted",
                    *scope == ChangeScope::Uncommitted {},
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.set_scope(ChangeScope::Uncommitted {}, cx)),
                ),
            )
            .child(
                tab(
                    "changes-turn",
                    "Turn",
                    matches!(scope, ChangeScope::Turn { .. }),
                )
                .when(!turns, |d| d.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.turn_index().is_none() {
                        this.show_turn(0, cx);
                    }
                })),
            );
        let reload = div()
            .id("changes-reload")
            .px(style::space::S6)
            .text_size(style::size::S13)
            .text_color(style::faint())
            .cursor_pointer()
            .hover(|d| d.text_color(style::text()))
            .child("↻")
            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
        let close = div()
            .id("changes-close")
            .px(style::space::S6)
            .text_size(style::size::S13)
            .text_color(style::faint())
            .cursor_pointer()
            .hover(|d| d.text_color(style::text()))
            .child("×")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChangesEvent::Close)));
        div()
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .px(style::space::S12)
            .py(style::space::S8)
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .child(
                        div()
                            .text_size(style::size::S13)
                            .text_color(style::strong())
                            .child("Changes"),
                    )
                    .child(tabs)
                    .child(div().flex_1())
                    .child(reload)
                    .child(close),
            )
            .children(self.turn_bar(cx))
            .into_any_element()
    }

    /// The turn shown and the steps to the ones before and after it.
    fn turn_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.turn_index()?;
        let n = self.turns.len();
        let step = |id: &'static str, label: &'static str, to: Option<usize>| {
            div()
                .id(id)
                .px(style::space::S6)
                .text_size(style::size::S13)
                .text_color(if to.is_some() {
                    style::text()
                } else {
                    style::faint()
                })
                .when(to.is_some(), |d| {
                    d.cursor_pointer().hover(|d| d.text_color(style::strong()))
                })
                .child(label)
        };
        let older = (at + 1 < n).then_some(at + 1);
        let newer = at.checked_sub(1);
        let turn = &self.turns[at];
        Some(
            div()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .text_size(style::size::S12)
                .text_color(style::muted())
                .child(step("changes-older", "‹", older).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(i) = older {
                            this.show_turn(i, cx)
                        }
                    },
                )))
                .child(format!("Turn {} of {n}", n - at))
                .child(step("changes-newer", "›", newer).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(i) = newer {
                            this.show_turn(i, cx)
                        }
                    },
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(style::text2())
                        .child(format!("“{}”", turn.title)),
                )
                .into_any_element(),
        )
    }

    fn file_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let changes = match &self.listing {
            Listing::Loading => return message("Reading the changes…"),
            Listing::Failed(why) => return message(why),
            Listing::Ready(changes) => changes,
        };
        if let Some(why) = &changes.unavailable {
            return message(&format!("This turn's changes can't be shown: {why}."));
        }
        if changes.files.is_empty() {
            return message("No changes.");
        }
        let count = self.rows.len();
        let mut summary = plural(changes.files.len(), "file");
        if changes.omitted > 0 {
            summary.push_str(&format!(", {} more not listed", changes.omitted));
        }
        if changes.live {
            summary.push_str(" · up to now");
        }
        div()
            .flex()
            .flex_col()
            .max_h(relative(0.35))
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .px(style::space::S12)
                    .pt(style::space::S6)
                    .pb(style::space::S4)
                    .text_size(style::size::S11)
                    .text_color(style::faint())
                    .child(summary),
            )
            .child(
                uniform_list(
                    "changes-files",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|i| this.tree_row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .h(style::r(22. * count.min(12) as f32 + 4.))
                .pb(style::space::S4),
            )
            .into_any_element()
    }

    fn tree_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let indent = |depth: usize| px(12. + 14. * depth as f32);
        let base = div()
            .id(("changes-row", i))
            .w_full()
            .h(style::r(22.))
            .flex()
            .items_center()
            .gap(style::space::S6)
            .pr(style::space::S12)
            .text_size(style::size::S12)
            .whitespace_nowrap();
        match &self.rows[i] {
            TreeRow::Dir { name, depth } => base
                .pl(indent(*depth))
                .text_color(style::muted())
                .child(format!("{name}/"))
                .into_any_element(),
            TreeRow::File { index, depth } => {
                let index = *index;
                let file = &self.files()[index];
                let on = self.selected == Some(index);
                let commented = self.comments_on(&file.path).count();
                let color = match file.status {
                    'A' => style::diff_added(),
                    'D' => style::diff_removed(),
                    'R' | 'C' => style::accent(),
                    _ => style::wait(),
                };
                let letter = file.status.to_string();
                let name = match &file.old_path {
                    Some(old) => format!("{} ← {}", tree::name(&file.path), old),
                    None => tree::name(&file.path).to_owned(),
                };
                base.pl(indent(*depth))
                    .cursor_pointer()
                    .when(on, |d| d.bg(style::sel()))
                    .when(!on, |d| d.hover(|d| d.bg(style::hover())))
                    .child(
                        div()
                            .w(style::r(10.))
                            .text_size(style::size::S11)
                            .text_color(color)
                            .child(letter),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(if on { style::strong() } else { style::text() })
                            .child(name),
                    )
                    .when(commented > 0, |d| {
                        d.child(
                            div()
                                .text_size(style::size::S11)
                                .text_color(style::accent())
                                .child(format!("● {commented}")),
                        )
                    })
                    .children(file.lines.map(|(added, deleted)| {
                        div()
                            .flex()
                            .gap(style::space::S4)
                            .font_family(style::mono())
                            .text_size(style::size::S11)
                            .child(
                                div()
                                    .text_color(style::diff_added())
                                    .child(format!("+{added}")),
                            )
                            .child(
                                div()
                                    .text_color(style::diff_removed())
                                    .child(format!("−{deleted}")),
                            )
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Some(index), cx)))
                    .into_any_element()
            }
        }
    }

    fn diff_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (path, prepared) = match &self.shown {
            Shown::None => return div().flex_1().into_any_element(),
            Shown::Loading => return message("Reading the file's changes…"),
            Shown::Note(note) => return message(note),
            Shown::Diff { path, prepared } => (path.clone(), prepared),
        };
        let count = prepared.rows.len() + usize::from(prepared.hidden > 0);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(style::space::S12)
                    .py(style::space::S6)
                    .text_size(style::size::S12)
                    .text_color(style::text2())
                    .font_family(style::mono())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(path),
            )
            .child(
                uniform_list(
                    "changes-diff",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| this.diff_rows(range, cx)),
                )
                .track_scroll(&self.diff_scroll)
                .flex_1()
                .pb(style::space::S8),
            )
            .into_any_element()
    }

    fn diff_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let view = cx.entity_id();
        let syntax = style::chat_markup(true, chasm_ui::theme::zoom(cx)).syntax;
        let Shown::Diff { path, .. } = &self.shown else {
            return Vec::new();
        };
        let commented: Vec<(Option<u32>, bool, String)> = (self.comments_on(path))
            .map(|c| (c.line, c.removed, c.excerpt.clone()))
            .collect();
        let drafting = self.drafting.as_ref().and_then(|d| d.row);
        let Shown::Diff { prepared, .. } = &mut self.shown else {
            return Vec::new();
        };
        let segments = prepared.segments(range.clone(), syntax.as_ref(), view, cx);
        let rows = prepared.rows.len();
        let hidden = prepared.hidden;
        let first = range.start;
        range
            .map(|i| {
                if i >= rows {
                    return div()
                        .pl(style::space::S12)
                        .text_size(style::size::S11_5)
                        .text_color(style::faint())
                        .child(match hidden {
                            1 => "Later lines not shown".to_owned(),
                            n => format!("{n} more lines not shown"),
                        })
                        .into_any_element();
                }
                let row = &prepared.rows[i];
                let marked = match row {
                    Row::Line { sign, number, .. } => {
                        let excerpt = prepared.line(i).unwrap_or_default();
                        let removed = *sign == diff::Sign::Removed;
                        (commented.iter())
                            .any(|(n, r, e)| *n == *number && *r == removed && *e == excerpt)
                    }
                    Row::Gap => false,
                };
                let line = matches!(row, Row::Line { .. });
                div()
                    .id(("changes-line", i))
                    .w_full()
                    .flex()
                    .when(drafting == Some(i), |d| {
                        d.bg(style::alpha(style::accent(), 0.12))
                    })
                    .child(
                        div()
                            .w(px(14.))
                            .flex_none()
                            .text_size(style::size::S11)
                            .text_color(style::accent())
                            .when(marked, |d| d.child("●")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(diff::draw_row(row, &segments[i - first])),
                    )
                    .when(line, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(style::hover()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.draft(i, window, cx)
                            }))
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let pending = self.pending();
        let mut footer = div()
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .px(style::space::S12)
            .py(style::space::S8)
            .border_t_1()
            .border_color(style::border());
        if let Some(drafting) = &self.drafting {
            let place = Comment {
                scope: String::new(),
                path: drafting.path.clone(),
                line: drafting.line,
                removed: drafting.removed,
                excerpt: String::new(),
                text: String::new(),
            }
            .place();
            footer = footer
                .child(
                    div()
                        .text_size(style::size::S11_5)
                        .text_color(style::muted())
                        .child(format!("Comment on {place} · ⏎ adds, esc drops")),
                )
                .child(
                    div()
                        .key_context(COMMENT_CONTEXT)
                        .on_action(cx.listener(|this, _: &AddComment, window, cx| {
                            this.add_comment(window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &CancelComment, window, cx| {
                            this.cancel_comment(window, cx)
                        }))
                        .rounded(style::radius::R6)
                        .border_1()
                        .border_color(style::edge())
                        .bg(style::panel())
                        .child(self.editor.clone()),
                );
        }
        let mut list = div()
            .id("changes-comments")
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .max_h(style::r(120.))
            .overflow_y_scroll();
        for (i, comment) in pending.iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .gap(style::space::S8)
                    .text_size(style::size::S12)
                    .child(
                        div()
                            .flex_none()
                            .font_family(style::mono())
                            .text_color(style::accent())
                            .child(comment.place()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(style::text())
                            .child(comment.text.replace('\n', " ")),
                    )
                    .child(
                        div()
                            .id(("changes-drop", i))
                            .px(style::space::S4)
                            .text_color(style::faint())
                            .cursor_pointer()
                            .hover(|d| d.text_color(style::text()))
                            .child("×")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_comment(i, cx)),
                            ),
                    ),
            );
        }
        if !pending.is_empty() {
            footer = footer.child(list);
        }
        let to = self.recipient.as_ref().map(|r| r.title.clone());
        let sending = self.sending.is_some();
        let n = pending.len();
        let label = match (&to, sending) {
            (_, true) => "Sending…".to_owned(),
            (Some(to), false) if n > 0 => format!("Send {} to {to}", plural(n, "comment")),
            (Some(_), false) => "Click a line to comment on it".to_owned(),
            (None, false) => "No agent in this worktree to send comments to".to_owned(),
        };
        let enabled = n > 0 && to.is_some() && !sending;
        let send = button(
            "changes-send",
            label,
            if enabled { Look::Plain } else { Look::Quiet },
        )
        .when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.send(cx)))
        });
        footer = footer.child(
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(send)
                .children(self.outcome.as_ref().map(|(text, ok)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(style::size::S12)
                        .text_color(if *ok { style::done() } else { style::fail() })
                        .child(SharedString::from(text.clone()))
                })),
        );
        footer.into_any_element()
    }
}

/// The comment editor's text: two rows, growing to eight.
fn comment_style() -> EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    EditorStyle {
        font: gpui::font(chasm_editor::platform::ui_font()),
        font_size: style::design_px(style::size::S13),
        line_height: px(18.),
        padding_x: px(9.),
        padding_top: px(6.),
        padding_bottom: px(6.),
        text: style::text().into(),
        heading: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some((2, 8)),
        ..palette.editor_style()
    }
}

fn message(text: &str) -> AnyElement {
    div()
        .px(style::space::S12)
        .py(style::space::S12)
        .text_size(style::size::S12_5)
        .text_color(style::muted())
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

impl Render for ChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The comment's editor is gone: if it had the keys, the panel
        // takes them; focus elsewhere stays where it is.
        if std::mem::take(&mut self.refocus)
            && self.editor.read(cx).focus_handle(cx).is_focused(window)
        {
            window.focus(&self.focus, cx);
        }
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(ChangesEvent::Close)))
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg())
            .child(self.header(cx))
            .child(self.file_tree(cx))
            .child(self.diff_view(cx))
            .child(self.footer(cx))
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{FetchError, ProjectId};
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::sync::{Fetched, SyncHub};

    fn worktree() -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w".into(),
        }
    }

    fn recipient(working: bool) -> Recipient {
        Recipient {
            id: format!("{:026}", 1).parse().unwrap(),
            title: "agent".into(),
            working,
        }
    }

    fn answer(
        view: &Entity<ChangesView>,
        req: FetchId,
        body: Result<FetchBody, FetchError>,
        cx: &mut VisualTestContext,
    ) {
        view.update(cx, |view, cx| view.fetched(&Fetched { req, body }, cx));
        cx.run_until_parked();
    }

    fn listing(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<FetchId> {
        view.read_with(cx, |view, _| view.listing_req.as_ref().map(|(id, _)| *id))
    }

    fn listed(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
        let req = listing(view, cx).expect("the list asked for");
        let file = ChangedFile {
            path: "a.txt".into(),
            old_path: None,
            status: 'M',
            lines: Some((1, 1)),
        };
        let changes = Changes {
            files: vec![file],
            live: true,
            ..Changes::default()
        };
        answer(view, req, Ok(FetchBody::Changes { changes }), cx);
    }

    fn patched(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
        let req = view.read_with(cx, |view, _| view.shown_req.as_ref().map(|(id, _)| *id));
        let hunk = chasm_model::Hunk {
            old_start: 1,
            new_start: 1,
            lines: vec!["-a".into(), "+b".into()],
        };
        let patch = FilePatch::Hunks {
            hunks: vec![hunk],
            truncated: false,
        };
        answer(
            view,
            req.expect("the patch asked for"),
            Ok(FetchBody::ChangedFile { patch }),
            cx,
        );
    }

    /// The seen count the panel waits past, if it waits.
    fn watched(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<(FetchId, u64)> {
        view.read_with(cx, |view, _| match &view.watch_req {
            Some((id, FetchReq::FilesMoved { seen, .. })) => Some((*id, *seen)),
            _ => None,
        })
    }

    fn moved(view: &Entity<ChangesView>, moved: u64, cx: &mut VisualTestContext) {
        let (req, _) = watched(view, cx).expect("waiting");
        answer(view, req, Ok(FetchBody::FilesMoved { moved }), cx);
    }

    /// The panel reads the changes again as the files change and as a
    /// turn ends, keeping the file shown and the comment being written,
    /// and a change while a read is out reads again after it.
    #[gpui::test]
    fn the_panel_reads_the_changes_again_as_they_change(cx: &mut TestAppContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            crate::actions::Actions::init(cx);
        });
        let (view, cx) =
            cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
        view.update(cx, |view, cx| {
            view.set_watching(true, cx);
            view.set_target(Some(worktree()), Some(recipient(true)), cx);
        });
        assert_eq!(watched(&view, cx).map(|(_, seen)| seen), Some(0));
        // The first answer may follow a change the list missed: read again.
        listed(&view, cx);
        moved(&view, 10, cx);
        assert_eq!(watched(&view, cx).map(|(_, seen)| seen), Some(10));
        listed(&view, cx);
        patched(&view, cx);
        assert_eq!(listing(&view, cx), None);

        // The files changed: read again; changed again meanwhile: read
        // again after.
        moved(&view, 11, cx);
        assert!(listing(&view, cx).is_some());
        moved(&view, 12, cx);
        listed(&view, cx);
        assert!(listing(&view, cx).is_some(), "read again after the change");
        listed(&view, cx);
        assert_eq!(listing(&view, cx), None);
        patched(&view, cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_file().map(|f| f.path.as_str()), Some("a.txt"));
        });

        // While a comment is written, a change waits for it.
        view.update_in(cx, |view, window, cx| view.draft(1, window, cx));
        moved(&view, 13, cx);
        assert_eq!(listing(&view, cx), None);
        view.read_with(cx, |view, _| {
            assert_eq!(view.drafting.as_ref().and_then(|d| d.row), Some(1));
        });
        view.update_in(cx, |view, window, cx| view.cancel_comment(window, cx));
        assert!(listing(&view, cx).is_some(), "read once the comment went");
        listed(&view, cx);

        // The turn ended: read again.
        let asked = view.update(cx, |view, cx| {
            view.set_target(Some(worktree()), Some(recipient(false)), cx)
        });
        assert!(asked);

        // Another worktree: the wait on the last one ends, and one on the
        // new one starts.
        let (req, _) = watched(&view, cx).unwrap();
        let mut other = worktree();
        other.path = "/w2".to_owned();
        view.update(cx, |view, cx| {
            view.set_target(Some(other.clone()), Some(recipient(false)), cx)
        });
        let sent = fetches(&view, cx);
        assert_eq!(
            sent[sent.len() - 2..]
                .iter()
                .map(|(_, a)| a)
                .collect::<Vec<_>>(),
            [
                &FetchReq::FilesMovedEnd { req },
                &FetchReq::FilesMoved {
                    worktree: other,
                    seen: 0
                }
            ]
        );
        listed(&view, cx);

        // Hidden, it stops waiting; an answer still out is ignored.
        let (req, _) = watched(&view, cx).unwrap();
        view.update(cx, |view, cx| view.set_watching(false, cx));
        assert_eq!(
            fetches(&view, cx).last().map(|(_, a)| a.clone()),
            Some(FetchReq::FilesMovedEnd { req })
        );
        listed(&view, cx);
        answer(&view, req, Ok(FetchBody::FilesMoved { moved: 14 }), cx);
        assert_eq!((listing(&view, cx), watched(&view, cx)), (None, None));
    }

    /// Every fetch the panel asked, in order.
    fn fetches(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(FetchId, FetchReq)> {
        view.read_with(cx, |view, cx| view.hub.read(cx).asked().to_vec())
    }
}
