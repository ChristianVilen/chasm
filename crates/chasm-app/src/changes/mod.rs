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
//! A file a chat cites opens here ([`ChangesView::open_file`]): its
//! branch diff at the line cited if it changed, else the file itself,
//! read-only, in place of the diff.
//!
//! A click on a line opens a comment on it under the diff; Enter adds it,
//! Esc drops it. Comments are kept per worktree until sent: "Send N
//! comments" sends them as one prompt ([`comments::prompt`]) to the agent,
//! queued while it works, without touching its composer.

pub mod comments;
pub mod review;
pub mod tree;

use chasm_ui::tip::Beside as _;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use chasm_editor::{Editor, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, ChangeScope, ChangedFile, Changes, FetchBody, FetchId, FetchReq, FilePatch,
    TurnSummary, WorktreeRef,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    ListAlignment, ListOffset, ListState, Pixels, ScrollEvent, SharedString, StyledText, Task,
    Window, actions, div, list, prelude::*, px, relative, uniform_list,
};

use self::comments::Comment;
use self::review::{Anchor, Placed, Side};
use self::tree::TreeRow;
use chasm_ui::inline_text::InlineText;
use chasm_ui::selectable::{self, Scroller, Select, TextSelection};

use crate::actions::Actions;
use crate::chat::diff::{self, Prepared};
use crate::remove_worktree::fetch_error;
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};

/// The key context of the panel, and of its comment's editor.
pub const KEY_CONTEXT: &str = "Changes";
const COMMENT_CONTEXT: &str = "ChangesComment";

/// Patches the panel asks for at once; chasmd reads a few for every
/// client together.
const FETCHES: usize = 3;

/// Characters of code a side of side by side needs room for, past its
/// gutter of [`GUTTER`].
const SPLIT_COLUMNS: f32 = 56.;
const GUTTER: f32 = 8.;

/// Narrower than this, long lines wrap unless told not to.
const WRAP_UNDER: f32 = 600.;

/// Narrower than this, the panel drops its title and the totals.
const NARROW: f32 = 400.;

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
    /// Cover the tabs, or go back beside them.
    Maximise(bool),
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
    /// Only its whitespace changed, and whitespace changes are hidden.
    Whitespace(usize),
    /// A row of side by side, by its index in the file's pairs.
    Pair(usize, usize),
    /// A saved comment, by its id, under its last line.
    Card(usize, u64),
    /// The comment being written, under its last line.
    Draft(usize),
}

impl Item {
    fn file(self) -> usize {
        match self {
            Item::Header(f)
            | Item::Note(f)
            | Item::Row(f, _)
            | Item::More(f)
            | Item::Whitespace(f)
            | Item::Pair(f, _)
            | Item::Card(f, _)
            | Item::Draft(f) => f,
        }
    }
}

/// A comment being written. Its text is in the panel's editor.
struct Drafting {
    path: String,
    anchor: Anchor,
    /// The line the pick started on, which a shift-press extends from.
    press: (Option<u32>, Option<u32>),
    /// The saved comment it edits, by id.
    edit: Option<u64>,
    /// The scope it was written in, as its prompt names it.
    scope: String,
}

/// Where in a file [`ChangesView::arrive`] brings the diff.
#[derive(Clone, Debug)]
enum Goal {
    /// A comment's lines.
    Comment(Anchor),
    /// A line by its number in the file now, or the file's top.
    Line(Option<u32>),
}

/// A file that didn't change, shown whole and read-only in place of the
/// diff.
struct Viewing {
    path: String,
    /// The line it was opened at, marked.
    line: Option<u32>,
    /// Its lines, once read.
    patch: Option<Patch>,
    list: ListState,
    /// Over its code, a line's at the line's key.
    selection: Entity<TextSelection>,
    /// The branch's changes, listed whole, don't have it. A list cut
    /// short can't tell.
    unchanged: bool,
    /// Reading its lines: dropped with the view, the read is dropped.
    _read: Task<()>,
}

/// Files larger than this aren't shown whole.
const VIEW_BYTES: u64 = 2 << 20;

/// Lines being picked with the pointer, by row of a file's diff.
struct Pick {
    path: String,
    /// The column it started in, in side by side.
    column: Option<Side>,
    from: usize,
    to: usize,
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
    /// Where the comments and the comment being written are in each
    /// file's diff, by path: their rows, the column each was picked in,
    /// and whether it is the one being written.
    marks: HashMap<String, Vec<(Placed, Option<Side>, bool)>>,
    /// Each shown file's rows side by side, by path, while split.
    pairs: HashMap<String, Vec<review::Pair>>,
    /// The diff is drawn side by side: asked for, with room for it.
    split_on: bool,
    /// Long lines wrap as drawn last.
    wrap_on: bool,
    /// The width of a character of code, at the last frame.
    ch: Pixels,
    /// Device pixels to a point, at the last frame.
    scale: f32,
    /// The panel covers the tabs.
    maximised: bool,
    /// Changes to whitespace aren't shown, nor counted.
    ignore_whitespace: bool,
    /// Test files aren't shown.
    hide_tests: bool,
    /// The diff shows side by side when there is room.
    split: bool,
    /// Long lines wrap, or scroll; none wraps them in a narrow panel.
    wrap: Option<bool>,
    /// The diff's width at the last frame.
    width: Pixels,
    /// The diff's items, as `list` has them.
    items: Vec<Item>,
    list: ListState,
    /// Over the diff's code, a line's at the line's key.
    selection: Entity<TextSelection>,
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
    pick: Option<Pick>,
    /// Counts the nudges of the comment being written, each shaking it.
    nudged: usize,
    /// Where to bring into view once its file's rows are read.
    going: Option<(String, Goal)>,
    /// A file that didn't change, shown in place of the diff.
    viewing: Option<Viewing>,
    /// Ids the next comment takes.
    next_id: u64,
    /// The comments are listed above the tray's bar.
    tray_open: bool,
    editor: Entity<Editor>,
    /// The editor's, which the list keeps drawn while it has the keys.
    editor_focus: FocusHandle,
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
            marks: HashMap::new(),
            pairs: HashMap::new(),
            split_on: false,
            wrap_on: false,
            ch: px(7.),
            scale: 2.,
            maximised: false,
            ignore_whitespace: false,
            hide_tests: false,
            split: false,
            wrap: None,
            width: px(0.),
            items: Vec::new(),
            selection: code_selection(&list, cx),
            list,
            scroll_x: px(0.),
            watching: false,
            moved: None,
            watch_req: None,
            held: false,
            comments: HashMap::new(),
            drafting: None,
            pick: None,
            nudged: 0,
            going: None,
            viewing: None,
            next_id: 0,
            tray_open: false,
            editor_focus: editor.read(cx).focus_handle(cx),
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
        if moved {
            self.drop_draft();
            self.going = None;
            self.viewing = None;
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
        self.pick = None;
        self.relist();
    }

    /// The list couldn't be read: nothing of the last one is drawn.
    fn failed(&mut self, why: String) {
        self.clear();
        self.going = None;
        self.listing = Listing::Failed(why);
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
            ignore_whitespace: self.ignore_whitespace,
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
        self.viewing = None;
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
                Ok(other) => self.failed(format!("chasmd answered {other:?}")),
                Err(e) => self.failed(fetch_error(e)),
            }
            if dirty {
                self.refresh(cx);
            }
            cx.notify();
        } else if let Some(at) = self.asked.iter().position(|a| a.id == fetched.req) {
            let asked = self.asked.remove(at);
            self.patched(asked, &fetched.body);
            self.arrive(cx);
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
        self.selected = path.and_then(|p| self.files().iter().position(|f| f.path == p));
        self.retree();
        self.relist();
        self.arrive(cx);
        cx.notify();
    }

    /// Builds the file tree from the files shown, and selects the first
    /// if the selected one isn't.
    fn retree(&mut self) {
        let shown: Vec<(usize, &str)> = (self.files().iter().enumerate())
            .filter(|(_, f)| !(self.hide_tests && review::is_test(&f.path)))
            .map(|(i, f)| (i, f.path.as_str()))
            .collect();
        let paths: Vec<&str> = shown.iter().map(|(_, p)| *p).collect();
        let mut rows = tree::rows(&paths);
        for row in &mut rows {
            if let TreeRow::File { index, .. } = row {
                *index = shown[*index].0;
            }
        }
        let first = rows.iter().find_map(|r| match r {
            TreeRow::File { index, .. } => Some(*index),
            TreeRow::Dir { .. } => None,
        });
        let kept = |index: &usize| {
            (rows.iter()).any(|r| matches!(r, TreeRow::File { index: i, .. } if i == index))
        };
        self.selected = self.selected.filter(kept).or(first);
        self.rows = rows;
    }

    /// The test files listed, by index.
    fn tests(&self) -> usize {
        self.files()
            .iter()
            .filter(|f| review::is_test(&f.path))
            .count()
    }

    /// Hides whitespace changes, or shows them again: every patch and the
    /// counts are read again.
    fn set_whitespace(&mut self, ignore: bool, cx: &mut Context<Self>) {
        if ignore == self.ignore_whitespace {
            return;
        }
        self.ignore_whitespace = ignore;
        self.patches.clear();
        self.wanted.clear();
        self.relist();
        self.refresh(cx);
        cx.notify();
    }

    /// Hides test files, or shows them again.
    fn set_tests(&mut self, hide: bool, cx: &mut Context<Self>) {
        self.hide_tests = hide;
        self.retree();
        self.relist();
        cx.notify();
    }

    /// The width side by side needs: two gutters and two columns of code.
    fn split_fits(&self, ch: Pixels) -> bool {
        self.width >= ch * (2. * (GUTTER + SPLIT_COLUMNS))
    }

    /// Long lines wrap: always side by side; in a narrow panel unless
    /// turned off.
    fn wrapping(&self, split: bool) -> bool {
        split
            || self
                .wrap
                .unwrap_or(self.width > px(0.) && self.width < px(WRAP_UNDER))
    }

    /// The panel is too narrow for its title and the totals.
    fn narrow(&self) -> bool {
        self.width > px(0.) && self.width < px(NARROW)
    }

    /// The panel covers the tabs, or sits beside them.
    pub fn set_maximised(&mut self, max: bool, cx: &mut Context<Self>) {
        self.maximised = max;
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
        self.viewing = None;
        if !self.all_files && self.selected != Some(index) {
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
        let mut marks_of = HashMap::new();
        let mut pairs_of = HashMap::new();
        for index in self.shown_files() {
            items.push(Item::Header(index));
            let file = &self.files()[index];
            let path = &file.path;
            if self.all_files && self.folded.contains(path) {
                continue;
            }
            if self.ignore_whitespace && file.whitespace_only {
                items.push(Item::Whitespace(index));
                continue;
            }
            let Some(Patch::Ready { prepared, .. }) = self.patches.get(path) else {
                items.push(Item::Note(index));
                continue;
            };
            let (under, marks) = under(
                path,
                self.comments_on(path),
                self.drafting.as_ref(),
                prepared,
            );
            let cards = |items: &mut Vec<Item>, rows: [Option<usize>; 2]| {
                let on =
                    (under.iter()).filter(|(at, _)| rows[0] == Some(*at) || rows[1] == Some(*at));
                items.extend(on.map(|(_, what)| match what {
                    Some(id) => Item::Card(index, *id),
                    None => Item::Draft(index),
                }));
            };
            if self.split_on {
                let pairs = review::pairs(&**prepared);
                for (k, pair) in pairs.iter().enumerate() {
                    items.push(Item::Pair(index, k));
                    // A comment opens under the pair its last line is in.
                    let rows = if pair.old == pair.new {
                        [pair.old, None]
                    } else {
                        [pair.old, pair.new]
                    };
                    cards(&mut items, rows);
                }
                pairs_of.insert(path.clone(), pairs);
            } else {
                for row in 0..prepared.rows.len() {
                    items.push(Item::Row(index, row));
                    cards(&mut items, [Some(row), None]);
                }
            }
            if prepared.hidden > 0 {
                items.push(Item::More(index));
            }
            marks_of.insert(path.clone(), marks);
        }
        self.marks = marks_of;
        let old = &self.items;
        let head = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
        let tail = (old[head..].iter().rev())
            .zip(items[head..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let top = self.list.logical_scroll_top();
        // The row at the top stays there, as its own item or its pair's
        // when side by side turned on or off.
        let row_of = |item: &Item, pairs: &HashMap<String, Vec<review::Pair>>| match *item {
            Item::Row(f, r) => Some((f, r)),
            Item::Pair(f, k) => {
                let pair = pairs.get(&self.files()[f].path)?.get(k)?;
                Some((f, pair.new.or(pair.old)?))
            }
            _ => None,
        };
        let kept = (old.get(top.item_ix))
            .filter(|_| top.item_ix >= head)
            .and_then(|item| {
                let same = items.iter().position(|i| i == item);
                same.or_else(|| {
                    let (f, r) = row_of(item, &self.pairs)?;
                    let path = &self.files()[f].path;
                    let k = (pairs_of.get(path))
                        .and_then(|p| p.iter().position(|p| p.old == Some(r) || p.new == Some(r)));
                    (items.iter()).position(|i| {
                        *i == Item::Row(f, r) || Some(*i) == k.map(|k| Item::Pair(f, k))
                    })
                })
            });
        let focus = self.editor_focus.clone();
        self.list.splice_focusable(
            head..old.len() - tail,
            (items[head..items.len() - tail].iter())
                .map(|item| matches!(item, Item::Draft(_)).then(|| focus.clone())),
        );
        if let Some(item_ix) = kept {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            });
        }
        self.pairs = pairs_of;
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
            ignore_whitespace: self.ignore_whitespace,
        })
    }

    /// The file at `index` showed: asks for its patch unless it has one
    /// read since the files last changed, or it is asked for already.
    /// Past [`FETCHES`], it waits its turn.
    fn want(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(file) = self.files().get(index) else {
            return;
        };
        if self.ignore_whitespace && file.whitespace_only {
            return;
        }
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
        self.relist();
        // Its rows may have changed in place.
        if let Some(first) = self.items.iter().position(|i| i.file() == index) {
            let end = (self.items[first..].iter())
                .position(|i| i.file() != index)
                .map_or(self.items.len(), |n| first + n);
            self.list.remeasure_items(first..end);
        }
    }

    /// Why the lines of `anchor` in the file at `path` aren't drawn, if
    /// they aren't: their file isn't shown or its diff hasn't them, or
    /// their text changed. A diff not read yet is taken to have them.
    fn away(&self, path: &str, anchor: &Anchor) -> Option<&'static str> {
        let shown = (self.files().iter()).any(|f| {
            f.path == path
                && !(self.hide_tests && review::is_test(path))
                && !(self.ignore_whitespace && f.whitespace_only)
        });
        if !shown {
            return Some("not in this view");
        }
        match self.patches.get(path) {
            Some(Patch::Ready { prepared, .. }) => match review::place(&**prepared, anchor) {
                None => Some("not in this view"),
                Some(placed) if placed.stale => Some("outdated"),
                Some(_) => None,
            },
            Some(Patch::Note(_)) => Some("not in this view"),
            None => None,
        }
    }

    /// The comment being written has text in it.
    fn draft_has_text(&self, cx: &App) -> bool {
        self.drafting.is_some() && !self.editor.read(cx).text().trim().is_empty()
    }

    /// The pointer pressed the gutter of row `row` of the file at `file`,
    /// drawn in `column`: a shift-press extends the comment being written
    /// on that file; otherwise a pick starts there, unless a comment with
    /// text is being written, which is brought into view instead.
    fn press(
        &mut self,
        file: usize,
        row: usize,
        column: Option<Side>,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.files().get(file).map(|f| f.path.clone()) else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&path) else {
            return;
        };
        if shift
            && let Some(drafting) = self.drafting.as_ref().filter(|d| d.path == path)
            && let Some(from) = review::row_of(&**prepared, drafting.press)
        {
            // Side by side, it stays on the side it was written on.
            let column = column.and(drafting.anchor.side);
            let to = review::reach(&**prepared, from, row);
            self.pick = Some(Pick {
                path,
                column,
                from,
                to,
            });
            return self.open_draft(true, window, cx);
        }
        if self.draft_has_text(cx) {
            return self.nudge(window, cx);
        }
        if self.drafting.take().is_some() {
            self.relist();
        }
        self.pick = Some(Pick {
            path,
            column,
            from: row,
            to: row,
        });
        cx.notify();
    }

    /// The pointer moved over row `row` of the file at `path`, drawn in
    /// `column`, while picking: the pick reaches it, within its hunk and
    /// its column.
    fn drag_to(&mut self, path: &str, row: usize, column: Option<Side>, cx: &mut Context<Self>) {
        let Some(pick) = (self.pick.as_mut()).filter(|p| p.path == path && p.column == column)
        else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(path) else {
            return;
        };
        let to = review::reach(&**prepared, pick.from, row);
        if to != pick.to {
            pick.to = to;
            cx.notify();
        }
    }

    /// The pick ended: a comment opens on its lines, under the last one,
    /// keeping the text and the comment edited of the one being written
    /// if it was extended.
    fn open_draft(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pick) = self.pick.take() else {
            return;
        };
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(&pick.path) else {
            return;
        };
        let (a, b) = (pick.from.min(pick.to), pick.from.max(pick.to));
        let Some(anchor) = review::anchor(&**prepared, a, b, pick.column) else {
            return cx.notify();
        };
        let press = (review::Rows::line(&**prepared, pick.from))
            .map(|l| (l.old, l.new))
            .unwrap_or_default();
        let kept = self.drafting.as_ref().filter(|_| keep);
        let edit = kept.and_then(|d| d.edit);
        let scope = kept.map_or_else(|| self.scope_label(), |d| d.scope.clone());
        if !keep {
            self.editor.update(cx, |e, cx| e.set_text("", cx));
        }
        self.drafting = Some(Drafting {
            path: pick.path,
            anchor,
            press,
            edit,
            scope,
        });
        self.relist();
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// Brings the comment being written into view and shakes it, for a
    /// pick that would have dropped its text.
    fn nudge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drafting) = &self.drafting else {
            return;
        };
        match self.items.iter().position(|i| matches!(i, Item::Draft(_))) {
            Some(at) => self.list.scroll_to_reveal_item(at),
            None => {
                let (path, anchor) = (drafting.path.clone(), drafting.anchor.clone());
                self.go(path, anchor, cx);
            }
        }
        self.nudged += 1;
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// Edits the saved comment `id` in place.
    fn edit_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft_has_text(cx) {
            return self.nudge(window, cx);
        }
        let Some(comment) = self.pending().iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.editor
            .update(cx, |e, cx| e.set_text(&comment.text, cx));
        self.drafting = Some(Drafting {
            path: comment.path,
            press: comment.anchor.first,
            anchor: comment.anchor,
            edit: Some(id),
            scope: comment.scope,
        });
        self.relist();
        window.focus(&self.editor_focus, cx);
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
        let list = self.comments.entry(worktree).or_default();
        match drafting
            .edit
            .and_then(|id| list.iter_mut().find(|c| c.id == id))
        {
            Some(comment) => {
                comment.anchor = drafting.anchor;
                comment.text = text;
            }
            None => {
                self.next_id += 1;
                list.push(Comment {
                    id: self.next_id,
                    scope: drafting.scope,
                    path: drafting.path,
                    anchor: drafting.anchor,
                    text,
                });
            }
        }
        self.outcome = None;
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        window.focus(&self.focus, cx);
        self.relist();
        self.release(cx);
        cx.notify();
    }

    fn cancel_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drafting = None;
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        window.focus(&self.focus, cx);
        self.relist();
        self.release(cx);
        cx.notify();
    }

    fn remove_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(list) = (self.worktree.as_ref()).and_then(|w| self.comments.get_mut(w)) {
            list.retain(|c| c.id != id);
        }
        self.relist();
        cx.notify();
    }

    /// Brings the lines of `anchor` in the file at `path` into view: on
    /// the branch's changes if this scope hasn't the file, unfolded, once
    /// its rows are read.
    fn go(&mut self, path: String, anchor: Anchor, cx: &mut Context<Self>) {
        self.go_to(path, Goal::Comment(anchor), cx);
    }

    /// Shows the file at `path`, relative to the worktree, at `line`: its
    /// diff on the branch's changes if it changed, scrolled to the row of
    /// that line or the nearest one the diff has, else the file itself.
    pub fn open_file(&mut self, path: String, line: Option<u32>, cx: &mut Context<Self>) {
        self.go_to(path, Goal::Line(line), cx);
    }

    /// Goes to `goal` in the file at `path`: a line on the branch's
    /// changes, a comment in this scope if it has the file.
    fn go_to(&mut self, path: String, goal: Goal, cx: &mut Context<Self>) {
        self.viewing = None;
        if self.hide_tests && review::is_test(&path) {
            self.set_tests(false, cx);
        }
        let branch = matches!(goal, Goal::Line(_)) || !self.files().iter().any(|f| f.path == path);
        self.going = Some((path, goal));
        if branch && self.scope != (ChangeScope::Branch {}) {
            return self.set_scope(ChangeScope::Branch {}, cx);
        }
        self.arrive(cx);
    }

    /// Where `goal` is in the rows read of the file at `path`.
    fn goal_rows(&self, path: &str, goal: &Goal) -> Option<Placed> {
        let Some(Patch::Ready { prepared, .. }) = self.patches.get(path) else {
            return None;
        };
        match goal {
            Goal::Comment(anchor) => review::place(&**prepared, anchor),
            Goal::Line(line) => {
                let row = match line {
                    Some(line) => review::nearest_row(&**prepared, *line)?,
                    None => 0,
                };
                Some(Placed {
                    a: row,
                    b: row,
                    stale: false,
                })
            }
        }
    }

    /// Goes where [`Self::go_to`] was asked to, if its file is listed;
    /// when its rows are read, scrolls them into view. A line of a file
    /// the branch didn't change shows the file instead.
    fn arrive(&mut self, cx: &mut Context<Self>) {
        let Some((path, _)) = &self.going else {
            return;
        };
        let Some(index) = self.files().iter().position(|f| f.path == *path) else {
            // A list being read again may have it.
            if matches!(self.listing, Listing::Ready(_)) && self.listing_req.is_none() {
                let (path, goal) = self.going.take().expect("checked");
                if let Goal::Line(line) = goal {
                    self.view(path, line, cx);
                }
            }
            return;
        };
        let path = path.clone();
        if self.folded.remove(&path) || self.selected != Some(index) || !self.all_files {
            if !self.all_files && self.selected != Some(index) {
                self.selected = Some(index);
                self.scroll_x = px(0.);
            }
            self.relist();
        }
        self.went_to = self.all_files.then_some(index);
        let Some((_, goal)) = &self.going else {
            return;
        };
        let Some(placed) = self.goal_rows(&path, goal) else {
            // Its rows aren't read yet: drawing its note reads them.
            if let Some(at) = self.items.iter().position(|i| *i == Item::Header(index)) {
                self.list.scroll_to(ListOffset {
                    item_ix: at,
                    offset_in_item: px(0.),
                });
            }
            let whitespace_only = self.files()[index].whitespace_only;
            let read = matches!(
                self.patches.get(&path),
                Some(Patch::Ready { .. } | Patch::Note(_))
            );
            if self.ignore_whitespace && (read || whitespace_only) {
                // Its lines may be whitespace changes: shown, they come
                // back in the patch read again.
                return self.set_whitespace(false, cx);
            }
            if read {
                self.going = None;
            }
            return cx.notify();
        };
        self.going = None;
        if let Some(at) = self.item_of(index, &path, placed.a) {
            // A few rows above it show what leads to it, in its file.
            let header = (self.items.iter()).position(|i| *i == Item::Header(index));
            self.list.scroll_to(ListOffset {
                item_ix: at.saturating_sub(3).max(header.unwrap_or(0)),
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// Shows the file at `path` whole, read-only, at `line`, reading it
    /// off the main thread.
    fn view(&mut self, path: String, line: Option<u32>, cx: &mut Context<Self>) {
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        self.scroll_x = px(0.);
        let read = {
            let path = path.clone();
            cx.background_spawn(
                async move { read_whole(std::path::Path::new(&worktree.path), &path) },
            )
        };
        let read = cx.spawn({
            let path = path.clone();
            async move |this, cx| {
                let patch = match read.await {
                    Ok(lines) => whole(&path, lines),
                    Err(why) => Patch::Note(why.to_owned()),
                };
                this.update(cx, |this, cx| this.viewed(patch, cx)).ok();
            }
        });
        let unchanged = matches!(&self.listing, Listing::Ready(c) if c.omitted == 0);
        let list = ListState::new(0, ListAlignment::Top, px(200.));
        self.viewing = Some(Viewing {
            path,
            line,
            patch: None,
            selection: code_selection(&list, cx),
            list,
            unchanged,
            _read: read,
        });
        cx.notify();
    }

    /// The file being viewed was read as `patch`: shows its lines, a few
    /// above the one it was opened at.
    fn viewed(&mut self, patch: Patch, cx: &mut Context<Self>) {
        let Some(viewing) = self.viewing.as_mut() else {
            return;
        };
        if let Patch::Ready { prepared, .. } = &patch {
            viewing.list.reset(prepared.rows.len());
            if let Some(row) = viewing
                .line
                .and_then(|l| review::nearest_row(&**prepared, l))
            {
                viewing.list.scroll_to(ListOffset {
                    item_ix: row.saturating_sub(3),
                    offset_in_item: px(0.),
                });
            }
        }
        viewing.patch = Some(patch);
        cx.notify();
    }

    /// The item drawing row `row` of the file at `index`, `path`: its own,
    /// or side by side, its pair's.
    fn item_of(&self, index: usize, path: &str, row: usize) -> Option<usize> {
        let pair = (self.pairs.get(path)).and_then(|pairs| {
            pairs
                .iter()
                .position(|p| p.old == Some(row) || p.new == Some(row))
        });
        (self.items.iter()).position(|i| match *i {
            Item::Row(f, r) => f == index && r == row,
            Item::Pair(f, k) => f == index && Some(k) == pair,
            _ => false,
        })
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
        self.relist();
        let text = comments::prompt(&comments);
        let id = self
            .actions
            .update(cx, |a, cx| a.send_text(recipient.id, text, cx));
        match id {
            Some(id) => {
                if self.maximised {
                    cx.emit(ChangesEvent::Maximise(false));
                }
                self.sending = Some(Sending {
                    id,
                    worktree,
                    to: recipient.title,
                    comments,
                });
            }
            None => {
                self.comments.insert(worktree, comments);
                self.relist();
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
                self.relist();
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

    /// The comments on the file at `path`, in any scope: they show
    /// wherever their lines do.
    fn comments_on<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Comment> + 'a {
        (self.pending().iter()).filter(move |c| c.path == path)
    }
}

/// The saved comments (by id) and the comment being written (none) on a
/// file's diff, by the row they go under; and where they are.
#[allow(clippy::type_complexity)]
fn under<'a>(
    path: &str,
    comments: impl Iterator<Item = &'a Comment>,
    drafting: Option<&Drafting>,
    prepared: &Prepared,
) -> (Vec<(usize, Option<u64>)>, Vec<(Placed, Option<Side>, bool)>) {
    let editing = drafting.and_then(|d| d.edit);
    let mut under = Vec::new();
    let mut marks = Vec::new();
    for c in comments.filter(|c| Some(c.id) != editing) {
        if let Some(placed) = review::place(prepared, &c.anchor).filter(|p| !p.stale) {
            under.push((placed.b, Some(c.id)));
            marks.push((placed, c.anchor.side, false));
        }
    }
    if let Some(drafting) = drafting.filter(|d| d.path == path)
        && let Some(placed) = review::place(prepared, &drafting.anchor).filter(|p| !p.stale)
    {
        under.push((placed.b, None));
        marks.push((placed, drafting.anchor.side, true));
    }
    // Stable: comments in the order written, the draft after them.
    under.sort_by_key(|(row, _)| *row);
    (under, marks)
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
            ready(prepared)
        }
        FilePatch::Binary {} => Patch::Note("A binary file: its changes aren't shown.".into()),
        FilePatch::TooLarge {} => Patch::Note("Its changes are too large to show.".into()),
        FilePatch::Unchanged {} => {
            Patch::Note("Its content is the same; only its mode or path changed.".into())
        }
    }
}

/// `prepared`, ready to draw.
fn ready(prepared: Prepared) -> Patch {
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

/// The lines of the file at `path` in the worktree at `root`; why not
/// for one that can't be shown, or leads out of the worktree through a
/// link.
fn read_whole(root: &std::path::Path, path: &str) -> Result<Vec<String>, &'static str> {
    let unreadable = "The file can't be read.";
    let (Ok(root), Ok(file)) = (root.canonicalize(), root.join(path).canonicalize()) else {
        return Err(unreadable);
    };
    if !file.starts_with(&root) {
        return Err("The file is outside the worktree.");
    }
    let meta = std::fs::metadata(&file).map_err(|_| unreadable)?;
    if !meta.is_file() {
        return Err("It isn't a file.");
    }
    if meta.len() > VIEW_BYTES {
        return Err("The file is too large to show.");
    }
    let bytes = std::fs::read(&file).map_err(|_| unreadable)?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err("A binary file: it isn't shown.");
    }
    let lines: Vec<String> = String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::to_owned)
        .collect();
    if lines.is_empty() {
        return Err("The file is empty.");
    }
    Ok(lines)
}

/// `lines` of the file at `path` as a diff that changed none of them.
fn whole(path: &str, lines: Vec<String>) -> Patch {
    let hunk = diff::Hunk {
        start: Some((1, 1)),
        lines: (lines.into_iter())
            .map(|line| (diff::Sign::Same, line))
            .collect(),
    };
    ready(Prepared::capped(path, &[hunk], usize::MAX))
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
        let icon_button = |id: &'static str, glyph, tip: SharedString| {
            div()
                .id(id)
                .flex_none()
                .size(style::height::H26)
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R6)
                .cursor_pointer()
                .hover(|d| d.bg(style::hover()))
                .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
                .child(crate::icons::icon(glyph, style::icon::I13).text_color(style::muted()))
        };
        let max = self.maximised;
        let maximise = icon_button(
            "changes-maximise",
            if max {
                crate::icons::Icon::Restore
            } else {
                crate::icons::Icon::Maximise
            },
            if max {
                "Back beside the chat (⌃F D)"
            } else {
                "Maximise over the chat (⌃F D)"
            }
            .into(),
        )
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ChangesEvent::Maximise(!max))));
        let reload = icon_button(
            "changes-reload",
            crate::icons::Icon::Refresh,
            "Refresh".into(),
        )
        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
        let close = icon_button(
            "changes-close",
            crate::icons::Icon::X,
            "Close (⌃F d)".into(),
        )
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
                    .when(!self.narrow(), |d| {
                        d.child(
                            div()
                                .ty(style::ty::UI)
                                .text_color(style::strong())
                                .child("Changes"),
                        )
                    })
                    .child(tabs)
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(style::space::S2)
                            .child(maximise)
                            .child(reload)
                            .child(close),
                    ),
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
        let shown: Vec<&ChangedFile> = (changes.files.iter())
            .filter(|f| !(self.hide_tests && review::is_test(&f.path)))
            .collect();
        let (added, deleted) = (shown.iter())
            .filter_map(|f| f.lines)
            .fold((0, 0), |(a, d), (x, y)| (a + x, d + y));
        let mut summary = match shown.len() < changes.files.len() {
            true => format!("{} of {}", shown.len(), plural(changes.files.len(), "file")),
            false => plural(changes.files.len(), "file"),
        };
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
            .tooltip_beside(move |_, cx| {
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
            .when(!self.narrow(), |d| d.child(counts((added, deleted))));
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
                .tooltip_beside(move |_, cx| crate::tabs::tip(tip, cx))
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
        let fits = self.split_fits(self.ch);
        let split_tip = match (fits, self.split_on, self.maximised) {
            (true, true, _) => "Show the diff stacked",
            (true, false, _) => "Show the diff side by side",
            (false, _, true) => "Side by side needs a wider window",
            (false, _, false) => "Side by side needs more room: maximise the panel (⌃F D)",
        };
        let split = control(
            "changes-split",
            crate::icons::Icon::SideBySide,
            self.split_on,
            fits,
            split_tip,
        )
        .when(fits, |d| {
            d.on_click(cx.listener(|this, _, _, cx| {
                this.split = !this.split_on;
                cx.notify();
            }))
        });
        let wrap_on = self.wrap_on;
        let wrap_tip = match (self.split_on, wrap_on) {
            (true, _) => "Side by side always wraps long lines",
            (false, true) => "Scroll long lines",
            (false, false) => "Wrap long lines",
        };
        let wrap = control(
            "changes-wrap",
            crate::icons::Icon::Wrap,
            wrap_on,
            !self.split_on,
            wrap_tip,
        )
        .when(!self.split_on, |d| {
            d.on_click(cx.listener(move |this, _, _, cx| {
                this.wrap = Some(!wrap_on);
                cx.notify();
            }))
        });
        let ignore = self.ignore_whitespace;
        let whitespace = control(
            "changes-whitespace",
            crate::icons::Icon::Pilcrow,
            ignore,
            true,
            if ignore {
                "Show whitespace changes"
            } else {
                "Hide whitespace changes"
            },
        )
        .on_click(cx.listener(move |this, _, _, cx| this.set_whitespace(!ignore, cx)));
        let tests = self.tests();
        let hide = self.hide_tests;
        let flask = (tests > 0).then(|| {
            let tip = match hide {
                true => format!("Show {} hidden", plural(tests, "test file")),
                false => format!("Hide {}", plural(tests, "test file")),
            };
            control("changes-tests", crate::icons::Icon::Flask, hide, true, tip)
                .when(hide, |d| {
                    d.w_auto().px(style::space::S6).gap(style::space::S2).child(
                        div()
                            .ty(style::ty::MICRO.mono())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tests.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_tests(!hide, cx)))
        });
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
                .child(split)
                .child(wrap)
                .child(whitespace)
                .children(flask)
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
            .when(self.hide_tests, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S6)
                        .h(style::height::H24)
                        .px(style::space::S12)
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(format!("{} hidden", plural(self.tests(), "test file")))
                        .child(
                            div()
                                .id("changes-show-tests")
                                .text_color(style::accent())
                                .cursor_pointer()
                                .hover(|d| d.underline())
                                .on_click(cx.listener(|this, _, _, cx| this.set_tests(false, cx)))
                                .child("Show"),
                        ),
                )
            })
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
                let on = self.viewing.is_none() && self.current() == Some(index);
                let commented = self.comments_on(&file.path).count();
                let whitespace_only = self.ignore_whitespace && file.whitespace_only;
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
                            .text_color(match (whitespace_only, on) {
                                (true, _) => style::faint(),
                                (false, true) => style::strong(),
                                (false, false) => style::text(),
                            })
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
                    .when(whitespace_only, |d| {
                        d.child(
                            div()
                                .ty(style::ty::CAPTION)
                                .text_color(style::faint())
                                .child("whitespace only"),
                        )
                    })
                    .when(!whitespace_only, |d| d.children(file.lines.map(counts)))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
                    .into_any_element()
            }
        }
    }

    /// The diff: one list of every file shown, the file whose rows are at
    /// the top held above them in the one scroll. Long lines scroll
    /// sideways under a wheel moving more across than down.
    /// Settles side by side and wrapping for the frame, from the width
    /// the diff had at the last one, before anything is drawn by them.
    fn settle_layout(&mut self, window: &mut Window) {
        let ch = ch_width(window);
        self.ch = ch;
        self.scale = window.scale_factor();
        let shown = self.viewing.as_ref().map_or(&self.list, |v| &v.list);
        let width = shown.viewport_bounds().size.width;
        if width != self.width {
            // The list learns its new width as it is drawn: the next
            // frame lays out by it.
            self.width = width;
            window.request_animation_frame();
        }
        let split_on = self.split && self.split_fits(ch);
        if split_on != self.split_on {
            self.split_on = split_on;
            self.relist();
        }
        let wrap_on = self.wrapping(split_on);
        if wrap_on != self.wrap_on {
            self.wrap_on = wrap_on;
            self.scroll_x = px(0.);
            self.list.remeasure();
            if let Some(viewing) = &self.viewing {
                viewing.list.remeasure();
            }
        }
    }

    fn diff_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.viewing.is_some() {
            return self.viewing_view(cx);
        }
        let ch = self.ch;
        let wrap_on = self.wrap_on;
        if self.items.is_empty() {
            let tests_only = self.hide_tests && !self.files().is_empty() && self.rows.is_empty();
            if tests_only {
                return message("Every changed file here is a test file.");
            }
            return div().flex_1().into_any_element();
        }
        let widest = (self.shown_files().into_iter())
            .filter_map(|f| match self.patches.get(&self.files()[f].path) {
                Some(Patch::Ready { widest, .. }) => Some(*widest),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let max_x = match wrap_on {
            true => px(0.),
            false => (ch * widest as f32 - px(120.)).max(px(0.)),
        };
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
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| this.open_draft(false, window, cx)),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| this.open_draft(false, window, cx)),
            )
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                if delta.x.abs() > delta.y.abs() {
                    this.scroll_x = (this.scroll_x - delta.x).clamp(px(0.), max_x);
                    cx.notify();
                }
            }))
            .child(
                selectable::area(&self.selection, cx).size_full().child(
                    list(
                        self.list.clone(),
                        cx.processor(|this, ix: usize, _, cx| this.item(ix, cx)),
                    )
                    .size_full()
                    .pb(style::space::S8),
                ),
            )
            .children(
                sticky.map(|header| div().absolute().top_0().left_0().right_0().child(header)),
            )
            .into_any_element()
    }

    /// The file viewed: a header like a changed file's, which says it
    /// didn't change and closes it, over its lines.
    fn viewing_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(viewing) = &self.viewing else {
            return div().into_any_element();
        };
        let path = viewing.path.clone();
        let dir = path.len() - tree::name(&path).len();
        let header = div()
            .w_full()
            .h(style::height::H30)
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S7)
            .pl(style::space::S12)
            .pr(style::space::S8)
            .bg(style::panel2())
            .border_b_1()
            .border_color(style::border())
            .ty(style::ty::CAPTION.code())
            .whitespace_nowrap()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis_start()
                    .text_color(style::text())
                    .child(
                        StyledText::new(SharedString::from(path.clone()))
                            .with_highlights([(0..dir, style::faint().into())]),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .when(viewing.unchanged, |el| el.child("Unchanged")),
            )
            .child(
                div()
                    .id("changes-view-close")
                    .flex_none()
                    .text_color(style::faint())
                    .cursor_pointer()
                    .hover(|d| d.text_color(style::text()))
                    .tooltip_beside(|_, cx| crate::tabs::tip("Back to the changes", cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.viewing = None;
                        cx.notify();
                    }))
                    .child(
                        crate::icons::icon(crate::icons::Icon::X, style::icon::I11)
                            .text_color(style::faint()),
                    ),
            );
        let body = match &viewing.patch {
            None => message("Reading the file…"),
            Some(Patch::Note(note)) => message(note),
            Some(Patch::Ready { widest, .. }) => {
                let max_x = match self.wrap_on {
                    true => px(0.),
                    false => (self.ch * *widest as f32 - px(120.)).max(px(0.)),
                };
                self.scroll_x = self.scroll_x.min(max_x);
                let path = path.clone();
                div()
                    .id("changes-view")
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
                        selectable::area(&viewing.selection, cx).size_full().child(
                            list(
                                viewing.list.clone(),
                                cx.processor(move |this, ix: usize, _, cx| {
                                    this.code_row(None, &path, ix, None, cx)
                                }),
                            )
                            .size_full()
                            .pb(style::space::S8),
                        ),
                    )
                    .into_any_element()
            }
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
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
                self.code_row(Some(file), &path, row, None, cx)
            }
            Item::Card(_, id) => self.card(id, cx),
            Item::Draft(_) => self.draft_card(cx),
            Item::Whitespace(_) => div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .px(style::space::S14)
                .py(style::space::S10)
                .ty(style::ty::LABEL)
                .text_color(style::muted())
                .child("Only whitespace changed.")
                .child(
                    div()
                        .id(("changes-show-whitespace", file))
                        .text_color(style::accent())
                        .cursor_pointer()
                        .hover(|d| d.underline())
                        .on_click(cx.listener(|this, _, _, cx| this.set_whitespace(false, cx)))
                        .child("Show whitespace"),
                )
                .into_any_element(),
            Item::Pair(_, k) => {
                if matches!(
                    self.patches.get(&path),
                    Some(Patch::Ready { stale: true, .. })
                ) {
                    self.want(file, cx);
                }
                let Some(pair) = self.pairs.get(&path).and_then(|p| p.get(k)).copied() else {
                    return div().into_any_element();
                };
                let gap = pair.old == pair.new
                    && (self.patches.get(&path)).is_some_and(|p| match p {
                        Patch::Ready { prepared, .. } => {
                            review::Rows::line(&**prepared, pair.old.unwrap_or(0)).is_none()
                        }
                        Patch::Note(_) => true,
                    });
                if gap {
                    return self.code_row(Some(file), &path, pair.old.unwrap_or(0), None, cx);
                }
                // Stripes 1pt wide, 6pt apart across them, as device pixels.
                let (stripe, apart) = (1.5 * self.scale, 7. * self.scale);
                let mut half = |row: Option<usize>, side: Side| {
                    let half = div().w(relative(0.5)).min_w_0().flex();
                    match row {
                        Some(row) => {
                            half.child(self.code_row(Some(file), &path, row, Some(side), cx))
                        }
                        // An empty slot, hatched.
                        None => half.bg(gpui::pattern_slash(
                            style::alpha(style::text(), 0.03),
                            stripe,
                            apart,
                        )),
                    }
                };
                let old = half(pair.old, Side::Old);
                let new = half(pair.new, Side::New);
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .child(old)
                    .child(new)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(0.5))
                            .w(px(1.))
                            .bg(style::border()),
                    )
                    .into_any_element()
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
            .children(
                (file.lines)
                    .filter(|_| !(self.ignore_whitespace && file.whitespace_only))
                    .map(counts),
            )
            .into_any_element()
    }

    /// Row `row` of the patch of the file at `file`, or of the file
    /// viewed: its number and sign held at the left, its code scrolled
    /// sideways with the others. In a diff, a press on its number picks it
    /// for a comment and a drag over the rows after picks a range; the
    /// line a viewed file was opened at is marked.
    fn code_row(
        &mut self,
        file: Option<usize>,
        path: &str,
        row: usize,
        column: Option<Side>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity_id();
        let syntax = style::chat_markup(true, chasm_ui::theme::zoom(cx)).syntax;
        // Unique across files and the two columns of side by side.
        let column_bit = match column {
            None => 0,
            Some(Side::Old) => 1,
            Some(Side::New) => 2,
        };
        let key = (file.unwrap_or(0) << 40) | (row << 2) | column_bit;
        let scroll_x = self.scroll_x;
        let wrap = self.wrap_on;
        let ch = self.ch;
        let marks = match file {
            Some(_) => self.marks.get(path).cloned().unwrap_or_default(),
            None => Vec::new(),
        };
        let pick = (self.pick.as_ref())
            .filter(|p| p.path == path && file.is_some())
            .map(|p| (p.from.min(p.to), p.from.max(p.to), p.column));
        let opened_at = self
            .viewing
            .as_ref()
            .and_then(|v| v.line)
            .filter(|_| file.is_none());
        let selection = match file {
            Some(_) => self.selection.clone(),
            None => (self.viewing.as_ref()).map_or(self.selection.clone(), |v| v.selection.clone()),
        };
        let select = Some(Select {
            state: selection,
            key: (key, 0),
            color: chasm_ui::theme::Palette::dark().selection,
            registry: None,
        });
        let patch = match file {
            Some(_) => self.patches.get_mut(path),
            None => self.viewing.as_mut().and_then(|v| v.patch.as_mut()),
        };
        let Some(Patch::Ready { prepared, .. }) = patch else {
            return div().into_any_element();
        };
        let code = prepared
            .segments(row..row + 1, syntax.as_ref(), view, cx)
            .pop()
            .map(|code| code.to_vec())
            .unwrap_or_default();
        let prepared = &**prepared;
        let line = review::Rows::line(prepared, row);
        let covered = |draft: bool| {
            (marks.iter()).any(|(placed, side, d)| {
                *d == draft && review::covers(prepared, *placed, *side, row, column)
            })
        };
        let picked = match pick {
            Some((a, b, side)) => {
                (a..=b).contains(&row)
                    && (side.is_none() || column.is_none() || side == column)
                    && line.is_some()
            }
            None if file.is_none() => line.is_some_and(|l| l.new.is_some() && l.new == opened_at),
            None => covered(true),
        };
        let marked = covered(false);
        let sign = line.map_or(diff::Sign::Same, |l| l.sign);
        let (bg, bar, tint) = diff::tint(sign);
        let number = line.and_then(|l| match column {
            Some(Side::Old) => l.old,
            Some(Side::New) => l.new,
            None if l.sign == diff::Sign::Removed => l.old,
            None => l.new,
        });
        let number = match (line, number) {
            (None, _) => "⋯".to_owned(),
            (_, Some(n)) => n.to_string(),
            (_, None) => String::new(),
        };
        let path = path.to_owned();
        // A viewed file's lines take no comments.
        let commentable = line.is_some() && file.is_some();
        let gutter = div()
            .id(("changes-gutter", key))
            .group("changes-gutter")
            .flex_none()
            .flex()
            .pl(style::space::S4)
            .text_color(if picked { style::text() } else { tint })
            .child(
                div()
                    .relative()
                    .w(style::r(5. * 7.25))
                    .pr(style::r(7.25))
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .when(commentable, |d| {
                                d.group_hover("changes-gutter", |s| {
                                    s.text_color(gpui::transparent_black())
                                })
                            })
                            .child(number),
                    )
                    .when(commentable, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right(style::r(7.25))
                                .top_0()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(gpui::transparent_black())
                                .group_hover("changes-gutter", |s| s.text_color(style::accent()))
                                .child("+"),
                        )
                    }),
            )
            .child(div().w(style::r(2. * 7.25)).child(sign_glyph(sign)))
            .when_some(file.filter(|_| commentable), |d, file| {
                d.cursor_pointer().on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.press(file, row, column, e.modifiers.shift, window, cx);
                    }),
                )
            });
        let accent = style::accent();
        div()
            .id(("changes-line", key))
            .w_full()
            .flex()
            .border_l_2()
            .border_color(if picked { accent } else { bar })
            .bg(if picked {
                style::alpha(accent, 0.2)
            } else {
                bg
            })
            .when(marked && !picked, |d| {
                // An inset bar inside the sign's: the comment's lines.
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(accent),
                )
                .relative()
            })
            .ty(style::ty::CAPTION.code())
            .text_color(style::text2())
            .whitespace_nowrap()
            .on_mouse_move(
                cx.listener(move |this, e: &gpui::MouseMoveEvent, window, cx| {
                    if this.pick.is_none() {
                        return;
                    }
                    if e.pressed_button == Some(gpui::MouseButton::Left) {
                        this.drag_to(&path, row, column, cx);
                    } else {
                        this.open_draft(false, window, cx);
                    }
                }),
            )
            .child(gutter)
            .child(match wrap {
                // Continuation lines hang 4ch in, under the code.
                true => div()
                    .flex_1()
                    .min_w_0()
                    .pr(style::space::S12)
                    .whitespace_normal()
                    .child(InlineText::new(code).hanging(ch * 4.).selectable(select)),
                false => div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .pr(style::space::S12)
                    .child(
                        div()
                            .ml(-scroll_x)
                            .child(InlineText::new(code).selectable(select)),
                    ),
            })
            .into_any_element()
    }

    /// A saved comment under its last line: where it is, then its text,
    /// which a click edits. Side by side, it opens under its column.
    fn card(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        let Some(comment) = self.pending().iter().find(|c| c.id == id) else {
            return div().into_any_element();
        };
        let right = self.split_on && comment.anchor.side == Some(Side::New);
        let card = bubble()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S6)
                    .mb(style::space::S4)
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::accent())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis_start()
                            .child(comment.place()),
                    )
                    .child(
                        div()
                            .id(("changes-drop", id as usize))
                            .text_color(style::faint())
                            .cursor_pointer()
                            .hover(|d| d.text_color(style::text()))
                            .tooltip_beside(|_, cx| crate::tabs::tip("Remove", cx))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_comment(id, cx)),
                            )
                            .child(
                                crate::icons::icon(crate::icons::Icon::X, style::icon::I11)
                                    .text_color(style::faint()),
                            ),
                    ),
            )
            .child(
                div()
                    .id(("changes-edit", id as usize))
                    .mx(-style::space::S4)
                    .px(style::space::S4)
                    .rounded(style::radius::R4)
                    .cursor_text()
                    .hover(|d| d.bg(style::hover()))
                    .text_color(style::text2())
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.edit_comment(id, window, cx)),
                    )
                    .child(SharedString::from(comment.text.clone())),
            );
        beside(right, card)
    }

    /// The comment being written, under its last line.
    fn draft_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(drafting) = &self.drafting else {
            return div().into_any_element();
        };
        let editing = drafting.edit.is_some();
        let right = self.split_on && drafting.anchor.side == Some(Side::New);
        let card = bubble()
            .key_context(COMMENT_CONTEXT)
            .on_action(cx.listener(|this, _: &AddComment, window, cx| this.add_comment(window, cx)))
            .on_action(
                cx.listener(|this, _: &CancelComment, window, cx| this.cancel_comment(window, cx)),
            )
            .child(
                div()
                    .mb(style::space::S4)
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::accent())
                    .overflow_hidden()
                    .text_ellipsis_start()
                    .child(format!("{}:{}", drafting.path, drafting.anchor.range)),
            )
            .child(
                div()
                    .rounded(style::radius::R5)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::bg())
                    .child(self.editor.clone()),
            )
            .child(
                div()
                    .mt(style::space::S6)
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .ty(style::ty::MICRO)
                    .text_color(style::faint())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(if editing {
                                "↵ save · ⇧↵ new line · esc cancel"
                            } else {
                                "↵ add · ⇧↵ new line · esc drop"
                            }),
                    )
                    .child(
                        crate::chat::ui::button(
                            "changes-cancel",
                            "Cancel",
                            crate::chat::ui::Tone::Secondary,
                            true,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.cancel_comment(window, cx)),
                        ),
                    )
                    .child(
                        crate::chat::ui::button(
                            "changes-add",
                            if editing { "Save" } else { "Add comment" },
                            crate::chat::ui::Tone::Primary,
                            true,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.add_comment(window, cx))),
                    ),
            );
        if self.nudged == 0 {
            return beside(right, card);
        }
        let card = gpui::AnimationExt::with_animation(
            card,
            ("changes-nudge", self.nudged),
            gpui::Animation::new(std::time::Duration::from_millis(450)),
            |card, t| {
                let shake = (t * std::f32::consts::PI * 6.).sin() * 5. * (1. - t);
                card.relative().left(px(shake))
            },
        );
        beside(right, card)
    }

    /// The comments, folded to one row: they are on their lines already.
    /// Open, it lists them, with those the diff doesn't show now; a
    /// comment being written whose lines are out of view is always
    /// listed, so it can't be lost.
    fn tray(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.pending();
        // Not drawn under its lines, the comment being written is listed.
        let drawn = self.items.iter().any(|i| matches!(i, Item::Draft(_)));
        let draft_away = (self.drafting.as_ref())
            .filter(|_| !drawn)
            .map(|d| (d, self.away(&d.path, &d.anchor)));
        if pending.is_empty() && draft_away.is_none() && self.outcome.is_none() {
            return None;
        }
        let place = |path: &str, range: &str| format!("{}:{range}", tree::name(path));
        let row = |id: SharedString| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(style::space::S8)
                .h(style::height::H26)
                .ty(style::ty::LABEL)
        };
        let tag = |why: &'static str| {
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::wait())
                .child(why)
        };
        let goes = |text: String| {
            div()
                .flex_none()
                .max_w(relative(0.4))
                .overflow_hidden()
                .text_ellipsis()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::accent())
                .cursor_pointer()
                .hover(|d| d.underline())
                .child(text)
        };
        let mut list = div()
            .id("changes-comments")
            .flex()
            .flex_col()
            .max_h(window.viewport_size().height / 3.)
            .overflow_y_scroll()
            .px(style::space::S12)
            .pt(style::space::S6)
            .pb(style::space::S4)
            .border_b_1()
            .border_color(style::border());
        if let Some((drafting, why)) = draft_away {
            let text = self.editor.read(cx).text();
            let text = match text.trim() {
                "" => "Unfinished comment".to_owned(),
                text => format!("Unfinished comment: {}", text.replace('\n', " ")),
            };
            let (path, anchor) = (drafting.path.clone(), drafting.anchor.clone());
            list = list.child(
                row("changes-unfinished".into())
                    .child(
                        div()
                            .id("changes-go-draft")
                            .child(goes(place(&drafting.path, &drafting.anchor.range)))
                            .tooltip_beside(|_, cx| crate::tabs::tip("Go to it", cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.go(path.clone(), anchor.clone(), cx)
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .italic()
                            .text_color(style::muted())
                            .child(text),
                    )
                    .children(why.map(tag))
                    .child(
                        div()
                            .id("changes-drop-draft")
                            .flex_none()
                            .cursor_pointer()
                            .tooltip_beside(|_, cx| crate::tabs::tip("Discard it", cx))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel_comment(window, cx)),
                            )
                            .child(
                                crate::icons::icon(crate::icons::Icon::X, style::icon::I11)
                                    .text_color(style::faint()),
                            ),
                    ),
            );
        }
        if self.tray_open {
            for comment in pending {
                let (id, path, anchor) = (comment.id, comment.path.clone(), comment.anchor.clone());
                let title = comment.place();
                list = list.child(
                    row(format!("changes-listed-{id}").into())
                        .child(
                            div()
                                .id(("changes-go", id as usize))
                                .child(goes(place(&comment.path, &comment.anchor.range)))
                                .tooltip_beside(move |_, cx| crate::tabs::tip(title.clone(), cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.go(path.clone(), anchor.clone(), cx)
                                })),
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
                        .children(self.away(&comment.path, &comment.anchor).map(tag))
                        .child(
                            div()
                                .id(("changes-unlist", id as usize))
                                .cursor_pointer()
                                .tooltip_beside(|_, cx| crate::tabs::tip("Remove", cx))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.remove_comment(id, cx)),
                                )
                                .child(
                                    crate::icons::icon(crate::icons::Icon::X, style::icon::I11)
                                        .text_color(style::faint()),
                                ),
                        ),
                );
            }
        }
        let n = pending.len();
        let away = (pending.iter())
            .filter(|c| self.away(&c.path, &c.anchor).is_some())
            .count();
        let open = self.tray_open;
        let toggle = (n > 0).then(|| {
            div()
                .id("changes-tray")
                .flex()
                .items_center()
                .gap(style::space::S6)
                .h(style::height::H26)
                .px(style::space::S6)
                .rounded(style::radius::R6)
                .ty(style::ty::LABEL)
                .text_color(style::text2())
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|d| d.bg(style::hover()).text_color(style::text()))
                .tooltip_beside(move |_, cx| {
                    crate::tabs::tip(
                        if open {
                            "Hide the comments"
                        } else {
                            "List the comments"
                        },
                        cx,
                    )
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.tray_open = !this.tray_open;
                    cx.notify();
                }))
                .child(
                    crate::icons::icon(
                        if open {
                            crate::icons::Icon::ChevronDown
                        } else {
                            crate::icons::Icon::ChevronUp
                        },
                        style::icon::I11,
                    )
                    .text_color(style::faint()),
                )
                .child(plural(n, "comment"))
                .when(away > 0 && !open, |d| {
                    d.child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::wait())
                            .child(format!("{away} out of view")),
                    )
                })
        });
        let outcome = self.outcome.as_ref().map(|(text, ok)| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::LABEL)
                .text_color(if *ok { style::done() } else { style::fail() })
                .child(SharedString::from(text.clone()))
        });
        let send = (n > 0).then(|| {
            let sending = self.sending.is_some();
            let to = self.recipient.as_ref().map(|r| r.title.clone());
            let label = match (&to, sending) {
                (_, true) => "Sending…".to_owned(),
                (Some(to), false) => format!("Send to {}", short(to, 34)),
                (None, false) => "Send to agent".to_owned(),
            };
            let enabled = to.is_some() && !sending;
            let tip = match (&to, self.recipient.as_ref().is_some_and(|r| r.working)) {
                (None, _) => "No agent works in this worktree".to_owned(),
                (Some(to), busy) => format!(
                    "Send the {} to {to} as one prompt{}",
                    if n == 1 { "comment" } else { "comments" },
                    if busy {
                        ", queued until it finishes"
                    } else {
                        ""
                    }
                ),
            };
            crate::chat::ui::button(
                "changes-send",
                label,
                crate::chat::ui::Tone::Primary,
                enabled,
            )
            .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
            .when(enabled, |b| {
                b.on_click(cx.listener(|this, _, _, cx| this.send(cx)))
            })
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(style::border())
                .when(self.tray_open && n > 0 || draft_away.is_some(), |d| {
                    d.child(list)
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S8)
                        .h(style::r(42.))
                        .pl(style::space::S6)
                        .pr(style::space::S10)
                        .children(toggle)
                        .child(div().flex_1().min_w_0().flex().children(outcome))
                        .children(send),
                )
                .into_any_element(),
        )
    }
}

/// A selection over the code of the lines in `list`, which the pane draws
/// again as it changes.
fn code_selection(list: &ListState, cx: &mut Context<ChangesView>) -> Entity<TextSelection> {
    let selection = cx.new(|cx| {
        let mut selection = TextSelection::new(cx);
        selection.set_scroller(Some(Scroller::List(list.clone())));
        selection
    });
    cx.observe(&selection, |_, _, cx| cx.notify()).detach();
    selection
}

/// A comment's card where it opens: `right`, under the right column of
/// side by side. A press on it, as into its field, selects no code.
fn beside(right: bool, card: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .when(right, |d| d.pl(relative(0.5)))
        .child(
            div()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(card),
        )
        .into_any_element()
}

/// A 26px icon button of the controls row, lit while `on`.
fn control(
    id: &'static str,
    glyph: crate::icons::Icon,
    on: bool,
    enabled: bool,
    tip: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    let tip: SharedString = tip.into();
    let color = match (on, enabled) {
        (_, false) => style::alpha(style::muted(), 0.35),
        (true, true) => style::accent(),
        (false, true) => style::muted(),
    };
    div()
        .id(id)
        .flex_none()
        .size(style::height::H26)
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .text_color(color)
        .when(on && enabled, |d| d.bg(style::alpha(style::accent(), 0.14)))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|d| d.bg(style::hover()))
        })
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .child(crate::icons::icon(glyph, style::icon::I14).text_color(color))
}

/// A comment's card under its lines.
fn bubble() -> gpui::Div {
    div()
        .mt(style::space::S4)
        .mb(style::space::S8)
        .mr(style::space::S12)
        .ml(style::space::S10)
        .max_w(style::r(560.))
        .px(style::space::S10)
        .py(style::space::S8)
        .relative()
        .rounded(style::radius::R6)
        .border_1()
        .border_color(style::edge())
        .bg(style::panel2())
        .ty(style::ty::UI)
        .whitespace_normal()
        // The accent edge of a comment, inside its border.
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(2.))
                .rounded_l(style::radius::R6)
                .bg(style::accent()),
        )
}

/// `text` cut to `max` characters, an ellipsis ending it if cut.
fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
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
        self.settle_layout(window);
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
            .child(self.diff_view(cx))
            .children(self.tray(window, cx))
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
        view.update_in(cx, |view, window, cx| {
            view.press(0, 1, None, false, window, cx);
            view.open_draft(false, window, cx);
        });
        moved(&view, 13, cx);
        assert_eq!(listing(&view, cx), None);
        view.read_with(cx, |view, _| {
            let drafting = view.drafting.as_ref().expect("a comment being written");
            assert_eq!(drafting.path, "a.txt");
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

    /// Answers the first patch asked for with `lines` in one hunk from
    /// line 1.
    fn patched_with(view: &Entity<ChangesView>, lines: &[&str], cx: &mut VisualTestContext) {
        cx.run_until_parked();
        let req = view.read_with(cx, |view, _| view.asked.first().map(|a| a.id));
        let hunk = chasm_model::Hunk {
            old_start: 1,
            new_start: 1,
            lines: lines.iter().map(|l| l.to_string()).collect(),
        };
        let patch = FilePatch::Hunks {
            hunks: vec![hunk],
            truncated: false,
        };
        let body = Ok(FetchBody::ChangedFile { patch });
        answer(view, req.expect("the patch asked for"), body, cx);
    }

    fn typed(view: &Entity<ChangesView>, text: &str, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| {
            view.editor.update(cx, |e, cx| e.set_text(text, cx))
        });
    }

    /// Comments sit on ranges of lines in their hunk, stay put while one
    /// with text is open, show as outdated once their lines change, and
    /// are listed as out of view in a scope that hasn't their file.
    #[gpui::test]
    fn comments_sit_on_their_lines_wherever_they_show(cx: &mut TestAppContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            crate::actions::Actions::init(cx);
        });
        let (view, cx) =
            cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
        view.update(cx, |view, cx| {
            view.set_target(Some(worktree()), Some(recipient(false)), cx);
        });
        listed(&view, cx);
        let lines = [" keep", "-old", "+new", "+newer", " tail"];
        patched_with(&view, &lines, cx);

        // Press on the first row's number and drag past the end: the
        // range ends at the hunk's last line.
        view.update_in(cx, |view, window, cx| {
            view.press(0, 1, None, false, window, cx);
            view.drag_to("a.txt", 3, None, cx);
            view.open_draft(false, window, cx);
        });
        view.read_with(cx, |view, _| {
            let anchor = &view.drafting.as_ref().unwrap().anchor;
            assert_eq!(anchor.range, "2-3 (+1 removed)");
            assert_eq!(anchor.excerpt, ["-old", "+new", "+newer"]);
            // It opens under its last line.
            let draft = view.items.iter().position(|i| *i == Item::Draft(0));
            let last = view.items.iter().position(|i| *i == Item::Row(0, 3));
            assert_eq!(draft, last.map(|l| l + 1));
        });

        // With text in it, another pick doesn't replace it; shift-press
        // extends it.
        typed(&view, "Why two lines?", cx);
        view.update_in(cx, |view, window, cx| {
            view.press(0, 0, None, false, window, cx)
        });
        view.read_with(cx, |view, _| {
            assert!(view.pick.is_none());
            assert_eq!(view.nudged, 1);
            assert_eq!(
                view.drafting.as_ref().unwrap().anchor.range,
                "2-3 (+1 removed)"
            );
        });
        view.update_in(cx, |view, window, cx| {
            view.press(0, 4, None, true, window, cx)
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.drafting.as_ref().unwrap().anchor.range,
                "2-4 (+1 removed)"
            );
            assert_eq!(view.editor.read(cx).text(), "Why two lines?");
        });
        view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
        let id = view.read_with(cx, |view, _| {
            assert!(view.drafting.is_none());
            let comment = &view.pending()[0];
            assert!(view.items.contains(&Item::Card(0, comment.id)));
            assert_eq!(view.away(&comment.path, &comment.anchor), None);
            comment.id
        });

        // Edited in place, it takes the lines it was extended to: from
        // the line it was pressed on to the one shift-pressed.
        view.update_in(cx, |view, window, cx| view.edit_comment(id, window, cx));
        view.update_in(cx, |view, window, cx| {
            view.press(0, 0, None, true, window, cx)
        });
        typed(&view, "Why three lines?", cx);
        view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.pending().len(), 1);
            assert_eq!(view.pending()[0].text, "Why three lines?");
            assert_eq!(view.pending()[0].anchor.range, "1 (+1 removed)");
        });

        // Its lines changed: outdated, and not drawn.
        view.update(cx, |view, cx| view.refresh(cx));
        listed(&view, cx);
        patched_with(&view, &[" keep", "-older", "+new", " tail"], cx);
        view.read_with(cx, |view, _| {
            let comment = &view.pending()[0];
            assert_eq!(view.away(&comment.path, &comment.anchor), Some("outdated"));
            assert!(!view.items.contains(&Item::Card(0, id)));
        });

        // A scope without its file: out of view; going to it goes back to
        // the branch's changes.
        view.update(cx, |view, cx| {
            view.set_scope(ChangeScope::Uncommitted {}, cx)
        });
        let req = listing(&view, cx).unwrap();
        let empty = Changes::default();
        answer(&view, req, Ok(FetchBody::Changes { changes: empty }), cx);
        view.update(cx, |view, cx| {
            let comment = view.pending()[0].clone();
            assert_eq!(
                view.away(&comment.path, &comment.anchor),
                Some("not in this view")
            );
            view.go(comment.path, comment.anchor, cx);
            assert_eq!(view.scope, ChangeScope::Branch {});
        });
    }

    /// A list that can't be read again draws none of the last one.
    #[gpui::test]
    fn a_failed_read_draws_nothing_of_the_last_list(cx: &mut TestAppContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            crate::actions::Actions::init(cx);
        });
        let (view, cx) =
            cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
        view.update(cx, |view, cx| {
            view.set_target(Some(worktree()), Some(recipient(false)), cx);
        });
        listed(&view, cx);
        patched(&view, cx);
        view.update(cx, |view, cx| view.refresh(cx));
        let req = listing(&view, cx).unwrap();
        let failure = Err(FetchError::Internal {
            message: "gone".into(),
        });
        answer(&view, req, failure, cx);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.listing, Listing::Failed(_)));
            assert!(view.items.is_empty() && view.rows.is_empty());
        });
    }

    /// A file a chat cites opens on the branch's changes, scrolled to the
    /// row of its line: a few rows of what leads to it show above.
    #[gpui::test]
    fn a_cited_changed_file_opens_at_its_line(cx: &mut TestAppContext) {
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            crate::actions::Actions::init(cx);
        });
        let (view, cx) =
            cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
        view.update(cx, |view, cx| {
            view.set_target(Some(worktree()), Some(recipient(false)), cx);
        });
        listed(&view, cx);
        view.update(cx, |view, cx| {
            view.set_scope(ChangeScope::Uncommitted {}, cx)
        });
        listed(&view, cx);
        view.update(cx, |view, cx| view.open_file("a.txt".into(), Some(150), cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.scope.clone()),
            ChangeScope::Branch {}
        );
        listed(&view, cx);
        let mut lines: Vec<String> = (1..150).map(|n| format!(" l{n}")).collect();
        lines.extend(["-old".into(), "+l150".into()]);
        lines.extend((151..=400).map(|n| format!(" l{n}")));
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        patched_with(&view, &lines, cx);
        view.read_with(cx, |view, _| {
            assert!(view.going.is_none() && view.viewing.is_none());
            let top = view.list.logical_scroll_top().item_ix;
            let Item::Row(0, row) = view.items[top + 3] else {
                panic!("not a row: {:?}", view.items[top + 3]);
            };
            let Some(Patch::Ready { prepared, .. }) = view.patches.get("a.txt") else {
                panic!("not read");
            };
            assert_eq!(review::Rows::line(&**prepared, row).unwrap().new, Some(150));
        });
    }

    /// A file the branch didn't change shows whole, read-only, from a few
    /// lines above the one cited; one that leads out of the worktree
    /// doesn't show.
    #[gpui::test]
    fn a_cited_unchanged_file_shows_whole(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let text: String = (1..=500).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("b.txt"), text).unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("out.txt")).unwrap();
        cx.update(|cx| {
            SyncHub::init_offline(cx);
            crate::actions::Actions::init(cx);
        });
        let (view, cx) =
            cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
        let worktree = WorktreeRef {
            project: ProjectId("p".into()),
            path: dir.path().to_str().unwrap().into(),
        };
        view.update(cx, |view, cx| {
            view.set_target(Some(worktree), Some(recipient(false)), cx);
            view.open_file("b.txt".into(), Some(20), cx);
        });
        // It waits for the list to say whether the file changed.
        assert!(view.read_with(cx, |view, _| view.viewing.is_none()));
        listed(&view, cx);
        view.read_with(cx, |view, _| {
            let viewing = view.viewing.as_ref().expect("viewing");
            let Some(Patch::Ready { prepared, .. }) = &viewing.patch else {
                panic!("not read");
            };
            assert_eq!(prepared.rows.len(), 500);
            assert_eq!(viewing.list.logical_scroll_top().item_ix, 16);
            let row = review::nearest_row(&**prepared, 20).unwrap();
            assert_eq!(prepared.text(row), Some("line 20"));
        });
        view.update(cx, |view, cx| view.open_file("out.txt".into(), None, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let viewing = view.viewing.as_ref().expect("viewing");
            assert!(matches!(&viewing.patch, Some(Patch::Note(n)) if n.contains("outside")));
        });
        // Picking a changed file goes back to the changes.
        view.update(cx, |view, cx| view.select(0, cx));
        assert!(view.read_with(cx, |view, _| view.viewing.is_none()));
        // While the list is read again, it may yet have the file: the
        // file shows once it doesn't.
        view.update(cx, |view, cx| {
            view.refresh(cx);
            view.open_file("b.txt".into(), None, cx);
        });
        assert!(view.read_with(cx, |view, _| view.viewing.is_none()));
        listed(&view, cx);
        assert!(view.read_with(cx, |view, _| view.viewing.is_some()));
    }

    /// Every fetch the panel asked, in order.
    fn fetches(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(FetchId, FetchReq)> {
        view.read_with(cx, |view, cx| view.hub.read(cx).asked().to_vec())
    }
}
