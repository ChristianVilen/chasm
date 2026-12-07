//! The changes panel: a worktree's changed files as a tree beside the
//! tabs, one file's diff, and comments on its lines sent to an agent as
//! one prompt.
//!
//! It shows one of three scopes ([`ChangeScope`]): the branch's changes
//! since its base, the uncommitted ones, or one turn of the agent it
//! sends to, stepped through with ‹ and ›. chasmd lists the files; the
//! diff shows one of them, or all of them in one scroll under their
//! headers, the one at the top held above the rows. Rows are drawn as the
//! chat draws an edit ([`crate::chat::diff`]), in a list that lays out
//! and styles only the rows in view. A file's patch is read when its rows
//! first come into view, a few files at a time, and read again when they
//! show after the files changed.
//!
//! A click on a line opens a comment on it under the diff; Enter adds it,
//! Esc drops it. Comments are kept per worktree until sent: "Send N
//! comments" sends them as one prompt ([`comments::prompt`]) to the agent,
//! queued while it works, without touching its composer.

pub mod comments;
pub mod tree;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use chasm_editor::{Editor, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, ChangeScope, ChangedFile, Changes, FetchBody, FetchId, FetchReq, FilePatch,
    TurnSummary, WorktreeRef,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    ListAlignment, ListOffset, ListState, Pixels, ScrollEvent, SharedString, StyledText, Window,
    actions, div, list, prelude::*, px, relative, uniform_list,
};

use self::comments::Comment;
use self::tree::TreeRow;
use chasm_ui::inline_text::InlineText;

use crate::actions::Actions;
use crate::chat::diff::{self, Prepared, Row};
use crate::remove_worktree::{Look, button, fetch_error};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};

/// The key context of the panel, and of its comment's editor.
pub const KEY_CONTEXT: &str = "Changes";
const COMMENT_CONTEXT: &str = "ChangesComment";

/// Patches the panel asks for at once; chasmd reads a few for every
/// client together.
const FETCHES: usize = 3;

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

/// A file's patch, as far as the panel has it.
enum Patch {
    Ready {
        prepared: Box<Prepared>,
        /// Its longest line, in characters.
        widest: usize,
        /// The files changed since it was read: it is read again when it
        /// next shows, and shown as it was meanwhile.
        stale: bool,
    },
    /// Why there is no diff to show.
    Note(String),
}

/// A patch asked for and not answered yet.
struct Asked {
    id: FetchId,
    what: FetchReq,
    /// [`ChangesView::generation`] when asked.
    generation: u64,
}

/// One item of the diff's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// The file at this index of the listing: its header.
    Header(usize),
    /// Its patch is being read, or why it can't be shown.
    Note(usize),
    /// A row of its patch.
    Row(usize, usize),
    /// Its lines past what is shown.
    More(usize),
}

impl Item {
    fn file(self) -> usize {
        match self {
            Item::Header(f) | Item::Note(f) | Item::Row(f, _) | Item::More(f) => f,
        }
    }
}

/// A comment being written, on a row of a file's diff.
struct Drafting {
    path: String,
    line: Option<u32>,
    removed: bool,
    excerpt: String,
    /// Its row in the file's diff, if the diff read last still has it.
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
    /// Every file in one scroll, rather than the selected one.
    all_files: bool,
    /// Files folded to their header in the one scroll, by path.
    folded: HashSet<String>,
    /// The file a click in the tree went to, marked in the tree until the
    /// diff scrolls: a short file at the end can't reach the top.
    went_to: Option<usize>,
    /// The listing's files' patches read, by path.
    patches: HashMap<String, Patch>,
    /// Patches asked for, at most [`FETCHES`].
    asked: Vec<Asked>,
    /// Files whose rows showed without their patch while [`FETCHES`]
    /// were out, by index, the first drawn first.
    wanted: Vec<usize>,
    /// Counts the listings read, so a patch asked before the last one is
    /// read again.
    generation: u64,
    /// The file tree shows.
    tree_open: bool,
    /// The diff's items, as `list` has them.
    items: Vec<Item>,
    list: ListState,
    /// How far long lines are scrolled to the left.
    scroll_x: Pixels,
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
        let list = ListState::new(0, ListAlignment::Top, px(200.));
        let view = cx.entity().downgrade();
        // The reader scrolled: the file a tree click went to is no
        // longer held marked.
        list.set_scroll_handler(move |_, _, cx| {
            let _ = view.update(cx, |this, cx| {
                if this.went_to.take().is_some() {
                    cx.notify();
                }
            });
        });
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
            all_files: false,
            folded: HashSet::new(),
            went_to: None,
            patches: HashMap::new(),
            asked: Vec::new(),
            wanted: Vec::new(),
            generation: 0,
            tree_open: true,
            items: Vec::new(),
            list,
            scroll_x: px(0.),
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
        self.patches.clear();
        self.wanted.clear();
        self.went_to = None;
        self.scroll_x = px(0.);
        self.drop_draft();
        self.relist();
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
            ignore_whitespace: false,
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
            self.patches.clear();
            self.relist();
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
        } else if let Some(at) = self.asked.iter().position(|a| a.id == fetched.req) {
            let asked = self.asked.remove(at);
            self.patched(asked, &fetched.body);
            self.pump(cx);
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
        // The files may have changed since their patches were read: they
        // show as read until read again.
        self.generation += 1;
        let listed: HashSet<&str> = changes.files.iter().map(|f| f.path.as_str()).collect();
        self.patches.retain(|path, patch| {
            if let Patch::Ready { stale, .. } = patch {
                *stale = true;
            }
            matches!(patch, Patch::Ready { .. }) && listed.contains(path.as_str())
        });
        self.wanted.clear();
        self.went_to = None;
        self.listing = Listing::Ready(changes);
        self.selected = again.or(first);
        self.place_draft();
        self.relist();
        cx.notify();
    }

    fn files(&self) -> &[ChangedFile] {
        match &self.listing {
            Listing::Ready(changes) => &changes.files,
            _ => &[],
        }
    }

    /// The file the tree marks: in the one scroll, the one a click went
    /// to until the diff scrolls, else the one at the top.
    fn current(&self) -> Option<usize> {
        if !self.all_files {
            return self.selected;
        }
        (self.went_to)
            .or_else(|| (self.items.get(self.list.logical_scroll_top().item_ix)).map(|i| i.file()))
    }

    fn selected_file(&self) -> Option<&ChangedFile> {
        self.files().get(self.selected?)
    }

    /// Shows the file at `index` of the list: alone, from its top, or in
    /// the one scroll, unfolded at the top. A comment being written stays
    /// if the file does.
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.all_files && self.selected != Some(index) {
            self.drop_draft();
            self.scroll_x = px(0.);
        }
        self.selected = Some(index);
        if let Some(path) = self.files().get(index).map(|f| f.path.clone()) {
            self.folded.remove(&path);
        }
        self.relist();
        if self.all_files {
            self.went_to = Some(index);
            if let Some(at) = self.items.iter().position(|i| *i == Item::Header(index)) {
                self.list.scroll_to(ListOffset {
                    item_ix: at,
                    offset_in_item: px(0.),
                });
            }
        } else {
            self.list.scroll_to(ListOffset::default());
        }
        cx.notify();
    }

    /// Shows every file in one scroll, or the selected one alone.
    fn set_all_files(&mut self, all: bool, cx: &mut Context<Self>) {
        if all == self.all_files {
            return;
        }
        self.all_files = all;
        self.relist();
        match self.selected {
            Some(index) if all => self.select(index, cx),
            _ => self.list.scroll_to(ListOffset::default()),
        }
        cx.notify();
    }

    /// Folds or unfolds the file at `index` in the one scroll.
    fn fold(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(path) = self.files().get(index).map(|f| f.path.clone()) else {
            return;
        };
        if !self.folded.remove(&path) {
            self.folded.insert(path);
        }
        self.relist();
        cx.notify();
    }

    /// The files the diff shows, in the tree's order.
    fn shown_files(&self) -> Vec<usize> {
        if !self.all_files {
            return self.selected.into_iter().collect();
        }
        (self.rows.iter())
            .filter_map(|row| match row {
                TreeRow::File { index, .. } => Some(*index),
                TreeRow::Dir { .. } => None,
            })
            .collect()
    }

    /// Brings the list's items up to date with the files shown and their
    /// patches, keeping the row at the top where it is.
    fn relist(&mut self) {
        let mut items = Vec::new();
        for index in self.shown_files() {
            items.push(Item::Header(index));
            let path = &self.files()[index].path;
            if self.all_files && self.folded.contains(path) {
                continue;
            }
            match self.patches.get(path) {
                Some(Patch::Ready { prepared, .. }) => {
                    items.extend((0..prepared.rows.len()).map(|row| Item::Row(index, row)));
                    if prepared.hidden > 0 {
                        items.push(Item::More(index));
                    }
                }
                _ => items.push(Item::Note(index)),
            }
        }
        let old = &self.items;
        let head = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
        let tail = (old[head..].iter().rev())
            .zip(items[head..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let top = self.list.logical_scroll_top();
        let kept = (old.get(top.item_ix))
            .filter(|_| top.item_ix >= head)
            .and_then(|item| items.iter().position(|i| i == item));
        self.list
            .splice(head..old.len() - tail, items.len() - head - tail);
        if let Some(item_ix) = kept {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            });
        }
        self.items = items;
    }

    /// The patch of the file at `index` of the listing as the panel asks
    /// for it.
    fn patch_want(&self, index: usize) -> Option<FetchReq> {
        let file = self.files().get(index)?;
        Some(FetchReq::ChangedFile {
            worktree: self.worktree.clone()?,
            scope: self.scope.clone(),
            path: file.path.clone(),
            old_path: file.old_path.clone(),
            ignore_whitespace: false,
        })
    }

    /// The file at `index` showed: asks for its patch unless it has one
    /// read since the files last changed, or it is asked for already.
    /// Past [`FETCHES`], it waits its turn.
    fn want(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(file) = self.files().get(index) else {
            return;
        };
        if file.lines.is_none() {
            let note = Patch::Note("A binary file: its changes aren't shown.".into());
            self.patches.insert(file.path.clone(), note);
            return;
        }
        if matches!(
            self.patches.get(&file.path),
            Some(Patch::Note(_) | Patch::Ready { stale: false, .. })
        ) || (self.asked.iter()).any(|a| Some(&a.what) == self.patch_want(index).as_ref())
        {
            return;
        }
        if self.asked.len() >= FETCHES {
            if !self.wanted.contains(&index) {
                self.wanted.push(index);
            }
            return;
        }
        let Some(what) = self.patch_want(index) else {
            return;
        };
        let id = self.hub.update(cx, |hub, _| hub.fetch(what.clone()));
        self.asked.push(Asked {
            id,
            what,
            generation: self.generation,
        });
    }

    /// Asks for the patches waiting their turn, as fetches come back.
    fn pump(&mut self, cx: &mut Context<Self>) {
        while self.asked.len() < FETCHES && !self.wanted.is_empty() {
            let index = self.wanted.remove(0);
            self.want(index, cx);
        }
    }

    /// A patch came back: kept if it is still the one the panel would ask
    /// for, as read before a change if the files changed since it was asked.
    fn patched(&mut self, asked: Asked, body: &Result<FetchBody, chasm_protocol::FetchError>) {
        let FetchReq::ChangedFile { path, .. } = &asked.what else {
            return;
        };
        let Some(index) = self.files().iter().position(|f| f.path == *path) else {
            return;
        };
        if self.patch_want(index).as_ref() != Some(&asked.what) {
            return;
        }
        let patch = match body {
            Ok(FetchBody::ChangedFile { patch }) => prepare(path, patch),
            Ok(other) => Patch::Note(format!("chasmd answered {other:?}")),
            Err(e) => Patch::Note(format!("It can't be shown: {}", fetch_error(e))),
        };
        let patch = match patch {
            Patch::Ready {
                prepared, widest, ..
            } => Patch::Ready {
                prepared,
                widest,
                stale: asked.generation != self.generation,
            },
            note => note,
        };
        self.patches.insert(path.clone(), patch);
        self.place_draft();
        let first = self.items.iter().position(|i| i.file() == index);
        self.relist();
        // Its rows may have changed in place.
        if let Some(first) = first {
            let end = (self.items[first..].iter())
                .position(|i| i.file() != index)
                .map_or(self.items.len(), |n| first + n);
            self.list.remeasure_items(first..end);
        }
    }

    /// Finds the comment being written's line in its file's diff again.
    fn place_draft(&mut self) {
        let Some(drafting) = &mut self.drafting else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&drafting.path) else {
            drafting.row = None;
            return;
        };
        drafting.row = prepared.rows.iter().enumerate().position(|(i, row)| {
            matches!(row, Row::Line { sign, number, .. }
                if *number == drafting.line
                    && (*sign == diff::Sign::Removed) == drafting.removed
                    && prepared.line(i).as_ref() == Some(&drafting.excerpt))
        });
    }

    /// Starts a comment on row `row` of the diff of the file at `file`.
    fn draft(&mut self, file: usize, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.files().get(file).map(|f| f.path.clone()) else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&path) else {
            return;
        };
        let Some(Row::Line { sign, number, .. }) = prepared.rows.get(row) else {
            return;
        };
        self.drafting = Some(Drafting {
            line: *number,
            removed: *sign == diff::Sign::Removed,
            excerpt: prepared.line(row).unwrap_or_default(),
            row: Some(row),
            path,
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

/// `patch` of the file at `path`, ready to draw.
fn prepare(path: &str, patch: &FilePatch) -> Patch {
    match patch {
        FilePatch::Hunks { hunks, truncated } => {
            let mut prepared = Prepared::capped(path, &diff::patch_hunks(hunks), usize::MAX);
            if *truncated {
                // The cut-off lines aren't counted, only said to be.
                prepared.hidden = prepared.hidden.max(1);
            }
            let widest = (0..prepared.rows.len())
                .filter_map(|row| prepared.text(row))
                .map(|text| text.chars().count())
                .max()
                .unwrap_or(0);
            Patch::Ready {
                prepared: Box::new(prepared),
                widest,
                stale: false,
            }
        }
        FilePatch::Binary {} => Patch::Note("A binary file: its changes aren't shown.".into()),
        FilePatch::TooLarge {} => Patch::Note("Its changes are too large to show.".into()),
        FilePatch::Unchanged {} => {
            Patch::Note("Its content is the same; only its mode or path changed.".into())
        }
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
                .ty(style::ty::LABEL)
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
            .ty(style::ty::UI)
            .text_color(style::faint())
            .cursor_pointer()
            .hover(|d| d.text_color(style::text()))
            .child("↻")
            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
        let close = div()
            .id("changes-close")
            .px(style::space::S6)
            .ty(style::ty::UI)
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
                            .ty(style::ty::UI)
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
                .ty(style::ty::UI)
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
                .ty(style::ty::LABEL)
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

    /// What the diff shows, then how: the files and their counts, which
    /// fold the tree, then one file or all of them.
    fn controls(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Listing::Ready(changes) = &self.listing else {
            return None;
        };
        if changes.files.is_empty() || changes.unavailable.is_some() {
            return None;
        }
        let (added, deleted) = (changes.files.iter())
            .filter_map(|f| f.lines)
            .fold((0, 0), |(a, d), (x, y)| (a + x, d + y));
        let mut summary = plural(changes.files.len(), "file");
        if changes.omitted > 0 {
            summary.push_str(&format!(", {} more", changes.omitted));
        }
        if changes.live {
            summary.push_str(" · up to now");
        }
        let open = self.tree_open;
        let sum = div()
            .id("changes-summary")
            .flex_1()
            .min_w_0()
            .h(style::height::H26)
            .ml(-style::space::S6)
            .px(style::space::S6)
            .flex()
            .items_center()
            .gap(style::space::S6)
            .rounded(style::radius::R6)
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .hover(|d| d.bg(style::hover()).text_color(style::text()))
            .tooltip(move |_, cx| {
                crate::tabs::tip(
                    if open {
                        "Hide the file list"
                    } else {
                        "Show the file list"
                    },
                    cx,
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.tree_open = !this.tree_open;
                cx.notify();
            }))
            .child(
                crate::icons::icon(
                    if open {
                        crate::icons::Icon::ChevronDown
                    } else {
                        crate::icons::Icon::ChevronRight
                    },
                    style::icon::I11,
                )
                .text_color(style::faint()),
            )
            .child(summary)
            .child(counts((added, deleted)));
        let all = self.all_files;
        let seg = |id: &'static str, glyph, on: bool, tip: &'static str| {
            div()
                .id(id)
                .w(style::r(24.))
                .h(style::height::H20)
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R5)
                .when(on, |d| d.bg(style::sel()))
                .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(style::hover())))
                .tooltip(move |_, cx| crate::tabs::tip(tip, cx))
                .child(
                    crate::icons::icon(glyph, style::icon::I13).text_color(if on {
                        style::text()
                    } else {
                        style::muted()
                    }),
                )
        };
        let segmented = div()
            .flex()
            .flex_none()
            .p(style::space::S2)
            .gap(style::space::S2)
            .mr(style::space::S4)
            .rounded(style::radius::R7)
            .bg(style::bg())
            .border_1()
            .border_color(style::border())
            .child(
                seg(
                    "changes-one",
                    crate::icons::Icon::File,
                    !all,
                    "One file at a time",
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_all_files(false, cx))),
            )
            .child(
                seg(
                    "changes-all",
                    crate::icons::Icon::FilesAll,
                    all,
                    "All files in one scroll",
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_all_files(true, cx))),
            );
        Some(
            div()
                .flex_none()
                .h(style::r(34.))
                .flex()
                .items_center()
                .gap(style::space::S2)
                .pl(style::space::S14)
                .pr(style::space::S8)
                .border_b_1()
                .border_color(style::border())
                .child(sum)
                .child(segmented)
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
        if !self.tree_open {
            return div().into_any_element();
        }
        let count = self.rows.len();
        div()
            .flex()
            .flex_col()
            .max_h(relative(0.32))
            .py(style::space::S4)
            .border_b_1()
            .border_color(style::border())
            .child(
                uniform_list(
                    "changes-files",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|i| this.tree_row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .h(style::r(22. * count.min(12) as f32)),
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
            .ty(style::ty::LABEL)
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
                let on = self.current() == Some(index);
                let commented = self.comments_on(&file.path).count();
                let color = status_color(file.status);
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
                            .ty(style::ty::CAPTION)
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
                                .ty(style::ty::CAPTION)
                                .text_color(style::accent())
                                .child(format!("● {commented}")),
                        )
                    })
                    .children(file.lines.map(counts))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
                    .into_any_element()
            }
        }
    }

    /// The diff: one list of every file shown, the file whose rows are at
    /// the top held above them in the one scroll. Long lines scroll
    /// sideways under a wheel moving more across than down.
    fn diff_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.items.is_empty() {
            return div().flex_1().into_any_element();
        }
        let ch = ch_width(window);
        let widest = (self.items.iter())
            .filter_map(|item| match item {
                Item::Header(f) => match self.patches.get(&self.files()[*f].path) {
                    Some(Patch::Ready { widest, .. }) => Some(*widest),
                    _ => None,
                },
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let max_x = (ch * widest as f32 - px(120.)).max(px(0.));
        self.scroll_x = self.scroll_x.min(max_x);
        let sticky = (self.all_files)
            .then(|| self.items.get(self.list.logical_scroll_top().item_ix))
            .flatten()
            .map(|item| self.file_header(item.file(), cx));
        div()
            .id("changes-diff")
            .relative()
            .flex_1()
            .min_h_0()
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                if delta.x.abs() > delta.y.abs() {
                    this.scroll_x = (this.scroll_x - delta.x).clamp(px(0.), max_x);
                    cx.notify();
                }
            }))
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, ix: usize, window, cx| this.item(ix, window, cx)),
                )
                .size_full()
                .pb(style::space::S8),
            )
            .children(
                sticky.map(|header| div().absolute().top_0().left_0().right_0().child(header)),
            )
            .into_any_element()
    }

    fn item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(&item) = self.items.get(ix) else {
            return div().into_any_element();
        };
        let file = item.file();
        let Some(path) = self.files().get(file).map(|f| f.path.clone()) else {
            return div().into_any_element();
        };
        match item {
            Item::Header(_) => self.file_header(file, cx),
            Item::Note(_) => {
                self.want(file, cx);
                let note = match self.patches.get(&path) {
                    Some(Patch::Note(note)) => note.as_str(),
                    _ => "Reading the file's changes…",
                };
                div()
                    .px(style::space::S14)
                    .py(style::space::S10)
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(SharedString::from(note.to_owned()))
                    .into_any_element()
            }
            Item::More(_) => {
                let hidden = match self.patches.get(&path) {
                    Some(Patch::Ready { prepared, .. }) => prepared.hidden,
                    _ => 0,
                };
                div()
                    .pl(style::space::S12)
                    .py(style::space::S4)
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(match hidden {
                        1 => "Later lines not shown".to_owned(),
                        n => format!("{n} more lines not shown"),
                    })
                    .into_any_element()
            }
            Item::Row(_, row) => {
                if matches!(
                    self.patches.get(&path),
                    Some(Patch::Ready { stale: true, .. })
                ) {
                    self.want(file, cx);
                }
                self.code_row(file, &path, row, window, cx)
            }
        }
    }

    /// A file's header: its status, its path clipped from the left, and its
    /// counts; in the one scroll, a click folds it.
    fn file_header(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let file = &self.files()[index];
        let folded = self.folded.contains(&file.path);
        let dir = file.path.len() - tree::name(&file.path).len();
        let path = StyledText::new(SharedString::from(file.path.clone()))
            .with_highlights([(0..dir, style::faint().into())]);
        let commented = self.comments_on(&file.path).count();
        div()
            .id(("changes-file", index))
            .w_full()
            .h(style::height::H30)
            .flex()
            .items_center()
            .gap(style::space::S7)
            .pl(style::space::S8)
            .pr(style::space::S12)
            .bg(style::panel2())
            .border_b_1()
            .border_color(style::border())
            .ty(style::ty::CAPTION.code())
            .whitespace_nowrap()
            .when(self.all_files, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(style::mix(style::panel2(), 0.7, style::hover())))
                    .on_click(cx.listener(move |this, _, _, cx| this.fold(index, cx)))
                    .child(
                        crate::icons::icon(
                            if folded {
                                crate::icons::Icon::ChevronRight
                            } else {
                                crate::icons::Icon::ChevronDown
                            },
                            style::icon::I11,
                        )
                        .text_color(style::faint()),
                    )
            })
            .child(
                div()
                    .flex_none()
                    .text_color(status_color(file.status))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(file.status.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis_start()
                    .text_color(style::text())
                    .child(path),
            )
            .when(commented > 0, |d| {
                d.child(
                    div()
                        .text_color(style::accent())
                        .child(format!("● {commented}")),
                )
            })
            .children(file.lines.map(counts))
            .into_any_element()
    }

    /// Row `row` of the patch of the file at `file`: its number and sign
    /// held at the left, its code scrolled sideways with the others.
    fn code_row(
        &mut self,
        file: usize,
        path: &str,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity_id();
        let syntax = style::chat_markup(true, chasm_ui::theme::zoom(cx)).syntax;
        let commented: Vec<(Option<u32>, bool, String)> = (self.comments_on(path))
            .map(|c| (c.line, c.removed, c.excerpt.clone()))
            .collect();
        let drafting = (self.drafting.as_ref())
            .filter(|d| d.path == path)
            .and_then(|d| d.row);
        let scroll_x = self.scroll_x;
        let Some(Patch::Ready { prepared, .. }) = self.patches.get_mut(path) else {
            return div().into_any_element();
        };
        let code = prepared
            .segments(row..row + 1, syntax.as_ref(), view, cx)
            .pop()
            .map(|code| code.to_vec())
            .unwrap_or_default();
        let marked = match &prepared.rows[row] {
            Row::Line { sign, number, .. } => {
                let excerpt = prepared.line(row).unwrap_or_default();
                let removed = *sign == diff::Sign::Removed;
                (commented.iter()).any(|(n, r, e)| *n == *number && *r == removed && *e == excerpt)
            }
            Row::Gap => false,
        };
        let (sign, number) = match &prepared.rows[row] {
            Row::Line { sign, number, .. } => (*sign, *number),
            Row::Gap => (diff::Sign::Same, None),
        };
        let gap = matches!(prepared.rows[row], Row::Gap);
        let (bg, bar, tint) = diff::tint(sign);
        let gutter = match (gap, number) {
            (true, _) => format!("{:>4}  ", "⋯"),
            (false, Some(n)) => format!("{n:>4} {}", sign_glyph(sign)),
            (false, None) => format!("     {}", sign_glyph(sign)),
        };
        let _ = window;
        div()
            .id(("changes-line", row))
            .w_full()
            .flex()
            .pl(style::space::S8)
            .border_l_2()
            .border_color(if marked { style::accent() } else { bar })
            .bg(bg)
            .ty(style::ty::CAPTION.code())
            .text_color(style::text2())
            .whitespace_nowrap()
            .when(drafting == Some(row), |d| {
                d.bg(style::alpha(style::accent(), 0.12))
            })
            .child(
                div()
                    .flex_none()
                    .pr(style::space::S8)
                    .text_color(tint)
                    .child(gutter),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .pr(style::space::S12)
                    .child(div().ml(-scroll_x).child(InlineText::new(code))),
            )
            .when(!gap, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(style::hover()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.draft(file, row, window, cx)
                    }))
            })
            .into_any_element()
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
                        .ty(style::ty::CAPTION)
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
                    .ty(style::ty::LABEL)
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::CODE)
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
                        .ty(style::ty::LABEL)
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
        font_size: style::ty::UI.design_size(),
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

/// The gutter's sign for a line.
fn sign_glyph(sign: diff::Sign) -> &'static str {
    match sign {
        diff::Sign::Added => "+",
        diff::Sign::Removed => "−",
        diff::Sign::Same => " ",
    }
}

/// A status letter's colour.
fn status_color(status: char) -> gpui::Rgba {
    match status {
        'A' => style::diff_added(),
        'D' => style::diff_removed(),
        'R' | 'C' => style::accent(),
        _ => style::wait(),
    }
}

/// `+added −deleted`.
fn counts((added, deleted): (u64, u64)) -> gpui::Div {
    div()
        .flex()
        .gap(style::space::S4)
        .ty(style::ty::CAPTION.mono())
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
}

/// The width of a character of the diff's code.
fn ch_width(window: &mut Window) -> Pixels {
    let ty = style::ty::CAPTION.code();
    let font = gpui::Font {
        family: ty.family(),
        features: ty.features(),
        ..gpui::font(ty.family())
    };
    let size = ty.size.to_pixels(window.rem_size());
    let id = window.text_system().resolve_font(&font);
    (window.text_system().ch_width(id, size)).unwrap_or(size * 0.6)
}

fn message(text: &str) -> AnyElement {
    div()
        .px(style::space::S12)
        .py(style::space::S12)
        .ty(style::ty::LABEL)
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
            .children(self.controls(cx))
            .child(self.file_tree(cx))
            .child(self.diff_view(window, cx))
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
            whitespace_only: false,
        };
        let changes = Changes {
            files: vec![file],
            live: true,
            ..Changes::default()
        };
        answer(view, req, Ok(FetchBody::Changes { changes }), cx);
    }

    fn patched(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
        cx.run_until_parked();
        let req = view.read_with(cx, |view, _| view.asked.first().map(|a| a.id));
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
        view.update_in(cx, |view, window, cx| view.draft(0, 1, window, cx));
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

    /// The paths of the patches asked for and not answered.
    fn asked_paths(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
        view.read_with(cx, |view, _| {
            (view.asked.iter())
                .filter_map(|a| match &a.what {
                    FetchReq::ChangedFile { path, .. } => Some(path.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    /// In the one scroll, a file's patch is read once its rows come into
    /// view, a few at a time; a folded file's or one far below isn't.
    #[gpui::test]
    fn the_one_scroll_reads_only_the_patches_in_view(cx: &mut TestAppContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            crate::actions::Actions::init(cx);
        });
        let (view, cx) =
            cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
        view.update(cx, |view, cx| {
            view.set_target(Some(worktree()), Some(recipient(false)), cx);
        });
        let files = (0..60)
            .map(|i| ChangedFile {
                path: format!("f{i:02}.txt"),
                old_path: None,
                status: 'M',
                lines: Some((1, 1)),
                whitespace_only: false,
            })
            .collect();
        let changes = Changes {
            files,
            ..Changes::default()
        };
        let req = listing(&view, cx).unwrap();
        answer(&view, req, Ok(FetchBody::Changes { changes }), cx);
        // One file alone: only it.
        assert_eq!(asked_paths(&view, cx), ["f00.txt"]);
        patched(&view, cx);

        view.update(cx, |view, cx| {
            view.folded.insert("f01.txt".into());
            view.set_all_files(true, cx);
        });
        cx.run_until_parked();
        assert_eq!(asked_paths(&view, cx), ["f02.txt", "f03.txt", "f04.txt"]);
        let waiting = view.read_with(cx, |view, _| view.wanted.clone());
        assert!(!waiting.is_empty() && !waiting.contains(&59) && !waiting.contains(&1));
        // An answer lets the next one in view be asked.
        patched(&view, cx);
        assert_eq!(asked_paths(&view, cx).len(), FETCHES);
        assert_eq!(asked_paths(&view, cx)[..2], ["f03.txt", "f04.txt"]);
        assert!(!asked_paths(&view, cx).contains(&"f59.txt".to_owned()));
    }

    /// Every fetch the panel asked, in order.
    fn fetches(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(FetchId, FetchReq)> {
        view.read_with(cx, |view, cx| view.hub.read(cx).asked().to_vec())
    }
}
