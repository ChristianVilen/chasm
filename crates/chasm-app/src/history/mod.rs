//! History: every harness's past sessions in the main area, a page at a
//! time, with the selected one's conversation beside them.
//!
//! It lists the sessions of every connected machine, each asked by itself
//! ([`source`]) and shown as it answers, merged into one order ([`merge`]).
//! The list asks chasmd for a page ([`FetchReq::BrowseHistory`]) as the
//! query or a filter changes and for the next as it scrolls near its end;
//! only the latest question's answers are shown. A query's matches come best
//! first, without headings, unless grouped by day. The preview asks for the
//! selected session's newest messages ([`FetchReq::HistoryMessages`]) and
//! for earlier ones on request, and shows each run of tool calls between
//! them folded into one line, as the chat does; its prompts and replies
//! select and copy as the chat's do. A row's right-click menu holds the
//! preview's actions, copying its ID or resume command, revealing its
//! transcript and deleting it; ⌘⌫ deletes the selected row while the query
//! is empty. The shell acts on what's chosen ([`HistoryEvent`]), on the
//! session's machine; deleting asks first ([`delete`]). The preview of a
//! session found by a message shows at that message, and has a find bar
//! ([`find`]).

pub mod delete;
pub mod filter;
pub mod find;
mod merge;
mod source;

pub use source::Machine;

use crate::style::Pressable;
use chasm_ui::tip::Beside as _;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use chasm_editor::{DeleteToLineStart, Editor, EditorEvent};
use chasm_markup_view::SelectBody;
use chasm_model::ItemStatus;
use chasm_protocol::{
    FetchBody, FetchError, FetchId, FetchReq, Harness, HistoryHit, HistoryMessage, HistoryOrder,
    ProjectId, SessionId, WorktreeRef,
};
use chasm_ui::bounce::{Bounce, ListBounce};
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use chasm_ui::selectable::{self, Scroller, Select, TextSelection};
use gpui::{
    AnyElement, App, ClipboardItem, Context, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, KeyBinding, ListAlignment, ListOffset, ListState, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Subscription, Task, Window, actions, div, list,
    prelude::*, px,
};
use markup::Document;

use crate::chat::{
    Bubble, calls_sentence, ellipsis, fold_header, folded_prompt, prompt_bubble,
    selectable_tool_summary, tool_name,
};
use crate::chooser::{Confirm, Dismiss, Next, Previous, key_hint, query_style};
use crate::harness;
use crate::history_hit;
use crate::hosts::{HostId, Hosted};
use crate::icons::{Icon, icon};
use crate::search::{self, place};
use crate::sidebar::{self, SidebarModel};
use crate::style;
use crate::style::Typed as _;
use filter::{Filters, Group, Kind, Place, Status, When};
use source::{Question, Source};

/// Sessions asked for per page.
const PAGE: u32 = 50;
/// Messages asked for per page of a preview, tool calls among them.
const MESSAGES: u32 = 100;
/// The pause in typing after which the query is asked.
const DEBOUNCE: Duration = Duration::from_millis(120);
/// How often History asks again while the index is being built.
const REFRESH: Duration = Duration::from_secs(2);
/// How close to the list's end a drawn row asks for the next page.
const AHEAD: usize = 15;

/// What to do with a past session, on its machine.
#[derive(Clone, Debug)]
pub enum HistoryAct {
    Continue(Box<HistoryHit>),
    Fork(Box<HistoryHit>),
    OpenWorktree(WorktreeRef),
    /// Restores a session chasm archived.
    Restore(SessionId),
}

pub enum HistoryEvent {
    Act(Hosted<HistoryAct>),
    /// Looks for the directory of this machine's session among the removed
    /// worktrees of this machine's project.
    Recover(ProjectId, Box<HistoryHit>),
    /// Asks to copy the chasm session's link.
    CopyLink(SessionId),
    /// Asks to delete the session.
    Delete(Hosted<Box<HistoryHit>>),
    Close,
}

const DELETE_KEY: &str = chasm_editor::by_platform!("cmd-backspace", "ctrl-shift-backspace");

actions!(history, [DeleteSelected]);

/// A session as the list and the preview know it.
type Key = (HostId, Harness, String);

fn key(host: &HostId, hit: &HistoryHit) -> Key {
    (host.clone(), hit.harness, hit.native_id.clone())
}

fn key_of(hit: &Hosted<HistoryHit>) -> Key {
    key(&hit.host, &hit.value)
}

/// Whether `query` has a word to find.
fn searches(query: &str) -> bool {
    query.contains(char::is_alphanumeric)
}

/// A line of the list.
#[derive(Clone, Debug, PartialEq)]
enum Line {
    Heading(SharedString),
    Hit(usize),
}

/// What a [`Line`] drew, so a later layout can tell which rows changed.
#[derive(Clone, Debug, PartialEq)]
enum Drawn {
    Heading(SharedString),
    Hit(Box<Hosted<HistoryHit>>),
}

/// The part of `old` that has to be replaced to become `new`, and how many
/// items replace it. What both ends share stays.
fn changed<T: PartialEq>(old: &[T], new: &[T]) -> (std::ops::Range<usize>, usize) {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = (old[head..].iter().rev())
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (head..old.len() - tail, new.len() - head - tail)
}

/// Which filter's menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Menu {
    Machine,
    Harness,
    When,
    Place,
    Kind,
    Status,
    Recover,
    Resume,
}

#[derive(Clone, Debug, PartialEq)]
enum Pick {
    Machine(Option<HostId>),
    Harness(Option<Harness>),
    /// Shows or hides the sessions other tools started.
    Tools,
    When(When),
    Place(Place),
    Kind(Kind),
    Status(Status),
    Recover(ProjectId),
    Resume(String),
}

/// What a row's menu does to its session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowPick {
    Continue,
    Fork,
    OpenWorktree,
    CopyLink,
    CopyId,
    CopyResume,
    Reveal,
    Delete,
}

/// A row's menu, open.
struct RowMenu {
    key: Key,
    /// Where, in window coordinates.
    at: Point<Pixels>,
    /// Which opening it is.
    opened: usize,
}

struct Preview {
    key: Key,
    req: Option<FetchId>,
    /// Oldest first.
    messages: Vec<HistoryMessage>,
    earlier: bool,
    /// The messages have come at least once.
    answered: bool,
    error: Option<String>,
    /// The last ask for earlier messages failed; showing them asks again.
    earlier_failed: bool,
    /// What each line after the first shows, oldest first.
    rows: Vec<Shown>,
    list: ListState,
    bounce: Rc<RefCell<Bounce>>,
    docs: HashMap<i64, Rc<Document>>,
    prompt_docs: crate::chat::PromptDocs,
    /// Prompts unfolded to their whole text and runs of calls opened, by
    /// their first message's ID.
    open: Vec<i64>,
    /// Keyed by message ID, so earlier messages loading above a selection
    /// leave it where it was.
    selection: Entity<TextSelection>,
    _selection: Subscription,
    finding: find::Finding,
}

/// One line of a preview's messages.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shown {
    /// A prompt or reply, at its index in the messages.
    Message(usize),
    /// Tool calls one after another, as one line.
    Calls(std::ops::Range<usize>),
}

impl Preview {
    /// The ID of the first message `row` shows.
    fn first_id(&self, row: &Shown) -> i64 {
        match row {
            Shown::Message(at) => self.messages[*at].id,
            Shown::Calls(calls) => self.messages[calls.start].id,
        }
    }
}

/// What copying all of `m` copies, drawn or not: a prompt as typed, as
/// far as it shows unless `open`; a reply as its paragraphs read, `docs`
/// keeping it parsed; a call or a notice as its line says it.
fn copied(
    m: &HistoryMessage,
    open: bool,
    dirs: &[String],
    docs: &mut HashMap<i64, Rc<Document>>,
) -> String {
    match (&m.tool, &m.notice) {
        (Some(t), _) => crate::chat::tool_arg(t.tool, &t.input, dirs),
        (None, Some(notice)) => crate::chat::context_text(notice, ItemStatus::Complete).0,
        (None, None) if m.user => match folded_prompt(&m.text).filter(|_| !open) {
            Some(folded) => folded,
            None => m.text.clone(),
        },
        (None, None) => {
            let doc =
                (docs.entry(m.id)).or_insert_with(|| Rc::new(markup::github::parse_reply(&m.text)));
            chasm_markup_view::doc_texts(doc).join("\n")
        }
    }
}

/// The lines `messages` show: each prompt, reply and context notice, and
/// each run of tool calls between them.
fn shown(messages: &[HistoryMessage]) -> Vec<Shown> {
    let mut rows = Vec::new();
    let mut at = 0;
    while at < messages.len() {
        let start = at;
        while at < messages.len() && messages[at].tool.is_some() {
            at += 1;
        }
        if at > start {
            rows.push(Shown::Calls(start..at));
        } else {
            rows.push(Shown::Message(at));
            at += 1;
        }
    }
    rows
}

pub struct HistoryBrowser {
    /// The machines whose sessions it lists, this one's first.
    sources: Vec<Source>,
    /// The machine in view, asked even while not connected, to say so.
    own: HostId,
    /// Of a machine not listed.
    no_index: SidebarModel,
    query: Entity<Editor>,
    filters: Filters,
    /// How the rows are arranged without a query.
    group: Group,
    /// How they are with one.
    query_group: Group,
    /// The rows are a query's.
    searched: bool,
    menu: Option<Menu>,
    row_menu: Option<RowMenu>,
    /// Row menus opened so far.
    row_menus: usize,
    /// The rows of the sources that answered `shown`, merged.
    hits: Vec<Hosted<HistoryHit>>,
    lines: Vec<Line>,
    /// What `lines` drew, row for row.
    drawn: Vec<Drawn>,
    list: ListState,
    bounce: Rc<RefCell<Bounce>>,
    /// What was asked last.
    asked: Option<Question>,
    /// What the rows shown answer.
    shown: Option<Question>,
    /// It lists every profile's sessions.
    everywhere: bool,
    selected: Option<Key>,
    /// It was selected as the first row, not by the user.
    auto: bool,
    preview: Option<Preview>,
    missing: bool,
    markup: Rc<chasm_markup_view::MarkupStyle>,
    /// For prompts' bubbles.
    prompt_markup: Rc<chasm_markup_view::MarkupStyle>,
    /// Opens the preview's web links; without it the system does.
    web_links: Option<chasm_markup_view::ExplicitLink>,
    /// The text zoom, mono family, and theme colour revision the markup styles
    /// are for.
    zoom: f32,
    mono: SharedString,
    color_revision: style::ColorRevision,
    debounce: Option<Task<()>>,
    /// Enter came before the rows of the query typed: the session
    /// selected once they come, from every machine that isn't slow,
    /// continues, unless the query changes or another row is chosen first.
    confirm_pending: bool,
    refresh: Option<Task<()>>,
    /// Escape is down since it last dismissed something: its repeats
    /// dismiss nothing more, so holding it never goes on to close History.
    escape_down: bool,
    /// The query takes the keys in the next frame.
    refocus: bool,
    focus: FocusHandle,
    _edits: Subscription,
    _activation: Subscription,
}

impl EventEmitter<HistoryEvent> for HistoryBrowser {}

/// History's key context. It is not the chooser's: History fills the
/// main area rather than covering the window, so the shell's shortcuts
/// and the ⌃F prefix reach past it, its search field included.
pub const KEY_CONTEXT: &str = "History";

/// The chooser's keys, in History and its search field. After the
/// editor's bindings, so these win in the field.
pub fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("down", Next, ctx),
            KeyBinding::new("ctrl-n", Next, ctx),
            KeyBinding::new("up", Previous, ctx),
            KeyBinding::new("ctrl-p", Previous, ctx),
            KeyBinding::new("enter", Confirm, ctx),
            KeyBinding::new("escape", Dismiss, ctx),
            KeyBinding::new(DELETE_KEY, DeleteSelected, ctx),
        ]);
    }
    find::init(cx);
}

impl Focusable for HistoryBrowser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl HistoryBrowser {
    /// History over the sessions of `machines`, `own` the one in view, of
    /// the profile shown on each until told to list every profile's.
    pub fn new(
        machines: Vec<Machine>,
        own: HostId,
        results: Option<search::SearchResults>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sources = (machines.into_iter())
            .filter(|m| m.connected || m.host == own)
            .map(Source::new)
            .collect();
        Self::with_sources(sources, own, results, window, cx)
    }

    fn with_sources(
        sources: Vec<Source>,
        own: HostId,
        results: Option<search::SearchResults>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = results.as_ref().map_or("", |r| r.query.as_str());
        let query = cx.new(|cx| chasm_ui::theme::editor(text, |_| query_style(), cx));
        let edits = cx.subscribe(&query, |this, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.confirm_pending = false;
                this.debounce = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(DEBOUNCE).await;
                    let _ = this.update(cx, |this, cx| this.ask(cx));
                }));
            }
        });
        window.focus(&query.read(cx).focus_handle(cx), cx);
        // A release in another window or app never comes here.
        let activation = cx.observe_window_activation(window, |this: &mut Self, _, _| {
            this.escape_down = false;
        });
        // Mentioned paths' chips show what the paths are once known.
        cx.observe_global::<crate::chat::file_mention::Kinds>(|_, cx| cx.notify())
            .detach();
        style::observe_theme_colors(cx).detach();
        let zoom = chasm_ui::theme::zoom(cx);
        let mut this = Self {
            sources,
            own,
            no_index: SidebarModel::default(),
            query,
            filters: Filters::default(),
            group: Group::Day,
            query_group: Group::Best,
            searched: false,
            menu: None,
            row_menu: None,
            row_menus: 0,
            hits: Vec::new(),
            lines: Vec::new(),
            drawn: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            bounce: Rc::default(),
            asked: None,
            shown: None,
            everywhere: false,
            selected: None,
            auto: false,
            preview: None,
            missing: false,
            markup: Rc::new(style::chat_markup(true, zoom)),
            prompt_markup: Rc::new(style::prompt_markup(zoom)),
            web_links: None,
            zoom,
            mono: style::code_mono(),
            color_revision: style::ColorRevision::current(cx),
            debounce: None,
            confirm_pending: false,
            refresh: None,
            escape_down: false,
            refocus: false,
            focus: cx.focus_handle(),
            _edits: edits,
            _activation: activation,
        };
        match results {
            Some(results) => this.show_results(results, cx),
            None => this.ask(cx),
        }
        this
    }

    /// Lists what a search found, the session chosen there selected.
    fn show_results(&mut self, results: search::SearchResults, cx: &mut Context<Self>) {
        self.everywhere = results.everywhere;
        self.searched = searches(&results.query);
        let question = Question {
            query: results.query,
            filters: Filters::default(),
            order: HistoryOrder::Newest,
            everywhere: results.everywhere,
        };
        for source in &mut self.sources {
            source.hits = (results.hits.iter())
                .filter(|h| h.host == source.host)
                .map(|h| h.value.clone())
                .collect();
            source.shown = Some(source::Asked {
                question: question.clone(),
                filter: Default::default(),
            });
        }
        self.asked = Some(question.clone());
        self.shown = Some(question);
        self.missing(&results.selected, cx);
    }

    fn source(&self, host: &HostId) -> Option<&Source> {
        self.sources.iter().find(|s| s.host == *host)
    }

    fn source_mut(&mut self, host: &HostId) -> Option<&mut Source> {
        self.sources.iter_mut().find(|s| s.host == *host)
    }

    /// Sessions of more than one machine can be listed, so each says its.
    fn several(&self) -> bool {
        self.sources.len() > 1
    }

    /// The index of `host`, and what tells a server's projects from this
    /// machine's.
    fn index_of(&self, host: &HostId) -> (&SidebarModel, Option<&str>) {
        match self.source(host) {
            Some(s) => {
                let named = self.several() && !host.is_local();
                (&s.model, named.then_some(s.name.as_ref()))
            }
            None => (&self.no_index, None),
        }
    }

    /// The loaded session `k`, in the list or waiting for its place there:
    /// not one of a machine that didn't answer what is shown, such as one
    /// the filter leaves out.
    fn hit(&self, k: &Key) -> Option<Hosted<HistoryHit>> {
        let waiting = || {
            let source = (self.source(&k.0)).filter(|s| s.answers(self.shown.as_ref()))?;
            let hit = source.hits.iter().find(|h| source.key(h) == *k)?;
            Some(Hosted::new(k.0.clone(), hit.clone()))
        };
        (self.hits.iter().find(|h| key_of(h) == *k).cloned()).or_else(waiting)
    }

    /// Has `links` open the preview's web links.
    pub fn set_web_links(&mut self, links: chasm_markup_view::ExplicitLink) {
        self.web_links = Some(links);
        self.restyle();
    }

    fn restyle(&mut self) {
        let linked = |mut markup: chasm_markup_view::MarkupStyle| {
            markup.web_link = self.web_links.clone();
            Rc::new(markup)
        };
        let markup = linked(style::chat_markup(true, self.zoom));
        let prompt_markup = linked(style::prompt_markup(self.zoom));
        (self.markup, self.prompt_markup) = (markup, prompt_markup);
    }

    /// The machine of the conversation the preview shows, and the chasm
    /// session with it, if it has an agent.
    pub fn previewed(&self) -> Option<(HostId, Option<SessionId>)> {
        let shown = &self.preview.as_ref()?.key;
        let hit = self.hit(shown)?;
        Some((hit.host, hit.value.session))
    }

    /// Selects this machine's session `hit`, whose directory is gone.
    pub fn missing(&mut self, hit: &HistoryHit, cx: &mut Context<Self>) {
        let selected = key(&HostId::Local, hit);
        if let Some(source) = self.source_mut(&HostId::Local)
            && !source.hits.iter().any(|h| source.key(h) == selected)
        {
            source.hits.insert(0, hit.clone());
        }
        self.arrange();
        self.select(Some(selected), cx);
        self.missing = true;
        cx.notify();
    }

    /// The session it was given to show is there, wherever it ran.
    pub fn found(&mut self) {
        self.missing = false;
    }

    pub fn restored(&mut self, hit: &HistoryHit, path: &str, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&key(&HostId::Local, hit))
            && hit.cwd.as_deref() == Some(path)
        {
            self.missing = false;
            cx.notify();
        }
    }

    /// Lists every profile's sessions, or the shown profile's again: a
    /// project filter of a profile no longer listed goes.
    fn set_everywhere(&mut self, on: bool, cx: &mut Context<Self>) {
        self.everywhere = on;
        self.drop_unlisted_place();
        self.ask(cx);
        cx.notify();
    }

    /// Lists the archived sessions of the profiles shown, and nothing else:
    /// what was typed and the other filters go.
    pub fn show_archived(&mut self, cx: &mut Context<Self>) {
        self.show_only(
            Filters {
                status: Status::Archived,
                ..Filters::default()
            },
            cx,
        );
    }

    /// Lists the sessions of `place` in the profile shown, and nothing
    /// else, as [`Self::show_archived`] does.
    pub fn show_place(&mut self, place: Place, cx: &mut Context<Self>) {
        self.show_only(
            Filters {
                place,
                ..Filters::default()
            },
            cx,
        );
    }

    fn show_only(&mut self, filters: Filters, cx: &mut Context<Self>) {
        self.menu = None;
        self.row_menu = None;
        self.confirm_pending = false;
        self.everywhere = false;
        self.filters = filters;
        self.query.update(cx, |q, cx| q.set_text("", cx));
        self.ask(cx);
        cx.notify();
    }

    /// Drops the project filter if its project is of a profile not listed,
    /// as one moved; `true` if it did.
    fn drop_unlisted_place(&mut self) -> bool {
        let id = match &self.filters.place {
            Place::Project(id) => &id.value,
            Place::Worktree(w) => &w.value.project,
            Place::Any | Place::Other => return false,
        };
        let Some(source) = self.filters.place.host().and_then(|h| self.source(h)) else {
            self.filters.place = Place::Any;
            return true;
        };
        let owner = (source.model.projects.iter())
            .find(|p| p.id == *id)
            .and_then(|p| p.profile.as_deref());
        if source.lists(owner, self.everywhere) {
            return false;
        }
        self.filters.place = Place::Any;
        true
    }

    /// Where the keys go when History takes them: the query.
    pub fn query_focus(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }

    /// Gives the keys back to the query after a click elsewhere in History,
    /// so typing goes on searching and the arrows go on choosing.
    fn keep_keys(&self, window: &mut Window, cx: &mut App) {
        let handle = self.query_focus(cx);
        if !handle.is_focused(window) {
            window.focus(&handle, cx);
        }
    }

    /// Follows the machines: which there are, and their worktrees, which
    /// name where sessions ran and which a filter on them keeps. One that
    /// connects is asked too, and what is loaded of one that goes stays.
    pub fn set_machines(&mut self, machines: Vec<Machine>, cx: &mut Context<Self>) {
        let now = crate::sidebar::local_now();
        let count = self.sources.len();
        self.sources
            .retain(|s| machines.iter().any(|m| m.host == s.host));
        let mut changed = self.sources.len() != count;
        let mut again = Vec::new();
        // The session shown, if it couldn't be read while its machine was
        // away.
        let mut retry = None;
        for machine in machines {
            let Some(at) = self.sources.iter().position(|s| s.host == machine.host) else {
                if machine.connected || machine.host == self.own {
                    again.push(machine.host.clone());
                    self.sources.push(Source::new(machine));
                    changed = true;
                }
                continue;
            };
            let source = &mut self.sources[at];
            let came = machine.connected && !source.connected;
            if source.connected != machine.connected || source.name != machine.name {
                (source.connected, source.name) = (machine.connected, machine.name);
                changed = true;
            }
            let mut ask = came && (source.error.is_some() || source.shown.is_none());
            ask |= came && !source.answers(self.asked.as_ref());
            if source.profile != machine.profile {
                source.profile = machine.profile;
                ask |= !self.everywhere;
                changed = true;
            }
            if !Rc::ptr_eq(&source.model, &machine.model) {
                let filters = &self.filters;
                let scope = |model| filters.request(model, now).scope;
                ask |= scope(&source.model) != scope(&machine.model);
                // Archiving or restoring a session changes which are listed.
                ask |= filters.status == Status::Archived
                    && !(source.model.archived).same_sessions(&machine.model.archived);
                source.model = machine.model;
                changed = true;
            }
            if ask {
                again.push(machine.host.clone());
            }
            if came
                && let Some(preview) = &self.preview
                && preview.error.is_some()
                && preview.key.0 == machine.host
            {
                retry = self.preview.take().map(|p| p.key);
            }
        }
        if let Some(key) = retry {
            // The user didn't choose it anew.
            let auto = self.auto;
            self.select(Some(key), cx);
            self.auto = auto;
        }
        if !changed && again.is_empty() {
            return;
        }
        self.sources.sort_by(|a, b| a.host.cmp(&b.host));
        let gone = (self.filters.machine.as_ref()).is_some_and(|m| self.source(m).is_none());
        if gone {
            self.filters.machine = None;
        }
        if self.drop_unlisted_place() || gone {
            self.ask(cx);
        } else {
            for host in again {
                self.ask_one(&host, cx);
            }
            self.arrange();
            self.drop_gone(cx);
        }
        cx.notify();
    }

    /// Lets go of the selection and the menu of rows that went with their
    /// machine.
    fn drop_gone(&mut self, cx: &mut Context<Self>) {
        if (self.row_menu.as_ref()).is_some_and(|m| self.hit(&m.key).is_none()) {
            self.row_menu = None;
        }
        let gone = |k: &Key| self.hit(k).is_none();
        if self.selected.as_ref().is_some_and(gone) {
            self.select_first(cx);
        }
    }

    /// Whether `source` is asked with the filters as they are.
    fn asks(&self, source: &Source) -> bool {
        self.filters.takes(&source.host)
            && (source.connected
                || source.host == self.own
                || self.filters.host() == Some(&source.host))
    }

    /// Asks every machine for the first page of what the query and filters
    /// find.
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.debounce = None;
        self.refresh = None;
        let query = self.query.read(cx).text().to_owned();
        let order = match searches(&query) && self.query_group != Group::Day {
            true => HistoryOrder::Best,
            false => HistoryOrder::Newest,
        };
        self.asked = Some(Question {
            query,
            filters: self.filters.clone(),
            order,
            everywhere: self.everywhere,
        });
        for at in 0..self.sources.len() {
            self.sources[at].drop_requests();
            let host = self.sources[at].host.clone();
            self.ask_one(&host, cx);
        }
    }

    /// Asks `host` what was asked last, if it's to be asked.
    fn ask_one(&mut self, host: &HostId, cx: &mut Context<Self>) {
        let Some(question) = self.asked.clone() else {
            return;
        };
        if self.source(host).is_some_and(|s| self.asks(s))
            && let Some(source) = self.source_mut(host)
        {
            source.ask(question, cx);
        }
    }

    /// The sources whose next page the list's end needs, with `ahead`
    /// lines left before it.
    fn ending(&self) -> impl Iterator<Item = &Source> {
        let shown = self.shown.as_ref();
        (self.sources.iter())
            .filter(move |s| s.answers(shown) && s.next.is_some())
            .filter(|s| s.hits.len() - s.placed <= AHEAD)
    }

    /// Asks for the pages after the rows shown, unless they're on their
    /// way or newer rows are; those that didn't come only to `retry`.
    fn ask_more(&mut self, retry: bool, cx: &mut Context<Self>) {
        if self.debounce.is_some() || self.shown != self.asked {
            return;
        }
        let hosts: Vec<HostId> = (self.ending())
            .filter(|s| retry || s.more_failed.is_none())
            .map(|s| s.host.clone())
            .collect();
        for host in hosts {
            if let Some(source) = self.source_mut(&host) {
                source.ask_more(cx);
            }
        }
    }

    /// `host` hasn't answered `req` in time: the others go on without it.
    fn late(&mut self, host: &HostId, req: FetchId, cx: &mut Context<Self>) {
        let Some(source) = self.source_mut(host) else {
            return;
        };
        if source.req == Some(req) {
            source.late = true;
            self.show_answers(false, cx);
        } else if source.more == Some(req) {
            source.loose = true;
            self.arrange();
        } else {
            return;
        }
        self.settle(cx);
        cx.notify();
    }

    /// Takes `host`'s answer to `req`.
    fn fetched(
        &mut self,
        host: &HostId,
        req: FetchId,
        body: &Result<FetchBody, FetchError>,
        cx: &mut Context<Self>,
    ) {
        let id = Some(req);
        let Some(source) = self.source_mut(host) else {
            return;
        };
        if id == source.req {
            source.req = None;
            self.first_page(host, body, cx);
        } else if id == source.more {
            source.more = None;
            match body {
                Ok(FetchBody::BrowseHistory {
                    hits,
                    next,
                    indexing,
                }) => {
                    // Scores change as the index does, which may list a
                    // session again.
                    let listed: HashSet<Key> = source.hits.iter().map(|h| source.key(h)).collect();
                    let new = |k: Key| !source.forgotten.contains(&k) && !listed.contains(&k);
                    let hits: Vec<_> = (hits.iter())
                        .filter(|h| new(source.key(h)))
                        .cloned()
                        .collect();
                    source.hits.extend(hits);
                    source.next = *next;
                    source.indexing = *indexing;
                }
                // The first page of a newer request is on its way.
                Err(FetchError::Superseded {}) => {}
                Err(e) => source.more_failed = Some(why(e)),
                Ok(_) => source.more_failed = Some(UNEXPECTED.into()),
            }
            source.loose |= source.more_failed.is_some();
            self.arrange();
            cx.notify();
        } else if let Some(preview) = &mut self.preview
            && preview.key.0 == *host
            && id == preview.req
        {
            preview.req = None;
            match body {
                Ok(FetchBody::HistoryMessages { messages, earlier }) => {
                    let mut all = messages.clone();
                    all.append(&mut preview.messages);
                    let first = !preview.answered;
                    let before = preview.rows.len();
                    preview.messages = all;
                    preview.rows = shown(&preview.messages);
                    // Selecting all and copying takes every message
                    // loaded, those never drawn included.
                    let dirs = self.dirs();
                    let Some(preview) = &mut self.preview else {
                        return;
                    };
                    let sources: Vec<_> = (preview.messages.iter())
                        .map(|m| {
                            let open = preview.open.contains(&m.id);
                            (m.id as usize, copied(m, open, &dirs, &mut preview.docs))
                        })
                        .collect();
                    preview.selection.update(cx, |s, _| {
                        for (body, source) in sources {
                            s.set_source(body, Some(source.into()));
                        }
                    });
                    preview.earlier = *earlier;
                    preview.answered = true;
                    preview.error = None;
                    preview.earlier_failed = false;
                    match first {
                        true => preview.list.reset(preview_rows(preview)),
                        // The earlier messages go above the ones shown, and
                        // the line offering them goes or stays. The first
                        // line shown is drawn again: calls loaded may join
                        // the run it begins.
                        false => {
                            let kept = before.saturating_sub(1);
                            let replaced = 1 + before.min(1);
                            preview
                                .list
                                .splice(0..replaced, preview.rows.len() - kept + 1);
                        }
                    }
                    self.refresh_find(cx);
                    self.seek_aim(cx);
                }
                Err(FetchError::Superseded {}) => {}
                // The messages shown stay, and the line above them offers
                // to ask again.
                Err(_) | Ok(_) if preview.answered => {
                    preview.earlier_failed = true;
                    preview.list.splice(0..1, 1);
                    self.seek_aim(cx);
                }
                Err(FetchError::NotFound {}) => {
                    preview.error = Some("This session is no longer in the history.".into());
                }
                Err(e) if is_away(e) => {
                    let name = (self.sources.iter())
                        .find(|s| s.host == *host && !host.is_local())
                        .map_or("chasmd", |s| &s.name);
                    preview.error = Some(format!("{name} isn't connected."));
                }
                Err(e) => preview.error = Some(format!("Couldn't read this session: {}", why(e))),
                Ok(_) => preview.error = Some(format!("Couldn't read this session: {UNEXPECTED}")),
            }
            cx.notify();
        }
    }

    fn first_page(
        &mut self,
        host: &HostId,
        body: &Result<FetchBody, FetchError>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.source_mut(host) else {
            return;
        };
        let error = match body {
            Ok(FetchBody::BrowseHistory {
                hits,
                next,
                indexing,
            }) => {
                source.hits = (hits.iter())
                    .filter(|h| !source.forgotten.contains(&source.key(h)))
                    .cloned()
                    .collect();
                source.next = *next;
                source.indexing = *indexing;
                None
            }
            // A later one is on its way.
            Err(FetchError::Superseded {}) => return,
            Ok(_) => Some(UNEXPECTED.into()),
            Err(FetchError::NotFound {}) => Some("chasmd can't list them".into()),
            Err(FetchError::Unsupported {}) => Some("chasmd doesn't support listing them".into()),
            Err(e) => Some(why(e)),
        };
        if error.is_some() {
            source.hits.clear();
            source.next = None;
            source.indexing = false;
        }
        source.error = error;
        source.more_failed = None;
        // Its rows are new to the list, and nobody had long to read the
        // others'.
        let follow = !source.late && !source.answers(source.asked.as_ref().map(|a| &a.question));
        // Rows shown while it was late stay.
        source.loose = std::mem::take(&mut source.late);
        source.shown = source.asked.clone();
        // What an index has read since shows by itself, while only its
        // first page is loaded.
        if self.sources.iter().any(|s| s.indexing) {
            self.refresh = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REFRESH).await;
                let _ = this.update(cx, |this, cx| this.refresh(cx));
            }));
        }
        self.show_answers(follow, cx);
        self.settle(cx);
        cx.notify();
    }

    /// Lists what the machines answered to what was asked last, once one
    /// did. A selection the user didn't make can `follow` the first row.
    fn show_answers(&mut self, follow: bool, cx: &mut Context<Self>) {
        let asked = self.asked.as_ref();
        let mut answered = (self.sources.iter())
            .filter(|s| s.answers(asked))
            .peekable();
        if answered.peek().is_none() {
            return;
        }
        let nothing = answered.all(|s| s.hits.is_empty());
        // The same rows asked again while the index reads keep their place.
        let fresh = self.shown != self.asked;
        // What was listed stays until a machine has something else to list.
        if fresh && nothing && self.sources.iter().any(|s| s.req.is_some() && !s.late) {
            return;
        }
        let query = |asked: &Option<Question>| asked.as_ref().map(|a| a.query.clone());
        let retyped = query(&self.shown) != query(&self.asked);
        self.shown = self.asked.clone();
        self.searched = (self.shown.as_ref()).is_some_and(|s| searches(&s.query));
        if fresh {
            self.lay_out();
            self.list.scroll_to_reveal_item(0);
        } else {
            self.arrange();
        }
        if (self.row_menu.as_ref()).is_some_and(|m| self.hit(&m.key).is_none()) {
            self.row_menu = None;
        }
        // Another query's best match is chosen, not wherever the last
        // one's is now.
        let kept = (self.selected.clone())
            .filter(|_| !(retyped && self.searched))
            .filter(|k| self.hit(k).is_some());
        match kept {
            Some(k) if fresh => self.reveal(&k),
            Some(_) if follow && self.auto => self.select_first(cx),
            Some(_) => {}
            None => self.select_first(cx),
        }
        self.aim_again(cx);
    }

    /// Asks the machines still reading their history again, unless later
    /// pages of theirs are loaded.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let reading: Vec<HostId> = (self.sources.iter())
            .filter(|s| s.indexing && s.req.is_none() && s.hits.len() <= PAGE as usize)
            .map(|s| s.host.clone())
            .collect();
        for host in reading {
            self.ask_one(&host, cx);
        }
    }

    fn select_first(&mut self, cx: &mut Context<Self>) {
        self.select(self.hits.first().map(key_of), cx);
        self.auto = true;
    }

    /// Continues what Enter was pressed for, once the rows are the query's
    /// and only slow machines have some to add.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let waits =
            self.shown != self.asked || self.sources.iter().any(|s| s.req.is_some() && !s.late);
        if waits || !std::mem::take(&mut self.confirm_pending) {
            return;
        }
        if self.auto {
            self.select_first(cx);
        }
        self.continue_selected(cx);
    }

    /// How the rows shown are arranged.
    fn grouped(&self) -> Group {
        match self.searched {
            true => self.query_group,
            false => self.group,
        }
    }

    /// Arranges the rows by `group`, asking for them in its order if they
    /// came in another.
    fn group_by(&mut self, group: Group, cx: &mut Context<Self>) {
        if self.grouped() == group {
            return;
        }
        let was = match self.searched {
            true => std::mem::replace(&mut self.query_group, group),
            false => std::mem::replace(&mut self.group, group),
        };
        if self.searched && (was == Group::Day || group == Group::Day) {
            self.ask(cx);
        } else {
            self.regroup();
        }
        cx.notify();
    }

    /// The rows in their groups. A project's heading counts its sessions
    /// loaded, `+` while later pages may add to it.
    fn lines(&self) -> Vec<Line> {
        let of = |host: &HostId| self.index_of(host);
        let more = |rows: &[usize]| {
            let hit = &self.hits[rows[0]];
            let project = filter::project_of(of(&hit.host).0, &hit.value).is_some();
            let more = (self.sources.iter())
                .filter(|s| !project || s.host == hit.host)
                .any(|s| s.answers(self.shown.as_ref()) && s.has_more());
            if more { "+" } else { "" }
        };
        filter::arrange(
            &self.hits,
            self.grouped(),
            &self.filters.place,
            of,
            crate::sidebar::local_now(),
        )
        .into_iter()
        .flat_map(|(label, rows)| {
            let label = label.map(|label| match self.grouped() {
                Group::Project => format!("{label} · {}{}", rows.len(), more(&rows)),
                Group::Best | Group::Day => label,
            });
            (label.into_iter().map(|l| Line::Heading(l.into())))
                .chain(rows.into_iter().map(Line::Hit))
        })
        .collect()
    }

    /// Merges the rows of the machines that answered what is shown.
    fn merge(&mut self) {
        let shown = self.shown.as_ref();
        let pages: Vec<_> = (self.sources.iter())
            .map(|s| match s.answers(shown) {
                true => merge::Pages {
                    rows: &s.hits,
                    holds: s.next.is_some() && !s.loose,
                },
                false => merge::Pages {
                    rows: &[],
                    holds: false,
                },
            })
            .collect();
        let best = shown.is_some_and(|s| s.order == HistoryOrder::Best);
        let rows = merge::merged(&pages, best);
        let mut placed = vec![0; self.sources.len()];
        self.hits = (rows.into_iter())
            .map(|(source, row)| {
                placed[source] += 1;
                let source = &self.sources[source];
                Hosted::new(source.host.clone(), source.hits[row].clone())
            })
            .collect();
        for (source, placed) in self.sources.iter_mut().zip(placed) {
            source.placed = placed;
        }
    }

    /// Lays the list out from scratch.
    fn lay_out(&mut self) {
        self.merge();
        self.lines = self.lines();
        self.drawn = self.drawn(&self.lines);
        self.list.reset(self.lines.len());
    }

    /// Lays the rows out in their groups again, keeping the lines that
    /// stay as they were so the list keeps its place.
    fn arrange(&mut self) {
        self.merge();
        let lines = self.lines();
        let drawn = self.drawn(&lines);
        let (old, count) = changed(&self.drawn, &drawn);
        self.list.splice(old, count);
        self.lines = lines;
        self.drawn = drawn;
    }

    fn drawn(&self, lines: &[Line]) -> Vec<Drawn> {
        (lines.iter())
            .map(|l| match l {
                Line::Heading(label) => Drawn::Heading(label.clone()),
                Line::Hit(at) => Drawn::Hit(Box::new(self.hits[*at].clone())),
            })
            .collect()
    }

    /// The hits in the order the list shows them.
    fn order(&self) -> impl Iterator<Item = usize> + '_ {
        self.lines.iter().filter_map(|l| match l {
            Line::Hit(at) => Some(*at),
            Line::Heading(_) => None,
        })
    }

    fn selected_hit(&self) -> Option<Hosted<HistoryHit>> {
        self.hit(self.selected.as_ref()?)
    }

    fn select(&mut self, k: Option<Key>, cx: &mut Context<Self>) {
        if self.selected == k && self.preview.as_ref().map(|p| &p.key) == k.as_ref() {
            return;
        }
        if matches!(self.menu, Some(Menu::Recover | Menu::Resume)) {
            self.menu = None;
        }
        self.missing = false;
        self.auto = false;
        self.selected = k.clone();
        // The bar goes with its preview, and the keys to the query.
        self.refocus |= (self.preview.as_ref()).is_some_and(|p| p.finding.bar_open());
        let aim = (self.selected_hit()).and_then(|hit| find::Aim::of(&hit.value));
        self.preview = k.and_then(|k| {
            let req = (self.source(&k.0)?.fetch)(
                FetchReq::HistoryMessages {
                    harness: k.1,
                    native_id: k.2.clone(),
                    before: None,
                    limit: MESSAGES,
                    until: aim.as_ref().map(find::Aim::until),
                },
                cx,
            );
            let list = ListState::new(0, ListAlignment::Bottom, px(600.));
            let selection = cx.new(|cx| {
                let mut selection = TextSelection::new(cx);
                selection.set_scroller(Some(Scroller::List(list.clone())));
                selection
            });
            // Its highlight is painted from the selection, which changes
            // without History otherwise drawing again.
            let _selection = cx.observe(&selection, |_, _, cx| cx.notify());
            Some(Preview {
                key: k,
                req: Some(req),
                messages: Vec::new(),
                earlier: false,
                answered: false,
                error: None,
                earlier_failed: false,
                rows: Vec::new(),
                list,
                bounce: Rc::default(),
                docs: HashMap::new(),
                prompt_docs: Default::default(),
                open: Vec::new(),
                selection,
                _selection,
                finding: find::Finding::new(aim),
            })
        });
        if let Some(k) = &self.selected {
            self.reveal(&k.clone());
        }
        cx.notify();
    }

    /// Scrolls the list to `k`'s row.
    fn reveal(&self, k: &Key) {
        let line = self.lines.iter().position(|l| match l {
            Line::Hit(at) => key_of(&self.hits[*at]) == *k,
            Line::Heading(_) => false,
        });
        if let Some(line) = line {
            self.list.scroll_to_reveal_item(line);
        }
    }

    /// Lays the list out from scratch with the selected row at its top. The
    /// rows aren't measured yet, so only an offset can place them.
    fn regroup(&mut self) {
        self.lay_out();
        let top = (self.selected.as_ref()).and_then(|k| {
            self.lines.iter().position(|l| match l {
                Line::Hit(at) => key_of(&self.hits[*at]) == *k,
                Line::Heading(_) => false,
            })
        });
        if let Some(item_ix) = top {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        self.confirm_pending = false;
        let order: Vec<usize> = self.order().collect();
        if order.is_empty() {
            return;
        }
        let at = (self.selected.as_ref())
            .and_then(|k| order.iter().position(|&i| key_of(&self.hits[i]) == *k));
        let to = match at {
            Some(at) => (at as isize + by).clamp(0, order.len() as isize - 1) as usize,
            None => 0,
        };
        self.select(Some(key_of(&self.hits[order[to]])), cx);
        if to + AHEAD >= order.len() {
            self.ask_more(false, cx);
        }
    }

    fn earlier(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &mut self.preview else {
            return;
        };
        let Some(oldest) = preview.messages.first() else {
            return;
        };
        if preview.req.is_some() || !preview.earlier {
            return;
        }
        preview.earlier_failed = false;
        let until = (preview.finding.aim.as_ref())
            .filter(|_| preview.finding.seeking)
            .map(find::Aim::until);
        let Some(source) = self.sources.iter().find(|s| s.host == preview.key.0) else {
            return;
        };
        preview.req = Some((source.fetch)(
            FetchReq::HistoryMessages {
                harness: preview.key.1,
                native_id: preview.key.2.clone(),
                before: Some(oldest.id),
                limit: MESSAGES,
                until,
            },
            cx,
        ));
        cx.notify();
    }

    /// The directory the selected hit's session ran in, which a command's
    /// `cd` into it leaves unsaid.
    fn dirs(&self) -> Vec<String> {
        (self.selected_hit().and_then(|h| h.value.cwd))
            .into_iter()
            .collect()
    }

    /// The home folder on the machine of the preview's session, if known.
    fn home(&self) -> Option<std::path::PathBuf> {
        let of = &self.preview.as_ref()?.key.0;
        self.source(of)?.home.clone()
    }

    /// Unfolds or folds the prompt or run of calls whose first message is
    /// `id`.
    fn toggle_open(&mut self, id: i64, cx: &mut Context<Self>) {
        let dirs = self.dirs();
        let Some(p) = &mut self.preview else {
            return;
        };
        match p.open.iter().position(|&o| o == id) {
            Some(at) => _ = p.open.remove(at),
            None => p.open.push(id),
        }
        // A prompt drawn shorter leaves no paragraphs behind to select.
        let body = id as usize;
        let open = p.open.contains(&id);
        let source = (p.messages.iter().find(|m| m.id == id))
            .map(|m| copied(m, open, &dirs, &mut p.docs).into());
        p.selection.update(cx, |s, _| {
            s.forget_body(body..body + 1);
            s.set_source(body, source);
        });
        // Its line moves as earlier messages load.
        if let Some(at) = p.rows.iter().position(|r| p.first_id(r) == id) {
            p.list.splice(at + 1..at + 2, 1);
        }
        cx.notify();
    }

    fn pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.menu = None;
        match pick {
            Pick::Machine(m) => {
                // A project is of one machine.
                if m.is_some()
                    && self
                        .filters
                        .place
                        .host()
                        .is_some_and(|h| Some(h) != m.as_ref())
                {
                    self.filters.place = Place::Any;
                }
                self.filters.machine = m;
            }
            Pick::Harness(h) => self.filters.harness = h,
            Pick::Tools => self.filters.tools = !self.filters.tools,
            Pick::When(w) => self.filters.when = w,
            Pick::Place(p) => self.filters.place = p,
            Pick::Kind(k) => self.filters.kind = k,
            Pick::Status(s) => self.filters.status = s,
            Pick::Recover(project) => {
                self.act(
                    |h| Some(HistoryEvent::Recover(project, Box::new(h.value))),
                    cx,
                );
                return cx.notify();
            }
            Pick::Resume(path) => {
                self.act(
                    |h| {
                        let mut hit = h;
                        hit.value.cwd = Some(path);
                        Some(continues(hit))
                    },
                    cx,
                );
                return cx.notify();
            }
        }
        self.ask(cx);
        cx.notify();
    }

    /// Escape, pressed afresh: closes the open menu, else clears the
    /// query, else closes History.
    fn escape(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.escape_down, true) {
            self.dismiss(cx);
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() || self.row_menu.take().is_some() {
            return cx.notify();
        }
        if self.query.read(cx).text().is_empty() {
            return cx.emit(HistoryEvent::Close);
        }
        self.query.update(cx, |q, cx| q.set_text("", cx));
        self.ask(cx);
    }

    fn act(
        &mut self,
        event: impl FnOnce(Hosted<HistoryHit>) -> Option<HistoryEvent>,
        cx: &mut Context<Self>,
    ) {
        if let Some(event) = self.selected_hit().and_then(event) {
            cx.emit(event);
        }
    }

    fn continue_selected(&mut self, cx: &mut Context<Self>) {
        self.act(|h| Some(continues(h)), cx)
    }

    /// Continues the selected session, or, while the rows shown are not
    /// yet those of the query and filters, the one selected once they are.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        // Asked now rather than after the pause, which also leaves the
        // answer to an older query unable to take the Enter.
        if self.debounce.is_some() {
            self.ask(cx);
        }
        match self.shown != self.asked {
            true => self.confirm_pending = true,
            false => self.continue_selected(cx),
        }
    }

    /// Opens `k`'s menu at `at`, selecting its row.
    fn open_row_menu(&mut self, k: Key, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = None;
        self.select(Some(k.clone()), cx);
        self.row_menus += 1;
        self.row_menu = Some(RowMenu {
            key: k,
            at,
            opened: self.row_menus,
        });
        cx.notify();
    }

    /// Does what `pick` says to `k`'s session.
    fn row_pick(&mut self, k: &Key, pick: RowPick, cx: &mut Context<Self>) {
        self.row_menu = None;
        cx.notify();
        let Some(row) = self.hit(k) else {
            return;
        };
        let hit = &row.value;
        match pick {
            RowPick::Continue => cx.emit(continues(row)),
            RowPick::Fork => cx.emit(forked(row)),
            RowPick::OpenWorktree => {
                if let Some(w) = self.worktree(&row) {
                    cx.emit(HistoryEvent::Act(w.map(HistoryAct::OpenWorktree)));
                }
            }
            RowPick::CopyLink => {
                if let Some(session) = hit.session.or(hit.archived) {
                    cx.emit(HistoryEvent::CopyLink(session));
                }
            }
            RowPick::CopyId => {
                cx.write_to_clipboard(ClipboardItem::new_string(hit.native_id.clone()))
            }
            RowPick::CopyResume => {
                cx.write_to_clipboard(ClipboardItem::new_string(hit.resume_command.clone()))
            }
            RowPick::Reveal => crate::shell::reveal(std::path::Path::new(&hit.path), cx),
            RowPick::Delete => cx.emit(HistoryEvent::Delete(row.map(Box::new))),
        }
    }

    /// Deletes the selected session while the query is empty, and
    /// otherwise clears the query to the start of the line.
    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query.read(cx).text().is_empty() {
            return window.dispatch_action(Box::new(DeleteToLineStart), cx);
        }
        self.menu = None;
        self.row_menu = None;
        cx.notify();
        // One Chasm runs isn't deleted from here.
        self.act(
            |h| {
                (h.value.session.is_none() && h.value.harness != Harness::OpenCode)
                    .then(|| HistoryEvent::Delete(h.map(Box::new)))
            },
            cx,
        );
    }

    /// Drops `host`'s session `native_id` of `harness`, deleted, from the
    /// list, selecting the row that took its place.
    pub fn forget(
        &mut self,
        host: &HostId,
        harness: Harness,
        native_id: &str,
        cx: &mut Context<Self>,
    ) {
        let k: Key = (host.clone(), harness, native_id.to_owned());
        let order: Vec<Key> = self.order().map(|i| key_of(&self.hits[i])).collect();
        let Some(source) = self.source_mut(host) else {
            return;
        };
        source.forgotten.insert(k.clone());
        source.hits.retain(|h| key(host, h) != k);
        if self.row_menu.as_ref().is_some_and(|m| m.key == k) {
            self.row_menu = None;
        }
        self.arrange();
        if self.selected.as_ref() == Some(&k) {
            let at = order.iter().position(|o| *o == k);
            let next = at.and_then(|at| order.get(at + 1).or(order.get(at.checked_sub(1)?)));
            self.select(next.cloned(), cx);
        }
        cx.notify();
    }

    /// The items of `hit`'s menu.
    fn row_items(&self, row: &Hosted<HistoryHit>) -> Vec<MenuItem<RowPick>> {
        let hit = &row.value;
        let entry = |label: &str, detail: Option<String>, pick: RowPick, enabled: bool| {
            MenuItem::action(label.to_owned(), pick)
                .enabled(enabled)
                .when_some(detail, MenuItem::detail)
        };
        let forks = hit.no_fork.is_none() && hit.cwd.is_some();
        let live = hit.session.is_some();
        vec![
            entry(
                if live { "Show" } else { "Continue" },
                Some("↵".into()),
                RowPick::Continue,
                true,
            ),
            entry("Fork", None, RowPick::Fork, forks),
            entry(
                "Open worktree",
                None,
                RowPick::OpenWorktree,
                self.worktree(row).is_some(),
            ),
            MenuItem::separator(),
            // A chasm session's link; a transcript chasm never ran has none.
            entry(
                "Copy session link",
                None,
                RowPick::CopyLink,
                hit.session.or(hit.archived).is_some(),
            ),
            // The harness's own ID, as its resume command takes it.
            entry("Copy session ID", None, RowPick::CopyId, true),
            entry("Copy resume command", None, RowPick::CopyResume, true),
            entry(
                chasm_editor::by_platform!(
                    "Reveal transcript in Finder",
                    "Reveal transcript in File Manager"
                ),
                None,
                RowPick::Reveal,
                row.host.is_local() && !hit.path.is_empty(),
            ),
            MenuItem::separator(),
            entry(
                "Move to Trash…",
                Some(
                    if hit.harness == Harness::OpenCode {
                        "delete in OpenCode"
                    } else if live {
                        "open in Chasm"
                    } else {
                        chasm_editor::by_platform!("⌘⌫", "Ctrl+Shift+Backspace")
                    }
                    .into(),
                ),
                RowPick::Delete,
                !live && hit.harness != Harness::OpenCode,
            ),
        ]
    }

    /// The open row menu, over everything.
    fn row_menu_overlay(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.row_menu.as_ref()?;
        let items = self.row_items(&self.hit(&menu.key)?);
        let this = cx.entity().downgrade();
        let dismiss = this.clone();
        let k = menu.key.clone();
        Some(
            anchored_menu(menu_panel(
                &items,
                move |pick: RowPick, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.keep_keys(window, cx);
                        this.row_pick(&k, pick, cx);
                    });
                },
                move |window, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.row_menu = None;
                        this.keep_keys(window, cx);
                        cx.notify();
                    });
                },
            ))
            .id(("history-row-menu", menu.opened))
            .position(menu.at)
            .into_any_element(),
        )
    }

    /// The listed worktree `hit` ran in.
    fn worktree(&self, hit: &Hosted<HistoryHit>) -> Option<Hosted<WorktreeRef>> {
        let cwd = hit.value.cwd.as_deref()?;
        let (w, ..) = search::worktree_holding(self.index_of(&hit.host).0, cwd)?;
        Some(Hosted::new(hit.host.clone(), w))
    }
}

fn continues(hit: Hosted<HistoryHit>) -> HistoryEvent {
    HistoryEvent::Act(hit.map(|h| HistoryAct::Continue(Box::new(h))))
}

fn forked(hit: Hosted<HistoryHit>) -> HistoryEvent {
    HistoryEvent::Act(hit.map(|h| HistoryAct::Fork(Box::new(h))))
}

/// How many lines the preview's list has: the one before the messages,
/// then one per [`Shown`].
fn preview_rows(preview: &Preview) -> usize {
    preview.rows.len() + 1
}

// Drawing.
impl HistoryBrowser {
    fn line(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        if ix + AHEAD >= self.lines.len()
            && (self.ending())
                .any(|s| s.more.is_none() && s.req.is_none() && s.more_failed.is_none())
        {
            let this = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| this.ask_more(false, cx));
            });
        }
        match self.lines.get(ix) {
            Some(Line::Heading(label)) => heading(label.clone()).into_any_element(),
            Some(Line::Hit(at)) => {
                let at = *at;
                div()
                    .w_full()
                    .px(style::r(6.))
                    // No heading keeps it off the toolbar.
                    .when(ix == 0, |d| d.pt(style::r(6.)))
                    .child(self.row(at, cx))
                    .into_any_element()
            }
            None => div().into_any_element(),
        }
    }

    fn row(&self, at: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let Hosted { host, value: hit } = &self.hits[at];
        let k = key(host, hit);
        let selected = self.selected.as_ref() == Some(&k);
        let source = self.source(host);
        let (model, _) = self.index_of(host);
        let place = search::ran(model, hit.cwd.as_deref());
        let missing = history_hit::missing(hit, place.as_ref());
        let preceded = place.is_some() || hit.session.is_some() || missing.is_some();
        div()
            .id(ElementId::Name(
                format!(
                    "history-{host:?}-{}-{}",
                    hit.harness.as_str(),
                    hit.native_id
                )
                .into(),
            ))
            .w_full()
            .px(style::r(10.))
            .py(style::r(7.))
            .flex()
            .items_start()
            .gap(style::r(10.))
            .rounded(style::radius::R7)
            .cursor_pointer()
            .when(selected, |d| d.bg(style::sel()))
            .when(!selected, |d| d.tinted_with(style::hover(), style::sel()))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let k = k.clone();
                    move |this, e: &MouseDownEvent, window, cx| {
                        this.keep_keys(window, cx);
                        this.open_row_menu(k.clone(), e.position, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                this.keep_keys(window, cx);
                this.confirm_pending = false;
                this.select(Some(k.clone()), cx);
                if e.click_count() == 2 {
                    this.continue_selected(cx);
                }
            }))
            .child(div().flex_none().pt(style::r(2.)).child(harness::mark(
                hit.harness,
                style::icon::I13,
                style::faint(),
                1.,
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(style::r(2.))
                    .child(history_hit::title(hit, host, cx))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(style::r(6.))
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .when_some(place, |d, place| {
                                d.child(history_hit::place_line(&place, false, cx))
                            })
                            .when(hit.session.is_some(), |d| {
                                d.child("·").child(history_hit::open_in_chasm())
                            })
                            .when_some(missing, |d, missing| {
                                d.child("·").child(div().flex_none().child(missing))
                            })
                            .when_some(source.filter(|_| self.several()), |d, source| {
                                d.when(preceded, |d| d.child("·"))
                                    .child(history_hit::machine(host, source.name.clone()))
                            })
                            .when_some(
                                crate::switcher::mark(
                                    model,
                                    source.and_then(|s| s.profile.as_deref()),
                                    hit.profile.as_deref(),
                                ),
                                |d, mark| d.child("·").child(mark),
                            ),
                    )
                    .children(history_hit::snippet(hit)),
            )
            .child(history_hit::age_column(
                hit,
                sidebar::ago(hit.last_ms, sidebar::now_ms()),
            ))
    }

    fn chip(&self, which: Menu, label: String, on: bool, cx: &Context<Self>) -> AnyElement {
        let open = self.menu == Some(which);
        let place = &self.filters.place;
        // Projects are recovered from and continued in on this machine.
        let here = self.index_of(&HostId::Local).0;
        let items = match which {
            Menu::Machine => std::iter::once((None, "Every machine".into()))
                .chain((self.sources.iter()).map(|s| (Some(s.host.clone()), s.name.clone())))
                .map(|(m, l)| item(l.to_string(), self.filters.machine == m, Pick::Machine(m)))
                .collect(),
            Menu::Harness => std::iter::once((Pick::Harness(None), "Every agent".to_owned()))
                .chain(
                    [
                        Harness::Claude,
                        Harness::Pi,
                        Harness::Codex,
                        Harness::Agy,
                        Harness::OpenCode,
                    ]
                    .map(|h| (Pick::Harness(Some(h)), harness::short_name(h).to_owned())),
                )
                .map(|(p, l)| item(l, Pick::Harness(self.filters.harness) == p, p))
                .chain([
                    MenuItem::separator(),
                    item("Tool sessions".into(), self.filters.tools, Pick::Tools),
                ])
                .collect::<Vec<_>>(),
            Menu::When => When::ALL
                .map(|w| item(w.label().into(), self.filters.when == w, Pick::When(w)))
                .into(),
            Menu::Place => std::iter::once(Place::Any)
                .chain(
                    (self.sources.iter())
                        .filter(|s| self.filters.machine.as_ref().is_none_or(|m| *m == s.host))
                        .flat_map(|s| {
                            (s.model.projects.iter())
                                .filter(|p| s.lists(p.profile.as_deref(), self.everywhere))
                                .map(|p| Place::Project(Hosted::new(s.host.clone(), p.id.clone())))
                        }),
                )
                .chain([Place::Other])
                // A worktree is chosen from the worktree itself.
                .chain(matches!(place, Place::Worktree(_)).then(|| place.clone()))
                .map(|p| {
                    let label = self.place_label(&p);
                    item(label, self.filters.place == p, Pick::Place(p))
                })
                .collect(),
            Menu::Recover => here
                .projects
                .iter()
                .filter(|p| p.no_git().is_none())
                .map(|p| {
                    item(
                        format!("{} · {}", p.name, crate::paths::tilde(&p.root)),
                        false,
                        Pick::Recover(p.id.clone()),
                    )
                })
                .collect(),
            Menu::Resume => here
                .projects
                .iter()
                .flat_map(|p| {
                    p.worktrees.iter().map(move |w| {
                        item(
                            format!(
                                "{} › {} · {}",
                                p.name,
                                w.label,
                                crate::paths::tilde(&w.path)
                            ),
                            false,
                            Pick::Resume(w.path.clone()),
                        )
                    })
                })
                .collect(),
            Menu::Kind => Kind::ALL
                .map(|k| item(k.label().into(), self.filters.kind == k, Pick::Kind(k)))
                .into(),
            Menu::Status => Status::ALL
                .map(|s| item(s.label().into(), self.filters.status == s, Pick::Status(s)))
                .into(),
        };
        let this = cx.entity().downgrade();
        let dismiss = this.clone();
        let owner = cx.entity_id();
        let menu = open.then(|| {
            anchored_menu(
                menu_panel(
                    &items,
                    move |pick: Pick, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.pick(pick, cx);
                            this.keep_keys(window, cx);
                        });
                    },
                    move |_, cx| {
                        let _ = dismiss.update(cx, |this, cx| {
                            this.menu = None;
                            cx.notify();
                        });
                    },
                )
                .owner((owner, which)),
            )
            .anchor(gpui::Anchor::TopLeft)
            .offset_y(style::r(4.))
        });
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id(ElementId::Name(format!("history-filter-{which:?}").into()))
                    .debug_selector(move || format!("history-filter-{which:?}"))
                    .h(style::r(24.))
                    .px(style::r(9.))
                    .flex()
                    .items_center()
                    .gap(style::r(5.))
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(if on { style::accent() } else { style::border() })
                    .when(on, |d| d.bg(style::alpha(style::accent(), 0.12)))
                    .ty(style::ty::LABEL)
                    .text_color(if on { style::text() } else { style::muted() })
                    .cursor_pointer()
                    .tinted()
                    .on_menu_click(
                        (owner, which),
                        cx.listener(move |this, _, window, cx| {
                            this.keep_keys(window, cx);
                            this.menu = match this.menu {
                                Some(m) if m == which => None,
                                _ => Some(which),
                            };
                            cx.notify();
                        }),
                    )
                    .child(label)
                    .child(icon(Icon::ChevronDown, style::icon::I11).text_color(style::faint())),
            )
            .children(menu.map(|m| div().absolute().bottom_0().left_0().child(m)))
            .into_any_element()
    }

    fn place_label(&self, place: &Place) -> String {
        match place {
            Place::Any => "Every project".into(),
            Place::Other => "Elsewhere".into(),
            Place::Worktree(w) => {
                let (model, machine) = self.index_of(&w.host);
                filter::on(filter::worktree_name(model, &w.value), machine)
            }
            Place::Project(id) => {
                let (model, machine) = self.index_of(&id.host);
                let name = (model.projects.iter())
                    .find(|p| p.id == id.value)
                    .map_or_else(|| id.value.0.clone(), |p| p.name.clone());
                filter::on(name, machine)
            }
        }
    }

    fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let f = &self.filters;
        let group = |g: Group, label: &'static str| {
            let on = self.grouped() == g;
            div()
                .id(label)
                .h(style::r(22.))
                .px(style::r(8.))
                .flex()
                .items_center()
                .rounded(style::radius::R5)
                .ty(style::ty::LABEL)
                .text_color(if on { style::text() } else { style::faint() })
                .when(on, |d| d.bg(style::panel2()))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.keep_keys(window, cx);
                    this.group_by(g, cx);
                }))
                .child(label)
        };
        div()
            .flex_none()
            .px(style::r(16.))
            .pt(style::r(12.))
            .pb(style::r(10.))
            .flex()
            .flex_col()
            .gap(style::r(10.))
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(12.))
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::TITLE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::strong())
                            .child("History"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(style::r(30.))
                            .px(style::r(10.))
                            .flex()
                            .items_center()
                            .gap(style::r(8.))
                            .rounded(style::radius::R7)
                            .border_1()
                            .border_color(style::edge())
                            .bg(style::panel())
                            .child(icon(Icon::Search, style::icon::I13).text_color(style::faint()))
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.query.clone())
                                    .when(self.query.read(cx).text().is_empty(), |d| {
                                        d.child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .ty(style::ty::TITLE)
                                                .text_color(style::faint())
                                                .child("Search titles, folders and messages"),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("history-close")
                            .children(crate::dev_control::maybe_target(|| "history-close"))
                            .flex_none()
                            .cursor_pointer()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HistoryEvent::Close)))
                            .child(key_hint(&["esc"], "close")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(style::r(6.))
                    .when(self.several(), |d| {
                        let only = f.machine.as_ref().and_then(|m| self.source(m));
                        let label = only.map_or("Every machine".into(), |s| s.name.to_string());
                        d.child(self.chip(Menu::Machine, label, f.machine.is_some(), cx))
                    })
                    .child(self.chip(
                        Menu::Harness,
                        format!(
                            "{}{}",
                            f.harness.map_or("Every agent", harness::short_name),
                            if f.tools { " + tools" } else { "" }
                        ),
                        f.harness.is_some() || f.tools,
                        cx,
                    ))
                    .child(self.chip(Menu::When, f.when.label().into(), f.when != When::Any, cx))
                    .child(self.chip(
                        Menu::Place,
                        self.place_label(&f.place),
                        f.place != Place::Any,
                        cx,
                    ))
                    .child(self.chip(Menu::Kind, f.kind.label().into(), f.kind != Kind::Any, cx))
                    .child(self.chip(
                        Menu::Status,
                        f.status.label().into(),
                        f.status != Status::Any,
                        cx,
                    ))
                    .children(self.sources.iter().any(|s| s.profile.is_some()).then(|| {
                        let this = cx.entity().downgrade();
                        crate::switcher::all_profiles_toggle(
                            "history-all-profiles",
                            self.everywhere,
                            move |window, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    this.keep_keys(window, cx);
                                    this.set_everywhere(!this.everywhere, cx);
                                });
                            },
                        )
                    }))
                    .when(f.count() > 0, |d| {
                        d.child(
                            div()
                                .id("history-clear")
                                .px(style::r(6.))
                                .ty(style::ty::LABEL)
                                .text_color(style::faint())
                                .cursor_pointer()
                                .hover(|s| s.text_color(style::text()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.keep_keys(window, cx);
                                    this.filters = Filters::default();
                                    this.ask(cx);
                                    cx.notify();
                                }))
                                .child("Clear"),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .ml_auto()
                            .flex()
                            .items_center()
                            .gap(style::r(6.))
                            .when(!self.searched, |d| {
                                d.child(
                                    div()
                                        .text_color(style::faint())
                                        .child("Group by")
                                        .beside(style::ty::CAPTION, style::ty::LABEL),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .p(px(2.))
                                    .rounded(style::radius::R6)
                                    .border_1()
                                    .border_color(style::border())
                                    .when(self.searched, |d| {
                                        d.child(group(Group::Best, "Best match"))
                                    })
                                    .child(group(Group::Day, "Day"))
                                    .child(group(Group::Project, "Project")),
                            ),
                    ),
            )
    }

    fn list_status(&self, cx: &App) -> Option<String> {
        if !self.hits.is_empty() {
            return None;
        }
        let typed = !self.query.read(cx).text().trim().is_empty();
        let answers = |s: &&Source| s.answers(self.shown.as_ref());
        let awaited = (self.sources.iter())
            .any(|s| !answers(&s) && s.req.is_some() && !(self.several() && s.late));
        if self.shown.is_none() || awaited {
            return Some("Loading…".to_owned());
        }
        let answered: Vec<_> = self.sources.iter().filter(answers).collect();
        match answered.first() {
            Some(s) if !self.several() && s.error.is_some() => {
                Some(format!("Listing failed: {}", s.error.as_deref()?))
            }
            // A line each says why.
            _ if self.sources.iter().any(|s| s.req.is_some() && s.late) => None,
            _ if answered.iter().all(|s| s.error.is_some()) => None,
            _ if answered.iter().any(|s| s.indexing) => {
                Some("Reading the history for the first time…".to_owned())
            }
            _ if typed || self.filters.count() > 0 => Some("No session matches.".to_owned()),
            _ => Some("No past sessions found.".to_owned()),
        }
    }

    /// What keeps a machine's sessions out of the list, for each of
    /// several.
    fn absent(&self) -> impl Iterator<Item = String> {
        let several = self.several();
        (self.sources.iter())
            .filter(move |s| several && self.filters.takes(&s.host))
            // Not why it had nothing for an earlier question.
            .filter(|s| s.req.is_some() || s.answers(self.asked.as_ref()))
            .filter_map(|s| match &s.error {
                _ if s.req.is_some() && s.late => Some(format!("Waiting for {}…", s.name)),
                Some(e) => Some(format!("Listing {}'s sessions failed: {e}", s.name)),
                None => None,
            })
    }

    /// Why pages after the rows shown didn't come.
    fn more_failed(&self) -> Option<String> {
        let failed: Vec<_> = (self.ending())
            .filter_map(|s| Some((s, s.more_failed.as_ref()?)))
            .map(|(s, why)| match self.several() {
                true => format!("{}: {why}", s.name),
                false => why.clone(),
            })
            .collect();
        (!failed.is_empty()).then(|| failed.join("; "))
    }

    fn preview_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let drawn = self.preview_drawn(window, cx);
        let Some(row) = self.selected_hit() else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .ty(style::ty::UI)
                .text_color(style::faint())
                .child("Select a session to read it")
                .into_any_element();
        };
        let worktree = self.worktree(&row);
        let Hosted { host, value: hit } = row;
        let here = self.index_of(&HostId::Local).0;
        let no_fork = hit.no_fork.clone().or_else(|| {
            hit.cwd
                .is_none()
                .then(|| "The agent didn't record where this session ran".to_owned())
        });
        let forks = no_fork.is_none();
        let button = |id: &'static str, label: &'static str, enabled: bool, primary: bool| {
            div()
                .id(id)
                .flex_none()
                .h(style::r(26.))
                .px(style::r(11.))
                .flex()
                .items_center()
                .gap(style::r(6.))
                .rounded(style::radius::R6)
                .border_1()
                .ty(style::ty::LABEL)
                .map(|d| match (enabled, primary) {
                    (false, _) => d
                        .border_color(style::border())
                        .text_color(style::faint())
                        .opacity(0.6),
                    (true, true) => d
                        .border_color(style::accent())
                        .bg(style::alpha(style::accent(), 0.16))
                        .text_color(style::strong())
                        .cursor_pointer()
                        .tinted_with(
                            style::alpha(style::accent(), 0.26),
                            style::alpha(style::accent(), 0.36),
                        ),
                    (true, false) => d
                        .border_color(style::edge())
                        .text_color(style::text())
                        .cursor_pointer()
                        .hover(|s| s.bg(style::hover())),
                })
                .child(label)
        };
        let continue_label = if hit.session.is_some() {
            "Show"
        } else {
            "Continue"
        };
        let actions = div()
            .flex()
            .items_center()
            .gap(style::r(8.))
            .child(
                button("history-continue", continue_label, true, true)
                    .on_click(cx.listener(|this, _, _, cx| this.continue_selected(cx)))
                    .child(div().text_color(style::faint()).child("↵")),
            )
            .child(
                button("history-fork", "Fork", forks, false)
                    .when(forks, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| this.act(|h| Some(forked(h)), cx)))
                    })
                    .when_some(no_fork, |d, why| {
                        d.tooltip_beside(move |_, cx| crate::tooltip::text(why.clone(), cx))
                    }),
            )
            .child(
                button(
                    "history-worktree",
                    "Open worktree",
                    worktree.is_some(),
                    false,
                )
                .when_some(worktree, |d, w| {
                    d.on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(HistoryEvent::Act(w.clone().map(HistoryAct::OpenWorktree)))
                    }))
                }),
            );
        let place = place(self.index_of(&host).0, hit.cwd.as_deref());
        let machine = (self.source(&host)).filter(|_| self.several());
        let header = div()
            .flex_none()
            .px(style::r(20.))
            .pt(style::r(14.))
            .pb(style::r(12.))
            .flex()
            .flex_col()
            .gap(style::r(8.))
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .ty(style::ty::TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if hit.title.is_empty() {
                        style::faint()
                    } else {
                        style::strong()
                    })
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(SharedString::from(crate::history_hit::title_text(
                        &hit, &host, cx,
                    ))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .ty(style::ty::LABEL)
                    .text_color(style::faint())
                    .child(harness::mark(
                        hit.harness,
                        style::icon::I12,
                        style::faint(),
                        1.,
                    ))
                    .child(
                        div()
                            .text_color(style::muted())
                            .child(harness::short_name(hit.harness)),
                    )
                    .when_some(machine, |d, machine| {
                        d.child("·")
                            .child(history_hit::machine(&host, machine.name.clone()))
                    })
                    .when(!place.is_empty(), |d| {
                        let mono = style::ty::CAPTION.mono();
                        let drop = mono.drop_beside(style::ty::LABEL, cx);
                        d.child("·").child(
                            div()
                                .relative()
                                .top(drop)
                                .ty(mono)
                                .min_w_0()
                                .truncate()
                                .id("history-preview-place")
                                .child(SharedString::from(place.clone()))
                                .tooltip_beside(move |_, cx| {
                                    crate::tooltip::text(place.clone(), cx)
                                }),
                        )
                    })
                    .child("·")
                    .child(SharedString::from(sidebar::ago(
                        hit.last_ms,
                        sidebar::now_ms(),
                    )))
                    .when(hit.session.is_some(), |d| d.child("·").child("in Chasm")),
            )
            .children(history_hit::stats_line(&hit).map(|stats| {
                div()
                    .ty(style::ty::LABEL)
                    .text_color(style::faint())
                    .child(stats)
            }))
            .when(!self.missing, |d| d.child(actions))
            .when(self.missing, |d| {
                d.child(
                    div().ty(style::ty::LABEL).text_color(style::text()).child(
                        "Working directory unavailable. Restore it and press Enter to retry.",
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(style::r(8.))
                        .when(here.projects.iter().any(|p| p.no_git().is_none()), |d| {
                            d.child(self.chip(
                                Menu::Recover,
                                "Find snapshots in…".into(),
                                false,
                                cx,
                            ))
                        })
                        .when(
                            hit.harness == Harness::Codex
                                && here.projects.iter().any(|p| !p.worktrees.is_empty()),
                            |d| d.child(self.chip(Menu::Resume, "Continue in…".into(), false, cx)),
                        ),
                )
            });
        let body = match &self.preview {
            Some(p) if p.error.is_some() => note(p.error.clone().unwrap_or_default()),
            Some(p) if !p.answered || (!drawn && p.finding.seeking) => note("Loading…".into()),
            Some(p) if p.messages.is_empty() => note("Nothing indexed in this session.".into()),
            Some(p) => selectable::area(&p.selection, cx)
                .children(crate::dev_control::maybe_target(|| "history-preview"))
                .flex_1()
                .min_h_0()
                .relative()
                .flex()
                .flex_col()
                .when(!drawn, |d| d.opacity(0.))
                .child(
                    div().flex_1().min_h_0().child(ListBounce::new(
                        "preview-bounce",
                        p.bounce.clone(),
                        p.list.clone(),
                        list(
                            p.list.clone(),
                            cx.processor(|this, ix: usize, _, cx| this.message(ix, cx)),
                        )
                        .size_full(),
                    )),
                )
                .child(
                    chasm_ui::scroll_edges::scroll_edges("history-list-edges", &p.list)
                        .bounced(&p.bounce),
                )
                .children(self.reveal_match(cx))
                .children(self.find_bar(window, cx))
                .into_any_element(),
            None => note("".into()),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .child(
                div()
                    .flex_none()
                    .px(style::r(20.))
                    .py(style::r(6.))
                    .border_t_1()
                    .border_color(style::border())
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child("Tool output isn't shown in the preview."),
            )
            .into_any_element()
    }

    /// Line `ix` of the preview: what comes before the messages, then each.
    fn message(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let markup = self.markup.clone();
        let prompt_markup = self.prompt_markup.clone();
        let dirs = self.dirs();
        let zoom = self.zoom;
        let home = self.home();
        let Some(preview) = &mut self.preview else {
            return div().into_any_element();
        };
        let column = |d: gpui::Div| {
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(style::column::GUTTER)
                .child(d.w_full().max_w(style::column::MAX_WIDTH))
        };
        if ix == 0 {
            let line = match preview.earlier {
                true => div()
                    .id("history-earlier")
                    .py(style::r(10.))
                    .flex()
                    .justify_center()
                    .ty(style::ty::LABEL)
                    .text_color(style::accent())
                    .cursor_pointer()
                    .hover(|s| s.text_color(style::strong()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.keep_keys(window, cx);
                        this.earlier(cx)
                    }))
                    .child(match (preview.req.is_some(), preview.earlier_failed) {
                        (true, _) => "Loading…",
                        (false, true) => "Earlier messages didn't load; try again",
                        (false, false) => "Show earlier messages",
                    })
                    .into_any_element(),
                false => div()
                    .py(style::r(10.))
                    .flex()
                    .justify_center()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child("Start of the session")
                    .into_any_element(),
            };
            return column(div().child(line)).into_any_element();
        }
        let Some(row) = preview.rows.get(ix - 1).cloned() else {
            return div().into_any_element();
        };
        let color = chasm_ui::theme::Palette::current().selection;
        let at = match row {
            Shown::Calls(calls) => {
                let first = preview.first_id(&Shown::Calls(calls.clone()));
                let calls: Vec<_> = (preview.messages[calls].iter())
                    .filter_map(|m| Some((m.id, m.tool.clone()?)))
                    .collect();
                // A call's argument is its message's body in the selection.
                let card = |(id, t): &(i64, chasm_protocol::HistoryTool)| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(style::height::H28)
                        .px(style::space::S10)
                        .border_1()
                        .border_color(style::border())
                        .rounded(style::radius::R8)
                        .overflow_hidden()
                        .child(tool_name(t.tool, &t.name))
                        .child(selectable_tool_summary(
                            t.tool,
                            &t.input,
                            &dirs,
                            Select {
                                state: preview.selection.clone(),
                                key: (*id as usize, 0),
                                color,
                                registry: None,
                            },
                        ))
                };
                let body = match calls.as_slice() {
                    [one] => card(one),
                    calls => {
                        let open = preview.open.contains(&first);
                        // OpenCode's History preview has the requests without their outcomes.
                        let sentence = if preview.key.1 == Harness::OpenCode {
                            format!("{} tool calls", calls.len())
                        } else {
                            calls_sentence(
                                calls
                                    .iter()
                                    .map(|(_, t)| (t.tool, t.name.as_str(), &t.input, false)),
                            )
                        };
                        let header = fold_header(
                            open,
                            cx.listener(move |this, _, _, cx| {
                                // A press that dragged out a selection
                                // doesn't fold the run.
                                let moved = (this.preview.as_ref())
                                    .is_some_and(|p| p.selection.read(cx).moved());
                                if !moved {
                                    this.toggle_open(first, cx)
                                }
                            }),
                        )
                        .child(ellipsis(sentence));
                        div()
                            .flex()
                            .flex_col()
                            .gap(style::r(4.))
                            .child(header)
                            .when(open, |d| d.children(calls.iter().map(card)))
                    }
                };
                return column(div().py(style::r(4.)).child(body)).into_any_element();
            }
            Shown::Message(at) => at,
        };
        let m = preview.messages[at].clone();
        if let Some(notice) = &m.notice {
            let select = Select {
                state: preview.selection.clone(),
                key: (m.id as usize, 0),
                color,
                registry: None,
            };
            let row = crate::chat::context_row(notice, ItemStatus::Complete, m.at_ms, select);
            return column(div().py(style::r(8.)).child(row)).into_any_element();
        }
        let body = if m.user {
            let open = preview.open.contains(&m.id);
            let folded = folded_prompt(&m.text);
            let more = folded.is_some();
            let shown = match folded.filter(|_| !open) {
                Some(f) => f,
                None => m.text.clone(),
            };
            let doc = preview.prompt_docs.get(&shown);
            let cwd = dirs.first().map(std::path::Path::new);
            let chips =
                crate::chat::file_mention::prompt_chips(&doc, cwd, home.as_deref(), zoom, cx);
            let text = chasm_markup_view::render_decorated(
                &doc,
                &prompt_markup,
                ElementId::Name(format!("history-prompt-{}", m.id).into()),
                Some(SelectBody {
                    state: preview.selection.clone(),
                    body: m.id as usize,
                    color,
                    registry: None,
                }),
                &|text: &str| chips.get(&text.as_ptr()).cloned(),
            );
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_end()
                .gap(style::r(4.))
                .child(
                    prompt_bubble(Bubble::User)
                        .text_color(style::text())
                        .whitespace_normal()
                        .child(text),
                )
                .when(more, |d| {
                    let id = m.id;
                    d.child(
                        div()
                            .id(ElementId::Name(format!("history-unfold-{id}").into()))
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .cursor_pointer()
                            .hover(|s| s.text_color(style::text()))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(id, cx)))
                            .child(if open { "Show less" } else { "Show all" }),
                    )
                })
                .into_any_element()
        } else {
            let doc = preview
                .docs
                .entry(m.id)
                .or_insert_with(|| Rc::new(markup::github::parse_reply(&m.text)))
                .clone();
            chasm_markup_view::render(
                &doc,
                &markup,
                ElementId::Name(format!("history-md-{}", m.id).into()),
                Some(SelectBody {
                    state: preview.selection.clone(),
                    body: m.id as usize,
                    color,
                    registry: None,
                }),
            )
        };
        column(div().py(style::r(8.)).child(body)).into_any_element()
    }
}

fn item(label: String, checked: bool, pick: Pick) -> MenuItem<Pick> {
    MenuItem::action(label, pick).checked(checked)
}

fn heading(label: SharedString) -> impl IntoElement {
    div()
        .px(style::r(16.))
        .pt(style::r(12.))
        .pb(style::r(4.))
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::faint())
        .child(SharedString::from(label.to_uppercase()))
}

/// The line that says why a machine's sessions aren't listed.
fn absent_line(text: String) -> AnyElement {
    div()
        .flex_none()
        .px(style::r(16.))
        .pt(style::r(10.))
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(SharedString::from(text))
        .into_any_element()
}

fn note(text: String) -> AnyElement {
    div()
        .flex_1()
        .px(style::r(20.))
        .py(style::r(18.))
        .ty(style::ty::LABEL)
        .text_color(style::faint())
        .child(SharedString::from(text))
        .into_any_element()
}

impl Render for HistoryBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let zoom = chasm_ui::theme::zoom(cx);
        let mono = style::code_mono();
        let metrics_changed = zoom != self.zoom || mono != self.mono;
        let colors_changed = self.color_revision.changed(cx);
        if metrics_changed || colors_changed {
            self.zoom = zoom;
            self.mono = mono;
            self.restyle();
            if metrics_changed && let Some(preview) = &self.preview {
                preview.list.remeasure();
            }
        }
        let status = self.list_status(cx);
        let more = self.sources.iter().any(|s| s.more.is_some());
        let absent: Vec<_> = self.absent().map(absent_line).collect();
        let end = style::r(8.);
        let rows = div()
            .flex_1()
            .min_h_0()
            .child(
                ListBounce::new(
                    "history-bounce",
                    self.bounce.clone(),
                    self.list.clone(),
                    list(
                        self.list.clone(),
                        cx.processor(|this, ix: usize, _, cx| this.line(ix, cx)),
                    )
                    .size_full()
                    .pb(end),
                )
                .padding(end.to_pixels(window.rem_size())),
            )
            .child(
                chasm_ui::scroll_edges::scroll_edges("history-preview-edges", &self.list)
                    .bounced(&self.bounce),
            );
        if std::mem::take(&mut self.refocus) {
            window.focus(&self.query_focus(cx), cx);
        }
        let preview = self.preview_pane(window, cx);
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.escape(cx)))
            .on_action(cx.listener(|this, _: &find::Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &find::FindNext, _, cx| this.step_find(true, cx)))
            .on_action(
                cx.listener(|this, _: &find::FindPrevious, _, cx| this.step_find(false, cx)),
            )
            .on_action(cx.listener(|this, _: &DeleteSelected, window, cx| {
                this.delete_selected(window, cx)
            }))
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, _| {
                if event.keystroke.key == "escape" {
                    this.escape_down = false;
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg())
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_none()
                            .w(style::r(400.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(style::border())
                            .children(absent)
                            .when(
                                self.sources.iter().any(|s| s.indexing) && !self.hits.is_empty(),
                                |d| {
                                d.child(heading(
                                    "Still reading the history; older sessions may be missing"
                                        .into(),
                                ))
                            },
                            )
                            .when(
                                self.grouped() == Group::Project
                                    && self.sources.iter().any(|s| s.next.is_some())
                                    && status.is_none(),
                                |d| {
                                    d.child(heading(
                                        format!(
                                            "Grouping the {} sessions loaded; more load as you scroll",
                                            self.hits.len()
                                        )
                                        .into(),
                                    ))
                                },
                            )
                            .child(match status {
                                Some(status) => note(status),
                                None => rows.into_any_element(),
                            })
                            .when(more, |d| d.child(heading("Loading more…".into())))
                            .when_some(self.more_failed(), |d, why| {
                                d.child(
                                    div()
                                        .id("history-more-retry")
                                        .cursor_pointer()
                                        .tinted()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.keep_keys(window, cx);
                                            this.ask_more(true, cx);
                                            cx.notify();
                                        }))
                                        .child(heading(
                                            format!("More didn't load ({why}); click to try again")
                                                .into(),
                                        )),
                                )
                            }),
                    )
                    .child(preview),
            )
            .children(self.row_menu_overlay(cx))
    }
}

/// What is said of an answer to another question.
const UNEXPECTED: &str = "chasmd gave an unexpected answer";

/// Whether a fetch failed because its machine isn't connected.
fn is_away(e: &FetchError) -> bool {
    matches!(e, FetchError::Internal { message } if message == "disconnected")
}

/// Why a machine didn't give what it was asked for.
fn why(e: &FetchError) -> String {
    match is_away(e) {
        true => "it isn't connected".into(),
        false => crate::sheet::fetch_error(e),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use chasm_protocol::{HistoryCursor, HistoryFilter, HistorySnippet};
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::sync::SyncHub;

    const HERE: HostId = HostId::Local;

    fn build() -> HostId {
        HostId::Remote(crate::hosts::ServerId::parse("srv-build").unwrap())
    }

    /// `host`, connected, its fetches put in `sent`.
    fn source(host: HostId, sent: &Sent, profile: Option<String>) -> Source {
        let log = sent.clone();
        let fetch: source::FetchFn = Box::new(move |what, _| {
            let mut log = log.borrow_mut();
            let id = FetchId(log.len() as u32 + 1);
            log.push((id, what));
            id
        });
        let name = if host.is_local() { "This Mac" } else { "build" };
        Source::with_fetch(host, name.into(), fetch, Rc::default(), profile)
    }

    type Sent = Rc<RefCell<Vec<(FetchId, FetchReq)>>>;

    fn mount(cx: &mut TestAppContext) -> (Entity<HistoryBrowser>, Sent, &mut VisualTestContext) {
        mount_in(cx, None)
    }

    /// History listing `profile`'s sessions.
    fn mount_in<'a>(
        cx: &'a mut TestAppContext,
        profile: Option<&str>,
    ) -> (Entity<HistoryBrowser>, Sent, &'a mut VisualTestContext) {
        let profile = profile.map(str::to_owned);
        let sent: Sent = Rc::default();
        let sources = vec![source(HERE, &sent, profile)];
        let (view, cx) = cx.add_window_view(move |window, cx| {
            HistoryBrowser::with_sources(sources, HERE, None, window, cx)
        });
        (view, sent, cx)
    }

    fn hit(n: usize) -> HistoryHit {
        HistoryHit {
            profile: None,
            counts: None,
            harness: Harness::Claude,
            native_id: format!("s{n}"),
            title: format!("session {n}"),
            title_matches: Vec::new(),
            missing: Vec::new(),
            cwd: None,
            last_ms: 1_000_000 - n as i64,
            snippet: Some(HistorySnippet {
                user: true,
                text: "x".into(),
                matches: Vec::new(),
                message: None,
                find: Vec::new(),
            }),
            session: None,
            path: String::new(),
            resume_command: format!("claude --resume s{n}"),
            no_fork: None,
            archived: None,
        }
    }

    fn page(range: std::ops::Range<usize>, more: bool) -> FetchBody {
        FetchBody::BrowseHistory {
            next: more.then_some(HistoryCursor {
                last_ms: 1_000_000 - range.end as i64 + 1,
                id: range.end as i64,
                mentioning: false,
                score: None,
            }),
            hits: range.map(hit).collect(),
            indexing: false,
        }
    }

    fn answer(
        view: &Entity<HistoryBrowser>,
        req: FetchId,
        body: FetchBody,
        cx: &mut VisualTestContext,
    ) {
        answer_from(&HERE, view, req, Ok(body), cx);
    }

    fn answer_from(
        host: &HostId,
        view: &Entity<HistoryBrowser>,
        req: FetchId,
        body: Result<FetchBody, FetchError>,
        cx: &mut VisualTestContext,
    ) {
        view.update(cx, |view, cx| view.fetched(host, req, &body, cx));
        cx.run_until_parked();
    }

    fn last(sent: &Sent) -> (FetchId, FetchReq) {
        sent.borrow().last().cloned().expect("a request")
    }

    fn call(id: i64, command: &str) -> HistoryMessage {
        HistoryMessage {
            id,
            user: false,
            at_ms: 0,
            text: String::new(),
            tool: Some(chasm_protocol::HistoryTool {
                tool: chasm_model::ToolKind::Bash,
                name: "Bash".into(),
                input: serde_json::json!({ "command": command }),
            }),
            notice: None,
        }
    }

    fn message(id: i64, user: bool, text: &str) -> HistoryMessage {
        HistoryMessage {
            id,
            user,
            at_ms: id,
            text: text.into(),
            tool: None,
            notice: None,
        }
    }

    #[gpui::test]
    fn it_lists_the_profile_shown_s_sessions_until_told_every_profile_s(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount_in(cx, Some("home"));
        let profile = |sent: &Sent| match sent.borrow().last() {
            Some((_, FetchReq::BrowseHistory { filter, .. })) => filter.profile.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(profile(&sent), Some("home".into()));
        view.update(cx, |view, cx| view.set_everywhere(true, cx));
        assert_eq!(profile(&sent), None);
        view.update(cx, |view, cx| view.set_everywhere(false, cx));
        assert_eq!(profile(&sent), Some("home".into()));
    }

    #[gpui::test]
    fn the_list_pages_on_as_its_end_draws_and_selects_the_newest(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        let (first, req) = last(&sent);
        assert!(matches!(
            req,
            FetchReq::BrowseHistory {
                after: None,
                limit: PAGE,
                ..
            }
        ));
        answer(&view, first, page(0..20, true), cx);
        // The first page drew to its end: the next is asked for once,
        // after the last row, besides the newest one's messages.
        let asked: Vec<_> = sent
            .borrow()
            .iter()
            .skip(1)
            .map(|(_, r)| r.clone())
            .collect();
        assert!(
            matches!(&asked[0], FetchReq::HistoryMessages { native_id, before: None, .. } if native_id == "s0"),
            "{asked:?}"
        );
        let more: Vec<_> = (sent.borrow().iter())
            .filter(|(_, r)| matches!(r, FetchReq::BrowseHistory { after: Some(_), .. }))
            .cloned()
            .collect();
        assert_eq!(more.len(), 1, "{asked:?}");
        let FetchReq::BrowseHistory {
            after: Some(after), ..
        } = &more[0].1
        else {
            unreachable!()
        };
        assert_eq!(after.id, 20);
        answer(&view, more[0].0, page(20..25, false), cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.hits.len(), 25);
            assert_eq!(view.sources[0].next, None);
            assert_eq!(view.selected.as_ref().map(|k| k.2.as_str()), Some("s0"));
        });
        // No page is left to ask for.
        let browses = || {
            (sent.borrow().iter())
                .filter(|(_, r)| matches!(r, FetchReq::BrowseHistory { .. }))
                .count()
        };
        let before = browses();
        view.update(cx, |view, cx| view.step(30, cx));
        cx.run_until_parked();
        assert_eq!(browses(), before);
    }

    #[test]
    fn a_row_names_the_words_it_lacks_and_does_not_show() {
        let hit = HistoryHit {
            missing: vec!["Audit".into(), "feature".into()],
            ..hit(0)
        };
        let missing = |ran: Option<search::Ran>| history_hit::missing(&hit, ran.as_ref());
        assert_eq!(missing(None).unwrap(), "no Audit, feature");
        let ran = |branch: &str| Some(search::Ran::Worktree(format!("acme › {branch}")));
        assert_eq!(missing(ran("feature/x")).unwrap(), "no Audit");
        assert_eq!(missing(ran("feature/audit")), None);
    }

    /// Typing lists the best match first, without headings, and selects
    /// it; Day asks for the same matches by time, Project for them in the
    /// best match's order.
    #[gpui::test]
    fn a_query_lists_its_best_match_first(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        let order = |sent: &Sent| {
            let sent = sent.borrow();
            let browse = sent.iter().rev().find_map(|(id, r)| match r {
                FetchReq::BrowseHistory { order, .. } => Some((*id, *order)),
                _ => None,
            });
            browse.expect("a browse")
        };
        let headings = |view: &HistoryBrowser| {
            (view.lines.iter())
                .filter(|l| matches!(l, Line::Heading(_)))
                .count()
        };
        let selected = |view: &HistoryBrowser| view.selected.clone().unwrap().2;
        assert_eq!(order(&sent).1, HistoryOrder::Newest);
        answer(&view, order(&sent).0, page(0..3, false), cx);
        view.read_with(cx, |view, _| assert_eq!(headings(view), 1));

        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("yak", cx));
            view.ask(cx);
        });
        assert_eq!(order(&sent).1, HistoryOrder::Best);
        let best = FetchBody::BrowseHistory {
            hits: vec![hit(7), hit(0), hit(9)],
            next: None,
            indexing: false,
        };
        answer(&view, order(&sent).0, best, cx);
        view.read_with(cx, |view, _| {
            assert_eq!(headings(view), 0);
            // Not the row selected before, though it matches too.
            assert_eq!(selected(view), "s7");
        });

        let asked = sent.borrow().len();
        view.update(cx, |view, cx| view.group_by(Group::Project, cx));
        assert_eq!(sent.borrow().len(), asked);
        view.update(cx, |view, cx| view.group_by(Group::Day, cx));
        assert_eq!(order(&sent).1, HistoryOrder::Newest);
        answer(&view, order(&sent).0, page(0..9, false), cx);
        view.read_with(cx, |view, _| {
            assert_eq!(headings(view), 1);
            assert_eq!(selected(view), "s7");
        });

        // Without a query it is as it was.
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("", cx));
            view.ask(cx);
        });
        assert_eq!(order(&sent).1, HistoryOrder::Newest);
        answer(&view, order(&sent).0, page(0..9, false), cx);
        view.read_with(cx, |view, _| assert_eq!(view.grouped(), Group::Day));
    }

    #[gpui::test]
    fn a_newer_query_drops_the_older_answers(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        let (stale, _) = last(&sent);
        view.update(cx, |view, cx| {
            view.filters.harness = Some(Harness::Pi);
            view.ask(cx);
        });
        let (current, req) = last(&sent);
        let FetchReq::BrowseHistory { filter, .. } = req else {
            unreachable!()
        };
        assert_eq!(filter.harness, Some(Harness::Pi));
        answer(&view, stale, page(0..3, false), cx);
        view.read_with(cx, |view, _| assert!(view.hits.is_empty()));
        answer(&view, current, page(5..6, false), cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.hits.len(), 1);
            assert_eq!(view.hits[0].value.native_id, "s5");
        });
    }

    #[gpui::test]
    fn the_archived_filter_is_set_and_cleared_and_follows_the_archive(cx: &mut TestAppContext) {
        use crate::sidebar::model::tests::session;
        use chasm_protocol::{Disposition, Row, SessionStatus};

        let (view, sent, cx) = mount_in(cx, Some("home"));
        let asked = |sent: &Sent| match last(sent).1 {
            FetchReq::BrowseHistory { query, filter, .. } => (query, filter),
            other => panic!("{other:?}"),
        };
        assert!(!asked(&sent).1.archived);
        // From its chip.
        view.update(cx, |view, cx| view.pick(Pick::Status(Status::Archived), cx));
        assert!(asked(&sent).1.archived);
        view.update(cx, |view, cx| view.pick(Pick::Status(Status::Any), cx));
        assert!(!asked(&sent).1.archived);

        // From the archived sessions' menu, over whatever else was asked.
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("typed", cx));
            view.filters.harness = Some(Harness::Pi);
            view.everywhere = true;
            view.show_archived(cx);
        });
        let archived = HistoryFilter {
            archived: true,
            profile: Some("home".into()),
            ..HistoryFilter::default()
        };
        assert_eq!(asked(&sent), (String::new(), archived.clone()));
        view.read_with(cx, |view, _| assert_eq!(view.filters.count(), 1));

        // One more archived is listed by itself; one renamed asks nothing.
        let model = |title: &str| {
            let mut row = session(1, "/a", None, SessionStatus::Idle {});
            if let Row::Session(s) = &mut row {
                s.title = Some(title.into());
                s.disposition = Some(Disposition::Archived { since_ms: 1 });
            }
            Rc::new(SidebarModel::build(&[row]))
        };
        cx.update(|_, cx| SyncHub::init_offline(cx));
        let set_model = |view: &mut HistoryBrowser, model, cx: &mut Context<HistoryBrowser>| {
            let hub = SyncHub::global(cx);
            let machine = Machine {
                host: HERE,
                name: "This Mac".into(),
                hub,
                model,
                profile: Some("home".into()),
                connected: true,
            };
            view.set_machines(vec![machine], cx)
        };
        let before = sent.borrow().len();
        view.update(cx, |view, cx| set_model(view, model("one"), cx));
        assert_eq!(sent.borrow().len(), before + 1);
        assert_eq!(asked(&sent).1, archived);
        view.update(cx, |view, cx| set_model(view, model("two"), cx));
        assert_eq!(sent.borrow().len(), before + 1);
    }

    #[gpui::test]
    fn a_filter_s_chip_closes_its_open_menu(cx: &mut TestAppContext) {
        let (view, _, cx) = mount(cx);
        let click = |cx: &mut VisualTestContext, which: &'static str| {
            let chip = cx.debug_bounds(which).expect("the chip is drawn");
            cx.simulate_click(chip.center(), gpui::Modifiers::none());
        };
        let open = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.menu);
        click(cx, "history-filter-Harness");
        assert_eq!(open(cx), Some(Menu::Harness));
        click(cx, "history-filter-Harness");
        assert_eq!(open(cx), None);
        click(cx, "history-filter-Harness");
        assert_eq!(open(cx), Some(Menu::Harness));
        // Another chip's press closes the menu and opens its own.
        click(cx, "history-filter-When");
        assert_eq!(open(cx), Some(Menu::When));
        click(cx, "history-filter-When");
        assert_eq!(open(cx), None);
    }

    #[gpui::test]
    fn tool_sessions_toggle_asks_for_the_hidden_ones(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        let hidden = |sent: &Sent| match last(sent).1 {
            FetchReq::BrowseHistory { filter, .. } => filter.hidden,
            _ => unreachable!(),
        };
        assert!(!hidden(&sent));
        view.update(cx, |view, cx| view.pick(Pick::Tools, cx));
        assert!(hidden(&sent));
        view.read_with(cx, |view, _| assert_eq!(view.filters.count(), 1));
        view.update(cx, |view, cx| view.pick(Pick::Tools, cx));
        assert!(!hidden(&sent));
    }

    #[test]
    fn changed_rows_are_the_part_between_what_both_ends_share() {
        assert_eq!(changed(&[1, 2, 3], &[1, 2, 3]), (3..3, 0));
        assert_eq!(changed::<i32>(&[], &[]), (0..0, 0));
        assert_eq!(changed(&[1, 2], &[1, 2, 3, 4]), (2..2, 2));
        assert_eq!(changed(&[3, 4], &[1, 2, 3, 4]), (0..0, 2));
        assert_eq!(changed(&[1, 4], &[1, 2, 3, 4]), (1..1, 2));
        assert_eq!(changed(&[1, 2, 3, 4], &[1, 4]), (1..3, 0));
        assert_eq!(changed(&[1, 2, 3], &[1, 9, 3]), (1..2, 1));
        assert_eq!(changed(&[1, 2], &[3, 4, 5]), (0..2, 3));
        assert_eq!(changed(&[1, 1], &[1, 1, 1]), (2..2, 1));
    }

    #[gpui::test]
    fn the_same_query_asked_again_keeps_the_scroll_place(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        answer(&view, last(&sent).0, page(0..30, false), cx);
        view.read_with(cx, |view, _| {
            view.list.scroll_to(ListOffset {
                item_ix: 10,
                offset_in_item: px(0.),
            });
        });
        view.update(cx, |view, cx| view.ask(cx));
        answer(&view, last(&sent).0, page(0..34, false), cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.list.item_count(), view.lines.len());
            assert_eq!(view.list.logical_scroll_top().item_ix, 10);
        });
    }

    #[gpui::test]
    fn regrouping_puts_the_selected_row_at_the_top(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        answer(&view, last(&sent).0, page(0..30, false), cx);
        view.update(cx, |view, cx| {
            view.select(Some(key(&HERE, &hit(12))), cx);
            view.group = Group::Project;
            view.regroup();
        });
        view.read_with(cx, |view, _| {
            let at = view
                .lines
                .iter()
                .position(|l| matches!(l, Line::Hit(at) if view.hits[*at].value.native_id == "s12"))
                .unwrap();
            assert_eq!(view.list.item_count(), view.lines.len());
            assert_eq!(view.list.logical_scroll_top().item_ix, at);
            assert_eq!(view.list.logical_scroll_top().offset_in_item, px(0.));
        });
    }

    #[gpui::test]
    fn each_first_page_replaces_every_row_of_the_last(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        for range in [0..30, 0..3, 0..0, 4..9] {
            view.update(cx, |view, cx| view.ask(cx));
            answer(&view, last(&sent).0, page(range.clone(), false), cx);
            view.read_with(cx, |view, _| {
                assert_eq!(view.hits.len(), range.len());
                assert_eq!(view.list.item_count(), view.lines.len(), "{range:?}");
            });
        }
    }

    #[gpui::test]
    fn the_next_page_asks_for_what_the_rows_shown_were_asked_with(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        let first = sent.borrow()[0].0;
        let browses = || {
            (sent.borrow().iter())
                .filter(|(_, r)| matches!(r, FetchReq::BrowseHistory { .. }))
                .cloned()
                .collect::<Vec<_>>()
        };
        // Typed while the first page was on its way.
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("yak", cx))
        });
        answer(&view, first, page(0..60, true), cx);
        // Nothing pages on for the old query while the new one waits.
        view.update(cx, |view, cx| view.ask_more(false, cx));
        assert_eq!(browses().len(), 1);
        cx.executor().advance_clock(DEBOUNCE * 2);
        cx.run_until_parked();
        let (id, req) = browses().last().cloned().unwrap();
        assert!(
            matches!(&req, FetchReq::BrowseHistory { query, after: None, .. } if query == "yak"),
            "{req:?}"
        );
        answer(&view, id, page(0..60, true), cx);
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("yaks", cx));
            view.debounce = None;
            view.ask_more(false, cx);
        });
        let (_, req) = browses().last().cloned().unwrap();
        assert!(
            matches!(&req, FetchReq::BrowseHistory { query, after: Some(_), .. } if query == "yak"),
            "{req:?}"
        );
    }

    #[gpui::test]
    fn missing_search_result_reads_only_the_selected_transcript(cx: &mut TestAppContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            init(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let mut selected = hit(1);
        selected.harness = Harness::Codex;
        selected.cwd = Some(dir.path().join("gone").display().to_string());
        assert!(search::missing_directory(&selected));
        let results = search::SearchResults {
            query: "scale".into(),
            hits: [hit(0), selected.clone()]
                .map(|h| Hosted::new(HERE, h))
                .into(),
            everywhere: true,
            selected: selected.clone(),
        };
        let sent: Sent = Rc::default();
        let sources = vec![source(HERE, &sent, None)];
        let (view, cx) = cx.add_window_view(move |window, cx| {
            HistoryBrowser::with_sources(sources, HERE, Some(results), window, cx)
        });
        assert!(
            matches!(sent.borrow().as_slice(), [(_, FetchReq::HistoryMessages { harness: Harness::Codex, native_id, .. })] if native_id == "s1")
        );
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &HistoryEvent, _| {
                if let HistoryEvent::Act(Hosted {
                    value: HistoryAct::Continue(hit),
                    ..
                }) = event
                {
                    seen.borrow_mut().push(hit.clone());
                }
            })
        });
        let cwd = dir.path().display().to_string();
        view.update(cx, |view, cx| {
            assert_eq!(view.query.read(cx).text(), "scale");
            assert_eq!(view.hits.len(), 2);
            assert_eq!(view.selected_hit().unwrap().value, selected);
            assert!(view.missing);
            view.pick(Pick::Resume(cwd.clone()), cx);
            assert_eq!(view.selected_hit().unwrap().value, selected);
            view.select(Some(key(&HERE, &hit(0))), cx);
            assert!(!view.missing);
        });
        let events = events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].native_id, "s1");
        assert_eq!(events[0].cwd.as_ref(), Some(&cwd));
    }

    #[gpui::test]
    fn enter_right_after_typing_continues_what_the_query_finds(cx: &mut TestAppContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            init(cx);
        });
        let (view, sent, cx) = mount(cx);
        answer(&view, last(&sent).0, page(0..3, false), cx);
        let continued = Rc::new(RefCell::new(Vec::new()));
        let seen = continued.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &HistoryEvent, _| {
                if let HistoryEvent::Act(Hosted {
                    value: HistoryAct::Continue(hit),
                    ..
                }) = event
                {
                    seen.borrow_mut().push(hit.native_id.clone());
                }
            })
        });
        let typed = |text: &str, cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| {
                view.query.update(cx, |q, cx| q.set_text(text, cx))
            })
        };
        let settle = |rows, cx: &mut VisualTestContext| {
            cx.executor().advance_clock(DEBOUNCE * 2);
            cx.run_until_parked();
            answer(&view, last(&sent).0, page(rows, false), cx);
        };
        // Enter while the query waits continues what it finds, not the
        // row the last query selected.
        typed("yak", cx);
        cx.simulate_keystrokes("enter");
        assert!(continued.borrow().is_empty());
        settle(5..7, cx);
        assert_eq!(*continued.borrow(), ["s5"]);
        // Typing on drops it.
        typed("yaks", cx);
        cx.simulate_keystrokes("enter");
        typed("yaksh", cx);
        settle(8..9, cx);
        assert_eq!(continued.borrow().len(), 1);
        // With its rows in, Enter continues at once.
        cx.simulate_keystrokes("enter");
        assert_eq!(*continued.borrow(), ["s5", "s8"]);
        // The answer to the query before can't take an Enter meant for
        // the one typed since.
        typed("ox", cx);
        cx.executor().advance_clock(DEBOUNCE * 2);
        cx.run_until_parked();
        let older = last(&sent).0;
        typed("oxen", cx);
        cx.simulate_keystrokes("enter");
        let newer = last(&sent).0;
        assert_ne!(older, newer, "Enter asks at once");
        answer(&view, older, page(10..11, false), cx);
        assert_eq!(continued.borrow().len(), 2);
        answer(&view, newer, page(12..13, false), cx);
        assert_eq!(*continued.borrow(), ["s5", "s8", "s12"]);
        // Choosing another row while the rows are on their way drops it.
        typed("oxe", cx);
        cx.simulate_keystrokes("enter down");
        answer(&view, last(&sent).0, page(14..16, false), cx);
        assert_eq!(continued.borrow().len(), 3);
    }

    #[gpui::test]
    fn the_preview_loads_the_newest_messages_then_earlier_ones(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        answer(&view, last(&sent).0, page(0..1, false), cx);
        let (newest, req) = last(&sent);
        assert!(
            matches!(req, FetchReq::HistoryMessages { before: None, .. }),
            "{req:?}"
        );
        let body = FetchBody::HistoryMessages {
            messages: vec![message(5, true, "fix it"), message(6, false, "**fixed**")],
            earlier: true,
        };
        answer(&view, newest, body, cx);
        view.read_with(cx, |view, _| {
            let p = view.preview.as_ref().unwrap();
            assert_eq!(p.list.item_count(), 3);
            assert!(p.earlier);
        });
        view.update(cx, |view, cx| view.earlier(cx));
        let (earlier, req) = last(&sent);
        assert!(
            matches!(
                req,
                FetchReq::HistoryMessages {
                    before: Some(5),
                    ..
                }
            ),
            "{req:?}"
        );
        // Asked once while on its way.
        view.update(cx, |view, cx| view.earlier(cx));
        assert_eq!(last(&sent).0, earlier);
        let body = FetchBody::HistoryMessages {
            messages: vec![message(1, true, "start")],
            earlier: false,
        };
        answer(&view, earlier, body, cx);
        view.read_with(cx, |view, _| {
            let p = view.preview.as_ref().unwrap();
            let ids: Vec<_> = p.messages.iter().map(|m| m.id).collect();
            assert_eq!(ids, [1, 5, 6]);
            assert_eq!(p.list.item_count(), 4);
            assert!(!p.earlier);
        });
    }

    #[gpui::test]
    fn tool_calls_between_messages_show_as_one_line_per_run(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        answer(&view, last(&sent).0, page(0..1, false), cx);
        let body = FetchBody::HistoryMessages {
            messages: vec![
                call(4, "ls"),
                message(5, false, "Found it."),
                call(6, "cargo test"),
                call(7, "git diff"),
                message(8, false, "Done."),
            ],
            earlier: true,
        };
        answer(&view, last(&sent).0, body, cx);
        view.read_with(cx, |view, _| {
            let p = view.preview.as_ref().unwrap();
            assert_eq!(
                p.rows,
                [
                    Shown::Calls(0..1),
                    Shown::Message(1),
                    Shown::Calls(2..4),
                    Shown::Message(4)
                ]
            );
            assert_eq!(p.list.item_count(), 5);
        });
        // A run opens to its calls, and stays open as earlier messages load.
        view.update(cx, |view, cx| view.toggle_open(6, cx));
        view.update(cx, |view, cx| view.earlier(cx));
        // Calls just before the ones shown join their run.
        let body = FetchBody::HistoryMessages {
            messages: vec![message(1, true, "fix it"), call(2, "pwd")],
            earlier: false,
        };
        answer(&view, last(&sent).0, body, cx);
        view.read_with(cx, |view, _| {
            let p = view.preview.as_ref().unwrap();
            assert_eq!(p.rows[..2], [Shown::Message(0), Shown::Calls(1..3)]);
            assert_eq!(p.list.item_count(), p.rows.len() + 1);
            assert_eq!(p.open, [6]);
        });
        // The open run and the rest draw.
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let p = view.preview.as_ref().unwrap();
            assert!(p.list.viewport_bounds().size.height > px(0.));
        });
        // The prompt and replies select as one text, from the prompt's
        // first byte to the last reply's last.
        let selection = view.read_with(cx, |view, _| {
            view.preview.as_ref().unwrap().selection.clone()
        });
        let pos = |key, offset| chasm_ui::selectable::Pos { key, offset };
        selection.update(cx, |s, cx| s.select(pos((1, 0), 0), pos((8, 1), 5), cx));
        let text = selection.read_with(cx, |s, _| s.selected_text());
        assert!(
            text.starts_with("fix it") && text.ends_with("Done."),
            "{text:?}"
        );
        assert!(text.contains("Found it."), "{text:?}");
    }

    #[gpui::test]
    fn select_all_in_the_preview_takes_every_message_loaded(cx: &mut TestAppContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            chasm_ui::selectable::init(cx);
        });
        let (view, sent, cx) = mount(cx);
        answer(&view, last(&sent).0, page(0..1, false), cx);
        // Far more than the preview draws, the newest at its bottom.
        let messages = (1..=200)
            .map(|id| match id % 3 {
                0 => call(id, &format!("ls {id}")),
                1 => message(id, true, &format!("prompt {id}")),
                // Copied as it reads, not as written.
                _ => message(id, false, &format!("**reply** {id}")),
            })
            .collect();
        let body = FetchBody::HistoryMessages {
            messages,
            earlier: false,
        };
        answer(&view, last(&sent).0, body, cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let selection = view.read_with(cx, |view, _| {
            view.preview.as_ref().unwrap().selection.clone()
        });
        let drawn = selection.read_with(cx, |s, _| s.paragraphs().count());
        assert!(drawn < 100, "{drawn} paragraphs drawn");
        cx.update(|window, cx| {
            let focus = gpui::Focusable::focus_handle(selection.read(cx), cx);
            window.focus(&focus, cx);
        });
        cx.dispatch_action(chasm_ui::selectable::SelectAllText);
        let text = selection.read_with(cx, |s, _| s.selected_text());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 200, "{text}");
        assert_eq!(
            lines[..3],
            ["prompt 1", "reply 2", "ls 3"],
            "the oldest first"
        );
        assert_eq!(lines[199], "reply 200");
    }

    #[gpui::test]
    fn project_headings_count_the_rows_loaded_until_the_last_page(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        view.update(cx, |view, _| view.group = Group::Project);
        answer(&view, last(&sent).0, page(0..20, true), cx);
        let headings = |view: &HistoryBrowser| -> Vec<String> {
            (view.lines.iter())
                .filter_map(|l| match l {
                    Line::Heading(h) => Some(h.to_string()),
                    Line::Hit(_) => None,
                })
                .collect()
        };
        view.read_with(cx, |view, _| {
            assert_eq!(headings(view), ["Elsewhere · 20+"])
        });
        let more = (sent.borrow().iter())
            .rfind(|(_, r)| matches!(r, FetchReq::BrowseHistory { after: Some(_), .. }))
            .map(|(id, _)| *id)
            .unwrap();
        answer(&view, more, page(20..25, false), cx);
        view.read_with(cx, |view, _| {
            assert_eq!(headings(view), ["Elsewhere · 25"]);
            assert_eq!(view.list.item_count(), view.lines.len());
        });
    }

    /// What reached the shell from a view it holds.
    struct Host {
        history: Option<Entity<HistoryBrowser>>,
        seen: Vec<String>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .key_context("Shell")
                .on_action(cx.listener(|this, run: &crate::prefix::Run, _, _| {
                    this.seen.push(format!("{:?}", run.0))
                }))
                .on_action(cx.listener(|this, _: &crate::prefix::ArmPrefix, _, _| {
                    this.seen.push("prefix".into())
                }))
                .size_full()
                .children(self.history.clone())
        }
    }

    /// With History's search field focused, the shell's shortcuts and
    /// the ⌃F prefix reach the shell as they do from the composer, while
    /// the chooser's keys still move in History's list.
    #[gpui::test]
    fn shell_shortcuts_reach_past_history_s_search_field(cx: &mut TestAppContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            init(cx);
            crate::chooser::init(cx);
            crate::shell::init(cx);
        });
        let sent: Sent = Rc::default();
        let log = sent.clone();
        let (host, cx) = cx.add_window_view(|_, _| Host {
            history: None,
            seen: Vec::new(),
        });
        let view = host.update_in(cx, |host, window, cx| {
            let sources = vec![source(HERE, &log, None)];
            let view = cx.new(|cx| HistoryBrowser::with_sources(sources, HERE, None, window, cx));
            host.history = Some(view.clone());
            cx.notify();
            view
        });
        cx.run_until_parked();
        answer(&view, last(&sent).0, page(0..3, false), cx);
        let focused = view.update_in(cx, |view, window, cx| {
            view.query.read(cx).focus_handle(cx).is_focused(window)
        });
        assert!(focused, "the search field has the keys");

        cx.simulate_keystrokes(chasm_editor::by_platform!(
            "cmd-1 alt-cmd-2 cmd-t alt-cmd-] ctrl-f",
            "ctrl-tab ctrl-shift-y ctrl-shift-t ctrl-shift-pagedown ctrl-f"
        ));
        let seen = host.read_with(cx, |host, _| host.seen.clone());
        assert_eq!(
            seen,
            [
                chasm_editor::by_platform!("Tab(1)", "StepTab { forward: true }"),
                chasm_editor::by_platform!("Line(2)", "ShowHistory"),
                "NewAgentTab",
                "Cycle { forward: true }",
                "prefix"
            ]
        );
        view.read_with(cx, |view, cx| assert_eq!(view.query.read(cx).text(), ""));

        let before = view.read_with(cx, |view, _| view.selected.clone());
        cx.simulate_keystrokes("ctrl-n");
        let after = view.read_with(cx, |view, _| view.selected.clone());
        assert_ne!(before, after, "⌃N moves in the list");
        assert_eq!(host.read_with(cx, |host, _| host.seen.len()), 5);
    }

    /// ⌘⌫ with the query empty and a row's menu both ask to delete the
    /// session, never one Chasm runs; a deleted row goes and the next one
    /// takes its selection.
    #[gpui::test]
    fn a_session_is_deleted_from_its_menu_or_cmd_backspace(cx: &mut TestAppContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            init(cx);
        });
        let (view, sent, cx) = mount(cx);
        let (req, _) = last(&sent);
        answer(&view, req, page(0..3, false), cx);
        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = asked.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &HistoryEvent, _| {
                if let HistoryEvent::Delete(hit) = event {
                    seen.borrow_mut().push(hit.value.native_id.clone());
                }
            })
        });
        cx.simulate_keystrokes(DELETE_KEY);
        assert_eq!(*asked.borrow(), ["s0"]);
        // With a query, it edits the query.
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("yak", cx))
        });
        cx.simulate_keystrokes(chasm_editor::by_platform!("cmd-right", "end"));
        cx.simulate_keystrokes(DELETE_KEY);
        assert_eq!(asked.borrow().len(), 1);
        view.read_with(cx, |view, cx| assert_eq!(view.query.read(cx).text(), ""));

        let s1 = key(&HERE, &hit(1));
        view.update(cx, |view, cx| {
            view.open_row_menu(s1.clone(), gpui::point(px(10.), px(10.)), cx)
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected.as_ref(), Some(&s1));
            let items = view.row_items(&view.hits[1]);
            let delete = items.last().unwrap();
            assert_eq!(
                (delete.label.as_ref(), delete.enabled),
                ("Move to Trash…", true)
            );
        });
        view.update(cx, |view, cx| view.row_pick(&s1, RowPick::Delete, cx));
        assert_eq!(*asked.borrow(), ["s0", "s1"]);
        view.read_with(cx, |view, _| assert!(view.row_menu.is_none()));

        // Answers asked for before it went don't bring it back.
        view.update(cx, |view, cx| view.ask(cx));
        let (req, _) = last(&sent);
        view.update(cx, |view, cx| view.forget(&HERE, Harness::Claude, "s1", cx));
        answer(&view, req, page(0..3, false), cx);
        view.read_with(cx, |view, _| {
            let ids: Vec<_> = view
                .hits
                .iter()
                .map(|h| h.value.native_id.as_str())
                .collect();
            assert_eq!(ids, ["s0", "s2"]);
            assert_eq!(view.selected, Some(key(&HERE, &hit(2))));
            // One Chasm runs isn't offered.
            let at_home = |hit| Hosted::new(HERE, hit);
            let live = HistoryHit {
                session: Some(format!("{:026}", 1).parse().unwrap()),
                ..hit(3)
            };
            let items = view.row_items(&at_home(live.clone()));
            assert_eq!(items[0].label.as_ref(), "Show");
            assert!(!items.last().unwrap().enabled);
            // Only a session Chasm ran, archived or not, has a link.
            let link = |items: &[MenuItem<RowPick>]| {
                let item = items.iter().find(|i| i.label == "Copy session link");
                item.unwrap().enabled
            };
            assert!(link(&items));
            assert!(!link(&view.row_items(&at_home(hit(3)))));
            let archived = HistoryHit {
                archived: live.session,
                ..hit(3)
            };
            assert!(link(&view.row_items(&at_home(archived))));
        });
        view.update(cx, |view, cx| {
            let live = Some(format!("{:026}", 1).parse().unwrap());
            view.hits[1].value.session = live;
            view.select(Some(key(&HERE, &hit(2))), cx);
        });
        cx.simulate_keystrokes(DELETE_KEY);
        assert_eq!(asked.borrow().len(), 2);
    }

    #[gpui::test]
    fn escape_clears_the_query_and_only_a_fresh_press_closes(cx: &mut TestAppContext) {
        cx.update(init);
        let (view, _, cx) = mount(cx);
        let closed = Rc::new(std::cell::Cell::new(false));
        let seen = closed.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &HistoryEvent, _| {
                if matches!(event, HistoryEvent::Close) {
                    seen.set(true);
                }
            })
        });
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("yak", cx))
        });
        // Held: the key repeats without a release.
        cx.simulate_keystrokes("escape escape escape");
        assert!(!closed.get());
        view.read_with(cx, |view, cx| assert_eq!(view.query.read(cx).text(), ""));
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("escape").unwrap(),
        });
        cx.simulate_keystrokes("escape");
        assert!(closed.get());
    }

    #[gpui::test]
    fn theme_switch_updates_history_markup_live(cx: &mut TestAppContext) {
        use chasm_config::{ThemeId, ThemeSetting};
        use chasm_ui::scheme;

        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            init(cx);
        });
        let (view, _, cx) = mount(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.markup.text_color,
                gpui::Hsla::from(scheme::DEFAULT.text)
            );
            assert_eq!(
                view.prompt_markup.background,
                gpui::Hsla::from(scheme::DEFAULT.panel2)
            );
        });

        cx.update(|_, cx| {
            chasm_ui::theme::set_theme_config(
                ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
                ThemeId::CatppuccinLatte,
                ThemeId::Default,
                cx,
            );
        });
        cx.run_until_parked();

        view.read_with(cx, |view, _| {
            assert_eq!(view.markup.text_color, gpui::Hsla::from(scheme::LATTE.text));
            assert_eq!(
                view.prompt_markup.background,
                gpui::Hsla::from(scheme::LATTE.panel2)
            );
        });
    }

    /// History over this machine and the server `build`.
    fn mount_two(
        cx: &mut TestAppContext,
    ) -> (Entity<HistoryBrowser>, [Sent; 2], &mut VisualTestContext) {
        let sent: [Sent; 2] = Default::default();
        let sources = vec![
            source(HERE, &sent[0], None),
            source(build(), &sent[1], None),
        ];
        let (view, cx) = cx.add_window_view(move |window, cx| {
            HistoryBrowser::with_sources(sources, HERE, None, window, cx)
        });
        (view, sent, cx)
    }

    fn browsed(sent: &Sent) -> (FetchId, HistoryFilter, Option<HistoryCursor>) {
        (sent.borrow().iter().rev())
            .find_map(|(id, r)| match r {
                FetchReq::BrowseHistory { filter, after, .. } => {
                    Some((*id, filter.clone(), *after))
                }
                _ => None,
            })
            .expect("a browse")
    }

    /// The rows shown, those of the server after a slash.
    fn listed(view: &Entity<HistoryBrowser>, cx: &mut VisualTestContext) -> Vec<String> {
        view.read_with(cx, |view, _| {
            (view.order())
                .map(|at| &view.hits[at])
                .map(|h| match h.host.is_local() {
                    true => h.value.native_id.clone(),
                    false => format!("/{}", h.value.native_id),
                })
                .collect()
        })
    }

    #[gpui::test]
    fn every_machine_s_sessions_are_listed_together(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        // The server is slow: what this machine has shows without it.
        answer(&view, browsed(&here).0, page(0..2, false), cx);
        assert_eq!(listed(&view, cx), ["s0", "s1"]);
        let absent = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.absent().collect::<Vec<_>>())
        };
        assert_eq!(absent(cx), Vec::<String>::new());
        cx.executor().advance_clock(Duration::from_millis(1100));
        cx.run_until_parked();
        assert_eq!(absent(cx), ["Waiting for build…"]);
        // The same session's ID on another machine is another session.
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(1..3, false)),
            cx,
        );
        assert_eq!(listed(&view, cx), ["s0", "s1", "/s1", "/s2"]);
        assert_eq!(absent(cx), Vec::<String>::new());

        // The preview and what is done to a row are of its machine.
        view.update(cx, |view, cx| view.step(2, cx));
        assert!(matches!(
            last(&there).1,
            FetchReq::HistoryMessages { ref native_id, .. } if native_id == "s1"
        ));
        let done = Rc::new(RefCell::new(Vec::new()));
        let seen = done.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &HistoryEvent, _| {
                if let HistoryEvent::Act(act) = event {
                    seen.borrow_mut().push(act.host.clone());
                }
            })
        });
        view.update(cx, |view, cx| view.confirm(cx));
        assert_eq!(*done.borrow(), [build()]);
        view.update(cx, |view, cx| {
            view.forget(&build(), Harness::Claude, "s1", cx)
        });
        assert_eq!(listed(&view, cx), ["s0", "s1", "/s2"]);
    }

    #[gpui::test]
    fn a_machine_that_fails_is_named_beside_the_others_rows(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        let gone = || {
            Err(FetchError::Internal {
                message: "connection lost".into(),
            })
        };
        answer_from(&build(), &view, browsed(&there).0, gone(), cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.list_status(cx).as_deref(), Some("Loading…"))
        });
        answer(&view, browsed(&here).0, page(0..1, false), cx);
        assert_eq!(listed(&view, cx), ["s0"]);
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.absent().collect::<Vec<_>>(),
                ["Listing build's sessions failed: connection lost"]
            )
        });
        // What is listed stays while a query's first answer is a failure.
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("yak", cx));
            view.ask(cx);
        });
        answer_from(&build(), &view, browsed(&there).0, gone(), cx);
        assert_eq!(listed(&view, cx), ["s0"]);
        answer(&view, browsed(&here).0, page(4..5, false), cx);
        assert_eq!(listed(&view, cx), ["s4"]);
    }

    #[gpui::test]
    fn no_row_shows_above_those_read_as_pages_come(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(0..40, false)),
            cx,
        );
        answer(&view, browsed(&here).0, page(0..20, true), cx);
        // The server's older rows wait for this machine's next page.
        assert_eq!(listed(&view, cx).len(), 39);
        view.update(cx, |view, cx| view.step(38, cx));
        let (more, _, after) = browsed(&here);
        assert!(after.is_some());
        answer(&view, more, page(20..30, false), cx);
        assert_eq!(listed(&view, cx).len(), 70);
    }

    #[gpui::test]
    fn a_machine_that_doesnt_bring_its_page_holds_nothing_up(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(0..40, false)),
            cx,
        );
        answer(&view, browsed(&here).0, page(0..20, true), cx);
        view.update(cx, |view, cx| view.step(38, cx));
        cx.executor().advance_clock(Duration::from_millis(1100));
        cx.run_until_parked();
        assert_eq!(listed(&view, cx).len(), 60);
        // And they stay as the page comes with another to follow.
        answer(&view, browsed(&here).0, page(20..30, true), cx);
        assert_eq!(listed(&view, cx).len(), 70);
    }

    #[gpui::test]
    fn the_machine_filter_asks_only_that_machine(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        answer(&view, browsed(&here).0, page(0..1, false), cx);
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(1..2, false)),
            cx,
        );
        let asked = here.borrow().len();
        view.update(cx, |view, cx| view.pick(Pick::Machine(Some(build())), cx));
        assert_eq!(here.borrow().len(), asked);
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(1..2, false)),
            cx,
        );
        assert_eq!(listed(&view, cx), ["/s1"]);
        // A project is of one machine, and another machine drops it.
        let place = Place::Project(Hosted::new(build(), ProjectId("p".into())));
        view.update(cx, |view, cx| {
            view.filters.place = place;
            view.pick(Pick::Machine(Some(HERE)), cx);
            assert_eq!(view.filters.place, Place::Any);
        });
        assert_eq!(here.borrow().len(), asked + 1);
        assert!(cx.debug_bounds("history-filter-Machine").is_some());
    }

    /// Enter and the delete key never act on a row the filter took away.
    #[gpui::test]
    fn the_machine_filter_drops_another_machine_s_selection(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        answer(&view, browsed(&here).0, page(0..1, false), cx);
        let build_s = Ok(page(1..2, false));
        answer_from(&build(), &view, browsed(&there).0, build_s, cx);
        view.update(cx, |view, cx| view.step(1, cx));
        let selected = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let key = view.selected.clone().unwrap();
                (key.0, key.2)
            })
        };
        assert_eq!(selected(cx), (build(), "s1".to_owned()));

        view.update(cx, |view, cx| view.pick(Pick::Machine(Some(HERE)), cx));
        answer(&view, browsed(&here).0, page(0..1, false), cx);
        assert_eq!(listed(&view, cx), ["s0"]);
        assert_eq!(selected(cx), (HERE, "s0".to_owned()));
        let previewed = view.read_with(cx, |view, _| view.previewed().map(|p| p.0));
        assert_eq!(previewed, Some(HERE));
    }

    #[gpui::test]
    fn there_is_no_machine_filter_with_one_machine(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        answer(&view, last(&sent).0, page(0..1, false), cx);
        assert!(cx.debug_bounds("history-filter-Harness").is_some());
        assert!(cx.debug_bounds("history-filter-Machine").is_none());
    }

    #[gpui::test]
    fn a_machine_with_no_match_doesnt_clear_the_list_before_the_others(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        answer(&view, browsed(&here).0, page(0..2, false), cx);
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(5..6, false)),
            cx,
        );
        let ask = |text: &str, cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| {
                view.query.update(cx, |q, cx| q.set_text(text, cx));
                view.ask(cx);
            });
            // The edit's own ask, after the pause.
            view.update(cx, |view, _| view.debounce = None);
            answer(&view, browsed(&here).0, page(0..0, false), cx);
        };
        ask("yak", cx);
        assert_eq!(listed(&view, cx), ["s0", "s1", "/s5"]);
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(7..8, false)),
            cx,
        );
        assert_eq!(listed(&view, cx), ["/s7"]);
        // Nor does it say nothing matches while the server hasn't answered.
        ask("ox", cx);
        cx.executor().advance_clock(Duration::from_millis(1100));
        cx.run_until_parked();
        assert_eq!(listed(&view, cx), Vec::<String>::new());
        view.read_with(cx, |view, cx| {
            assert_eq!(view.list_status(cx), None);
            assert_eq!(view.absent().collect::<Vec<_>>(), ["Waiting for build…"]);
        });
    }

    #[gpui::test]
    fn a_machine_that_is_away_is_said_in_plain_words(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        let failed = |message: &str| {
            Err(FetchError::Internal {
                message: message.into(),
            })
        };
        let first = Ok(page(0..20, true));
        answer_from(&build(), &view, browsed(&there).0, first, cx);
        answer(&view, browsed(&here).0, page(30..31, false), cx);
        // Its last request for a session's messages.
        let read = |sent: &Sent| {
            (sent.borrow().iter().rev())
                .find(|(_, r)| matches!(r, FetchReq::HistoryMessages { .. }))
                .unwrap()
                .0
        };
        let said = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.preview.as_ref().and_then(|p| p.error.clone())
            })
        };
        answer_from(&build(), &view, read(&there), failed("disconnected"), cx);
        assert_eq!(said(cx).as_deref(), Some("build isn't connected."));
        view.update(cx, |view, cx| view.step(1, cx));
        answer_from(&build(), &view, read(&there), failed("disk is full"), cx);
        assert_eq!(
            said(cx).as_deref(),
            Some("Couldn't read this session: disk is full")
        );
        view.update(cx, |view, cx| view.ask_more(true, cx));
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            failed("disconnected"),
            cx,
        );
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.more_failed().as_deref(),
                Some("build: it isn't connected")
            )
        });
    }

    #[gpui::test]
    fn a_failed_page_of_one_machine_doesnt_stop_the_others(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(0..20, true)),
            cx,
        );
        answer(&view, browsed(&here).0, page(0..20, true), cx);
        view.update(cx, |view, cx| view.step(39, cx));
        let failed = Err(FetchError::Internal {
            message: "connection lost".into(),
        });
        answer_from(&build(), &view, browsed(&there).0, failed, cx);
        answer(&view, browsed(&here).0, page(20..40, true), cx);
        let asked = there.borrow().len();
        view.update(cx, |view, cx| view.step(80, cx));
        cx.run_until_parked();
        assert_eq!(browsed(&here).2.map(|c| c.id), Some(40));
        assert_eq!(there.borrow().len(), asked);
        view.update(cx, |view, cx| view.ask_more(true, cx));
        assert_eq!(there.borrow().len(), asked + 1);
    }

    #[gpui::test]
    fn the_first_row_is_selected_whichever_machine_answers_first(cx: &mut TestAppContext) {
        let (view, [here, there], cx) = mount_two(cx);
        let selected = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.selected.clone().unwrap().2)
        };
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(3..5, false)),
            cx,
        );
        assert_eq!(selected(cx), "s3");
        answer(&view, browsed(&here).0, page(0..1, false), cx);
        assert_eq!(selected(cx), "s0");
        // One the user chose stays.
        view.update(cx, |view, cx| {
            view.query.update(cx, |q, cx| q.set_text("yak", cx));
            view.ask(cx);
        });
        answer_from(
            &build(),
            &view,
            browsed(&there).0,
            Ok(page(3..5, false)),
            cx,
        );
        view.update(cx, |view, cx| view.step(1, cx));
        answer(&view, browsed(&here).0, page(0..1, false), cx);
        assert_eq!(selected(cx), "s4");
    }

    /// `hit(n)`, found by its message `id` for `find`.
    fn found_by(n: usize, id: i64, find: &[&str]) -> HistoryHit {
        let mut hit = hit(n);
        hit.snippet = Some(HistorySnippet {
            user: false,
            text: "x".into(),
            matches: vec![(0, 1)],
            message: Some(id),
            find: find.iter().map(|f| f.to_string()).collect(),
        });
        hit
    }

    fn results(hits: Vec<HistoryHit>) -> FetchBody {
        FetchBody::BrowseHistory {
            hits,
            next: None,
            indexing: false,
        }
    }

    /// Messages of these IDs, each a prompt and as long as a reply of a few
    /// paragraphs, the word "zebra" in those of `zebras`.
    fn talk(ids: std::ops::Range<i64>, zebras: &[i64], earlier: bool) -> FetchBody {
        let messages = ids
            .map(|id| {
                let animal = if zebras.contains(&id) {
                    "zebra"
                } else {
                    "horse"
                };
                let text = format!("Message {id}.\n\nMore of it.\n\nThe {animal} ran.");
                message(id, id % 2 == 0, &text)
            })
            .collect();
        FetchBody::HistoryMessages { messages, earlier }
    }

    fn frames(cx: &mut VisualTestContext) {
        for _ in 0..8 {
            cx.run_until_parked();
            if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
                break;
            }
        }
        cx.run_until_parked();
    }

    /// The message whose match the preview is at, whether that is in view,
    /// and whether the messages are drawn.
    fn at_match(
        view: &Entity<HistoryBrowser>,
        cx: &mut VisualTestContext,
    ) -> (Option<i64>, bool, bool) {
        view.update_in(cx, |view, window, cx| {
            let drawn = view.preview_drawn(window, cx);
            let p = view.preview.as_ref().unwrap();
            let reveal = p.selection.read(cx).found_reveal();
            let viewport = p.list.viewport_bounds();
            let in_view = reveal
                .and_then(|r| r.2)
                .is_some_and(|r| viewport.contains(&r.center()));
            (reveal.map(|r| r.1.key.0 as i64), in_view, drawn)
        })
    }

    fn until(req: &FetchReq) -> (Option<i64>, bool) {
        match req {
            FetchReq::HistoryMessages { before, until, .. } => (*before, until.is_some()),
            other => panic!("{other:?}"),
        }
    }

    fn mount_keys(
        cx: &mut TestAppContext,
    ) -> (Entity<HistoryBrowser>, Sent, &mut VisualTestContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            init(cx);
        });
        mount(cx)
    }

    #[gpui::test]
    fn the_preview_shows_at_the_message_the_session_was_found_by(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        let hits = vec![found_by(0, 20, &["zebra ran", "zebra"]), hit(1)];
        answer(&view, last(&sent).0, results(hits), cx);
        let (req, asked) = last(&sent);
        assert_eq!(until(&asked), (None, true));
        // The page doesn't reach it yet: nothing is drawn, and the one
        // before is asked for.
        answer(&view, req, talk(60..160, &[], true), cx);
        frames(cx);
        assert!(!at_match(&view, cx).2);
        let (req, asked) = last(&sent);
        assert_eq!(until(&asked), (Some(60), true));
        answer(&view, req, talk(0..60, &[10, 20], false), cx);
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(20), true, true));
        // The query keeps the keys, and there is no bar.
        view.update_in(cx, |view, window, cx| {
            assert!(!view.preview.as_ref().unwrap().finding.bar_open());
            assert!(view.query_focus(cx).is_focused(window));
        });
        // Found by its title only, a session shows its end.
        view.update(cx, |view, cx| view.step(1, cx));
        let (req, asked) = last(&sent);
        assert_eq!(until(&asked), (None, false));
        answer(&view, req, talk(0..100, &[50], false), cx);
        frames(cx);
        assert_eq!(at_match(&view, cx), (None, false, true));
    }

    /// Another query's match in the same session is gone to in the preview
    /// there is, which stays drawn.
    #[gpui::test]
    fn another_query_goes_to_its_own_match_in_the_same_preview(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        answer(
            &view,
            last(&sent).0,
            results(vec![found_by(0, 20, &["zebra"])]),
            cx,
        );
        answer(&view, last(&sent).0, talk(0..100, &[20], false), cx);
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(20), true, true));
        let asked = sent.borrow().len();
        view.update(cx, |view, cx| view.ask(cx));
        answer(
            &view,
            last(&sent).0,
            results(vec![found_by(0, 70, &["horse"])]),
            cx,
        );
        assert!(at_match(&view, cx).2);
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(70), true, true));
        assert_eq!(sent.borrow().len(), asked + 1, "its messages are there");
        // Without a query nothing is tinted.
        view.update(cx, |view, cx| view.ask(cx));
        answer(&view, last(&sent).0, results(vec![hit(0)]), cx);
        frames(cx);
        assert_eq!(at_match(&view, cx).0, None);
    }

    #[gpui::test]
    fn a_message_the_index_lost_leaves_the_preview_at_its_end(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount(cx);
        answer(
            &view,
            last(&sent).0,
            results(vec![found_by(0, 50, &["zebra"])]),
            cx,
        );
        answer(&view, last(&sent).0, talk(60..100, &[], false), cx);
        frames(cx);
        assert_eq!(at_match(&view, cx), (None, false, true));
    }

    /// The find key opens the bar on what was found; ↵ and ⇧↵ step, into a
    /// closed run of calls and a folded prompt too, and Esc gives the keys
    /// back to the query, held on too.
    #[gpui::test]
    fn find_in_the_preview_steps_through_its_matches(cx: &mut TestAppContext) {
        let (view, sent, cx) = mount_keys(cx);
        let mut one = found_by(0, 3, &["zebra"]);
        one.cwd = None;
        answer(&view, last(&sent).0, results(vec![one]), cx);
        let long: Vec<String> = (0..40).map(|n| format!("line {n}")).collect();
        let body = FetchBody::HistoryMessages {
            messages: vec![
                message(3, false, "A zebra."),
                call(4, "ls"),
                call(5, "grep zebra"),
                message(6, true, &format!("{}\nthe zebra", long.join("\n"))),
                message(7, false, "Done."),
            ],
            earlier: true,
        };
        answer(&view, last(&sent).0, body, cx);
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(3), true, true));
        let query = view.read_with(cx, |view, cx| view.query_focus(cx));
        cx.update(|window, cx| window.focus(&query, cx));
        cx.simulate_input("z");
        cx.dispatch_action(find::Find);
        frames(cx);
        let open = |view: &Entity<HistoryBrowser>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.preview.as_ref().unwrap().open.clone())
        };
        assert!(open(&view, cx).is_empty());
        // The messages before are asked for while the bar is open.
        let (req, asked) = last(&sent);
        assert_eq!(until(&asked), (Some(3), false));
        cx.simulate_keystrokes("enter");
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(5), true, true));
        assert_eq!(open(&view, cx), [4]);
        cx.simulate_keystrokes("enter");
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(6), true, true));
        assert_eq!(open(&view, cx), [4, 6]);
        cx.simulate_keystrokes("shift-enter");
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(5), true, true));
        // They come in above without moving the match.
        answer(&view, req, talk(0..3, &[1], false), cx);
        frames(cx);
        assert_eq!(at_match(&view, cx).0, Some(5));
        cx.simulate_keystrokes("shift-enter shift-enter");
        frames(cx);
        assert_eq!(at_match(&view, cx), (Some(1), true, true));
        cx.simulate_keystrokes("escape escape");
        frames(cx);
        assert_eq!(at_match(&view, cx).0, None);
        assert!(cx.update(|window, _| query.is_focused(window)));
        assert_eq!(
            view.read_with(cx, |view, cx| view.query.read(cx).text().to_owned()),
            "z"
        );
    }
}
