//! A session's conversation: its `Timeline` in a bottom-aligned virtual
//! list, and beside it what its `Live` topic says is waiting or running.
//!
//! Topic changes only mark the view dirty. The next render projects the
//! rows ([`model`]), diffs them against the shown ones and applies the
//! splices to the list before it lays out, so the list's items never
//! change between a frame's paint and the scroll events that frame
//! handles. The list follows the tail while it is scrolled to the bottom;
//! once the user scrolls up it stays on the row it shows; a pill then
//! goes back to the end ([`follow`]).
//!
//! The host sets each chat's [`Mode`]: only the active one has a composer
//! and request controls, takes focus when asked and marks its session seen.
//! Constructing a chat never moves focus.

mod activation;
#[cfg(test)]
mod anchoring;
mod approval;
mod away;
pub(crate) use away::Departure;
mod asked;
mod async_questions;
pub mod attachments;
mod blank;
pub(crate) mod browser_note;
mod commands;
pub(crate) mod completion;
pub mod composer;
pub(crate) mod diff;
mod dock;
pub(crate) mod error_label;
mod facts;
pub(crate) mod file_links;
pub mod file_mention;
pub mod find;
mod follow;
mod foot;
mod goal;
mod heartbeats;
mod interaction;
mod latch;
pub mod launch;
mod markdown;
pub(crate) mod markup;
mod mcp;
mod mentions;
mod message_link;
mod meta;
pub mod minimap;
pub mod model;
mod output;
mod patch;
mod path_probe;
pub(crate) mod quote;
mod recall;
mod reveal;
pub mod rewind;
mod rewind_keys;
mod rewinding;
mod rows;
mod secret;
pub(crate) use rows::{context_row, context_text, tool_arg};
pub mod output_view;
mod pasted_view;
mod session_mention;
mod settings;
mod setup;
mod side_chat;
mod skill;
mod stash;
mod subagent_cards;
mod subagent_dock;
mod subagent_pane;
#[cfg(test)]
mod subagent_tests;
mod tasks;
mod to_composer;
pub mod ui;
pub mod viewer;
mod worktree_mention;

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Instant;

use chasm_client::{TimelineView, View};
use chasm_editor::Editor;
use chasm_markup_view::MarkupStyle;
use chasm_model::{ItemBody, ItemId, ItemStatus, Request, RequestId, ScopeId, SessionId};
use chasm_protocol::{ItemRev, LiveSnapshot, Topic};
use chasm_ui::bounce::{Bounce, ListBounce};
use chasm_ui::selectable::{self, Scroller, TextSelection};
use gpui::{
    App, Context, Entity, EventEmitter, ExternalPaths, Focusable, FollowMode, ListAlignment,
    ListOffset, ListState, MouseButton, MouseDownEvent, Render, ScrollHandle, Subscription, Window,
    div, list, prelude::*, px,
};

use crate::actions::prompts::{Gate, Pending};
use crate::actions::{Actions, ChatShown};
use crate::icons::{forget_spin_scope, spin_scope};
use crate::style;
use crate::sync::{Lease, SyncHub};
use facts::Facts;
use markdown::MarkdownCache;
pub(crate) use markdown::PromptDocs;
use model::{ChatModel, Row, RowKey, Tail, diff};

pub use activation::Mode;
pub use commands::ComposerMenu;
pub(crate) use rows::{
    Bubble, calls_sentence, ellipsis, fold_header, folded_prompt, prompt_bubble,
    selectable_tool_summary, tool_name,
};

/// Items of a scope subscribed at first; older ones load as the list
/// scrolls up to them.
const TAIL: u32 = 150;

/// How recently a prompt went out for this view to land it with motion
/// rather than draw it at rest.
const LANDING_FRESH_MS: i64 = 1000;

pub struct ChatView {
    session: SessionId,
    mode: Mode,
    checkout_missing: bool,
    /// Files chosen in the file picker while the chat wasn't active, taken
    /// into the composer once it is.
    picked: Vec<std::path::PathBuf>,
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    /// What the chat last showed of its session's actions; other changes
    /// to them leave it as it is.
    actions_shown: ChatShown,
    /// `Live` as the chat last showed it, without the draft, which reaches
    /// the chat through [`Actions`].
    live_shown: Option<LiveSnapshot>,
    /// Redraw at the next retry countdown tick or quota reset.
    provider_wait_timer: Option<(i64, gpui::Task<()>)>,
    /// The model's name as [`ModelChanged`] last told it.
    model_told: Option<String>,
    /// The composer's text.
    editor: Entity<Editor>,
    /// Options picked on open questions, until answered.
    picks: HashMap<RequestId, dock::Picks>,
    /// Optional feedback for each open Claude approval, separate from the composer.
    denial_feedback: HashMap<RequestId, Entity<Editor>>,
    /// Approvals whose answer was sent, until their requests close.
    answered: HashMap<RequestId, (chasm_model::OpenRequest, dock::Outcome)>,
    /// The approval card that has just closed and is on its way out.
    leaving: Option<dock::Leaving>,
    interactions: HashMap<RequestId, interaction::Card>,
    secret: Option<secret::Card>,
    /// Inline answers leave the follow-up composer available while a turn runs.
    async_answers: HashMap<String, Entity<Editor>>,
    /// Where each inline question stands, as the rows last showed it.
    async_states: HashMap<String, async_questions::AsyncState>,
    /// The inline question the digit keys answer, as the rows last showed it.
    async_keyed: Option<chasm_model::AsyncQuestion>,
    /// What the keys' hint and the focused answer field looked like when
    /// the rows were last drawn: the text field that has the keys, and the
    /// inline question whose field has focus.
    async_shown: (Option<&'static str>, Option<String>),
    /// Forms' open questions and own answers, until answered.
    forms: HashMap<RequestId, dock::Form>,
    /// The form question the composer answers, while it answers one: the
    /// editor shows its own answer, and the follow-up draft waits in
    /// [`Actions`] until the form closes.
    answering: Option<(RequestId, usize)>,
    /// Whether files dragged in from outside are over the chat, or over
    /// what its host shows with it (`over_host`), either of which then
    /// takes them into the composer as a drop on it does.
    drop_over: bool,
    drop_over_host: bool,
    /// Where the follow-up's caret was as the composer took up answering.
    follow_up_caret: Option<std::ops::Range<usize>>,
    /// Counts the follow-ups put back as forms closed, each flashing as
    /// it returns.
    restored: usize,
    /// The model menu is open.
    model_menu: bool,
    /// The menu of the agents a blank session can start is open.
    agent_menu: bool,
    /// The popover of the header's heartbeat marks is open.
    heartbeat_menu: bool,
    mcp: mcp::Panel,
    /// The room a popover has in the window, as of the last frame.
    room: gpui::Pixels,
    /// Whether the pointer is on a header mark, which toggles the popover.
    heartbeat_mark_hovered: bool,
    /// The composer foot's room for its pills.
    foot_room: foot::Room,
    /// The mode or effort menu that is open.
    setting_menu: Option<settings::Setting>,
    confirm_speed: Option<String>,
    /// The composer's walk through earlier prompts.
    recall: recall::Recall,
    /// The composer's menu of commands or files.
    completing: composer::Completing,
    /// The drawer of stashed drafts is open.
    stash_open: bool,
    /// The pointer is over the Stash tab, which toggles the drawer.
    stash_tab_hovered: bool,
    /// The main conversation's latest reply, whose actions show under it
    /// if it ends its turn; an earlier reply's show in the same room while
    /// the pointer is on the reply (`reply_hovered`) or while the session
    /// forks from it (`forking`).
    latest_reply: Option<chasm_model::ItemId>,
    /// The row to scroll to once the rows are projected again.
    revealing: Option<RowKey>,
    forking: Option<chasm_model::ItemId>,
    reply_hovered: Option<chasm_model::ItemId>,
    /// Tool outputs read in full where their previews were cut short.
    outputs: output::Outputs,
    /// Running calls that have printed something. The timer is gone once
    /// the collapsed card may show its tail.
    live_tails: HashMap<ItemId, Option<gpui::Task<()>>>,
    /// The last copy a tool card's button made, while it says how it went.
    copy: Option<(output::CopyOf, output::Copying)>,
    copy_timer: Option<gpui::Task<()>>,
    /// When the button of a copy last began or stopped saying it copied.
    copy_edge: Option<(output::CopyOf, std::time::Instant)>,
    /// Answers a question once its key-picked option has shown.
    pick_timer: Option<gpui::Task<()>>,
    /// The task dock above the composer.
    tasks: tasks::TaskDock,
    /// Where the composer, or its preview, starts, as last painted: its
    /// top edge, across the chat's width.
    composer_edge: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    #[cfg(test)]
    preview_line: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// The first Esc of an Esc Esc, while the next one would open the
    /// rewind dock.
    esc: rewind_keys::EscPair,
    /// The rewind dock, while it is open in the composer's place.
    rewinding: Option<rewinding::Rewinding>,
    live: Held,
    /// The `Index`, for what [`Facts`] says of the session.
    index: Held,
    /// The `Workspace`, for the modes new sessions start in.
    workspace: Held,
    /// The mode menu's ask to make a mode the default, until answered.
    default_asked: Option<chasm_model::ActionId>,
    /// Harness, effort and mode choices chasmd hasn't answered, in the
    /// order made: shown over what the `Index` says until it answers.
    unanswered: Vec<(chasm_model::ActionId, settings::Choice)>,
    /// What each harness the never-run session was set to starts with,
    /// as the `Index` last said, for a choice of it to show at once.
    start_defaults: HashMap<chasm_model::Harness, chasm_protocol::StartDefaults>,
    /// The effort and mode the `Index` stopped naming once chasmd gave
    /// them to the agent, shown until the agent reports another.
    handed: settings::Handed,
    /// chasmd is looking again at which harnesses can run, for the blank
    /// chat's Recheck.
    rechecking: bool,
    /// `None` until the `Index` lists the session.
    facts: Option<Facts>,
    /// The lease on the main transcript.
    main: Held,
    model: ChatModel,
    /// What the list shows, row for row.
    rows: Vec<Row>,
    /// The prompts on their way that `rows` shows as user messages.
    sent: Vec<Pending>,
    /// Only steers awaiting pickup. A timer hides the clock until it fires.
    steer_clocks: HashMap<ItemId, Option<gpui::Task<()>>>,
    /// What `rows`' status row shows.
    status: Option<model::Status>,
    /// What `rows` holds prompts back for, besides `Live`.
    gate_shown: Gate,
    list: ListState,
    /// A topic or the user changed what the rows should be.
    dirty: bool,
    /// `Live`, the timeline, the pending prompts or the gate changed since
    /// the pending prompts were last reconciled with them.
    unreconciled: bool,
    markdown: MarkdownCache,
    /// How much of each streaming reply is let out.
    reveals: reveal::Reveals,
    #[cfg(test)]
    reply_projections: usize,
    #[cfg(test)]
    full_projections: usize,
    #[cfg(test)]
    last_fade: Option<(f32, bool)>,
    /// When this frame is drawn, for the reveals.
    frame_at: Instant,
    #[cfg(test)]
    reveal_clock: Option<Instant>,
    prompt_docs: markdown::PromptDocs,
    /// Edits drawn as diffs.
    diffs: diff::DiffCache,
    /// Per item whose status glyph this view saw while the item ran:
    /// whether it still runs, and when that last changed.
    glyphs: HashMap<chasm_model::ItemId, (bool, std::time::Instant)>,
    /// Per prompt this view saw go out, when it did. Prompts the view
    /// loads or opens on are never in it, so they draw at rest.
    landing: HashMap<chasm_model::ItemId, std::time::Instant>,
    /// Whether the composer's button slot showed Stop when last drawn, and
    /// since when.
    /// When this view was made.
    opened: std::time::Instant,
    swapped: std::cell::Cell<Option<(bool, std::time::Instant)>>,
    setup_acted: Option<setup::SetupActed>,
    markup: Rc<MarkupStyle>,
    /// For the block of a message that is still streaming.
    markup_plain: Rc<MarkupStyle>,
    /// The room the replies' tables have, which each list says before it
    /// draws a row, and how the user chose to see each.
    tables: chasm_markup_view::Tables,
    /// For prompts' bubbles.
    markup_prompt: Rc<MarkupStyle>,
    /// For thoughts, and for their block still streaming.
    markup_thought: Rc<MarkupStyle>,
    markup_thought_plain: Rc<MarkupStyle>,
    /// The workspace and optional source listing used by the markup styles.
    links_for: Option<file_links::LinkContext>,
    /// The text zoom the markup styles and row heights are for.
    zoom: f32,
    /// Content's mono family the markup styles are for.
    mono: gpui::SharedString,
    /// The theme colour revision the markup styles and decorations are for.
    color_revision: style::ColorRevision,
    /// Where each open tool card's wells are scrolled to.
    wells: HashMap<(RowKey, rows::Well), ScrollHandle>,
    /// The pasted texts of sent prompts shown under their chips, by the
    /// prompt's row and the attachment's index.
    pasted: HashMap<(RowKey, usize), Option<attachments::TextPreview>>,
    /// The parts of rows that open on their own shown open, by their rows.
    disclosed: HashSet<(RowKey, rows::Disclosure)>,
    /// The native subagent whose transcript the pane beside the lead's
    /// shows, while one is open.
    agent_open: Option<OpenAgent>,
    /// The agents dock shows only its header.
    agents_folded: bool,
    /// The subagent report items shown whole.
    reports_expanded: HashSet<ItemId>,
    /// What the agent pane keeps of its own between frames.
    agent_pane: subagent_pane::State,
    /// The composer's pasted texts as read for their tiles, by blob.
    draft_texts: HashMap<chasm_model::BlobId, attachments::TextPreview>,
    /// The composer's pasted text shown whole over the window, while one is.
    pasted_view: Option<pasted_view::PastedView>,
    /// The chips the draft lost or had replaced by a step of the
    /// composer's undo history, by that step's mark: undoing the step
    /// brings the chip back. Marks count up from 0.
    converted: HashMap<u64, composer::Converted>,
    /// The index of the composer's chip Backspace at the start of the
    /// text selected, which the next Backspace removes.
    picked_chip: Option<usize>,
    /// Whether the draft's last paste made a pasted text's chip and the
    /// text is unchanged since: the chips then say how to paste as text.
    fresh_paste: bool,
    /// Which well the current scroll gesture belongs to.
    latch: latch::Latch,
    /// The transcript's stretch past its ends.
    bounce: Rc<RefCell<Bounce>>,
    /// The transcript's selected text. Its paragraphs are keyed by row,
    /// so rows moving forget it.
    selection: Entity<TextSelection>,
    /// The find bar, while open.
    find: Option<find::Find>,
    /// The sent or replied image shown at full size, while one is.
    viewer: Option<viewer::Viewer>,
    /// The draft image being marked up, and the marks of those that were.
    marking: markup::State,
    /// The tool call's output shown in a view of its own, while one is.
    output_view: Option<output_view::OutputView>,
    /// The minimap's prompts, and its preview or list of them.
    minimap: minimap::Minimap,
    /// The pill back to the transcript's end.
    follow: follow::Follow,
    away: away::Away,
    /// The scroll to the current match last done, by its request's
    /// serial, and how many frames the one after it has waited for its
    /// row to be laid out.
    reveal: Rc<Cell<(u64, u8)>>,
    /// The well the current match is in, to scroll it into the well's
    /// view before the transcript scrolls to it.
    reveal_well: Rc<RefCell<Option<ScrollHandle>>>,
    /// The rows in view as last painted.
    shown: Rc<Shown>,
    /// The button and menu that quote the selection into the draft.
    quote: quote::QuoteUi,
    link_menu: Option<message_link::LinkMenu>,
    /// Where the blank session starts, if not where it is.
    launch: launch::Launch,
    /// The goal sent from the draft and its text, until chasmd answers.
    goal_sent: Option<goal::Sent>,
}

/// A read-only chat was clicked: its host may make it the active one.
pub struct FocusRequested;

impl EventEmitter<FocusRequested> for ChatView {}

pub(crate) use file_links::local_document_links;
pub use file_links::{EditFile, OpenFile, ViewFile};
pub(crate) use file_links::{open_externally, opens_externally};
pub use file_mention::{MentionMenu, OpenMentioned};
pub use launch::{WorktreeChosen, WorktreeStarted};
pub use message_link::{MessageLinkCopied, QuoteCopied};
pub use session_mention::ShowMentionedSession;
pub use side_chat::SideChatRequested;
pub use subagent_pane::PaneWidth;
pub use worktree_mention::ShowMentionedWorktree;

/// The chat asks its host to open a terminal in `worktree` running
/// `command` in `cwd`, or a shell without one.
pub struct OpenCommand {
    pub worktree: chasm_protocol::WorktreeRef,
    pub cwd: String,
    pub command: Option<String>,
}

impl EventEmitter<OpenCommand> for ChatView {}

/// The chat asks its host to show another agent's session: the sender of
/// a prompt that came from that agent.
pub struct ShowSession(pub SessionId);

impl EventEmitter<ShowSession> for ChatView {}

/// The session's model as [`ChatView::model_name`] names it changed, for
/// a host that shows it outside the chat.
pub struct ModelChanged;

impl EventEmitter<ModelChanged> for ChatView {}

/// The user asked to fork the session from its reply `at`.
pub struct ForkRequested {
    pub at: chasm_model::ItemId,
}

impl EventEmitter<ForkRequested> for ChatView {}

impl EventEmitter<crate::file_actions::FileMenuRequested> for ChatView {}
impl EventEmitter<crate::file_actions::ImageMenuRequested> for ChatView {}

/// How tall the transcript's fade above the composer is.
const FADE: gpui::Pixels = px(20.);

/// The subagent open in the pane, and the lease on its transcript's
/// scope, held while it is open.
struct OpenAgent {
    task: chasm_model::TaskId,
    scope: Held,
    /// What was last known of it: it stays named once its task and its
    /// items are no longer in view, as after the next run starts.
    last: Option<crate::subagents::Subagent>,
}

/// A held topic, and the view's observation of it.
struct Held {
    lease: Lease,
    _observe: Subscription,
}

struct Reply<'a> {
    id: &'a ItemId,
    text: &'a str,
    rev: ItemRev,
    status: ItemStatus,
}

impl<'a> Reply<'a> {
    fn new(row: &'a chasm_protocol::TimelineRow, outputs: &'a output::Outputs) -> Option<Self> {
        let ItemBody::AssistantText { text, .. } = &row.item.body else {
            return None;
        };
        let id = &row.item.id;
        let (text, preview) = outputs.reply_text(id, text, row.text_total);
        let mut rev = row.rev;
        if row.text_total.is_some() && preview.is_none() {
            // The whole text and its preview share a wire revision.
            rev.n |= 1 << 63;
        }
        Some(Self {
            id,
            text,
            rev,
            status: row.item.status,
        })
    }

    fn versions(
        &self,
        markdown: &mut MarkdownCache,
        reveals: Option<&mut reveal::Reveals>,
        shown: &reveal::Shown<'_>,
    ) -> Vec<u64> {
        let Self {
            id,
            text,
            rev,
            status,
        } = *self;
        // A reply being revealed changes without a new revision.
        let parsed = if shown.text.len() == text.len() && shown.status == status {
            markdown.get_rev(id, rev, text, status == ItemStatus::Streaming)
        } else {
            markdown.get(id, shown.text, shown.status == ItemStatus::Streaming)
        };
        if let Some(reveals) = reveals {
            reveals.parsed(id, shown.text, &parsed);
        }
        let status = shown.status;
        let streaming = status == ItemStatus::Streaming;
        let mut vers = parsed.vers.to_vec();
        if vers.is_empty() {
            vers.push(0);
        }
        // The caret or the note on a reply cut off goes under the last.
        if let Some(last) = vers.last_mut() {
            let mut h = DefaultHasher::new();
            (*last, streaming, status == ItemStatus::Interrupted).hash(&mut h);
            *last = h.finish();
        }
        vers
    }
}

impl ChatView {
    /// The room a reply's tables have in a transcript `pane` wide: the
    /// column's width, and the pane's between its gutters.
    fn table_room(pane: gpui::Pixels, window: &Window) -> Option<chasm_markup_view::TableRoom> {
        let rem = window.rem_size();
        let inside = pane - style::column::GUTTER.to_pixels(rem) * 2.;
        let column = inside.min(style::column::MAX_WIDTH.to_pixels(rem));
        (column > px(0.)).then_some(chasm_markup_view::TableRoom {
            column,
            pane: inside,
        })
    }

    /// A chat in `mode`. It leaves focus where it is.
    pub fn new(
        session: SessionId,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        let actions = Actions::global(cx);
        if mode != Mode::ReadOnly {
            actions.update(cx, |a, _| a.rearm_seen(session));
        }
        cx.observe(&actions, |this, actions, cx| {
            let shown = actions.read(cx).chat_shown(this.session);
            if shown == this.actions_shown {
                return;
            }
            // Prompts on their way show in the transcript, and are
            // reconciled with it.
            if shown.prompts != this.actions_shown.prompts {
                this.dirty = true;
                this.unreconciled = true;
            }
            this.actions_shown = shown;
            // A read-only chat shows no editor; it catches up once shown.
            if this.mode != Mode::ReadOnly {
                this.sync_editor(cx);
            }
            cx.notify();
        })
        .detach();
        // Its spinners, shimmers and carets turn in the shell's layer.
        let scope = cx.entity_id();
        cx.on_release(move |_, cx| forget_spin_scope(scope, cx))
            .detach();
        // A chat closed while typed into saves its draft now, and drops any
        // open full-resolution lightbox bitmap from the GPU atlas.
        cx.on_release(|this, cx| {
            this.release_viewer(cx);
            this.release_markup(cx);
            if this.mode == Mode::Active {
                let session = this.session;
                this.actions.update(cx, |a, cx| a.flush(session, cx));
            }
        })
        .detach();
        // Repainted when it can act again.
        cx.observe(&hub, |this, hub, cx| {
            if !hub.read(cx).state().connected() {
                this.interactions.clear();
                this.clear_secret(cx);
            } else {
                this.sync_secret(cx);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&hub, |this, _, acked: &crate::sync::Acked, cx| {
            this.setup_acked(acked, cx);
            this.default_acked(acked, cx);
            this.choice_acked(acked, cx);
            this.goal_acked(acked, cx);
        })
        .detach();
        cx.subscribe(&actions, |this, _, finished, cx| {
            this.launch_finished(finished, cx)
        })
        .detach();
        // Mentioned paths' chips show what the paths are once known.
        cx.observe_global::<file_mention::Kinds>(|_, cx| cx.notify())
            .detach();
        // The agent pane's width is every chat's.
        cx.observe_global::<PaneWidth>(|_, cx| cx.notify()).detach();
        style::observe_theme_colors(cx).detach();
        let files = crate::files::FileIndex::global(cx);
        cx.observe(&files, |this, _, cx| {
            this.choices_changed(completion::Kind::File, cx)
        })
        .detach();
        // A path named in the transcript turned out a file, or one is gone.
        let probe = path_probe::PathProbe::global(cx);
        cx.observe(&probe, |this, _, cx| {
            this.list.remeasure();
            cx.notify();
        })
        .detach();
        // The start of a mentioned turn's prompt came, for its tooltip.
        let excerpts = session_mention::Excerpts::global(cx);
        cx.observe(&excerpts, |this, _, cx| {
            if (this.editor.read(cx).text()).contains(mentions::SESSION_PREFIX) {
                this.paint_mentions(cx);
            }
            cx.notify();
        })
        .detach();
        // Marked seen when the window becomes active, or shows, again.
        cx.observe_window_activation(window, |this, window, cx| this.window_changed(window, cx))
            .detach();
        cx.observe_window_visibility(window, |this, _, window, cx| {
            this.window_changed(window, cx)
        })
        .detach();
        cx.observe_keystrokes(Self::keystroke_seen).detach();
        let lease = hub.update(cx, |hub, cx| hub.acquire(Topic::Live { session }, cx));
        let live = Held {
            _observe: cx.observe(lease.cell(), |this, _, cx| this.live_changed(cx)),
            lease,
        };
        let lease = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        let index = Held {
            _observe: cx.observe(lease.cell(), |this, _, cx| this.index_changed(cx)),
            lease,
        };
        let lease = hub.update(cx, |hub, cx| hub.acquire(Topic::Workspace {}, cx));
        let workspace = Held {
            _observe: cx.observe(lease.cell(), |_, _, cx| cx.notify()),
            lease,
        };
        let editor = Self::new_editor(session, mode, &actions, window, cx);
        let main = Self::hold(&hub, timeline(session, ScopeId::Main {}), cx);
        let zoom = chasm_ui::theme::zoom(cx);
        let list = ListState::new(0, ListAlignment::Bottom, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        let selection = cx.new(|cx| {
            let mut selection = TextSelection::new(cx);
            selection.set_scroller(Some(Scroller::List(list.clone())));
            selection
        });
        // Its highlight is painted from the selection, which changes
        // without the chat otherwise drawing again.
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        quote::QuoteUi::watch(&selection, |chat| &mut chat.quote, cx);
        // What find found (`mark.fm`), and the match it is at (`.cur`).
        selection.update(cx, |s, _| {
            let (found, current) = chasm_ui::find_bar::found_colors();
            s.set_found_colors(found, current)
        });
        let mut view = Self {
            session,
            mode,
            checkout_missing: false,
            picked: Vec::new(),
            hub,
            actions_shown: actions.read(cx).chat_shown(session),
            actions,
            live_shown: None,
            provider_wait_timer: None,
            model_told: None,
            editor,
            picks: HashMap::new(),
            denial_feedback: HashMap::new(),
            answered: HashMap::new(),
            leaving: None,
            interactions: HashMap::new(),
            secret: None,
            async_answers: HashMap::new(),
            async_states: HashMap::new(),
            async_keyed: None,
            async_shown: (None, None),
            forms: HashMap::new(),
            answering: None,
            drop_over: false,
            drop_over_host: false,
            follow_up_caret: None,
            restored: 0,
            model_menu: false,
            agent_menu: false,
            heartbeat_menu: false,
            mcp: Default::default(),
            room: gpui::Pixels::MAX,
            heartbeat_mark_hovered: false,
            foot_room: foot::Room::default(),
            setting_menu: None,
            confirm_speed: None,
            recall: recall::Recall::default(),
            completing: composer::Completing::default(),
            stash_open: false,
            stash_tab_hovered: false,
            composer_edge: Rc::default(),
            #[cfg(test)]
            preview_line: Rc::default(),
            esc: rewind_keys::EscPair::default(),
            rewinding: None,
            latest_reply: None,
            revealing: None,
            forking: None,
            reply_hovered: None,
            outputs: output::Outputs::default(),
            live_tails: HashMap::new(),
            copy: None,
            copy_timer: None,
            copy_edge: None,
            pick_timer: None,
            tasks: tasks::TaskDock::default(),
            live,
            index,
            workspace,
            default_asked: None,
            unanswered: Vec::new(),
            start_defaults: HashMap::new(),
            handed: settings::Handed::default(),
            rechecking: false,
            facts: None,
            main,
            model: ChatModel::default(),
            rows: Vec::new(),
            sent: Vec::new(),
            steer_clocks: HashMap::new(),
            status: None,
            gate_shown: Gate::default(),
            list,
            dirty: true,
            unreconciled: true,
            markdown: MarkdownCache::default(),
            prompt_docs: markdown::PromptDocs::default(),
            diffs: diff::DiffCache::default(),
            glyphs: HashMap::new(),
            landing: HashMap::new(),
            opened: std::time::Instant::now(),
            swapped: std::cell::Cell::new(None),
            setup_acted: None,
            markup: Rc::new(style::chat_markup(true, zoom)),
            markup_plain: Rc::new(style::chat_markup(false, zoom)),
            tables: chasm_markup_view::Tables::default(),
            reveals: reveal::Reveals::default(),
            #[cfg(test)]
            reply_projections: 0,
            #[cfg(test)]
            full_projections: 0,
            #[cfg(test)]
            last_fade: None,
            frame_at: Instant::now(),
            #[cfg(test)]
            reveal_clock: None,
            markup_prompt: Rc::new(style::prompt_markup(zoom)),
            markup_thought: Rc::new(style::thought_markup(true, zoom)),
            markup_thought_plain: Rc::new(style::thought_markup(false, zoom)),
            links_for: None,
            zoom,
            mono: style::code_mono(),
            color_revision: style::ColorRevision::current(cx),
            wells: HashMap::new(),
            pasted: HashMap::new(),
            disclosed: HashSet::new(),
            agent_open: None,
            agents_folded: false,
            reports_expanded: HashSet::new(),
            agent_pane: subagent_pane::State::new(cx),
            draft_texts: HashMap::new(),
            pasted_view: None,
            converted: HashMap::new(),
            picked_chip: None,
            fresh_paste: false,
            latch: latch::Latch::default(),
            bounce: Rc::default(),
            selection,
            find: None,
            viewer: None,
            marking: markup::State::default(),
            output_view: None,
            minimap: minimap::Minimap::default(),
            follow: follow::Follow::default(),
            away: Default::default(),
            reveal: Rc::default(),
            reveal_well: Rc::default(),
            shown: Rc::default(),
            quote: quote::QuoteUi::default(),
            link_menu: None,
            launch: launch::Launch::default(),
            goal_sent: None,
        };
        // A topic another view holds or that lingers already has its view.
        view.live_changed(cx);
        view.index_changed(cx);
        view
    }

    /// Takes what the `Index` now says of the session; the chat draws
    /// again only if that changed.
    fn index_changed(&mut self, cx: &mut Context<Self>) {
        let facts = match self.hub.read(cx).view(&self.index.lease) {
            Some((View::Index(rows), _)) => Facts::of(rows, self.session),
            _ => None,
        };
        let facts = facts.map(|mut f| {
            if f.blank {
                self.start_defaults.insert(f.harness, f.defaults.clone());
            }
            self.unanswered_over(&mut f);
            f
        });
        if facts != self.facts {
            self.hand_over(facts.as_ref(), cx);
            self.facts = facts;
            self.sync_mcp(cx);
            self.choices_changed(completion::Kind::File, cx);
            cx.notify();
        }
        // A session the draft mentions may have a new title or place.
        if (self.editor.read(cx).text()).contains(mentions::SESSION_PREFIX) {
            self.paint_mentions(cx);
        }
        self.tell_model(cx);
    }

    /// Emits [`ModelChanged`] if the model's name changed since it last
    /// did.
    fn tell_model(&mut self, cx: &mut Context<Self>) {
        let now = self.model_name(cx);
        if now != self.model_told {
            self.model_told = now;
            cx.emit(ModelChanged);
        }
    }

    /// The session's `Live` view, if it arrived.
    fn live_snapshot(&self, cx: &App) -> Option<Box<LiveSnapshot>> {
        self.live_ref(cx).cloned().map(Box::new)
    }

    /// The prompt that goes out next of those waiting in the queue.
    pub(crate) fn next_queued(&self, cx: &App) -> Option<chasm_model::ActionId> {
        Some(self.live_ref(cx)?.queued.first()?.action)
    }

    /// The session's `Live` view, borrowed for rendering.
    fn live_ref<'a>(&self, cx: &'a App) -> Option<&'a LiveSnapshot> {
        match self.hub.read(cx).view(&self.live.lease)? {
            (View::Live(live), _) => live.as_deref(),
            _ => None,
        }
    }

    fn prompt_commands<'a>(
        &self,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a chasm_model::AgentCommand> + use<'a> {
        let reported = self.live_ref(cx).map_or(&[][..], LiveSnapshot::commands);
        // A skill named $compact remains a separate choice. Put the
        // native commands first so they win an exact tie.
        let native: &[_] = match self.harness() {
            chasm_model::Harness::Codex => &*completion::CODEX_COMMANDS,
            _ => &[],
        };
        native.iter().chain(completion::prompt_commands(reported))
    }

    /// Where the composer starts, as last painted: its top edge, across
    /// the chat's width.
    pub fn composer_edge(&self) -> Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>> {
        self.composer_edge.clone()
    }

    /// The composer's focus, while the chat is active; the rewind dock's
    /// while that is in the composer's place.
    pub fn composer_focus(&self, cx: &App) -> Option<gpui::FocusHandle> {
        (self.mode == Mode::Active).then(|| {
            self.rewind_focus(cx)
                .unwrap_or_else(|| self.editor.read(cx).focus_handle(cx))
        })
    }

    /// The composer's editor, for tests of what it draws.
    #[cfg(test)]
    pub(crate) fn composer_editor(&self) -> &Entity<chasm_editor::Editor> {
        &self.editor
    }

    /// Inserts `text` at the composer's cursor, over its selection, as a
    /// paste would, and gives the composer focus. Nothing is sent; the
    /// draft is kept as any edit's is.
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.clone();
        editor.update(cx, |editor, cx| editor.paste_text(text, window, cx));
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Inserts a mention at the composer's cursor, as
    /// [`ChatView::insert_text`] inserts, a space on either side where
    /// the text would otherwise run into it.
    pub fn insert_mention(
        &mut self,
        mut mention: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.editor.read(cx);
        let at = editor.selected_range();
        let text = editor.text();
        if (text[..at.start].chars().next_back()).is_some_and(|c| !c.is_whitespace()) {
            mention.insert(0, ' ');
        }
        // Typing goes on after a space, as after a chosen completion.
        if !text[at.end..].starts_with(char::is_whitespace) {
            mention.push(' ');
        }
        self.insert_text(&mention, window, cx);
    }

    /// The transcript, an inline answer, its find bar, its image viewer or
    /// its output view has focus, or the markup is open, which takes it.
    pub fn transcript_focused(&self, window: &Window, cx: &App) -> bool {
        self.selection.focus_handle(cx).contains_focused(window, cx)
            || self.agent_pane_focused(window, cx)
            || self.find_focused(window, cx)
            || self.viewer_focused(window)
            || self.output_focused(window, cx)
            || self.pasted_focused(window, cx)
            || self.marking.open.is_some()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether files dropped on the chat go into its composer: only while
    /// it is typed into and shows one.
    fn takes_drops(&self) -> bool {
        self.mode == Mode::Active && (!self.checkout_missing || self.answering.is_some())
    }

    /// Takes files dropped on the chat or beside it into the composer, as
    /// a drop on the composer would; a chat that takes no drops ignores
    /// them.
    pub fn drop_files(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.drop_over, self.drop_over_host) = (false, false);
        cx.notify();
        if self.takes_drops() {
            self.take_in(attachments::dropped(paths.paths()), window, cx);
        }
    }

    /// The host says whether files dragged in are over what it shows with
    /// the chat, such as its header.
    pub fn drag_over_host(&mut self, over: bool, cx: &mut Context<Self>) {
        if over != self.drop_over_host {
            self.drop_over_host = over;
            cx.notify();
        }
    }

    /// How opaque the conversation is drawn: in a pane other than the
    /// selected one it recedes, as other panes' terminals do.
    fn opacity(&self, cx: &App) -> f32 {
        crate::style::InactivePaneOpacity::of(self.mode == Mode::ReadOnly, cx)
    }

    /// Changes what the chat lets the user do. The transcript stays as it
    /// is; a composer that stops being typed into has its draft saved now.
    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.esc.reset();
        if self.mode.flushes_to(mode) {
            let session = self.session;
            self.actions.update(cx, |a, cx| a.flush(session, cx));
        }
        // Only the chat that takes input chooses where to rewind to.
        if mode == Mode::ReadOnly {
            self.leave_transcript(cx);
            self.dismiss_new();
            self.end_rewind(false, cx);
        }
        if self.mode == Mode::ReadOnly {
            self.sync_editor(cx);
            let session = self.session;
            self.actions.update(cx, |a, _| a.rearm_seen(session));
        }
        self.mode = mode;
        self.sync_mcp(cx);
        self.dirty |= !self.async_answers.is_empty();
        // A key's pick answers only in the chat it was made in.
        self.pick_timer = None;
        self.quote.close();
        // The hover listeners are drawn only while the chat is active, so
        // a pointer that left meanwhile would never clear these.
        self.reply_hovered = None;
        let locked = mode != Mode::Active || self.launching();
        self.editor
            .update(cx, |editor, cx| editor.set_read_only(locked, cx));
        self.complete(true, cx);
        cx.notify();
    }

    fn live_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_mcp(cx);
        self.unreconciled = true;
        self.remember_open_agent(cx);
        let live = self.live_snapshot(cx).map(|mut live| {
            let session = self.session;
            self.actions
                .update(cx, |a, cx| a.live_draft(session, &live.draft, cx));
            live.draft = chasm_protocol::Draft {
                attachments: Vec::new(),
                rev: chasm_protocol::DraftRev(0),
                text: String::new(),
            };
            *live
        });
        // Emptied, by this client or another, the drawer is shut for good.
        if live.as_ref().is_none_or(|l| l.stash.is_empty()) {
            self.stash_open = false;
        }
        // With no heartbeat left the popover has nothing to show, and
        // mustn't open by itself on the next one.
        if live
            .as_ref()
            .is_none_or(|l| l.heartbeats.iter().all(|b| b.ended.is_some()))
        {
            self.heartbeat_menu = false;
        }
        // The dock and composer follow the rest of `Live`.
        if self.live_shown != live {
            fn commands(l: &LiveSnapshot) -> (&[chasm_model::AgentCommand], bool) {
                (l.commands(), l.commands_pending())
            }
            let new_commands =
                self.live_shown.as_ref().map(commands) != live.as_ref().map(commands);
            // A turn's end lists the files it edited, and the transcript
            // ends in the prompts on their way and what the turn does.
            let tail = |l: &LiveSnapshot| {
                (
                    l.state.turn.clone(),
                    l.state.last_turn,
                    l.state.last_turn_end.clone(),
                    l.state.open_requests.is_empty(),
                    (l.state.open_requests.iter())
                        .any(|r| matches!(r.req, Request::Unsupported { .. })),
                    l.state.run.clone(),
                    l.queued.clone(),
                    l.outbox.clone(),
                    l.resume_blocked.clone(),
                    l.ci_notices.clone(),
                )
            };
            let new_turn = self.live_shown.as_ref().map(tail) != live.as_ref().map(tail);
            if self.live_shown.as_ref().map(|l| &l.state.pending_steers)
                != live.as_ref().map(|l| &l.state.pending_steers)
            {
                self.sync_steer_clocks(live.as_ref().map_or(&[], |l| &l.state.pending_steers), cx);
            }
            self.live_shown = live;
            if new_commands {
                self.choices_changed(completion::Kind::Command, cx);
                // A prompt that starts a skill says so under it.
                self.dirty = true;
            }
            if new_turn {
                self.dirty = true;
            }
            cx.notify();
        }
        self.tell_model(cx);
    }

    fn sync_steer_clocks(&mut self, pending: &[chasm_model::PendingSteer], cx: &mut Context<Self>) {
        let mut previous = std::mem::take(&mut self.steer_clocks);
        for steer in pending {
            let id = ItemId::for_action(steer.action);
            let timer = previous.remove(&id).unwrap_or_else(|| {
                let elapsed = crate::sidebar::now_ms()
                    .saturating_sub(steer.since_ms)
                    .max(0);
                let delay = 250 - elapsed;
                if delay <= 0 {
                    return None;
                }
                let wait = cx
                    .background_executor()
                    .timer(std::time::Duration::from_millis(delay as u64));
                let id = id.clone();
                Some(cx.spawn(async move |this, cx| {
                    wait.await;
                    this.update(cx, |chat, cx| {
                        if let Some(timer) = chat.steer_clocks.get_mut(&id) {
                            *timer = None;
                            cx.notify();
                        }
                    })
                    .ok();
                }))
            });
            self.steer_clocks.insert(id, timer);
        }
    }

    /// Drops the pending prompts `Live` and the transcript have taken over,
    /// once something they depend on changed.
    fn reconcile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.unreconciled) {
            return;
        }
        let Some(live) = self.live_snapshot(cx) else {
            return;
        };
        let hub = self.hub.clone();
        let echoed: Vec<_> = {
            let hub = hub.read(cx);
            let view = self.view(hub, &ScopeId::Main {});
            self.actions
                .read(cx)
                .prompts
                .all(self.session)
                .map(|p| p.id)
                .filter(|id| view.is_some_and(|v| v.get(&ItemId::for_action(*id)).is_some()))
                .collect()
        };
        self.prune_requests(&live.state.open_requests, window, cx);
        let session = self.session;
        let gate = self.gate();
        self.actions.update(cx, |a, _| {
            a.prompts
                .reconcile(session, &live, gate, |id| echoed.contains(&id));
        });
        // Shown as it now is, not drawn again for what this changed, but
        // projected again if the prompts changed.
        let shown = self.actions.read(cx).chat_shown(session);
        if shown.prompts != self.actions_shown.prompts {
            self.dirty = true;
        }
        self.actions_shown = shown;
    }

    /// Marks the session seen once its latest turn is over while the chat
    /// is active in the key window.
    fn mark_seen(&mut self, window: &Window, cx: &mut Context<Self>) {
        let key = window.is_window_active() && window.is_visible();
        let seen = (self.live_ref(cx))
            .and_then(|l| self.mode.seen_turn(key, &l.state.turn, l.state.last_turn));
        if let Some(turn) = seen {
            let session = self.session;
            self.actions
                .update(cx, |a, cx| a.mark_seen(session, turn, cx));
        }
    }

    pub fn session(&self) -> SessionId {
        self.session
    }

    fn hold(hub: &Entity<SyncHub>, topic: Topic, cx: &mut Context<Self>) -> Held {
        let lease = hub.update(cx, |hub, cx| hub.acquire(topic, cx));
        // A prompt the transcript now echoes is reconciled away.
        let observe = cx.subscribe(lease.cell(), |this, _, change, cx| {
            this.remember_open_agent(cx);
            if change
                .appended
                .as_ref()
                .is_some_and(|id| this.reveals.appended(id))
            {
                cx.notify();
            } else {
                this.unreconciled = true;
                this.invalidate(cx);
            }
        });
        Held {
            lease,
            _observe: observe,
        }
    }

    fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        cx.notify();
    }

    /// Opens the main transcript's tool call `item`, and the run it is
    /// in, and scrolls to it.
    pub(super) fn reveal_item(&mut self, item: &chasm_model::ItemId, cx: &mut Context<Self>) {
        let Some(run) = (self.rows.iter()).find(|r| {
            matches!(
                r.key,
                RowKey::Run(ScopeId::Main {}, _) | RowKey::Live(ScopeId::Main {}, _)
            ) && r.members.contains(item)
        }) else {
            return;
        };
        // A live row's call opens in place, on the live row.
        let live = matches!(run.key, RowKey::Live(..));
        let alone = run.members.len() == 1 && !run.held && run.fold.is_none();
        let run_key = run.key.clone();
        let item_key = RowKey::Item(ScopeId::Main {}, item.clone());
        if !live && !self.model.is_open(&run_key) {
            self.toggle(run_key.clone(), cx);
        }
        // So does the row of reads and searches it is among, if any.
        self.model.reveal(item.clone());
        if !alone && !self.model.is_open(&item_key) {
            self.toggle(item_key.clone(), cx);
        }
        self.revealing = Some(if alone || live { run_key } else { item_key });
        self.invalidate(cx);
    }

    /// Opens or closes a row's details.
    fn toggle(&mut self, key: RowKey, cx: &mut Context<Self>) {
        // A card opened again starts where a new one does.
        self.wells.retain(|(k, _), _| *k != key);
        // A row drawn shorter leaves no paragraphs behind to select.
        if let Some(ix) = self.rows.iter().position(|row| row.key == key) {
            self.selection
                .update(cx, |s, _| s.forget_body(ix * 2..ix * 2 + 2));
        }
        self.model.toggle(key);
        self.invalidate(cx);
    }

    /// Opens or closes pasted text `i` of the prompt on row `key`.
    pub(super) fn toggle_pasted(&mut self, key: RowKey, i: usize, cx: &mut Context<Self>) {
        let which = (key.clone(), i);
        self.wells
            .retain(|(k, w), _| !(*k == key && *w == rows::Well::Pasted(i)));
        if self.pasted.remove(&which).is_none() {
            self.pasted.insert(which, None);
        }
        if let Some(ix) = self.rows.iter().position(|row| row.key == key) {
            self.selection
                .update(cx, |s, _| s.forget_body(ix * 2..ix * 2 + 2));
            self.list.remeasure_items(ix..ix + 1);
        }
        // Find searches the pasted texts that are open.
        self.refresh_find(cx);
        cx.notify();
    }

    /// Opens or closes part `part` of row `key`.
    fn toggle_disclosure(&mut self, key: RowKey, part: rows::Disclosure, cx: &mut Context<Self>) {
        let which = (key.clone(), part);
        self.wells
            .retain(|(k, w), _| !(*k == key && *w == part.well()));
        if !self.disclosed.remove(&which) {
            self.disclosed.insert(which);
        }
        if let Some(ix) = self.rows.iter().position(|row| row.key == key) {
            self.selection
                .update(cx, |s, _| s.forget_body(ix * 2..ix * 2 + 2));
            self.list.remeasure_items(ix..ix + 1);
        }
        cx.notify();
    }

    /// Opens subagent `task`'s transcript in the pane beside the lead's,
    /// holding its scope while it shows; the one open before closes and
    /// lets go of its scope. Opening the one open changes nothing. An
    /// agent whose tab was closed gets it back.
    pub fn open_subagent(&mut self, task: chasm_model::TaskId, cx: &mut Context<Self>) {
        self.agent_pane.reopened(&task);
        if self
            .agent_open
            .as_ref()
            .is_some_and(|open| open.task == task)
        {
            return;
        }
        let topic = timeline(self.session, ScopeId::Agent { task: task.clone() });
        let scope = Self::hold_quietly(&self.hub, topic, cx);
        self.agent_pane.opened();
        let last = self.find_subagent(&task, cx);
        self.agent_open = Some(OpenAgent {
            task: task.clone(),
            scope,
            last,
        });
        cx.notify();
    }

    /// Closes the agent pane, letting go of its subagent's scope, and
    /// gives the composer of an active chat focus back.
    pub fn close_subagent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_open.take().is_none() {
            return;
        }
        self.agent_pane.invalidate();
        if self.mode == Mode::Active {
            self.focus_composer(window, cx);
        }
        cx.notify();
    }

    /// The subagent open in the pane.
    pub fn subagent_open(&self) -> Option<&chasm_model::TaskId> {
        self.agent_open.as_ref().map(|open| &open.task)
    }

    /// Holds `topic` for the pane: a change to it projects the pane's
    /// rows anew, not the lead's.
    fn hold_quietly(hub: &Entity<SyncHub>, topic: Topic, cx: &mut Context<Self>) -> Held {
        let lease = hub.update(cx, |hub, cx| hub.acquire(topic, cx));
        let observe = cx.subscribe(lease.cell(), |this, _, _, cx| {
            this.agent_pane.invalidate();
            cx.notify();
        });
        Held {
            lease,
            _observe: observe,
        }
    }

    /// The lease on `scope`: the transcript's, or the agent pane's.
    fn held(&self, scope: &ScopeId) -> Option<&Held> {
        match scope {
            ScopeId::Main {} => Some(&self.main),
            ScopeId::Agent { task } => (self.agent_open.as_ref())
                .filter(|open| open.task == *task)
                .map(|open| &open.scope),
        }
    }

    /// The open subagent's own transcript, as far as it is loaded.
    pub(super) fn agent_scope<'a>(&self, cx: &'a App) -> Option<&'a TimelineView> {
        timeline_view(self.hub.read(cx), &self.agent_open.as_ref()?.scope)
    }

    /// The open subagent as what is in view says now, else as it was last
    /// known.
    pub(super) fn open_agent(&self, cx: &App) -> Option<crate::subagents::Subagent> {
        let open = self.agent_open.as_ref()?;
        self.find_subagent(&open.task, cx)
            .or_else(|| open.last.clone())
    }

    /// Notes what is known of the open subagent now, for when its task
    /// and items are gone from view; called as the live state and the
    /// held timelines change, whether or not the chat draws.
    fn remember_open_agent(&mut self, cx: &App) {
        let Some(task) = self.subagent_open().cloned() else {
            return;
        };
        if let Some(now) = self.find_subagent(&task, cx)
            && let Some(open) = &mut self.agent_open
        {
            // The pane draws an ended agent's open calls as cut off.
            if open.last.as_ref().map(crate::subagents::Subagent::is_live) != Some(now.is_live()) {
                self.agent_pane.invalidate();
            }
            open.last = Some(now);
        }
    }

    /// The main timeline's loaded rows.
    pub(super) fn main_rows<'a>(
        &self,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a chasm_protocol::TimelineRow> {
        (self.view(self.hub.read(cx), &ScopeId::Main {}))
            .into_iter()
            .flat_map(|v| v.rows.values())
    }

    /// The session's subagents, as far as its live state and the loaded
    /// rows tell ([`crate::subagents::subagents`]).
    pub(super) fn session_subagents(&self, cx: &App) -> Vec<crate::subagents::Subagent> {
        let live = self.live_ref(cx).map(|l| &l.state);
        let mut all = crate::subagents::subagents(live, self.main_rows(cx));
        all.iter_mut().for_each(|a| self.own_harness(a, cx));
        all
    }

    /// `agent` as this session's harness tells it: its model named as the
    /// harness names models, with no transcript to open where the harness
    /// keeps none of a subagent's, and starting up until its first step
    /// where the harness reports steps (only once the session's harness is
    /// known).
    fn own_harness(&self, agent: &mut crate::subagents::Subagent, cx: &App) {
        agent.name_model(self.harness(), self.display_models(cx));
        agent.openable &= self.harness().caps().subagent_items;
        let tells_steps = (self.facts.as_ref()).is_some_and(|f| f.harness.tells_steps());
        agent.settle_starting(tells_steps);
    }

    /// Subagent `task` of the session, if anything in view tells of it.
    pub(super) fn find_subagent(
        &self,
        task: &chasm_model::TaskId,
        cx: &App,
    ) -> Option<crate::subagents::Subagent> {
        let live = self.live_ref(cx).map(|l| &l.state);
        let mut agent = crate::subagents::find(live, self.main_rows(cx), task)?;
        self.own_harness(&mut agent, cx);
        Some(agent)
    }

    /// The subagent launch item `item` started, for its card.
    pub(super) fn launched_subagent(
        &self,
        item: &chasm_model::Item,
        cx: &App,
    ) -> Option<crate::subagents::Subagent> {
        let live = self.live_ref(cx).map(|l| &l.state);
        let mut agent = crate::subagents::of_launch(item, live, self.main_rows(cx))?;
        self.own_harness(&mut agent, cx);
        Some(agent)
    }

    /// What the session is doing counting its subagents, for the pane's
    /// header; `None` while no subagent works, when it reads as before.
    pub fn subagent_status(&self, cx: &App) -> Option<crate::subagents::Status> {
        let live = self.live_ref(cx)?;
        let lead = self.lead_name(cx);
        crate::subagents::Crew::of_live(&live.state, &lead, self.harness())
            .named_in(self.harness(), self.display_models(cx))
            .status()
    }

    /// Whether subagent `task` can be stopped from here now: the chat
    /// takes input, chasmd takes actions and no request it can't answer
    /// holds the session, the agent is shown at work, and no stop of it
    /// is on its way.
    pub(super) fn can_stop_subagent(&self, task: &chasm_model::TaskId, cx: &App) -> bool {
        self.stop_subagent_action(task, cx).is_some()
    }

    /// The action that stops subagent `task`, where [`Self::can_stop_subagent`]
    /// holds.
    fn stop_subagent_action(
        &self,
        task: &chasm_model::TaskId,
        cx: &App,
    ) -> Option<chasm_protocol::Action> {
        let live = self.live_ref(cx)?;
        let unsupported =
            (live.state.open_requests.iter()).any(|r| matches!(r.req, Request::Unsupported { .. }));
        let allowed = self.mode == Mode::Active
            && !unsupported
            && self.hub.read(cx).state().can_act()
            && !crate::subagents::stopping(self.actions.read(cx), self.session, task)
            && self.find_subagent(task, cx).is_some_and(|a| a.is_live());
        allowed
            .then(|| crate::subagents::stop_action(self.session, self.harness(), &live.state, task))
            .flatten()
    }

    /// Stops subagent `task`, as its run and task stand when asked, where
    /// [`Self::can_stop_subagent`] allows it.
    pub(super) fn stop_subagent(&mut self, task: &chasm_model::TaskId, cx: &mut Context<Self>) {
        let Some(action) = self.stop_subagent_action(task, cx) else {
            return;
        };
        let actions = self.actions.clone();
        if crate::subagents::dispatch_stop(&actions, self.session, task, action, cx) {
            cx.notify();
        }
    }

    /// The agents dock shows only its header.
    pub(super) fn agents_folded(&self) -> bool {
        self.agents_folded
    }

    pub(super) fn toggle_agents_folded(&mut self, cx: &mut Context<Self>) {
        self.agents_folded = !self.agents_folded;
        cx.notify();
    }

    /// Report item `report` is shown whole.
    pub(super) fn report_expanded(&self, report: &ItemId) -> bool {
        self.reports_expanded.contains(report)
    }

    /// Shows report item `report` whole, or no longer.
    pub(super) fn toggle_report(&mut self, report: &ItemId, cx: &mut Context<Self>) {
        if !self.reports_expanded.remove(report) {
            self.reports_expanded.insert(report.clone());
        }
        let shows = |row: &Row| match &row.key {
            RowKey::Item(_, id) => id == report || row.members.contains(report),
            _ => row.members.contains(report),
        };
        if let Some(ix) = self.rows.iter().position(shows) {
            self.selection
                .update(cx, |s, _| s.forget_body(ix * 2..ix * 2 + 2));
            self.list.remeasure_items(ix..ix + 1);
        }
        cx.notify();
    }

    /// Shows the session forking from reply `at`, or no longer forking.
    pub fn set_forking(&mut self, at: Option<chasm_model::ItemId>, cx: &mut Context<Self>) {
        if self.forking != at {
            self.forking = at;
            cx.notify();
        }
    }

    /// The main conversation's latest reply.
    fn find_latest_reply(&self, cx: &App) -> Option<chasm_model::ItemId> {
        let view = self.view(self.hub.read(cx), &ScopeId::Main {})?;
        (view.rows.values().rev())
            .find(|r| matches!(r.item.body, ItemBody::AssistantText { .. }) && !model::is_blank(r))
            .map(|r| r.item.id.clone())
    }

    fn view<'a>(&self, hub: &'a SyncHub, scope: &ScopeId) -> Option<&'a TimelineView> {
        timeline_view(hub, self.held(scope)?)
    }

    fn apply_patch(&mut self, patch: model::Patch, cx: &mut Context<Self>) {
        let old_len = self.rows.len();
        // Selection keys follow row indexes: rows that move or go take
        // their keys' text with them. The status row holds no text.
        let text_len = match self.rows.last() {
            Some(Row {
                key: RowKey::Status,
                ..
            }) => old_len - 1,
            _ => old_len,
        };
        if patch
            .splices
            .iter()
            .any(|s| s.count < s.old.len() || (s.count != s.old.len() && s.old.end < text_len))
        {
            self.selection.update(cx, |s, cx| s.reset(cx));
        }
        for splice in &patch.splices {
            self.list.splice(splice.old.clone(), splice.count);
        }
        for range in &patch.remeasure {
            // A row drawn again, such as a tool card that turned into a run
            // or a diff that shrank, registers its paragraphs anew.
            self.selection
                .update(cx, |s, _| s.forget_body(range.start * 2..range.end * 2));
            self.list.remeasure_items(range.clone());
        }
    }

    /// Between topic changes only the visible text and final status can
    /// change. Splitting overwrites the first row's version and preserves
    /// all its structural metadata, including the enclosing scope's depth.
    fn advance_replies(&mut self, candidates: Vec<usize>, cx: &mut Context<Self>) {
        let mut earliest = None;
        for start in candidates {
            let Some(
                first @ Row {
                    key: RowKey::Item(scope, id),
                    ..
                },
            ) = self.rows.get(start)
            else {
                self.dirty = true;
                return;
            };
            let row = self
                .view(self.hub.read(cx), scope)
                .and_then(|view| view.get(id));
            let Some(reply) = row.and_then(|row| Reply::new(row, &self.outputs)) else {
                self.dirty = true;
                return;
            };
            let before = self.reveals.shown(id, reply.text, reply.status);
            let shown = self
                .reveals
                .observe(id, reply.text, reply.status, self.frame_at);
            if before.text.len() == shown.text.len() && before.status == shown.status {
                continue;
            }
            earliest = Some(start);
            #[cfg(test)]
            {
                self.reply_projections += 1;
            }
            let parts = model::split([first.clone()], |_, _, _| {
                reply.versions(&mut self.markdown, Some(&mut self.reveals), &shown)
            });
            let mut end = start + 1;
            while matches!(self.rows.get(end).map(|r| &r.key), Some(RowKey::Part(..))) {
                end += 1;
            }
            self.apply_patch(
                model::Patch::reply(start, &self.rows[start..end], &parts),
                cx,
            );
            let delta = parts.len() as isize - (end - start) as isize;
            self.rows.splice(start..end, parts);
            if delta != 0 {
                self.reveals.shift_after(start, delta);
                for ix in self
                    .minimap
                    .prompts
                    .iter_mut()
                    .rev()
                    .take_while(|ix| **ix > start)
                {
                    *ix = ix.checked_add_signed(delta).unwrap();
                }
            }
        }
        if let Some(start) = earliest {
            self.refresh_find_from(start, cx);
        }
    }

    /// Brings the rows and the list up to date with the topics.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut rows = self.project_rows(cx);
        // The pane syncs before the live tails, which serve its rows too.
        self.sync_subagent_pane(cx);
        self.sync_async_questions(&mut rows, cx);
        self.sync_live_tails(cx);

        // A reader at the main scope's "earlier messages" row keeps the
        // content below it where it is once the page arrives above it.
        let top = self.list.logical_scroll_top();
        // A jump to an earlier prompt places the list itself.
        let below_older = match self.rows.get(top.item_ix) {
            _ if self.jumping() => None,
            Some(Row {
                key: RowKey::Older(_),
                ..
            }) if !self.list.is_following_tail() => self.rows.get(top.item_ix + 1).map(|r| {
                let shown = self
                    .list
                    .bounds_for_item(top.item_ix)
                    .map_or(px(0.), |b| b.size.height - top.offset_in_item);
                (r.key.clone(), shown)
            }),
            _ => None,
        };
        let patch = diff(&self.rows, &rows);
        self.apply_patch(patch, cx);
        if let Some((key, shown)) = below_older
            && let Some(ix) = rows.iter().position(|r| r.key == key)
            && ix > 0
            && !matches!(rows[ix - 1].key, RowKey::Older(_))
        {
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
            // The rows above are measured by this frame's layout; the
            // next frame moves back down by the part of the "earlier
            // messages" row that was in view.
            if shown > px(0.) {
                cx.on_next_frame(window, move |this, _, cx| {
                    this.list.scroll_by(-shown);
                    cx.notify();
                });
            }
        }
        self.rows = rows;
        // A reply that stops or starts being the latest gains or loses
        // the height of its actions.
        let latest = self.find_latest_reply(cx);
        if latest != self.latest_reply {
            let was = std::mem::replace(&mut self.latest_reply, latest);
            let changed: Vec<usize> = (self.rows.iter().enumerate())
                .filter(|(_, r)| match &r.key {
                    RowKey::Item(ScopeId::Main {}, id) | RowKey::Part(ScopeId::Main {}, id, _) => {
                        Some(id) == was.as_ref() || Some(id) == self.latest_reply.as_ref()
                    }
                    _ => false,
                })
                .map(|(ix, _)| ix)
                .collect();
            for ix in changed {
                self.selection
                    .update(cx, |s, _| s.forget_body(ix * 2..ix * 2 + 2));
                self.list.remeasure_items(ix..ix + 1);
            }
        }
        // Wells go with their cards: a collapsed run or subagent takes its
        // calls' cards, and their scroll positions, with it.
        // A live row's card is its call's.
        let all_rows = || self.rows.iter().chain(self.agent_pane.rows());
        let cards: Vec<RowKey> = all_rows()
            .filter_map(|r| match &r.key {
                RowKey::Live(scope, _) => {
                    (r.members.first()).map(|id| RowKey::Item(scope.clone(), id.clone()))
                }
                _ => None,
            })
            .collect();
        let open: HashSet<&RowKey> = (all_rows().map(|r| &r.key))
            .chain(&cards)
            .filter(|k| self.model.is_open(k) || matches!(k, RowKey::Files(_)))
            .collect();
        // A skill's instructions open on their own, in a row that may not.
        let shown: HashSet<&RowKey> = all_rows().map(|r| &r.key).collect();
        // A prompt that comes back keeps its chip open and can read it again.
        for ((key, _), preview) in &mut self.pasted {
            if !shown.contains(key) {
                *preview = None;
            }
        }
        self.wells.retain(|(k, w), _| match w {
            rows::Well::Pasted(i) => self.pasted.contains_key(&(k.clone(), *i)),
            rows::Well::Instructions => shown.contains(k),
            rows::Well::Layout(image) => self
                .disclosed
                .contains(&(k.clone(), rows::Disclosure::Layout(*image))),
            rows::Well::Callouts(image) => self
                .disclosed
                .contains(&(k.clone(), rows::Disclosure::Callouts(*image))),
            _ => open.contains(k),
        });
        // Outputs go with their calls, drawn on their own rows or as a run's
        // members: a lone call is a run of one.
        let items: HashSet<&chasm_model::ItemId> = all_rows()
            .flat_map(|r| match &r.key {
                RowKey::Item(_, id) => std::slice::from_ref(id),
                RowKey::Run(..) | RowKey::Explored(..) | RowKey::Live(..) => r.members.as_slice(),
                _ => &[],
            })
            .collect();
        self.outputs.retain(|id| items.contains(id));
        if let Some(key) = self.revealing.take()
            && let Some(ix) = self.rows.iter().position(|r| r.key == key)
        {
            self.scroll_to_prompt(ix);
        }
        let prompts = self.prompt_rows(cx);
        self.list_earlier(cx);
        self.minimap.set_prompts(prompts);
        self.refresh_rewind(cx);
        self.resume_jump(window, cx);
        self.resume_turn(cx);
        self.refresh_find(cx);
        // A first match in a new page or live edit can open a run
        // during render. Its calls need another projection to appear.
        if self.dirty {
            window.request_animation_frame();
        }
    }

    /// The rows of the lead's transcript to show. An open subagent's own
    /// transcript is held by [`Self::open_subagent`] for the pane.
    fn project_rows(&mut self, cx: &mut Context<Self>) -> Vec<Row> {
        let running = match self.live_ref(cx).map(|l| &l.state.turn) {
            Some(chasm_model::TurnState::Running { turn, .. }) => Some(*turn),
            _ => None,
        };
        self.model.set_running(running);
        let harness = self.harness();
        let skills = self
            .prompt_commands(cx)
            .filter(|c| {
                c.kind == chasm_model::CommandKind::Skill || completion::CHASM_SKILLS.contains(c)
            })
            .map(|c| c.invocation(harness))
            .collect();
        self.model.set_skills(skills);
        let tail = self.tail(cx);
        let hub = self.hub.clone();
        let hub_ref = hub.read(cx);
        let main = timeline_view(hub_ref, &self.main);
        let mut rows = self.model.project(main, &tail);
        if let Some(live) = self.live_ref(cx) {
            for (id, at, text) in &live.ci_notices {
                let index = rows
                    .iter()
                    .position(|row| match &row.key {
                        RowKey::Item(ScopeId::Main {}, item)
                        | RowKey::Run(ScopeId::Main {}, item) => main
                            .and_then(|m| m.get(item))
                            .is_some_and(|r| r.item.at_ms > *at),
                        RowKey::Status => true,
                        _ => false,
                    })
                    .unwrap_or(rows.len());
                rows.insert(index, model::ci_notice(*id, text.clone()));
            }
        }
        let rows = self.with_subagents(rows, cx);
        self.split_text(rows, cx)
    }

    /// `rows` with each native subagent's card versioned by what it shows
    /// from beyond its item too: where its agent is, and whether it opens.
    fn with_subagents(&self, mut rows: Vec<Row>, cx: &App) -> Vec<Row> {
        let hub = self.hub.read(cx);
        // Joined once for every card, and only if there is one.
        let mut agents: Option<Vec<crate::subagents::Subagent>> = None;
        for row in &mut rows {
            let RowKey::Item(scope, id) = &row.key else {
                continue;
            };
            let Some(item) = self.view(hub, scope).and_then(|v| v.get(id)) else {
                continue;
            };
            let is_card: Box<dyn Fn(&crate::subagents::Subagent) -> bool> = match &item.item.body {
                ItemBody::Subagent { .. } => Box::new(|a| a.launch.as_ref() == Some(&item.item.id)),
                ItemBody::SubagentReport { task, .. } => {
                    row.ver = model::rehash(row.ver, self.report_shape(item));
                    Box::new(|a| a.task.as_ref() == Some(task))
                }
                _ => continue,
            };
            let agents = agents.get_or_insert_with(|| self.session_subagents(cx));
            let agent = agents.iter().find(|a| is_card(a));
            if let Some(agent) = agent {
                row.ver = model::rehash(
                    row.ver,
                    (
                        agent.phase,
                        agent.openable,
                        agent.step_count(),
                        &agent.title,
                    ),
                );
            }
        }
        rows
    }

    /// What decides, besides `Live`, whether a prompt goes out now.
    fn gate(&self) -> Gate {
        Gate {
            held: self.setup_row().is_some(),
            asking_holds: !self.harness().prompts_while_asking(),
        }
    }

    /// What ends the main transcript: the prompts on their way that it
    /// doesn't have yet, which it keeps in [`Self::sent`] to draw, and
    /// what the latest turn does or did.
    fn tail(&mut self, cx: &Context<Self>) -> Tail {
        let Some(live) = self.live_ref(cx) else {
            self.sent.clear();
            self.status = None;
            return Tail::default();
        };
        let sent: Vec<Pending> = (self.actions.read(cx).prompts)
            .transcript(self.session, live, self.gate())
            .into_iter()
            .cloned()
            .collect();
        let mut status = model::status(&live.state, sent.first().map(|p| p.sent_ms));
        // Context commands and queued goals have notices of their own.
        let harness = self.harness();
        let sent: Vec<Pending> = (sent.into_iter())
            .filter(|p| {
                harness.context_command(&p.text).is_none()
                    && !(harness.caps().goals && goal::send_label(&p.text).is_some())
            })
            .collect();
        let quiet = (live.state.last_turn)
            .zip(self.view(self.hub.read(cx), &ScopeId::Main {}))
            .is_some_and(|(turn, view)| model::context_only(view, turn));
        if quiet && sent.is_empty() {
            status = None;
        }
        let prompts = sent
            .iter()
            .map(|p| {
                let mut h = DefaultHasher::new();
                p.text.hash(&mut h);
                for a in &p.attachments {
                    a.label().hash(&mut h);
                }
                (ItemId::for_action(p.id), h.finish())
            })
            .collect();
        // A prompt that went out a moment ago, not one already on its way
        // when the view opened.
        let now_ms = crate::sidebar::now_ms();
        for p in &sent {
            if now_ms.saturating_sub(p.sent_ms) < LANDING_FRESH_MS {
                self.landing
                    .entry(ItemId::for_action(p.id))
                    .or_insert_with(std::time::Instant::now);
            }
        }
        // Entries outlive the freshness window, or a prompt still on its
        // way would land again.
        self.landing
            .retain(|_, at| at.elapsed().as_millis() < 2 * LANDING_FRESH_MS as u128);
        self.sent = sent;
        self.status = status;
        Tail { prompts, status }
    }

    /// `rows` with each reply's text cut into a row per part, so a delta
    /// to a streaming reply lays out only its last part.
    fn split_text(&mut self, rows: Vec<Row>, cx: &mut Context<Self>) -> Vec<Row> {
        let hub = self.hub.read(cx);
        let (main, markdown, reveals, outputs) = (
            &self.main,
            &mut self.markdown,
            &mut self.reveals,
            &self.outputs,
        );
        let now = self.frame_at;
        #[cfg(test)]
        {
            self.full_projections += 1;
        }
        markdown.begin_projection();
        // Replies read whole that have changed since, as one streaming does
        // when it completes.
        let mut stale = Vec::new();
        let rows = model::split(rows, |ix, scope, id| {
            let row = match scope {
                ScopeId::Main {} => timeline_view(hub, main).and_then(|view| view.get(id)),
                ScopeId::Agent { .. } => None,
            };
            let Some(row) = row else { return Vec::new() };
            let Some(reply) = Reply::new(row, outputs) else {
                return Vec::new();
            };
            if let Some(total) = row.text_total
                && outputs.stale_text(id, &output::whole_text(total))
            {
                stale.push((id.clone(), output::whole_text(total)));
            }
            let shown = reveals.observe(id, reply.text, reply.status, now);
            reveals.record_row(id, ix);
            #[cfg(test)]
            {
                self.reply_projections += 1;
            }
            reply.versions(markdown, Some(&mut *reveals), &shown)
        });
        markdown.end_projection();
        reveals.end_projection();
        for (id, whole) in stale {
            self.load_output(id, whole, cx);
        }
        rows
    }

    /// Asks for the page above a scope's shown rows.
    fn load_older(&mut self, scope: &ScopeId, cx: &mut Context<Self>) {
        if let Some(held) = self.held(scope) {
            self.hub.update(cx, |hub, _| hub.load_older(&held.lease));
        }
    }

    /// Asks for the main scope's page above its shown rows if the row
    /// standing for it is in view.
    fn load_older_in_view(&mut self, cx: &mut Context<Self>) {
        let Some(Row {
            key: RowKey::Older(ScopeId::Main {}),
            ..
        }) = self.rows.first()
        else {
            return;
        };
        // All rows fit, so the first is in view, wherever the list's
        // scroll top says it is.
        let fits = self.list.max_offset_for_scrollbar().y <= px(0.);
        let in_view = self.list.item_is_above_viewport(0) == Some(false)
            && self.list.item_is_below_viewport(0) == Some(false);
        if fits || in_view {
            self.load_older(&ScopeId::Main {}, cx);
        }
    }
}

/// The transcript's rows in view, from where the list painted them.
#[derive(Default)]
struct Shown {
    new_above: Cell<bool>,
    /// The first and last rows in view.
    rows: Cell<Option<(usize, usize)>>,
    /// The rows painted so far this frame, and where.
    painted: std::cell::RefCell<Vec<(usize, gpui::Bounds<gpui::Pixels>)>>,
}

impl Shown {
    /// Takes this frame's painted rows as those in view of `viewport`.
    /// Whether they changed.
    fn settle(
        &self,
        viewport: gpui::Bounds<gpui::Pixels>,
        new: Option<usize>,
        height: gpui::Pixels,
    ) -> bool {
        let mut painted = self.painted.borrow_mut();
        let above = new.is_some_and(|ix| {
            painted
                .iter()
                .any(|(i, b)| *i == ix && b.top() + height <= viewport.top())
        });
        let rows = painted
            .drain(..)
            .filter(|(_, b)| b.bottom() > viewport.top() && b.top() < viewport.bottom())
            .fold(None, |acc: Option<(usize, usize)>, (ix, _)| {
                Some(acc.map_or((ix, ix), |(a, b)| (a.min(ix), b.max(ix))))
            });
        let above = above || new.zip(rows).is_some_and(|(ix, (first, _))| ix < first);
        (self.rows.replace(rows) != rows) | (self.new_above.replace(above) != above)
    }
}

impl ChatView {
    /// Row `ix`'s element, noting when it is painted in view.
    fn noting_shown(&self, ix: usize, row: gpui::AnyElement) -> gpui::AnyElement {
        let shown = self.shown.clone();
        div()
            .w_full()
            .relative()
            .child(row)
            .child(
                gpui::canvas(
                    move |bounds, _, _| shown.painted.borrow_mut().push((ix, bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    /// The first and last rows in view, as last painted.
    pub(super) fn rows_in_view(&self) -> Option<(usize, usize)> {
        self.shown
            .rows
            .get()
            .filter(|&(_, last)| last < self.rows.len())
    }

    /// Laid out after the transcript's rows, so it sees where this frame
    /// placed the match find asked to scroll to: it centers that match,
    /// or scrolls to its row while the row isn't laid out.
    fn reveal_canvas(&self, cx: &Context<Self>) -> impl IntoElement {
        let selection = self.selection.clone();
        let list = self.list.clone();
        let reveal = self.reveal.clone();
        let reveal_well = self.reveal_well.clone();
        let shown = self.shown.clone();
        let view = cx.entity_id();
        let new = self.away.row;
        gpui::canvas(
            move |_, window, cx| {
                // The minimap lights the turns in view.
                if shown.settle(
                    list.viewport_bounds(),
                    new,
                    style::height::H24.to_pixels(window.rem_size()),
                ) {
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
                let Some((serial, pos, rect)) = selection.read(cx).found_reveal() else {
                    return;
                };
                let (done, tries) = reveal.get();
                if serial == done {
                    return;
                }
                let viewport = list.viewport_bounds();
                match rect {
                    // A match outside the view of the well it is in is
                    // scrolled into it first, and placed anew next frame.
                    Some(rect)
                        if let Some(well) = reveal_well.borrow_mut().take()
                            && let bounds = well.bounds()
                            && !bounds.is_empty()
                            && (rect.top() < bounds.top() || rect.bottom() > bounds.bottom()) =>
                    {
                        let offset = well.offset();
                        let y = (offset.y - (rect.center().y - bounds.center().y))
                            .clamp(-well.max_offset().y, px(0.));
                        well.set_offset(gpui::point(offset.x, y));
                        window.on_next_frame(move |_, cx| cx.notify(view));
                    }
                    Some(rect) => {
                        // Clear of the find bar above and the fade below.
                        // A jump to the match's row centers it too.
                        let shown = tries == 0
                            && rect.top() > viewport.top() + px(56.)
                            && rect.bottom() < viewport.bottom() - px(48.);
                        if !shown {
                            list.scroll_by(rect.center().y - viewport.center().y);
                            window.on_next_frame(move |_, cx| cx.notify(view));
                        }
                        reveal.set((serial, 0));
                    }
                    None if tries < 3 => {
                        list.scroll_to(ListOffset {
                            item_ix: pos.key.0 / 2,
                            offset_in_item: px(0.),
                        });
                        reveal.set((done, tries + 1));
                        window.on_next_frame(move |_, cx| cx.notify(view));
                    }
                    None => reveal.set((serial, 0)),
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }
}

/// The timeline `held` has in `hub`, as far as it is loaded.
fn timeline_view<'a>(hub: &'a SyncHub, held: &Held) -> Option<&'a TimelineView> {
    match hub.view(&held.lease)? {
        (View::Timeline(view), _) => Some(view),
        _ => None,
    }
}

pub(crate) fn timeline(session: SessionId, scope: ScopeId) -> Topic {
    Topic::Timeline {
        session,
        scope,
        tail: TAIL,
    }
}

impl ChatView {
    pub(crate) fn set_checkout_missing(&mut self, missing: bool, cx: &mut Context<Self>) {
        if self.checkout_missing != missing {
            self.checkout_missing = missing;
            cx.notify();
        }
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        tests::RENDERS.with_borrow_mut(|r| *r.entry(cx.entity_id()).or_default() += 1);
        self.room = chasm_ui::menu::room(window);
        // A toast's Undo asked for the markup back without a window.
        self.reopen_discarded(window, cx);
        self.take_picked(window, cx);
        // A mentioned path found to exist or not since its chip was made.
        if self.completing.kinds_epoch != file_mention::kinds_epoch(cx) {
            self.paint_mentions(cx);
        }
        // Prompts the transcript took over leave before the rows are
        // projected, in the same frame.
        let gate = self.gate();
        if gate != self.gate_shown {
            self.gate_shown = gate;
            self.dirty = true;
            self.unreconciled = true;
        }
        self.reconcile(window, cx);
        let settled = attachments::texts_settled(cx);
        if self
            .find
            .as_ref()
            .is_some_and(|f| f.texts_settled != settled)
        {
            if let Some(find) = &mut self.find {
                find.texts_settled = settled;
            }
            self.refresh_find(cx);
        }
        self.mark_seen(window, cx);
        self.sync_answering(cx);
        if !self.async_states.is_empty() {
            let focused = self
                .async_answers
                .iter()
                .find(|(_, e)| e.focus_handle(cx).is_focused(window))
                .map(|(id, _)| id.clone());
            let shown = (dock::typing(window), focused);
            if shown != self.async_shown {
                self.async_shown = shown;
                self.dirty = true;
            }
        }
        let now = Instant::now();
        #[cfg(test)]
        let now = self.reveal_clock.unwrap_or(now);
        let candidates = self.reveals.tick(now, now - self.frame_at);
        self.frame_at = now;
        #[cfg(test)]
        if self.reveals.force_full && !candidates.is_empty() {
            self.dirty = true;
        }
        let changed = self.dirty || !candidates.is_empty();
        if !self.dirty {
            self.advance_replies(candidates, cx);
        }
        if self.dirty {
            self.dirty = false;
            self.sync(window, cx);
        } else if self.agent_pane.is_dirty() {
            self.sync_subagent_pane(cx);
            self.sync_live_tails(cx);
        }
        self.update_new(window, changed, cx);
        // Sync can wake a stalled reply or remove the last animation.
        if self.reveals.needs_frame(now) {
            window.request_animation_frame();
        }
        let zoom = chasm_ui::theme::zoom(cx);
        let mono = style::code_mono();
        let metrics_changed = zoom != self.zoom || mono != self.mono;
        let colors_changed = self.color_revision.changed(cx);
        self.zoom = zoom;
        self.mono = mono;
        if colors_changed {
            style::refresh_found_colors(&self.selection, cx);
            if let Some(output) = self.output_view.as_ref() {
                output.refresh_found_colors(cx);
            }
            self.paint_mentions(cx);
        }
        if self.style_links(metrics_changed || colors_changed, cx) && metrics_changed {
            self.list.remeasure();
            self.remeasure_pane();
        }
        // Before the rows: a call that is gone closes its view, which the
        // wells under it go by.
        let output_view = self.render_output(window, cx);
        let pasted_view = self.render_pasted(window, cx);
        self.keep_draft_texts(cx);
        self.sync_rewinding(window, cx);
        let end = style::r(32.);
        self.settle_pill(cx);
        // The transcript's width as last laid out, which the rows' tables
        // fit; where this layout changes it, they are drawn again.
        let pane = self.list.viewport_bounds().size.width;
        let room = Self::table_room(pane, window);
        let resized = {
            let (list, me) = (self.list.clone(), cx.entity_id());
            gpui::canvas(
                move |_, _, cx| {
                    if list.viewport_bounds().size.width != pane {
                        cx.notify(me);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0()
        };
        let transcript = ListBounce::new(
            "transcript-bounce",
            self.bounce.clone(),
            self.list.clone(),
            list(
                self.list.clone(),
                cx.processor(move |this, ix: usize, window, cx| {
                    this.tables.set_room(room);
                    let row = this.render_row(ix, window, cx);
                    let row = this.linkable_row(ix, row, cx);
                    let row = this.rewinding_row(ix, row);
                    this.noting_shown(ix, row)
                }),
            )
            .size_full()
            .pb(end),
        )
        .padding(end.to_pixels(window.rem_size()));
        // The transcript fades out above the composer instead of being cut
        // by it (`.composer::before`).
        let fade_background = gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(style::alpha(style::bg(), 0.), 0.),
            gpui::linear_color_stop(style::bg(), 1.),
        );
        let fade = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(FADE)
            .bg(fade_background);
        let (quote_canvas, quote_button) = self.render_quote(cx);
        let quote_menu = self.render_quote_menu(cx);
        let link_menu = self.render_link_menu(cx);
        let opacity = self.opacity(cx);
        // A session that never ran says where it runs instead.
        let body = match self.blank_caption(cx) {
            Some(caption) => div().size_full().opacity(opacity).child(caption),
            None => div()
                .size_full()
                .relative()
                .child(
                    crate::icons::ink_frame(
                        opacity,
                        selectable::area(&self.selection, cx)
                            .size_full()
                            .on_mouse_down(MouseButton::Right, cx.listener(Self::quote_menu_at))
                            .children(self.rewinding_backdrop())
                            .child(transcript)
                            .child(self.reveal_canvas(cx))
                            .child(resized)
                            .child(quote_canvas),
                    )
                    .fade_bottom(FADE, fade_background),
                )
                .child(fade)
                // Mount the shadow with the loaded list so a pending row
                // can't consume its first paint. The composer shades the bottom.
                .children(timeline_view(self.hub.read(cx), &self.main).map(|_| {
                    chasm_ui::scroll_edges::scroll_edges(&self.list)
                        .id("chat-mod-edges")
                        .top_only()
                        .bounced(&self.bounce)
                        .skip_initial_fade()
                }))
                .children(self.jump_pill(cx))
                .children(self.new_pill(cx))
                .children(quote_button)
                .children(quote_menu)
                .children(link_menu)
                // The rewind dock's timeline stands for it meanwhile.
                .children(
                    (!self.rewinding())
                        .then(|| self.render_minimap(window, cx))
                        .flatten(),
                )
                .children(self.render_find(window, cx))
                .children(self.render_viewer(window, cx))
                .children(self.render_markup())
                .children(output_view),
        };
        // It fills the place its host gives it as a cached view.
        let pane = div()
            .size_full()
            .flex()
            .flex_col()
            .key_context(find::CHAT_CONTEXT)
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::open_location_menu))
            .on_action(cx.listener(Self::open_base_menu))
            .children(
                self.unavailable_banner(cx)
                    .or_else(|| self.other_account_banner()),
            )
            .child(div().flex_1().min_h_0().child(body))
            .children(pasted_view)
            .children(self.provider_wait_line(cx))
            .children(self.setup_card(cx));
        // Of no height, right above the composer.
        let edge = crate::shell::edge(self.composer_edge.clone());
        let show_composer = !self.checkout_missing || self.answering.is_some();
        let rewind_dock = self.rewind_dock();
        let pane = match (self.mode, rewind_dock) {
            // The rewind dock has the keys, and stands where the dock and
            // the composer do.
            (Mode::Active, Some(rewind)) => pane.child(edge).child(rewind),
            (Mode::Active, None) => pane
                // The open image viewer's keys are its own, as the output
                // view's are: none reach the transcript, the dock's
                // questions or the rewind under it.
                .when(!self.overlaid(), |pane| {
                    pane.capture_key_down(cx.listener(Self::pick_key))
                        .capture_key_down(cx.listener(Self::quote_key))
                        .on_key_down(cx.listener(Self::transcript_key))
                        .on_key_down(cx.listener(Self::rewind_key))
                })
                .children(self.dock(window, cx))
                .child(edge)
                .when(show_composer, |pane| pane.child(self.composer(window, cx))),
            // Shown as it was, but nothing under the overlay takes a click.
            (Mode::Suspended, rewind) => {
                let foot = div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .capture_any_mouse_down(|_, _, cx| cx.stop_propagation());
                pane.child(match rewind {
                    Some(rewind) => foot.child(edge).child(rewind),
                    None => foot
                        .children(self.dock(window, cx))
                        .child(edge)
                        .when(show_composer, |pane| pane.child(self.composer(window, cx))),
                })
            }
            // What runs in the session shows whichever pane has focus, so
            // focus moving to another pane moves nothing in this one.
            (Mode::ReadOnly, _) => pane
                .children(self.dock(window, cx))
                .child(edge)
                .when(show_composer, |pane| {
                    pane.child(self.composer_preview(window, cx))
                }),
        };
        // The open subagent's pane beside the lead's conversation.
        let pane = self.with_subagent_pane(pane.into_any_element(), window, cx);
        // Files dropped anywhere on the chat go into the composer.
        if !cx.has_active_drag() {
            (self.drop_over, self.drop_over_host) = (false, false);
        }
        let pane = match self.takes_drops() {
            true => div()
                .size_full()
                .on_drag_move(cx.listener(
                    |this, event: &gpui::DragMoveEvent<ExternalPaths>, _, cx| {
                        let over = event.bounds.contains(&event.event.position);
                        if over != this.drop_over {
                            this.drop_over = over;
                            cx.notify();
                        }
                    },
                ))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.drop_files(paths, window, cx)
                }))
                .child(pane)
                .into_any_element(),
            false => pane,
        };
        // Read-only, a click anywhere, the agent pane's too, asks for focus
        // and goes on to what it hit.
        let pane = match self.mode {
            Mode::ReadOnly => div()
                .size_full()
                .capture_any_mouse_down(cx.listener(|_, event: &MouseDownEvent, _, cx| {
                    if event.button == MouseButton::Left {
                        cx.emit(FocusRequested);
                    }
                }))
                .child(pane)
                .into_any_element(),
            _ => pane,
        };
        // A cached chat keeps its ink while its host draws again without
        // it, and its own drawing leaves its host's ink alone.
        spin_scope(cx.entity_id(), pane)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::{Cell, RefCell};
    use std::time::Instant;

    use gpui::{
        EntityId, EntityInputHandler, FocusHandle, StyleRefinement, TestAppContext,
        VisualTestContext,
    };

    use super::*;
    use crate::actions::draft::SAVE_DELAY;

    thread_local! {
        /// How many times each chat rendered on this thread.
        pub static RENDERS: RefCell<HashMap<EntityId, usize>> = RefCell::default();
    }

    /// How many times `chat` rendered.
    pub fn renders(chat: &Entity<ChatView>) -> usize {
        RENDERS.with_borrow(|r| r.get(&chat.entity_id()).copied().unwrap_or(0))
    }

    /// Two chats side by side under a host holding focus, as a split
    /// would mount them.
    pub(super) struct Host {
        pub(super) focus: FocusHandle,
        pub(super) left: Entity<ChatView>,
        right: Entity<ChatView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .child(self.left.clone())
                .child(self.right.clone())
        }
    }

    pub(super) fn session(n: u8) -> SessionId {
        format!("{:026}", n).parse().unwrap()
    }

    pub(super) fn mount(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            composer::init(cx);
            find::init(cx);
            viewer::init(cx);
            markup::init(cx);
            output_view::init(cx);
            rewind::init(cx);
            minimap::init(cx);
            SyncHub::init_offline(cx);
            Actions::init(cx);
        });
        cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let left = cx.new(|cx| ChatView::new(session(1), Mode::Active, window, cx));
            let right = cx.new(|cx| ChatView::new(session(2), Mode::ReadOnly, window, cx));
            assert!(focus.is_focused(window), "a new chat took focus");
            Host { focus, left, right }
        })
    }

    #[gpui::test]
    fn an_unselected_panes_chat_recedes_to_the_configured_opacity(cx: &mut TestAppContext) {
        let (host, cx) = mount(cx);
        let (left, right) = cx.update(|_, cx| {
            let host = host.read(cx);
            (host.left.clone(), host.right.clone())
        });
        let opacity = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, cx| chat.opacity(cx))
        };
        assert_eq!(opacity(&left, cx), 1.);
        assert_eq!(opacity(&right, cx), 0.62);
        cx.update(|_, cx| cx.set_global(crate::style::InactivePaneOpacity(1.)));
        assert_eq!(opacity(&right, cx), 1.);
        cx.update(|_, cx| cx.set_global(crate::style::InactivePaneOpacity(0.3)));
        assert_eq!(opacity(&right, cx), 0.3);
        assert_eq!(opacity(&left, cx), 1.);
    }

    #[gpui::test]
    fn a_new_model_name_is_told_once(cx: &mut TestAppContext) {
        let (host, cx) = mount(cx);
        let chat = cx.update(|_, cx| host.read(cx).left.clone());
        let told = Rc::new(std::cell::Cell::new(0));
        let _sub = cx.update(|_, cx| {
            let told = told.clone();
            cx.subscribe(&chat, move |_, _: &ModelChanged, _| {
                told.set(told.get() + 1)
            })
        });
        let choose = |model: &str, cx: &mut VisualTestContext| {
            chat.update(cx, |chat, cx| {
                chat.facts = Some(Facts {
                    harness: chasm_model::Harness::Claude,
                    approvals: chasm_model::ApprovalMode::default(),
                    run_approvals: None,
                    model: Some(model.into()),
                    mode: None,
                    effort: None,
                    defaults: Default::default(),
                    recall: Vec::new(),
                    blank: false,
                    side_chat_of: None,
                    harnesses: Vec::new(),
                    other_account: None,
                    last_harness: None,
                    project: None,
                    project_name: None,
                    worktree: None,
                    place: None,
                    cwd: String::new(),
                    worktrees: Vec::new(),
                    setup: None,
                });
                chat.tell_model(cx);
            })
        };
        choose("claude-opus-5-5", cx);
        assert_eq!(told.get(), 1);
        assert_eq!(
            cx.update(|_, cx| chat.read(cx).model_name(cx)).as_deref(),
            Some("Opus 5.5")
        );
        // The same name again tells nothing.
        choose("claude-opus-5-5", cx);
        assert_eq!(told.get(), 1);
        choose("claude-haiku-5-5", cx);
        assert_eq!(told.get(), 2);
    }

    #[gpui::test]
    fn construction_leaves_focus_where_it_is(cx: &mut TestAppContext) {
        let (host, cx) = mount(cx);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let host = host.read(cx);
            assert!(host.focus.is_focused(window));
            assert!(host.left.read(cx).composer_focus(cx).is_some());
            assert!(host.right.read(cx).composer_focus(cx).is_none());
        });
    }

    #[gpui::test]
    fn leaving_active_saves_the_draft_now(cx: &mut TestAppContext) {
        let (host, cx) = mount(cx);
        let (left, right) = cx.update(|_, cx| {
            let host = host.read(cx);
            (host.left.clone(), host.right.clone())
        });
        let due = |cx: &mut VisualTestContext, s: SessionId| {
            cx.update(|_, cx| Actions::global(cx).read(cx).draft(s).and_then(|d| d.due()))
        };
        // Not saved early: due a full delay after the edits, however long
        // the test takes to get here.
        let later = Instant::now() + SAVE_DELAY;
        cx.update(|_, cx| {
            Actions::global(cx).update(cx, |a, cx| {
                // chasmd's drafts, which edits are saved against.
                let empty = chasm_protocol::Draft {
                    attachments: Vec::new(),
                    rev: chasm_protocol::DraftRev(1),
                    text: String::new(),
                };
                a.live_draft(session(1), &empty, cx);
                a.live_draft(session(2), &empty, cx);
                a.edited(session(1), "left draft", cx);
                a.edited(session(2), "right draft", cx);
            })
        });
        assert!(due(cx, session(1)).is_some_and(|d| d >= later));

        // Passive changes save nothing early.
        right.update(cx, |chat, cx| chat.set_mode(Mode::Suspended, cx));
        right.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
        assert!(due(cx, session(2)).is_some_and(|d| d >= later));

        // Switching which chat is active saves the one left behind.
        left.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
        right.update(cx, |chat, cx| chat.set_mode(Mode::Active, cx));
        assert!(due(cx, session(1)).is_some_and(|d| d <= Instant::now()));
        assert!(due(cx, session(2)).is_some_and(|d| d >= later));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                host.read(cx).focus.is_focused(window),
                "a mode change moved focus"
            );
            assert!(left.read(cx).composer_focus(cx).is_none());
            assert!(right.read(cx).composer_focus(cx).is_some());
            assert!(left.read(cx).editor.read(cx).is_read_only());
            assert!(!right.read(cx).editor.read(cx).is_read_only());
            // Both drafts are kept.
            let actions = Actions::global(cx);
            let actions = actions.read(cx);
            assert_eq!(actions.draft(session(1)).unwrap().text(), "left draft");
            assert_eq!(actions.draft(session(2)).unwrap().text(), "right draft");
        });
    }

    #[gpui::test]
    fn closing_an_active_chat_saves_its_draft_now(cx: &mut TestAppContext) {
        let (_host, cx) = mount(cx);
        let later = Instant::now() + SAVE_DELAY;
        let chat = cx.update(|window, cx| {
            Actions::global(cx).update(cx, |a, cx| {
                let empty = chasm_protocol::Draft {
                    attachments: Vec::new(),
                    rev: chasm_protocol::DraftRev(1),
                    text: String::new(),
                };
                a.live_draft(session(3), &empty, cx);
                a.edited(session(3), "typed then closed", cx);
            });
            cx.new(|cx| ChatView::new(session(3), Mode::Active, window, cx))
        });
        let due = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                Actions::global(cx)
                    .read(cx)
                    .draft(session(3))
                    .and_then(|d| d.due())
            })
        };
        assert!(due(cx).is_some_and(|d| d >= later));
        // The host lets go of the active chat without changing its mode.
        drop(chat);
        // Dropped entities are released once an update ends.
        cx.update(|_, _| {});
        assert!(due(cx).is_some_and(|d| d <= Instant::now()));
    }

    /// Three chats side by side as cached views under a host that isn't,
    /// in its own spin scope, with the spinners' layer over them, as the
    /// shell shows a split.
    struct Split {
        chats: Vec<Entity<ChatView>>,
        layer: Entity<crate::icons::Spinners>,
    }

    impl Render for Split {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let chats = div()
                .size_full()
                .flex()
                .children(self.chats.iter().map(|chat| {
                    div()
                        .flex_1()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(chat.clone().cached(StyleRefinement::default().size_full()))
                }));
            div()
                .size_full()
                .relative()
                .child(spin_scope(cx.entity_id(), chats))
                .child(self.layer.clone())
        }
    }

    pub(super) fn mount_split(
        cx: &mut TestAppContext,
    ) -> (Vec<Entity<ChatView>>, &mut VisualTestContext) {
        let (_, chats, cx) = mount_split_host(cx);
        (chats, cx)
    }

    fn mount_split_host(
        cx: &mut TestAppContext,
    ) -> (Entity<Split>, Vec<Entity<ChatView>>, &mut VisualTestContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            composer::init(cx);
            find::init(cx);
            viewer::init(cx);
            markup::init(cx);
            output_view::init(cx);
            rewind::init(cx);
            minimap::init(cx);
            SyncHub::init_offline(cx);
            Actions::init(cx);
        });
        let (split, cx) = cx.add_window_view(|window, cx| {
            let chats: Vec<_> = (1..=3)
                .map(|n| {
                    let mode = if n == 1 { Mode::Active } else { Mode::ReadOnly };
                    cx.new(|cx| ChatView::new(session(n), mode, window, cx))
                })
                .collect();
            let scopes = std::iter::once(cx.entity_id())
                .chain(chats.iter().map(Entity::entity_id))
                .collect();
            let layer = cx.new(|_| crate::icons::Spinners::new(scopes));
            Split { chats, layer }
        });
        cx.run_until_parked();
        let chats = split.read_with(cx, |split, _| split.chats.clone());
        (split, chats, cx)
    }

    /// Each chat's renders so far.
    fn all_renders(chats: &[Entity<ChatView>]) -> Vec<usize> {
        chats.iter().map(renders).collect()
    }

    /// chasmd's events serving `Live` of each `session(n)`: its snapshot at
    /// `seq` 0, a delta after.
    pub(super) fn serve_live(
        cx: &mut VisualTestContext,
        lives: Vec<(u8, chasm_protocol::LiveSnapshot)>,
        seq: u64,
    ) {
        use chasm_client::{ConnState, Event};
        use chasm_protocol::{DaemonPhase, Op, Row, ServerMsg, SubId, TopicSnapshot};
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let mut events = Vec::new();
        if seq == 0 {
            events.extend([
                Event::State(ConnState::Connecting),
                Event::State(ConnState::Negotiating),
                Event::Welcome {
                    instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                    build_id: "b".into(),
                    build_seq: 1,
                    projection_epoch: 1,
                    phase: DaemonPhase::Ready {},
                },
                Event::State(ConnState::Synchronizing),
            ]);
            // The chats' facts come from the Index.
            let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
            events.push(Event::Resubscribed {
                handle,
                sub: SubId(99),
            });
            events.push(Event::Topic {
                handle,
                msg: ServerMsg::Snapshot {
                    sub: SubId(99),
                    seq: 0,
                    body: TopicSnapshot::Index { rows: Vec::new() },
                },
            });
            // And the modes new sessions start in from the Workspace.
            let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
            events.push(Event::Resubscribed {
                handle,
                sub: SubId(98),
            });
            events.push(Event::Topic {
                handle,
                msg: ServerMsg::Snapshot {
                    sub: SubId(98),
                    seq: 0,
                    body: TopicSnapshot::Workspace {
                        sidebar_projects: Vec::new(),
                        profile: None,
                        ui_state: None,
                        display: None,
                        config: None,
                        rows: Vec::new(),
                    },
                },
            });
        }
        for (n, live) in lives {
            let session = session(n);
            let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Live { session }).unwrap());
            let sub = SubId(100 + u32::from(n));
            let msg = if seq == 0 {
                events.push(Event::Resubscribed { handle, sub });
                ServerMsg::Snapshot {
                    sub,
                    seq,
                    body: TopicSnapshot::Live {
                        live: Box::new(live),
                    },
                }
            } else {
                ServerMsg::Delta {
                    sub,
                    seq,
                    ops: vec![Op::Upsert(Box::new(Row::Live(Box::new(live))))],
                }
            };
            events.push(Event::Topic { handle, msg });
        }
        if seq == 0 {
            events.push(Event::State(ConnState::Ready));
        }
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked();
    }

    pub(crate) fn live(rev: u64, text: &str) -> chasm_protocol::LiveSnapshot {
        chasm_protocol::LiveSnapshot {
            state: chasm_model::LiveState::default(),
            draft: chasm_protocol::Draft {
                attachments: Vec::new(),
                rev: chasm_protocol::DraftRev(rev),
                text: text.into(),
            },
            queued: Vec::new(),
            stash: Vec::new(),
            outbox: Vec::new(),
            resume_blocked: None,
            heartbeats: Vec::new(),
            ci_notices: Vec::new(),
            speed: Default::default(),
            secret: None,
            mcp: Vec::new(),
            catalog: None,
        }
    }

    #[gpui::test]
    fn a_keystroke_draws_only_its_own_chat(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let before = all_renders(&chats);
        assert!(
            before.iter().all(|&n| n > 0),
            "a chat never drew: {before:?}"
        );

        let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
        for (at, key) in "abc".char_indices() {
            editor.update(cx, |editor, cx| {
                editor.replace_range(at..at, &key.to_string(), cx)
            });
            cx.run_until_parked();
        }
        let after = all_renders(&chats);
        assert!(after[0] >= before[0] + 3, "typing didn't draw its chat");
        assert_eq!(after[1..], before[1..], "typing drew the other chats");
    }

    #[gpui::test]
    fn typing_paints_the_context_ring_without_building_it(cx: &mut TestAppContext) {
        use meta::tests::{BUILDS, PAINTS};
        let (chats, cx) = mount_split(cx);
        let state = chasm_model::LiveState {
            context: Some(chasm_model::ContextUsage {
                tokens: Some(42_000),
                window: Some(200_000),
                ..Default::default()
            }),
            ..chasm_model::LiveState::default()
        };
        let lives = (1..=3).map(|n| {
            let snapshot = chasm_protocol::LiveSnapshot {
                state: state.clone(),
                ..live(1, "")
            };
            (n, snapshot)
        });
        serve_live(cx, lives.collect(), 0);
        let count = || (PAINTS.with(Cell::get), BUILDS.with(Cell::get));
        let (painted, built) = count();
        assert!(painted > 0 && built > 0, "no ring painted");

        let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
        for (at, key) in "abc".char_indices() {
            editor.update(cx, |editor, cx| {
                editor.replace_range(at..at, &key.to_string(), cx)
            });
            cx.run_until_parked();
        }
        let (paints, builds) = count();
        assert!(paints >= painted + 3, "typing didn't paint the ring");
        assert_eq!(builds, built, "typing rebuilt the ring SVG");
    }

    #[gpui::test]
    fn a_saved_draft_draws_no_chat(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
        editor.update(cx, |editor, cx| editor.replace_range(0..0, "typed", cx));
        cx.run_until_parked();
        let before = all_renders(&chats);

        // The save goes out once typing pauses, and chasmd's `Live` comes
        // back with the saved draft.
        cx.executor().advance_clock(SAVE_DELAY * 2);
        cx.run_until_parked();
        serve_live(cx, vec![(1, live(2, "typed"))], 1);
        assert_eq!(all_renders(&chats), before, "a saved draft drew a chat");

        // What a chat shows of its session's actions draws it alone.
        cx.update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.dismiss_notice(session(2), cx)));
        cx.run_until_parked();
        assert_eq!(all_renders(&chats), before, "a no-op drew a chat");
        let state = chasm_model::LiveState {
            last_turn_error: Some("failed".into()),
            ..chasm_model::LiveState::default()
        };
        serve_live(
            cx,
            vec![(
                2,
                chasm_protocol::LiveSnapshot {
                    state,
                    ..live(1, "")
                },
            )],
            1,
        );
        let after = all_renders(&chats);
        assert!(
            after[1] > before[1],
            "a changed `Live` didn't draw its chat"
        );
        assert_eq!((after[0], after[2]), (before[0], before[2]));
    }

    #[gpui::test]
    fn a_conflicting_draft_draws_its_chat(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
        editor.update(cx, |editor, cx| editor.replace_range(0..0, "mine", cx));
        cx.run_until_parked();
        let before = all_renders(&chats);

        // Another client's draft arrives before this one is saved.
        serve_live(cx, vec![(1, live(2, "theirs"))], 1);
        let conflict = cx.update(|_, cx| {
            let actions = Actions::global(cx).read(cx);
            actions
                .draft(session(1))
                .is_some_and(|d| d.conflict().is_some())
        });
        assert!(conflict, "no conflict");
        let after = all_renders(&chats);
        assert!(after[0] > before[0], "the conflict didn't draw its chat");
        assert_eq!(after[1..], before[1..]);
    }

    #[gpui::test]
    fn a_chat_kept_from_its_cache_keeps_its_ink(cx: &mut TestAppContext) {
        let (split, chats, cx) = mount_split_host(cx);
        // The second chat shows its dock, where a running turn shimmers.
        chats[1].update(cx, |chat, cx| chat.set_mode(Mode::Suspended, cx));
        let running = chasm_model::LiveState {
            turn: chasm_model::TurnState::Running {
                turn: chasm_model::TurnId {
                    run: chasm_model::RunSeq(1),
                    n: 1,
                },
                cause: chasm_model::TurnCause::Prompt {
                    action: None,
                    message: None,
                },
                since_ms: 0,
                work: chasm_model::WorkClock::start(0),
            },
            ..chasm_model::LiveState::default()
        };
        let working = chasm_protocol::LiveSnapshot {
            state: running,
            ..live(1, "")
        };
        serve_live(
            cx,
            vec![(1, live(1, "")), (2, working), (3, live(1, ""))],
            0,
        );
        let scopes: Vec<EntityId> = std::iter::once(split.entity_id())
            .chain(chats.iter().map(Entity::entity_id))
            .collect();
        let shimmers = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::icons::tests::shimmers(&scopes, cx))
        };
        assert_eq!(shimmers(cx), 1, "the working line doesn't shimmer");

        // Typing in the first chat draws the host and that chat alone.
        let drawn = renders(&chats[1]);
        let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
        editor.update(cx, |editor, cx| editor.replace_range(0..0, "a", cx));
        cx.run_until_parked();
        assert_eq!(renders(&chats[1]), drawn, "typing drew the working chat");
        assert_eq!(shimmers(cx), 1, "the working chat's shimmer was lost");
    }

    /// chasmd's snapshot of the main scope of `session(n)` holding `rows`,
    /// once `serve_live` connected.
    pub(super) fn serve_timeline(
        cx: &mut VisualTestContext,
        n: u8,
        rows: Vec<chasm_protocol::TimelineRow>,
    ) {
        serve_scope(cx, n, ScopeId::Main {}, u32::from(n) + 200, rows)
    }

    pub(super) fn serve_scope(
        cx: &mut VisualTestContext,
        n: u8,
        scope: ScopeId,
        sub: u32,
        rows: Vec<chasm_protocol::TimelineRow>,
    ) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, TopicSnapshot};
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(n), scope)).unwrap()
        });
        let sub = SubId(sub);
        let len = rows.len() as u64;
        let events = vec![
            Event::Resubscribed { handle, sub },
            Event::Topic {
                handle,
                msg: ServerMsg::Snapshot {
                    sub,
                    seq: 0,
                    body: TopicSnapshot::Timeline {
                        rows,
                        len,
                        older: None,
                    },
                },
            },
        ];
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked();
    }

    pub(super) fn reply(
        pos: u64,
        text: &str,
        status: chasm_model::ItemStatus,
    ) -> chasm_protocol::TimelineRow {
        use chasm_model::{Item, ItemBody};
        use chasm_protocol::ItemRev;
        chasm_protocol::TimelineRow {
            pos: chasm_protocol::TimelinePos(pos),
            rev: ItemRev { epoch: 1, n: 1 },
            item: Item {
                id: ItemId::user(&format!("i{pos}")),
                scope: ScopeId::Main {},
                parent: None,
                turn: None,
                status,
                at_ms: 0,
                body: ItemBody::AssistantText {
                    text: text.into(),
                    resume_at: None,
                },
            },
            text_total: None,
        }
    }

    #[gpui::test]
    fn prepending_to_a_long_transcript_parses_only_the_new_reply(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let rows = (2..=451)
            .map(|n| reply(n, "Text.", ItemStatus::Complete))
            .collect();
        serve_timeline(cx, 1, rows);
        assert_eq!(chats[0].read_with(cx, |chat, _| chat.markdown.parses), 450);
        timeline_delta(cx, 1, upsert(reply(1, "Text.", ItemStatus::Complete)));
        find::tests::frames(cx);
        assert_eq!(chats[0].read_with(cx, |chat, _| chat.markdown.parses), 451);
    }

    #[gpui::test]
    fn incremental_reveal_matches_full_projection(cx: &mut TestAppContext) {
        use chasm_protocol::Op;
        use std::time::Duration;
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let id = ItemId::user("i450");
        let chunks = [
            "🦀cafe\u{301}日本語long",
            "word\n\n- first",
            "\n- **second**",
            "\n\n```rs\n",
            "let a = 1;\n",
            "```\n\nDone",
        ];
        let mut text = String::new();
        for n in 1..=2 {
            let chat = &chats[n - 1];
            chat.update(cx, |c, _| {
                c.reveals = reveal::Reveals::new(reveal::Mode::Fade);
                c.reveals.force_full = n == 2;
                c.reveal_clock = Some(c.frame_at);
            });
            let mut rows: Vec<_> = (1..450)
                .map(|i| reply(i, "earlier", ItemStatus::Complete))
                .collect();
            rows.push(reply(450, "", ItemStatus::Streaming));
            serve_timeline(cx, n as u8, rows);
            chat.update(cx, |c, _| {
                c.full_projections = 0;
                c.reply_projections = 0;
            });
        }
        let mut visible = 0;
        let mut changes = 0;
        let mut faded = false;
        let mut previous = None;
        let advance = |cx: &mut VisualTestContext, ms| {
            for chat in &chats[..2] {
                chat.update(cx, |c, _| {
                    c.reveal_clock = Some(c.frame_at + Duration::from_millis(ms));
                });
            }
            assert!(cx.update(|window, cx| window.simulate_next_frame(cx)) > 0);
            cx.run_until_parked();
        };
        for frame in 0..24 {
            if frame < 2 * chunks.len() && frame % 2 == 0 {
                let seq = (frame / 2 + 1) as u64;
                let chunk = chunks[frame / 2];
                for n in 1..=2 {
                    scope_delta(
                        cx,
                        n,
                        ScopeId::Main {},
                        200 + u32::from(n),
                        seq,
                        Op::Append {
                            id: id.clone(),
                            rev: ItemRev {
                                epoch: 1,
                                n: seq + 1,
                            },
                            base_len: text.len() as u32,
                            text: chunk.into(),
                        },
                    );
                }
                text.push_str(chunk);
                let next = chats[0].read_with(cx, |c, _| {
                    c.reveals
                        .shown(&id, &text, ItemStatus::Streaming)
                        .text
                        .len()
                });
                changes += usize::from(next != visible);
                visible = next;
            }
            advance(cx, 16);
            chats[0].read_with(cx, |c, cx| {
                let full = chats[1].read(cx);
                assert_eq!(c.rows, full.rows);
                assert!(c.list.is_following_tail());
                let shown = c.reveals.shown(&id, &text, ItemStatus::Streaming);
                assert_eq!(
                    shown.text,
                    full.reveals.shown(&id, &text, ItemStatus::Streaming).text
                );
                let fade = c.reveals.fade(&id, shown.text, c.frame_at);
                assert_eq!(fade, full.reveals.fade(&id, shown.text, full.frame_at));
                if let Some((alpha, caret)) = c.last_fade {
                    assert!(!caret, "caret drawn during fade");
                    assert_eq!(alpha, fade.as_ref().unwrap()[0]);
                    faded |=
                        previous.is_some_and(|(len, was)| len == shown.text.len() && alpha > was);
                    previous = Some((shown.text.len(), alpha));
                }
                changes += usize::from(visible != shown.text.len());
                visible = shown.text.len();
                assert_eq!(c.full_projections, 0);
                assert_eq!(c.reply_projections, changes);
            });
        }
        assert!(faded && changes > 1 && changes < 24);
        let seq = chunks.len() as u64 + 1;
        for n in 1..=2 {
            let mut row = reply(450, &text, ItemStatus::Complete);
            row.rev.n = seq + 1;
            scope_delta(
                cx,
                n,
                ScopeId::Main {},
                200 + u32::from(n),
                seq,
                upsert(row),
            );
        }
        for ms in [100, 350] {
            advance(cx, ms);
            chats[0].read_with(cx, |c, cx| {
                assert_eq!(c.rows, chats[1].read(cx).rows);
                assert_eq!(c.full_projections, 1);
                assert!(c.rows.len() > 452);
                let shown = c.reveals.shown(&id, &text, ItemStatus::Complete);
                assert_eq!(shown.text, text);
                assert_eq!(shown.status == ItemStatus::Complete, ms == 350);
            });
        }
        chats[0].read_with(cx, |c, cx| {
            let full = chats[1].read(cx);
            assert!(c.reply_projections < 500);
            assert!(full.reply_projections > 10_000);
            eprintln!(
                "450 replies, six appends through completion: {} vs {} reply projections",
                c.reply_projections, full.reply_projections
            );
        });
    }

    #[gpui::test]
    fn incremental_reveal_falls_back_for_a_mixed_batch(cx: &mut TestAppContext) {
        use chasm_protocol::{Op, ServerMsg, SubId};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = &chats[0];
        chat.update(cx, |c, _| {
            c.reveals = reveal::Reveals::new(reveal::Mode::Pace);
            c.reveal_clock = Some(c.frame_at);
        });
        serve_timeline(cx, 1, vec![reply(1, "one ", ItemStatus::Streaming)]);
        let before = chat.read_with(cx, |c, _| c.full_projections);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
        });
        let delta = |seq, ops| chasm_client::Event::Topic {
            handle,
            msg: ServerMsg::Delta {
                sub: SubId(201),
                seq,
                ops,
            },
        };
        let append = |n, base_len, text: &str| Op::Append {
            id: ItemId::user("i1"),
            rev: ItemRev { epoch: 1, n },
            base_len,
            text: text.into(),
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![delta(1, vec![append(2, 4, "two"), append(3, 7, " ")])],
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(chat.read_with(cx, |c, _| c.full_projections), before);
        hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![
                    delta(
                        2,
                        vec![upsert(find::tests::prompt(2, "later")), Op::Len { len: 2 }],
                    ),
                    delta(3, vec![append(4, 8, "three")]),
                ],
                cx,
            );
        });
        cx.run_until_parked();
        chat.read_with(cx, |c, _| {
            assert_eq!(c.full_projections, before + 1);
            assert_eq!(c.minimap.prompts, [1]);
        });
    }

    #[gpui::test]
    fn a_stalled_chat_wakes_on_append_and_stops_on_removal(cx: &mut TestAppContext) {
        use chasm_protocol::{ItemRev, Key, Op};
        use std::time::Duration;
        let (chats, cx) = mount_split(cx);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = &chats[0];
        let frame =
            |cx: &mut VisualTestContext| cx.update(|window, cx| window.simulate_next_frame(cx));
        for (i, mode) in [reveal::Mode::Fade, reveal::Mode::Pace]
            .into_iter()
            .enumerate()
        {
            let row = reply(i as u64 + 1, "one ", ItemStatus::Streaming);
            let id = row.item.id.clone();
            let seq = i as u64 * 3;
            chat.update(cx, |c, _| {
                c.reveals = reveal::Reveals::new(mode);
                c.reveal_clock = Some(c.frame_at);
            });
            if i == 0 {
                serve_timeline(cx, 1, vec![row]);
            } else {
                timeline_delta(cx, seq, upsert(row));
            }
            find::tests::frames(cx);
            assert_eq!(frame(cx), 0);
            chat.update(cx, |c, _| {
                c.reveal_clock = Some(c.frame_at + Duration::from_secs(10))
            });
            let more = "two ".repeat(50);
            let text = format!("one {more}");
            timeline_delta(
                cx,
                seq + 1,
                Op::Append {
                    id: id.clone(),
                    rev: ItemRev { epoch: 1, n: 2 },
                    base_len: 4,
                    text: more,
                },
            );
            let shown = |cx: &mut VisualTestContext| {
                chat.read_with(cx, |c, _| {
                    c.reveals
                        .shown(&id, &text, ItemStatus::Streaming)
                        .text
                        .len()
                })
            };
            assert_eq!(shown(cx), 4);
            chat.update(cx, |c, _| {
                c.reveal_clock = Some(c.frame_at + Duration::from_millis(32))
            });
            assert!(frame(cx) > 0);
            cx.run_until_parked();
            assert!((5..text.len()).contains(&shown(cx)));
            timeline_delta(cx, seq + 2, Op::Remove(Key::Item { id: id.clone() }));
            frame(cx);
            cx.run_until_parked();
            assert_eq!(shown(cx), text.len());
            assert_eq!(frame(cx), 0);
        }
    }

    #[gpui::test]
    fn code_is_highlighted_once_off_the_frame(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let code = "Here:\n\n```rust\nfn main() {\n    let x = 1;\n}\n```\n";
        let stats =
            |cx: &mut VisualTestContext| cx.update(|_, cx| chasm_markup_view::highlight_stats(cx));
        let before = all_renders(&chats);
        let (jobs0, told0) = stats(cx);

        // The first chat draws the code plain and waits for its tokens; the
        // job finishes while parked, and the chat draws again.
        serve_timeline(
            cx,
            1,
            vec![reply(1, code, chasm_model::ItemStatus::Complete)],
        );
        let (jobs, told) = stats(cx);
        assert_eq!((jobs - jobs0, told - told0), (1, 1));

        // The second chat finds the tokens ready.
        serve_timeline(
            cx,
            2,
            vec![reply(1, code, chasm_model::ItemStatus::Complete)],
        );
        chats[0].update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(stats(cx), (jobs, told), "the code was classified again");
        let after = all_renders(&chats);
        assert_eq!(
            after[2], before[2],
            "the third chat drew for code it doesn't show"
        );
    }

    #[gpui::test]
    fn an_edit_is_prepared_and_highlighted_once(cx: &mut TestAppContext) {
        use chasm_model::{Hunk, ToolKind, ToolOutcome, ToolResult};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut row = reply(1, "", chasm_model::ItemStatus::Complete);
        row.item.body = ItemBody::ToolCall {
            tool: ToolKind::Edit,
            name: "Edit".into(),
            input: serde_json::json!({"file_path": "/w/lib.rs"}),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: String::new(),
                full: None,
                patch: vec![Hunk {
                    old_start: 3,
                    new_start: 3,
                    lines: ["  fn a() {", "-    1", "+    let unique_edit = 2;", "  }"]
                        .map(String::from)
                        .to_vec(),
                }],
                exit_code: None,
            }),
            ended_ms: None,
            live_tail: None,
        };
        let id = row.item.id.clone();
        let stats =
            |cx: &mut VisualTestContext| cx.update(|_, cx| chasm_markup_view::highlight_stats(cx));
        serve_timeline(cx, 1, vec![row]);
        let (jobs0, told0) = stats(cx);
        chats[0].update(cx, |chat, cx| {
            chat.toggle(RowKey::Run(ScopeId::Main {}, id), cx)
        });
        cx.run_until_parked();
        // The old side and the new, each classified once; the chat drew
        // again for each.
        let (jobs, told) = stats(cx);
        assert_eq!((jobs - jobs0, told - told0), (2, 2));

        for _ in 0..3 {
            chats[0].update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        assert_eq!(stats(cx), (jobs, told), "the edit was classified again");
        assert_eq!(cx.update(|_, cx| chats[0].read(cx).diffs.prepares), 1);
    }

    #[gpui::test]
    fn image_styles_follow_the_session(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        chats[0].update(cx, |chat, cx| {
            chat.facts = None;
            chat.style_links(false, cx);
            assert!(chat.markup.image.is_some());
            let mut f = facts(chasm_model::Harness::Codex, "/tmp/a".into());
            f.worktree = Some((
                chasm_protocol::WorktreeRef {
                    project: chasm_protocol::ProjectId("p".into()),
                    path: "/repo".into(),
                },
                None,
            ));
            chat.facts = Some(f);
            chat.style_links(false, cx);
            chat.facts.as_mut().unwrap().cwd = "/tmp/b".into();
            assert!(chat.style_links(false, cx));
        });
    }

    #[gpui::test]
    fn markdown_images_in_a_reply(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("sub");
        std::fs::create_dir(&cwd).unwrap();
        let outside = dir.path().join("screen.png");
        image::RgbaImage::new(120, 60).save(&outside).unwrap();
        image::RgbaImage::new(100, 50)
            .save(cwd.join("diagram.png"))
            .unwrap();
        std::fs::write(cwd.join("broken.png"), b"broken").unwrap();
        std::fs::write(
            cwd.join("vector.svg"),
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="80"><rect width="160" height="80" fill="red"/></svg>"#,
        )
        .unwrap();
        let revealed = Rc::new(std::cell::RefCell::new(None));
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        chats[0].update(cx, |chat, cx| {
            chat.facts = Some(facts(
                chasm_model::Harness::Codex,
                cwd.display().to_string(),
            ));
            chat.style_links(false, cx);
            // Record the local target without revealing a file.
            let revealed = revealed.clone();
            let style = Rc::get_mut(&mut chat.markup).unwrap();
            let images = style.image.take().unwrap();
            style.image = Some(Rc::new(move |src, body| {
                let (preview, link) = images(src, body)?;
                let chasm_ui::inline_text::Link::Action(mut action) = link else {
                    panic!("expected a local image action");
                };
                let target = action.target.clone();
                let revealed = revealed.clone();
                Rc::get_mut(&mut action).unwrap().open =
                    Box::new(move |_, _| *revealed.borrow_mut() = Some(target.clone()));
                Some((preview, chasm_ui::inline_text::Link::Action(action)))
            }));
        });
        find::tests::frames(cx);
        let absolute = outside.to_str().unwrap().replace('\\', "/");
        for (i, (src, width)) in [
            ("diagram.png", Some(100.)),
            (absolute.as_str(), Some(120.)),
            ("diagram.png", Some(80.)),
            ("diagram.png", None),
            ("missing.png", None),
            ("https://example.org/a.png", None),
            ("broken.png", None),
            ("vector.svg", Some(160.)),
        ]
        .into_iter()
        .enumerate()
        {
            let before = all_renders(&chats);
            if i == 2 {
                image::RgbaImage::new(80, 40)
                    .save(cwd.join("diagram.png"))
                    .unwrap();
            }
            if i == 3 {
                std::fs::remove_file(cwd.join("diagram.png")).unwrap();
            }
            let alt = if i == 0 {
                "Overview".to_owned()
            } else {
                format!("Diagram {i}")
            };
            let image = format!("![{alt}]({src})");
            let outer = format!("https://example.org/details/{i}");
            let linked = i == 1 || i == 4;
            let source = if linked {
                format!("### Overview\nBefore [{image}]({outer})\nAfter")
            } else {
                format!("### Overview\n{image}\n\nAfter")
            };
            let mut row = reply(1, &source, ItemStatus::Complete);
            row.rev.n += i as u64;
            if i == 0 {
                serve_timeline(cx, 1, vec![row]);
            } else {
                timeline_delta(cx, i as u64, upsert(row));
            }
            find::tests::frames(cx);
            let size = cx.debug_bounds("markdown-image").map(|b| b.size);
            assert_eq!(size, width.map(|w| gpui::size(px(w), px(w / 2.))), "{src}");
            assert_eq!(&all_renders(&chats)[1..], &before[1..]);
            let selection = chats[0].read_with(cx, |chat, _| chat.selection.clone());
            selection.update(cx, |s, cx| {
                use chasm_ui::selectable::Pos;
                assert!(s.paragraphs().any(|(_, text)| text == "After"));
                let (key, text) = s
                    .paragraphs()
                    .filter(|(_, text)| text.ends_with(&alt))
                    .last()
                    .unwrap();
                let offset = text.len() - alt.len();
                assert_eq!(&text[..offset], if linked { "Before " } else { "" });
                s.select(
                    Pos { key, offset },
                    Pos {
                        key,
                        offset: text.len(),
                    },
                    cx,
                );
                assert_eq!(s.selected_text(), alt);
            });
            find::tests::frames(cx);
            let preview = cx.debug_bounds("markdown-image");
            let target = selection.update(cx, |s, cx| {
                let bounds = s.selection_rects()[0].1;
                if let Some(preview) = preview {
                    assert_eq!(s.selection_rects().len(), 1);
                    assert_eq!(bounds, preview, "only the image represents the alt");
                }
                s.clear(cx);
                bounds
            });
            find::tests::frames(cx);
            cx.simulate_click(target.center(), gpui::Modifiers::none());
            find::tests::frames(cx);
            if linked || src.starts_with("https://") {
                assert!(revealed.borrow().is_none());
                assert_eq!(
                    cx.opened_url().as_deref(),
                    Some(if linked { outer.as_str() } else { src })
                );
            } else if width.is_some() {
                // A shown image opens larger in the app instead.
                assert!(revealed.borrow().is_none());
                assert!(chats[0].read_with(cx, |chat, _| chat.viewer.is_some()));
                cx.simulate_keystrokes("escape");
                assert!(chats[0].read_with(cx, |chat, _| chat.viewer.is_none()));
            } else {
                assert_eq!(revealed.take().as_deref(), Some(src));
            }
        }
    }

    /// A reply's link to a local video keeps its text, linked, with the
    /// video's card under its paragraph; a link alone in its paragraph
    /// gives way to its card. The card plays the video.
    #[gpui::test]
    fn video_links_in_a_reply_show_cards(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        chats[0].update(cx, |chat, cx| {
            chat.facts = Some(facts(
                chasm_model::Harness::Codex,
                dir.path().display().to_string(),
            ));
            chat.style_links(false, cx);
        });
        for (n, link) in [
            "[Watch the walkthrough](<{}>) — 33 seconds.",
            "[Watch the walkthrough](<{}>)",
            "![Watch the walkthrough](walkthrough-2.mp4)",
        ]
        .into_iter()
        .enumerate()
        {
            // Each its own file, so each click is told apart.
            let video = dir.path().join(format!("walkthrough-{n}.mp4"));
            std::fs::write(&video, b"video").unwrap();
            let source = link.replace("{}", &video.display().to_string().replace('\\', "/"));
            let mut row = reply(
                1,
                &format!("Done.\n\n{source}\n\nAfter"),
                ItemStatus::Complete,
            );
            row.rev.n += n as u64;
            match n {
                0 => serve_timeline(cx, 1, vec![row]),
                _ => timeline_delta(cx, n as u64, upsert(row)),
            }
            find::tests::frames(cx);
            let card = cx.debug_bounds("markdown-video").expect(&source);
            cx.simulate_click(card.center(), gpui::Modifiers::none());
            find::tests::frames(cx);
            assert_eq!(
                cx.opened_url(),
                Some(url::Url::from_file_path(&video).unwrap().to_string()),
                "{source}"
            );
            assert!(chats[0].read_with(cx, |chat, _| chat.viewer.is_none()));
        }
    }

    /// A video's card read once shows again in the first frame its row
    /// comes back into view, rather than after the row is drawn without
    /// it. A row drawn shorter than the list measured it under a reader
    /// scrolling up threw them back down, over and over.
    #[gpui::test]
    fn a_video_card_shows_at_once_when_its_row_scrolls_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("walkthrough.mp4");
        std::fs::write(&video, b"video").unwrap();
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        chats[0].update(cx, |chat, cx| {
            chat.facts = Some(facts(
                chasm_model::Harness::Codex,
                dir.path().display().to_string(),
            ));
            chat.style_links(false, cx);
        });
        let link = format!(
            "[Watch](<{}>)",
            video.display().to_string().replace('\\', "/")
        );
        let rows = std::iter::once(reply(1, &format!("Done.\n\n{link}"), ItemStatus::Complete))
            .chain((2..120).map(|n| reply(n, "a reply\n\nover\n\nlines", ItemStatus::Complete)))
            .collect();
        serve_timeline(cx, 1, rows);
        let to = |item_ix: usize, cx: &mut VisualTestContext| {
            chats[0].update(cx, |chat, cx| {
                chat.list.scroll_to(gpui::ListOffset {
                    item_ix,
                    offset_in_item: px(0.),
                });
                cx.notify();
            });
        };
        to(0, cx);
        find::tests::frames(cx);
        assert!(cx.debug_bounds("markdown-video").is_some(), "read");
        let last = chats[0].read_with(cx, |chat, _| chat.rows.len() - 1);
        to(last, cx);
        find::tests::frames(cx);
        assert!(cx.debug_bounds("markdown-video").is_none(), "out of view");
        to(0, cx);
        // One frame, with no read run in it.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("markdown-video").is_some(), "kept");
    }

    /// The latest reply's Copy shows in room kept for it, which the
    /// pointer coming doesn't move, and says it copied for a moment after
    /// the pointer leaves.
    #[gpui::test]
    fn a_reply_s_copy_shows_on_hover_and_says_it_copied(cx: &mut TestAppContext) {
        use output::{CopyOf, Copying};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = chats[0].clone();
        let source = "Done: **two** files.";
        let row = reply(1, source, chasm_model::ItemStatus::Complete);
        let id = row.item.id.clone();
        serve_timeline(cx, 1, vec![row]);
        chat.update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
        find::tests::frames(cx);
        let reply = cx.debug_bounds("latest-reply").expect("the reply");
        assert!(cx.debug_bounds("copy-reply").is_some(), "hidden unhovered");

        cx.simulate_mouse_move(reply.center(), None, gpui::Modifiers::none());
        find::tests::frames(cx);
        let at = cx.debug_bounds("copy-reply").expect("shown").center();
        assert_eq!(cx.debug_bounds("latest-reply"), Some(reply), "it moved");
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.simulate_click(at, gpui::Modifiers::none());
        find::tests::frames(cx);
        let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(clipboard.as_deref(), Some(source));

        // Away from the reply, it still says so.
        let away = reply.bottom_right() + gpui::point(px(0.), px(200.));
        cx.simulate_mouse_move(away, None, gpui::Modifiers::none());
        find::tests::frames(cx);
        assert_eq!(
            chat.read_with(cx, |chat, _| chat
                .copying(&CopyOf::Reply(id.clone()))
                .cloned()),
            Some(Copying::Copied)
        );
        assert!(cx.debug_bounds("copy-reply").is_some());

        // The check goes back to the Copy glyph after about a second, and
        // both changes are noted for the crossfade.
        let glyph = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| chat.copy_glyph(&CopyOf::Reply(id.clone())))
        };
        let (copied, since) = glyph(cx);
        assert!(copied && since.is_some());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1100));
        find::tests::frames(cx);
        let (copied, back) = glyph(cx);
        assert!(!copied && back > since);
    }

    /// A reply the row carries only the start of offers to read the rest,
    /// and asks for it when the button is clicked.
    #[gpui::test]
    fn a_cut_reply_offers_the_rest(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = chats[0].clone();
        let mut row = reply(1, "The start", chasm_model::ItemStatus::Complete);
        row.text_total = Some(5 << 20);
        let id = row.item.id.clone();
        serve_timeline(cx, 1, vec![row]);
        chat.update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
        find::tests::frames(cx);
        let at = cx.debug_bounds("load-text").expect("the button").center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.simulate_click(at, gpui::Modifiers::none());
        find::tests::frames(cx);
        let whole = output::whole_text(5 << 20);
        assert!(chat.read_with(cx, |chat, _| chat.outputs.loading(&id, &whole)));
    }

    /// Reading the rest of a cut reply draws all of it, though the row's
    /// revision is the same, and drops the button.
    #[gpui::test]
    fn a_cut_reply_read_whole_is_drawn_whole(cx: &mut TestAppContext) {
        use chasm_protocol::{FetchBody, FetchId};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = chats[0].clone();
        let mut row = reply(1, "One.", chasm_model::ItemStatus::Complete);
        let full = "One.\n\nTwo.\n\nThree.";
        row.text_total = Some(full.len() as u64);
        let id = row.item.id.clone();
        serve_timeline(cx, 1, vec![row]);
        chat.update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
        find::tests::frames(cx);
        assert!(cx.debug_bounds("load-text").is_some());
        let parts = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| {
                (chat.rows.iter())
                    .filter(|r| matches!(&r.key, RowKey::Part(_, i, _) if *i == id))
                    .count()
            })
        };
        assert_eq!(parts(cx), 0);

        let whole = output::whole_text(full.len() as u64);
        chat.update(cx, |chat, cx| {
            chat.outputs.start(id.clone(), whole.clone(), FetchId(9));
            let body = Ok(FetchBody::ItemContent {
                text: full.into(),
                offset: 0,
                total: full.len() as u64,
            });
            chat.outputs.answered(FetchId(9), &body);
            chat.invalidate(cx);
        });
        find::tests::frames(cx);
        assert!(cx.debug_bounds("load-text").is_none(), "button stayed");
        assert_eq!(parts(cx), 2, "the rest wasn't drawn");
    }

    /// A reply read whole that then changes length, as one does when its
    /// stream completes, is read again.
    #[gpui::test]
    fn a_reply_read_whole_is_read_again_when_it_changes(cx: &mut TestAppContext) {
        use chasm_protocol::{FetchBody, FetchId};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = chats[0].clone();
        let mut row = reply(1, "One.", chasm_model::ItemStatus::Streaming);
        row.text_total = Some(10);
        let id = row.item.id.clone();
        serve_timeline(cx, 1, vec![row.clone()]);
        chat.update(cx, |chat, _| {
            chat.outputs
                .start(id.clone(), output::whole_text(10), FetchId(9));
            let body = Ok(FetchBody::ItemContent {
                text: "0123456789".into(),
                offset: 0,
                total: 10,
            });
            chat.outputs.answered(FetchId(9), &body);
        });
        row.text_total = Some(20);
        row.rev.n = 2;
        row.item.status = chasm_model::ItemStatus::Complete;
        timeline_delta(cx, 1, upsert(row));
        find::tests::frames(cx);
        let now = output::whole_text(20);
        assert!(chat.read_with(cx, |chat, _| chat.outputs.loading(&id, &now)));
    }

    fn upsert(row: chasm_protocol::TimelineRow) -> chasm_protocol::Op {
        chasm_protocol::Op::Upsert(Box::new(chasm_protocol::Row::Item(row)))
    }

    fn timeline_delta(cx: &mut VisualTestContext, seq: u64, op: chasm_protocol::Op) {
        scope_delta(cx, 1, ScopeId::Main {}, 201, seq, op)
    }

    pub(super) fn scope_delta(
        cx: &mut VisualTestContext,
        n: u8,
        scope: ScopeId,
        sub: u32,
        seq: u64,
        op: chasm_protocol::Op,
    ) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(n), scope)).unwrap()
        });
        let delta = chasm_client::Event::Topic {
            handle,
            msg: chasm_protocol::ServerMsg::Delta {
                sub: chasm_protocol::SubId(sub),
                seq,
                ops: vec![op],
            },
        };
        hub.update(cx, |hub, cx| hub.apply_events(vec![delta], cx));
        cx.run_until_parked();
    }

    /// A bash card's copy buttons: the command as run, and the whole
    /// output, read first where the well shows only its start.
    #[gpui::test]
    fn copy_buttons_copy_the_command_and_the_whole_output(cx: &mut TestAppContext) {
        use chasm_model::{RunSeq, SpoolFile, SpoolPos, ToolKind, ToolOutcome, ToolResult};
        use output::{CopyOf, Copying};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = chats[0].clone();
        let command = "printf 'a\\n' \\\n  | cat\necho two";
        let full = SpoolPos {
            run: RunSeq(1),
            file: SpoolFile::Out,
            offset: 0,
            len: 21,
        };
        let row = {
            let mut row = reply(1, "", chasm_model::ItemStatus::Complete);
            row.item.body = ItemBody::ToolCall {
                tool: ToolKind::Bash,
                name: "Bash".into(),
                input: serde_json::json!({ "command": command }),
                result: Some(ToolResult {
                    outcome: ToolOutcome::Success,
                    preview: "line 1\n".into(),
                    full: Some(full.clone()),
                    patch: Vec::new(),
                    exit_code: None,
                }),
                ended_ms: None,
                live_tail: None,
            };
            row
        };
        let id = row.item.id.clone();
        serve_timeline(cx, 1, vec![row]);
        chat.update(cx, |chat, cx| {
            chat.toggle(RowKey::Run(ScopeId::Main {}, id.clone()), cx)
        });
        chat.update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
        find::tests::frames(cx);
        // Each button shows once the pointer is on what it copies.
        let click = |over: &'static str, selector: &'static str, cx: &mut VisualTestContext| {
            let on = cx.debug_bounds(over).expect(over).center();
            cx.simulate_mouse_move(on, None, gpui::Modifiers::none());
            find::tests::frames(cx);
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.simulate_click(at, gpui::Modifiers::none());
            find::tests::frames(cx);
        };
        let clipboard = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
        };
        let copying = |of: CopyOf, cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| chat.copying(&of).cloned())
        };
        let answer = |body, cx: &mut VisualTestContext| {
            chat.update(cx, |chat, cx| {
                let req = chat.outputs.awaited(&id).expect("the output asked for");
                chat.output_fetched(&crate::sync::Fetched { req, body }, cx);
            });
            find::tests::frames(cx);
        };
        let open = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| {
                chat.model
                    .is_open(&RowKey::Run(ScopeId::Main {}, id.clone()))
            })
        };

        click("tool-head", "copy-command", cx);
        assert_eq!(clipboard(cx).as_deref(), Some(command));
        assert_eq!(
            copying(CopyOf::Command(id.clone()), cx),
            Some(Copying::Copied)
        );
        assert!(open(cx), "copying the command closed the card");

        // Only the preview is here: the rest is read, then all of it
        // copied. A read that fails says so, and copies nothing.
        click("tool-output", "copy-output", cx);
        assert_eq!(
            copying(CopyOf::Output(id.clone()), cx),
            Some(Copying::Loading(full.clone()))
        );
        answer(Err(chasm_protocol::FetchError::NotFound {}), cx);
        assert_eq!(
            copying(CopyOf::Output(id.clone()), cx),
            Some(Copying::Failed)
        );
        assert_eq!(clipboard(cx).as_deref(), Some(command));

        // Another try reads it again.
        click("tool-output", "copy-output", cx);
        assert_eq!(
            copying(CopyOf::Output(id.clone()), cx),
            Some(Copying::Loading(full.clone()))
        );
        let whole = "line 1\nline 2\nline 3\n";
        answer(
            Ok(chasm_protocol::FetchBody::ItemContent {
                text: whole.into(),
                offset: 0,
                total: whole.len() as u64,
            }),
            cx,
        );
        assert_eq!(clipboard(cx).as_deref(), Some("line 1\nline 2\nline 3"));
        assert_eq!(
            copying(CopyOf::Output(id.clone()), cx),
            Some(Copying::Copied)
        );
        // The well shows all of it now, as Show full output would have.
        chat.update(cx, |chat, cx| chat.invalidate(cx));
        find::tests::frames(cx);
        assert!(
            chat.read_with(cx, |chat, _| chat.outputs.get(&id, &full).is_some()),
            "the output read was dropped"
        );
        // The button said so, then went back to Copy.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        find::tests::frames(cx);
        assert_eq!(copying(CopyOf::Output(id.clone()), cx), None);
    }

    /// A trackpad pull past the transcript's bottom stretches it and
    /// springs back, and the transcript still follows what arrives.
    #[gpui::test]
    fn a_pull_past_the_bottom_springs_back_and_keeps_following(cx: &mut TestAppContext) {
        use gpui::TouchPhase::{Ended, Moved, Started};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let rows = |last: &str| {
            (1..40)
                .map(|n| reply(n, "a reply", chasm_model::ItemStatus::Complete))
                .chain([reply(40, last, chasm_model::ItemStatus::Complete)])
                .collect()
        };
        serve_timeline(cx, 1, rows("streaming"));
        find::tests::frames(cx);
        let resting = chats[0].read_with(cx, |chat, _| chat.list.viewport_bounds());
        let center = resting.center();
        let following = |cx: &mut VisualTestContext| {
            chats[0].read_with(cx, |chat, _| chat.list.is_following_tail())
        };
        let stretch = |cx: &mut VisualTestContext| {
            chats[0].read_with(cx, |chat, _| chat.bounce.borrow().offset())
        };
        assert!(following(cx));
        let send = |cx: &mut VisualTestContext, phase, dy: f32| {
            cx.simulate_event(gpui::ScrollEvent {
                position: center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
                touch_phase: phase,
                ..Default::default()
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            find::tests::frames(cx);
        };
        // A slow pull up leaves the tail in packets under a pixel.
        let top = |cx: &mut VisualTestContext| {
            chats[0].read_with(cx, |chat, _| chat.list.logical_scroll_top())
        };
        let at_tail = top(cx);
        send(cx, Started, 0.);
        for _ in 0..4 {
            send(cx, Moved, 0.5);
        }
        assert!(!following(cx), "a slow pull didn't leave the tail");
        assert_ne!(top(cx), at_tail);
        // Up into the transcript, then back down past its end.
        send(cx, Moved, 200.);
        assert!(!following(cx));
        for _ in 0..8 {
            send(cx, Moved, -60.);
        }
        assert!(stretch(cx) < 0., "no stretch: {}", stretch(cx));
        assert!(following(cx), "the stretch stopped following");
        // The list reports its viewport where the stretch draws it; the
        // edge shadows keep to where it sits.
        let (viewport, sits) = chats[0].read_with(cx, |chat, _| {
            (chat.list.viewport_bounds(), chat.bounce.borrow().bounds())
        });
        assert!(viewport.origin.y < resting.origin.y, "{viewport:?}");
        assert_eq!(sits, resting);
        send(cx, Ended, 0.);
        for _ in 0..60 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            find::tests::frames(cx);
        }
        assert_eq!(stretch(cx), 0.);
        assert!(following(cx));
        // The animation stopped asking for frames.
        assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);

        // The reply streams on.
        serve_timeline(cx, 1, rows(&"more lines\n\n".repeat(40)));
        find::tests::frames(cx);
        assert!(following(cx));
        let end = chats[0].read_with(cx, |chat, _| chat.list.is_scrolled_to_end());
        assert_eq!(end, Some(true), "the new row is out of view");
    }

    /// A click on an edit's line opens its file there in the viewer, and
    /// one with the platform's modifier opens it there in the editor; a
    /// removed line opens at the line now where it was.
    #[gpui::test]
    fn clicking_an_edit_line_opens_its_file_at_the_line(cx: &mut TestAppContext) {
        use chasm_model::{Hunk, ToolKind, ToolOutcome, ToolResult};
        use std::cell::RefCell;
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut row = reply(1, "", chasm_model::ItemStatus::Complete);
        row.item.body = ItemBody::ToolCall {
            tool: ToolKind::Edit,
            name: "Edit".into(),
            input: serde_json::json!({"file_path": "src/lib.rs"}),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: String::new(),
                full: None,
                patch: vec![Hunk {
                    old_start: 10,
                    new_start: 12,
                    lines: vec!["-gone".into(), "+kept".into(), " same".into()],
                }],
                exit_code: None,
            }),
            ended_ms: None,
            live_tail: None,
        };
        let key = RowKey::Run(ScopeId::Main {}, row.item.id.clone());
        serve_timeline(cx, 1, vec![row]);
        chats[0].update(cx, |chat, cx| {
            chat.facts = Some(facts(chasm_model::Harness::Claude, "/w".into()));
            chat.toggle(key.clone(), cx);
        });
        find::tests::frames(cx);
        type Opened = Vec<(&'static str, std::path::PathBuf, Option<u32>)>;
        let opened: Rc<RefCell<Opened>> = Rc::default();
        let (viewed, edited) = (opened.clone(), opened.clone());
        cx.update(|_, cx| {
            cx.subscribe(&chats[0], move |_, e: &ViewFile, _| {
                viewed.borrow_mut().push(("view", e.path.clone(), e.line))
            })
            .detach();
            cx.subscribe(&chats[0], move |_, e: &EditFile, _| {
                edited.borrow_mut().push(("edit", e.path.clone(), e.line))
            })
            .detach();
        });
        let well = chats[0].read_with(cx, |chat, _| {
            chat.wells[&(key.clone(), rows::Well::Input)].bounds()
        });
        let rows = 3.;
        let at = |row: f32| {
            gpui::point(
                well.origin.x + px(40.),
                well.origin.y + well.size.height * ((row + 0.5) / rows),
            )
        };
        cx.simulate_click(at(0.), gpui::Modifiers::none());
        cx.simulate_click(at(2.), gpui::Modifiers::none());
        let secondary = cx.update(|_, cx| gpui::Modifiers::secondary_key(cx));
        cx.simulate_click(at(1.), secondary);
        let path = std::path::PathBuf::from("/w/src/lib.rs");
        assert_eq!(
            *opened.borrow(),
            [
                ("view", path.clone(), Some(12)),
                ("view", path.clone(), Some(13)),
                ("edit", path, Some(12)),
            ]
        );
    }

    /// An edit's line wider than the card scrolls into view sideways,
    /// with the wheel moved sideways over its well, and a long edit down;
    /// a short one doesn't move.
    #[gpui::test]
    fn a_long_edit_line_scrolls_sideways(cx: &mut TestAppContext) {
        use chasm_model::{Hunk, ToolKind, ToolOutcome, ToolResult};
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let edit = |n: u8, line: String| {
            let mut row = reply(n.into(), "", chasm_model::ItemStatus::Complete);
            row.item.body = ItemBody::ToolCall {
                tool: ToolKind::Edit,
                name: "Edit".into(),
                input: serde_json::json!({"file_path": "/w/lib.rs"}),
                result: Some(ToolResult {
                    outcome: ToolOutcome::Success,
                    preview: String::new(),
                    full: None,
                    patch: vec![Hunk {
                        old_start: 1,
                        new_start: 1,
                        lines: (n == 1)
                            .then(|| (0..100).map(|i| format!("+line {i}")))
                            .into_iter()
                            .flatten()
                            .chain(["-a".into(), format!("+{line}")])
                            .collect(),
                    }],
                    exit_code: None,
                }),
                ended_ms: None,
                live_tail: None,
            };
            row
        };
        let long = edit(1, format!("let long = \"{}\";", "x".repeat(2000)));
        // A reply between keeps the edits in cards of their own.
        let between = reply(2, "between", chasm_model::ItemStatus::Complete);
        let short = edit(3, "b".into());
        let keys = [&long, &short].map(|r| RowKey::Run(ScopeId::Main {}, r.item.id.clone()));
        // Enough after them that the transcript scrolls.
        let rows = [long, between, short]
            .into_iter()
            .chain((4..40).map(|n| reply(n, "after", chasm_model::ItemStatus::Complete)))
            .collect();
        serve_timeline(cx, 1, rows);
        for key in &keys {
            chats[0].update(cx, |chat, cx| chat.toggle(key.clone(), cx));
        }
        // Up from the tail it follows, so the transcript can move down.
        chats[0].update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
        find::tests::frames(cx);
        let handle = |key: &RowKey, cx: &mut VisualTestContext| {
            chats[0].read_with(cx, |chat, _| {
                chat.wells[&(key.clone(), rows::Well::Input)].clone()
            })
        };
        let (wide, narrow) = (handle(&keys[0], cx), handle(&keys[1], cx));
        assert!(wide.max_offset().x > px(1000.), "{:?}", wide.max_offset());
        assert_eq!(narrow.max_offset().x, px(0.));
        // A tall one still scrolls down its length.
        assert!(wide.max_offset().y > px(1000.), "{:?}", wide.max_offset());

        let bounds = wide.bounds();
        cx.simulate_event(gpui::ScrollEvent {
            position: bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-300.), px(-10.))),
            ..Default::default()
        });
        find::tests::frames(cx);
        assert_eq!(wide.offset(), gpui::point(px(-300.), px(0.)));

        // A gesture that starts over the well stays with it past its end,
        // through its momentum, and the transcript doesn't move.
        find::tests::frames(cx);
        let bounds = wide.bounds();
        let top = |cx: &mut VisualTestContext| {
            chats[0].read_with(cx, |chat, _| {
                format!("{:?}", chat.list.logical_scroll_top())
            })
        };
        let before = top(cx);
        let max = wide.max_offset();
        let send = |cx: &mut VisualTestContext, phase, dy: f32| {
            cx.simulate_event(gpui::ScrollEvent {
                position: bounds.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
                touch_phase: phase,
                ..Default::default()
            });
            find::tests::frames(cx);
        };
        use gpui::TouchPhase::{Ended, Moved, Started};
        send(cx, Started, 0.);
        for _ in 0..4 {
            send(cx, Moved, -(f32::from(max.y) / 2.));
        }
        assert_eq!(wide.offset().y, -max.y);
        send(cx, Ended, 0.);
        for _ in 0..3 {
            send(cx, Moved, -200.);
        }
        assert_eq!(wide.offset().y, -max.y);
        assert_eq!(top(cx), before, "the transcript took the gesture");
        let stretch = chats[0].read_with(cx, |chat, _| chat.bounce.borrow().offset());
        assert_eq!(stretch, 0., "the transcript stretched under the well");

        // A gesture that starts with the well unable to move that way
        // belongs to the transcript.
        send(cx, Started, 0.);
        send(cx, Moved, -200.);
        send(cx, Ended, 0.);
        assert_ne!(top(cx), before, "the transcript didn't scroll");
        assert_eq!(wide.offset().y, -max.y);
    }

    /// `session(1)`'s `Live` with an open question request for each of
    /// `questions`, given as its options' count and whether several may
    /// be chosen.
    pub(super) fn asking(questions: &[(usize, bool)]) -> chasm_protocol::LiveSnapshot {
        let questions = questions
            .iter()
            .enumerate()
            .map(|(qi, &(n, multi_select))| chasm_model::Question {
                id: None,
                question: format!("q{qi}"),
                header: None,
                options: (0..n)
                    .map(|oi| chasm_model::QuestionOption {
                        label: format!("o{oi}"),
                        description: None,
                    })
                    .collect(),
                multi_select,
            })
            .collect();
        let state = chasm_model::LiveState {
            open_requests: vec![chasm_model::OpenRequest {
                id: ask_id(),
                req: chasm_model::Request::Question { questions },
                opened_ms: 0,
            }],
            ..chasm_model::LiveState::default()
        };
        chasm_protocol::LiveSnapshot {
            state,
            ..live(1, "")
        }
    }

    pub(super) fn ask_id() -> RequestId {
        RequestId {
            run: chasm_model::RunSeq(1),
            provider: "ask-1".into(),
        }
    }

    /// The first chat, active, with its composer focused, showing `live`.
    pub(crate) fn asked(
        cx: &mut TestAppContext,
        live: chasm_protocol::LiveSnapshot,
    ) -> (Entity<ChatView>, &mut VisualTestContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(
            cx,
            vec![(1, live), (2, self::live(1, "")), (3, self::live(1, ""))],
            0,
        );
        // Every view current, actions can go.
        for n in 1..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        (chat, cx)
    }

    pub(super) fn approval(provider: &str, command: &str) -> chasm_model::OpenRequest {
        chasm_model::OpenRequest {
            id: RequestId {
                provider: provider.into(),
                ..ask_id()
            },
            req: chasm_model::Request::Approval {
                tool: "Bash".into(),
                input: serde_json::json!({"command": command}),
                item: None,
                always: Some(chasm_model::AlwaysOffer::Rules {
                    rules: vec![chasm_model::PermissionRule {
                        tool: "Bash".into(),
                        content: Some("echo:*".into()),
                    }],
                }),
                options: None,
                subagent: None,
            },
            opened_ms: 0,
        }
    }

    #[gpui::test]
    fn a_long_approval_keeps_its_actions_in_view(cx: &mut TestAppContext) {
        let mut snapshot = live(1, "");
        let command = format!("echo {}\necho last", "wrapped text ".repeat(150));
        snapshot.state.open_requests = vec![approval("long", &command)];
        let (chat, cx) = asked(cx, snapshot);
        // The host gives the active chat a third of the width.
        for (width, height, wrapped) in [(2700., 600., false), (915., 350., true)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            find::tests::frames(cx);
            let edge = chat.read_with(cx, |chat, _| chat.composer_edge.get().unwrap().top());
            let buttons = cx.debug_bounds("approval-buttons-long").unwrap();
            let review = cx.debug_bounds("approval-review").unwrap();
            assert!(review.size.height > px(30.) && review.bottom() <= buttons.top());
            assert!(buttons.bottom() < edge, "{buttons:?} below {edge:?}");
            // One row of buttons in its band is about 43 px tall.
            assert_eq!(buttons.size.height > px(60.), wrapped);
            let text = cx.debug_bounds("approval-text").unwrap();
            assert!(text.bottom() > review.bottom());
            cx.simulate_event(gpui::ScrollEvent {
                position: review.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10000.))),
                ..Default::default()
            });
            find::tests::frames(cx);
            let end = cx.debug_bounds("approval-text").unwrap().bottom();
            assert!(
                end > review.top() && end <= review.bottom(),
                "{end:?} in {review:?}"
            );
            assert_eq!(cx.debug_bounds("approval-buttons-long"), Some(buttons));
        }
    }

    #[gpui::test]
    fn short_approvals_stay_compact_and_the_stack_scrolls(cx: &mut TestAppContext) {
        let mut snapshot = live(1, "");
        snapshot.state.open_requests = (0..5)
            .map(|n| approval(&n.to_string(), "echo ok"))
            .collect();
        let (chat, cx) = asked(cx, snapshot);
        cx.simulate_resize(gpui::size(px(2700.), px(600.)));
        find::tests::frames(cx);
        let edge = chat.read_with(cx, |chat, _| chat.composer_edge.get().unwrap().top());
        let first = cx.debug_bounds("approval-buttons-0").unwrap();
        assert!(first.bottom() < edge - px(100.));
        assert!(cx.debug_bounds("approval-buttons-4").unwrap().bottom() > edge);
        cx.simulate_event(gpui::ScrollEvent {
            position: first.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10000.))),
            ..Default::default()
        });
        find::tests::frames(cx);
        let last = cx.debug_bounds("approval-buttons-4").unwrap();
        assert!(last.bottom() < edge && last.top() > first.top());
    }

    fn answering(cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| {
            Actions::global(cx)
                .read(cx)
                .request_busy(session(1), &ask_id())
        })
    }

    pub(super) fn picks(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> dock::Picks {
        chat.read_with(cx, |chat, _| {
            chat.picks.get(&ask_id()).cloned().unwrap_or_default()
        })
    }

    #[gpui::test]
    fn a_digit_picks_a_lone_question_s_option_then_answers(cx: &mut TestAppContext) {
        let mut live = asking(&[(3, false)]);
        live.state.commands = commanding().state.commands;
        let (chat, cx) = asked(cx, live);
        cx.simulate_keystrokes("escape");
        // With a modifier, it picks nothing.
        cx.simulate_keystrokes("cmd-2");
        assert!(picks(&chat, cx).is_empty());
        cx.simulate_keystrokes("2");
        assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
        assert!(!answering(cx), "answered before the pick showed");
        cx.executor().advance_clock(KEY_PICK_TIME);
        cx.run_until_parked();
        assert!(answering(cx));
        // The composer took none of it.
        chat.read_with(cx, |chat, cx| assert_eq!(chat.editor.read(cx).text(), ""));
    }

    /// The image viewer takes the keys: a digit picks nothing under it.
    #[gpui::test]
    fn a_digit_picks_nothing_under_the_image_viewer(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, asking(&[(3, false)]));
        let image = chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 800,
            height: 600,
            bytes: 1,
            name: Some("shot.png".into()),
            layout: None,
            callouts: None,
        };
        chat.update_in(cx, |c, window, cx| c.open_image(image, window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("2 enter");
        assert!(picks(&chat, cx).is_empty());
        assert!(chat.read_with(cx, |c, _| c.viewer.is_some()));
        cx.simulate_keystrokes("escape");
        assert!(chat.read_with(cx, |c, _| c.viewer.is_none()));
        cx.run_until_parked();
        cx.simulate_keystrokes("escape 2");
        assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
    }

    #[gpui::test]
    fn digits_pick_through_several_questions(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, asking(&[(2, false), (3, true)]));
        cx.simulate_keystrokes("escape 2 1 3");
        assert_eq!(
            picks(&chat, cx),
            [
                vec!["o1".to_owned()],
                vec!["o0".to_owned(), "o2".to_owned()]
            ]
        );
        // The last question's pick toggles; Answer sends.
        cx.simulate_keystrokes("3");
        assert_eq!(picks(&chat, cx)[1], ["o0"]);
        cx.executor().advance_clock(KEY_PICK_TIME);
        cx.run_until_parked();
        assert!(!answering(cx));
    }

    #[gpui::test]
    fn digits_type_while_a_text_field_has_focus_and_pick_after_esc(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, asking(&[(3, false)]));
        // An empty composer takes a digit as text.
        cx.simulate_keystrokes("1");
        assert!(picks(&chat, cx).is_empty());
        assert_eq!(text(&chat, cx), "1");
        // Esc leaves the composer, its text kept, rather than stopping
        // the turn; a digit past the options and the own answer picks
        // nothing.
        cx.simulate_keystrokes("escape 5");
        assert!(picks(&chat, cx).is_empty());
        assert_eq!(text(&chat, cx), "1");
        cx.simulate_keystrokes("2");
        assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
    }

    #[gpui::test]
    fn a_held_digit_picks_once(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, asking(&[(3, true)]));
        cx.simulate_keystrokes("escape 2");
        for _ in 0..3 {
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("2").unwrap(),
                is_held: true,
                prefer_character_input: false,
            });
        }
        // Its repeats don't toggle it back and forth.
        assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
    }

    #[gpui::test]
    fn digits_answer_the_first_of_two_open_questions(cx: &mut TestAppContext) {
        let mut live = asking(&[(2, true)]);
        let mut second = live.state.open_requests[0].clone();
        second.id.provider = "ask-2".into();
        live.state.open_requests.push(second.clone());
        let (chat, cx) = asked(cx, live);
        cx.simulate_keystrokes("escape 1");
        assert_eq!(picks(&chat, cx), [vec!["o0".to_owned()]]);
        chat.read_with(cx, |chat, _| assert!(!chat.picks.contains_key(&second.id)));
    }

    /// `session(1)`'s `Live` with commands `compact` and `commit`, and
    /// the agent `Explore`.
    fn commanding() -> chasm_protocol::LiveSnapshot {
        use chasm_model::{AgentCommand, CommandKind};
        let command = |kind, name: &str| AgentCommand {
            kind,
            name: name.into(),
            description: Some(format!("{name}'s description")),
            argument_hint: None,
            source: None,
        };
        let state = chasm_model::LiveState {
            commands: vec![
                command(CommandKind::Command, "compact"),
                command(CommandKind::Command, "commit"),
                command(CommandKind::Agent, "Explore"),
            ],
            ..chasm_model::LiveState::default()
        };
        chasm_protocol::LiveSnapshot {
            state,
            ..live(1, "")
        }
    }

    pub(super) fn text(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> String {
        chat.read_with(cx, |chat, cx| chat.editor.read(cx).text().to_owned())
    }

    fn menu(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
        chat.read_with(cx, |chat, _| {
            let menu = &chat.completing;
            if !menu.showing() {
                return Vec::new();
            }
            menu.entries
                .iter()
                .enumerate()
                .map(|(ix, e)| {
                    let name = match &e.choice {
                        completion::Choice::Command(c)
                            if c.kind == chasm_model::CommandKind::Agent =>
                        {
                            c.name.clone()
                        }
                        completion::Choice::Command(c) => format!("/{}", c.name),
                        completion::Choice::File(p) => p.clone(),
                    };
                    if ix == menu.selected {
                        format!("[{name}]")
                    } else {
                        name
                    }
                })
                .collect()
        })
    }

    pub(super) fn sent(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| Actions::global(cx).read(cx).prompts.all(session(1)).count())
    }

    #[gpui::test]
    fn ci_watch_notices_stay_in_the_transcript(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        for n in 1..=3 {
            serve_timeline(
                cx,
                n,
                vec![reply(1, "reply", chasm_model::ItemStatus::Complete)],
            );
        }
        let mut updated = live(2, "");
        updated.ci_notices = vec![
            (1, 100, "Watching CI".into()),
            (2, 200, "Stopped watching CI".into()),
        ];
        serve_live(cx, vec![(1, updated)], 1);
        find::tests::frames(cx);
        let notices = chats[0].read_with(cx, |chat, _| {
            chat.rows
                .iter()
                .filter_map(|row| match &row.key {
                    RowKey::Ci(_, text) => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(notices, ["Watching CI", "Stopped watching CI"]);
        assert!(!chats[1].read_with(cx, |chat, _| {
            chat.rows.iter().any(|r| matches!(r.key, RowKey::Ci(..)))
        }));
    }

    /// Sending from the composer takes a transcript read far up to its
    /// end, with the sent prompt in view; what arrives otherwise leaves
    /// the reader where they are.
    #[gpui::test]
    fn sending_scrolls_to_the_sent_prompt_from_anywhere(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let replies = |n: u64| {
            (1..=n)
                .map(|n| reply(n, "a reply", chasm_model::ItemStatus::Complete))
                .collect()
        };
        serve_timeline(cx, 1, replies(40));
        for n in 2..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        find::tests::frames(cx);
        chat.update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
        find::tests::frames(cx);
        let top = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| chat.list.logical_scroll_top().item_ix)
        };
        let read_at = top(cx);
        assert!(!chat.read_with(cx, |chat, _| chat.list.is_following_tail()));

        // A reply arriving doesn't move the reader.
        timeline_delta(
            cx,
            1,
            upsert(reply(41, "a reply", chasm_model::ItemStatus::Complete)),
        );
        find::tests::frames(cx);
        assert_eq!(top(cx), read_at);
        assert!(!chat.read_with(cx, |chat, _| chat.list.is_following_tail()));

        cx.simulate_input("hello");
        cx.simulate_keystrokes("enter");
        find::tests::frames(cx);
        assert_eq!(sent(cx), 1);
        chat.read_with(cx, |chat, _| {
            assert!(chat.list.is_following_tail());
            // The sent prompt is the transcript's last item.
            let ix = (chat.rows.iter())
                .rposition(|r| matches!(r.key, RowKey::Item(..)))
                .unwrap();
            let RowKey::Item(_, id) = &chat.rows[ix].key else {
                unreachable!()
            };
            let served = (1..=41).any(|n| *id == ItemId::user(&format!("i{n}")));
            assert!(!served, "the last item isn't the sent prompt: {id:?}");
            // Following, the list lays out up from its end: the last rows,
            // the prompt and the status under it, are what shows.
            assert_eq!(ix, chat.rows.len() - 2);
            assert_eq!(chat.rows[ix + 1].key, RowKey::Status);
            assert_eq!(chat.list.logical_scroll_top().item_ix, chat.rows.len());
            // The turn before it shows above it.
            let (first, last) = chat.rows_in_view().unwrap();
            assert!(first < ix - 1, "nothing shows above the sent prompt");
            assert_eq!(last, chat.rows.len() - 1);
        });
    }

    #[gpui::test]
    fn a_slash_lists_commands_and_enter_chooses_then_sends(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/");
        // Chasm's own side chat commands are listed with the agent's.
        assert_eq!(
            menu(&chat, cx),
            [
                "[/compact]",
                "/commit",
                "/side",
                "/btw",
                "Explore",
                "/merge",
                "/rebase",
                "/pr",
                "/worktree",
                "/coordinator"
            ]
        );
        // The shorter name the query starts first.
        cx.simulate_input("com");
        assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
        cx.simulate_keystrokes("down");
        assert_eq!(menu(&chat, cx), ["/commit", "[/compact]"]);
        // Up wraps from the first.
        cx.simulate_keystrokes("up up");
        assert_eq!(menu(&chat, cx), ["/commit", "[/compact]"]);
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "/compact ");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        assert_eq!(sent(cx), 0, "choosing sent the prompt");
        cx.simulate_keystrokes("enter");
        assert_eq!(sent(cx), 1, "enter didn't send once the menu closed");
    }

    /// Whether the menu's Enter sends rather than chooses.
    fn enter_sends(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        chat.read_with(cx, |chat, cx| chat.typed_in_full(cx))
    }

    #[gpui::test]
    fn codex_compact_wins_over_skills_and_needs_a_thread(cx: &mut TestAppContext) {
        use chasm_model::{
            AgentCommand, CommandKind, Handshake, Harness, RunHandshake, RunSeq, RunState,
        };
        let mut snapshot = live(1, "");
        snapshot.state.commands = ["template-creator:template-creator", "compact"]
            .map(|name| AgentCommand {
                kind: CommandKind::Skill,
                name: name.into(),
                description: None,
                argument_hint: None,
                source: None,
            })
            .into();
        let (chat, cx) = asked(cx, snapshot.clone());
        chat.update(cx, |chat, _| {
            chat.facts = Some(facts(Harness::Codex, String::new()))
        });
        cx.simulate_input("/compact");
        assert!(enter_sends(&chat, cx));
        assert_eq!(menu(&chat, cx).len(), 3);
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "/compact");
        let run = RunSeq(1);
        snapshot.state.run = RunState::Running { run };
        snapshot.state.handshake = Some(RunHandshake {
            run,
            stage: Handshake::Ready {
                session: "T".into(),
            },
        });
        serve_live(cx, vec![(1, snapshot)], 1);
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "");
        assert_eq!(sent(cx), 0, "a native command has no pending prompt");
    }

    #[gpui::test]
    fn a_first_goal_is_sent_once_and_a_refusal_restores_the_draft(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        chat.update(cx, |chat, _| {
            chat.facts = Some(facts(chasm_model::Harness::Codex, String::new()))
        });
        cx.simulate_input("/goal Verify the build");
        assert!(cx.debug_bounds("Set goal").is_some());
        cx.simulate_keystrokes("enter enter");
        assert_eq!(text(&chat, cx), "");
        assert_eq!(sent(cx), 0);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let goals: Vec<_> = hub
                .acted()
                .iter()
                .filter_map(|(id, action)| match action {
                    chasm_protocol::Action::SetGoal {
                        change: chasm_model::GoalChange::Set { objective },
                        ..
                    } if objective == "Verify the build" => Some(*id),
                    _ => None,
                })
                .collect();
            assert_eq!(goals.len(), 1);
            hub.apply_events(
                vec![chasm_client::Event::Ack {
                    action_id: goals[0],
                    result: chasm_protocol::ActResult::Rejected {
                        reason: chasm_protocol::Rejection::RunUnavailable {},
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "/goal Verify the build");
    }

    #[gpui::test]
    fn a_queued_goal_has_no_prompt_bubble(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        chat.update(cx, |chat, _| {
            chat.facts = Some(facts(chasm_model::Harness::Codex, String::new()))
        });
        let mut snapshot = live(1, "");
        snapshot.queued.push(chasm_protocol::QueuedPrompt {
            action: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
            text: "/goal Verify the build".into(),
            attachments: vec![],
            mode: chasm_protocol::SendMode::Queue,
            queued_ms: 0,
        });
        serve_live(cx, vec![(1, snapshot)], 1);
        find::tests::frames(cx);
        assert_eq!(sent(cx), 1);
        assert!(cx.debug_bounds("prompt-bubble").is_none());
    }

    #[gpui::test]
    fn enter_sends_a_command_typed_in_full(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/commit");
        assert_eq!(menu(&chat, cx), ["[/commit]"]);
        assert!(enter_sends(&chat, cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(sent(cx), 1, "enter didn't send the typed command");
    }

    #[gpui::test]
    fn enter_chooses_what_changes_the_draft_and_tab_always_does(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        // A partial name.
        cx.simulate_input("/com");
        assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
        assert!(!enter_sends(&chat, cx));
        // Another command than the one typed in full: `/co` lists both.
        cx.simulate_keystrokes("backspace");
        cx.simulate_keystrokes("down");
        assert_eq!(menu(&chat, cx), ["/commit", "[/compact]", "/coordinator"]);
        assert!(!enter_sends(&chat, cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "/compact ");
        assert_eq!(sent(cx), 0);
        // Typed in full, Tab chooses it rather than sending.
        cx.simulate_keystrokes("backspace");
        assert_eq!(menu(&chat, cx), ["[/compact]"]);
        assert!(enter_sends(&chat, cx));
        cx.simulate_keystrokes("tab");
        assert_eq!(text(&chat, cx), "/compact ");
        assert_eq!(sent(cx), 0);
    }

    /// An attachment store in a temporary home, for pasted texts.
    pub(super) fn store(
        cx: &mut VisualTestContext,
    ) -> (tempfile::TempDir, chasm_core::channel::ChannelPaths) {
        let home = tempfile::tempdir().unwrap();
        let channel = chasm_core::channel::Channel::parse("dev-attach").unwrap();
        let paths = chasm_core::channel::ChannelPaths::new(channel, home.path(), 501);
        cx.update(|_, cx| attachments::init(paths.clone(), cx));
        (home, paths)
    }

    pub(super) fn chips(
        chat: &Entity<ChatView>,
        cx: &mut VisualTestContext,
    ) -> Vec<chasm_model::Attachment> {
        chat.read_with(cx, |chat, cx| chat.draft_attachments(cx))
    }

    #[gpui::test]
    fn composer_undo_splits_typing_after_a_pause(cx: &mut TestAppContext) {
        use std::time::Duration;

        let (chat, cx) = asked(cx, live(1, ""));
        cx.simulate_input("f");
        for key in ["i", "r", "s", "t"] {
            cx.executor().advance_clock(Duration::from_millis(750));
            cx.simulate_input(key);
        }
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.simulate_input(" second");
        assert_eq!(text(&chat, cx), "first second");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "first");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "");
        cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
        assert_eq!(text(&chat, cx), "first");
        cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
        assert_eq!(text(&chat, cx), "first second");
    }

    #[gpui::test]
    fn composer_undo_keeps_a_slow_ime_conversion_together(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;

        let (chat, cx) = asked(cx, live(1, ""));
        let editor = chat.read_with(cx, |chat, _| chat.editor.clone());
        cx.simulate_input("first ");
        for preedit in ["に", "にほん"] {
            editor.update_in(cx, |e, window, cx| {
                e.replace_and_mark_text_in_range(None, preedit, None, window, cx);
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(2));
        }
        editor.update_in(cx, |e, window, cx| {
            let caret = "first に".len();
            e.select_range(caret..caret, cx);
            e.replace_text_in_range(None, "日本", window, cx);
        });
        cx.simulate_input("!");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "first 日本");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "first ");
        cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
        assert_eq!(text(&chat, cx), "first 日本");
    }

    #[gpui::test]
    fn files_dropped_on_the_transcript_go_into_the_composer(cx: &mut TestAppContext) {
        use gpui::{FileDropEvent, point};

        let (chat, cx) = asked(cx, live(1, ""));
        let (home, _paths) = store(cx);
        let png = home.path().join("shot.png");
        image::RgbImage::from_pixel(4, 3, image::Rgb([9, 8, 7]))
            .save(&png)
            .unwrap();
        let paths = ExternalPaths(vec![png, "/tmp/notes.txt".into()].into());
        let drop_over = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.drop_over);
        // The first chat's transcript, far above its composer.
        let at = point(px(40.), px(40.));
        cx.simulate_event(FileDropEvent::Entered {
            position: at,
            paths: paths.clone(),
        });
        assert!(drop_over(cx), "the composer doesn't show it takes the drop");
        cx.simulate_event(FileDropEvent::Submit { position: at });
        cx.run_until_parked();
        assert!(!drop_over(cx));
        assert!(matches!(
            &chips(&chat, cx)[..],
            [chasm_model::Attachment::Image {
                width: 4,
                height: 3,
                ..
            }]
        ));
        assert_eq!(text(&chat, cx), "@/tmp/notes.txt ");

        // A read-only chat beside it takes none.
        let width = cx.update(|window, _| window.viewport_size().width);
        let beside = point(width / 2., px(40.));
        cx.simulate_event(FileDropEvent::Entered {
            position: beside,
            paths,
        });
        assert!(!drop_over(cx));
        cx.simulate_event(FileDropEvent::Submit { position: beside });
        cx.run_until_parked();
        assert_eq!(chips(&chat, cx).len(), 1);
        assert_eq!(text(&chat, cx), "@/tmp/notes.txt ");
    }

    #[gpui::test]
    fn edit_as_text_swaps_a_chip_for_its_text_as_one_undo_step(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let (_home, paths) = store(cx);
        let pending = attachments::Pending::Text("one\ntwo".into());
        let pasted = attachments::import(&paths, pending).unwrap();
        cx.simulate_input("see ");
        chat.update(cx, |chat, cx| {
            let session = chat.session;
            (chat.actions).update(cx, |a, cx| {
                a.set_attachments(session, vec![pasted.clone()], cx)
            });
        });

        assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
        chat.update_in(cx, |chat, window, cx| {
            chat.edit_as_text(&pasted, window, cx)
        });
        assert_eq!(text(&chat, cx), "see one\ntwo");
        assert!(chips(&chat, cx).is_empty());
        // Typing after it is a step of its own.
        cx.simulate_input("!");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "see one\ntwo");
        assert!(chips(&chat, cx).is_empty());
        // Undone, the chip is back in place of the text; redone, it goes.
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "see ");
        assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
        cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
        assert_eq!(text(&chat, cx), "see one\ntwo");
        assert!(chips(&chat, cx).is_empty());
        // An unfinished composition that returns to the original text
        // leaves the conversion as the next undo step.
        let editor = chat.read_with(cx, |chat, _| chat.editor.clone());
        editor.update_in(cx, |e, window, cx| {
            use gpui::EntityInputHandler;
            e.select_range(4..7, cx);
            for preedit in ["x", "one"] {
                e.replace_and_mark_text_in_range(None, preedit, None, window, cx);
            }
            e.undo(cx);
        });
        assert_eq!(text(&chat, cx), "see ");
        assert_eq!(chips(&chat, cx), [pasted]);
    }

    #[gpui::test]
    fn converting_a_chip_over_identical_text_undoes_only_the_chip(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let (_home, paths) = store(cx);
        let pasted =
            attachments::import(&paths, attachments::Pending::Text("same".into())).unwrap();
        cx.simulate_input("same");
        cx.simulate_keystrokes(chasm_editor::secondary!("a"));
        chat.update_in(cx, |chat, window, cx| {
            let session = chat.session;
            chat.actions.update(cx, |a, cx| {
                a.set_attachments(session, vec![pasted.clone()], cx)
            });
            chat.edit_as_text(&pasted, window, cx);
        });
        assert!(chips(&chat, cx).is_empty());
        assert_eq!(text(&chat, cx), "same");
        cx.simulate_input("!");
        assert_eq!(text(&chat, cx), "same!");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "same");
        assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
        cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
        assert!(chips(&chat, cx).is_empty());
        assert_eq!(text(&chat, cx), "same");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "");
        assert_eq!(chips(&chat, cx), [pasted]);
    }

    fn picked(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<usize> {
        chat.read_with(cx, |chat, cx| chat.picked(cx))
    }

    /// Two pasted texts attached to the draft, `one` then `two`.
    fn two_chips(
        chat: &Entity<ChatView>,
        cx: &mut VisualTestContext,
    ) -> (tempfile::TempDir, [chasm_model::Attachment; 2]) {
        let (home, paths) = store(cx);
        let made = ["one", "two"]
            .map(|t| attachments::import(&paths, attachments::Pending::Text(t.into())).unwrap());
        chat.update(cx, |chat, cx| {
            let session = chat.session;
            chat.actions
                .update(cx, |a, cx| a.set_attachments(session, made.to_vec(), cx));
        });
        (home, made)
    }

    #[gpui::test]
    fn backspace_at_the_start_picks_a_chip_then_removes_it(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let (_home, [one, two]) = two_chips(&chat, cx);
        cx.simulate_input("hi");
        // Mid-text, Backspace deletes text and leaves the chips be.
        cx.simulate_keystrokes("backspace");
        assert_eq!(text(&chat, cx), "h");
        assert_eq!(picked(&chat, cx), None);
        cx.simulate_keystrokes("left backspace");
        assert_eq!(picked(&chat, cx), Some(1));
        assert_eq!(chips(&chat, cx), [one.clone(), two.clone()]);
        cx.simulate_keystrokes("backspace");
        assert_eq!(chips(&chat, cx), std::slice::from_ref(&one));
        assert_eq!(picked(&chat, cx), Some(0));
        cx.simulate_keystrokes("backspace");
        assert!(chips(&chat, cx).is_empty());
        assert_eq!(picked(&chat, cx), None);
        assert_eq!(text(&chat, cx), "h");
        // Each removal is an undo step that brings its chip back.
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(chips(&chat, cx), std::slice::from_ref(&one));
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(chips(&chat, cx), [one.clone(), two.clone()]);
        assert_eq!(text(&chat, cx), "h");
        cx.simulate_keystrokes(chasm_editor::secondary!("shift-z"));
        assert_eq!(chips(&chat, cx), std::slice::from_ref(&one));
    }

    #[gpui::test]
    fn arrows_move_the_chip_pick_and_escape_or_typing_ends_it(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let (_home, [one, two]) = two_chips(&chat, cx);
        cx.simulate_keystrokes("backspace left");
        assert_eq!(picked(&chat, cx), Some(0));
        cx.simulate_keystrokes("left");
        assert_eq!(picked(&chat, cx), Some(0));
        cx.simulate_keystrokes("right");
        assert_eq!(picked(&chat, cx), Some(1));
        // Past the last chip, back to the text.
        cx.simulate_keystrokes("right");
        assert_eq!(picked(&chat, cx), None);
        cx.simulate_keystrokes("backspace escape");
        assert_eq!(picked(&chat, cx), None);
        assert_eq!(chips(&chat, cx), [one.clone(), two.clone()]);
        cx.simulate_keystrokes("backspace left");
        cx.simulate_input("x");
        assert_eq!(picked(&chat, cx), None);
        assert_eq!(text(&chat, cx), "x");
        // Delete removes a picked chip too.
        cx.simulate_keystrokes("left backspace left delete");
        assert_eq!(chips(&chat, cx), [two]);
        assert_eq!(picked(&chat, cx), Some(0));
    }

    #[gpui::test]
    fn the_pick_goes_through_the_attachments_as_they_show(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let (_home, paths) = store(cx);
        let clip = chasm_model::Attachment::Video {
            path: "/tmp/clip.mp4".into(),
            bytes: 10,
            duration_ms: None,
            poster: None,
        };
        let pasted = attachments::import(&paths, attachments::Pending::Text("one".into())).unwrap();
        chat.update(cx, |chat, cx| {
            let session = chat.session;
            let list = vec![clip.clone(), pasted.clone()];
            chat.actions
                .update(cx, |a, cx| a.set_attachments(session, list, cx));
        });
        // The video without a still is a chip, after the pasted text's
        // tile, so it is the last on screen and Backspace picks it first.
        let shown = chat.read_with(cx, |chat, cx| chat.on_screen(cx));
        assert_eq!(shown, [pasted.clone(), clip.clone()]);
        cx.simulate_keystrokes("backspace");
        assert_eq!(picked(&chat, cx), Some(1));
        cx.simulate_keystrokes("left");
        assert_eq!(picked(&chat, cx), Some(0));
        cx.simulate_keystrokes("right backspace");
        assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));
        assert_eq!(picked(&chat, cx), Some(0));
        // Undone, it comes back where it was in the draft.
        cx.simulate_keystrokes("escape");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(chips(&chat, cx), [clip, pasted]);
    }

    #[gpui::test]
    fn a_pasted_text_s_tile_opens_it_whole_to_copy_or_insert(cx: &mut TestAppContext) {
        use find::tests::frames;

        let (chat, cx) = asked(cx, live(1, ""));
        let (_home, paths) = store(cx);
        let pasted =
            attachments::import(&paths, attachments::Pending::Text("one\ntwo".into())).unwrap();
        cx.simulate_input("see ");
        chat.update(cx, |chat, cx| {
            let session = chat.session;
            (chat.actions).update(cx, |a, cx| {
                a.set_attachments(session, vec![pasted.clone()], cx)
            });
        });
        frames(cx);
        let click = |selector: &'static str, cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.simulate_click(at, gpui::Modifiers::none());
            frames(cx);
        };
        let open =
            |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.pasted_view.is_some());

        click("attachment-0", cx);
        assert!(open(cx));
        assert!(cx.debug_bounds("pasted-view").is_some());
        let lines = chat.read_with(cx, |chat, _| chat.pasted_view_lines());
        assert_eq!(lines, ["one", "two"]);
        // It no longer opens inside the composer.
        assert_eq!(text(&chat, cx), "see ");
        cx.simulate_keystrokes("escape");
        assert!(!open(cx));
        assert_eq!(chips(&chat, cx), std::slice::from_ref(&pasted));

        click("attachment-0", cx);
        click("pasted-copy", cx);
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(copied.as_deref(), Some("one\ntwo"));
        assert!(open(cx));
        click("pasted-insert", cx);
        assert!(!open(cx));
        assert_eq!(text(&chat, cx), "see one\ntwo");
        assert!(chips(&chat, cx).is_empty());
        // Undone, the tile is back.
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(chips(&chat, cx), [pasted]);
    }

    #[gpui::test]
    fn a_long_paste_is_a_chip_unless_pasted_as_text(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let (_home, _paths) = store(cx);
        let long = "a line of a long paste\n".repeat(attachments::LARGE_PASTE / 10);
        let paste = |keys: &str, cx: &mut VisualTestContext| {
            let item = gpui::ClipboardItem::new_string(long.clone());
            cx.update(|_, cx| cx.set_global(chasm_editor::ClipboardOverride(Some(item))));
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
        };

        cx.simulate_input("before");
        paste(chasm_editor::secondary!("shift-v"), cx);
        assert_eq!(text(&chat, cx), format!("before{long}"));
        assert!(chips(&chat, cx).is_empty());

        cx.simulate_input("!");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), format!("before{long}"));
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "before");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "");
        paste(chasm_editor::secondary!("v"), cx);
        assert_eq!(text(&chat, cx), "");
        assert!(matches!(
            chips(&chat, cx)[..],
            [chasm_model::Attachment::Text { .. }]
        ));
        // The new chip says how to paste as text, until the text changes.
        assert!(chat.read_with(cx, |chat, _| chat.fresh_paste));
        cx.simulate_input("x");
        assert!(!chat.read_with(cx, |chat, _| chat.fresh_paste));
    }

    #[gpui::test]
    fn cmd_s_stashes_the_draft_and_the_stash_tab_restores_it(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let notice = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                Actions::global(cx)
                    .read(cx)
                    .notice(session(1))
                    .map(str::to_owned)
            })
        };
        cx.simulate_keystrokes(chasm_editor::secondary!("s"));
        assert!(notice(cx).is_some_and(|n| n.starts_with("Nothing to stash")));

        // Typed and not saved yet, it goes at once, and not to the agent.
        cx.simulate_input("long prompt");
        cx.simulate_keystrokes(chasm_editor::secondary!("s"));
        assert_eq!(text(&chat, cx), "");
        assert_eq!(sent(cx), 0);
        assert!(cx.update(|_, cx| {
            Actions::global(cx)
                .read(cx)
                .draft(session(1))
                .is_some_and(|d| d.sending())
        }));
        assert!(cx.debug_bounds("stash-tab").is_none());

        // chasmd's stash shows as a tab, which opens its drawer; Escape
        // closes it.
        let id = chasm_client::new_action_id();
        let stashed = chasm_protocol::LiveSnapshot {
            stash: vec![chasm_protocol::StashedDraft {
                id,
                text: "long prompt".into(),
                attachments: Vec::new(),
                stashed_ms: 0,
            }],
            ..live(2, "")
        };
        serve_live(cx, vec![(1, stashed)], 1);
        let tab = cx.debug_bounds("stash-tab").expect("the stash tab");
        assert!(cx.debug_bounds("stash-drawer").is_none());
        cx.simulate_click(tab.center(), gpui::Modifiers::none());
        assert!(cx.debug_bounds("stash-drawer").is_some());
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("stash-drawer").is_none());
    }

    #[gpui::test]
    fn a_stashed_row_restores_though_a_frame_comes_between_press_and_release(
        cx: &mut TestAppContext,
    ) {
        let id = chasm_client::new_action_id();
        let stashed = chasm_protocol::LiveSnapshot {
            stash: vec![chasm_protocol::StashedDraft {
                id,
                text: "long prompt".into(),
                attachments: Vec::new(),
                stashed_ms: 0,
            }],
            ..live(1, "")
        };
        let (_chat, cx) = asked(cx, stashed);
        let tab = cx.debug_bounds("stash-tab").expect("the stash tab");
        cx.simulate_click(tab.center(), gpui::Modifiers::none());
        let drawer = cx.debug_bounds("stash-drawer").expect("the drawer");
        let row = gpui::point(drawer.center().x, drawer.bottom() - gpui::px(16.));
        cx.simulate_mouse_down(row, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(row, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| {
            Actions::global(cx)
                .read(cx)
                .is_busy(&crate::actions::Busy::Stashed(session(1), id))
        }));
        assert!(cx.debug_bounds("stash-drawer").is_none());
    }

    /// `session(1)`'s `Live` with chasmd's list of commands, `commands`
    /// of `commanding`, and `pending` if a fresh one is on its way.
    fn cataloged(pending: bool, commands: bool) -> chasm_protocol::LiveSnapshot {
        let commands = if commands {
            commanding().state.commands
        } else {
            Vec::new()
        };
        chasm_protocol::LiveSnapshot {
            catalog: Some(chasm_protocol::CommandCatalog {
                commands,
                models: Vec::new(),
                pending,
            }),
            ..live(1, "")
        }
    }

    #[gpui::test]
    fn the_menu_says_it_is_loading_until_the_list_is_in(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, cataloged(true, false));
        let shows = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.debug_bounds(selector).is_some()
        };
        cx.simulate_input("/zz");
        assert!(shows("commands-loading", cx));
        assert_eq!(menu(&chat, cx), Vec::<String>::new());

        // Once read, the list rules out what was typed, and offers the rest.
        serve_live(cx, vec![(1, cataloged(false, true))], 1);
        assert!(!shows("commands-loading", cx));
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        cx.simulate_keystrokes("backspace backspace");
        cx.simulate_input("com");
        assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
        assert!(!shows("commands-refreshing", cx));

        // A list read before shows while a fresh one is on its way.
        serve_live(cx, vec![(1, cataloged(true, true))], 2);
        assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
        assert!(shows("commands-refreshing", cx));
    }

    #[gpui::test]
    fn tab_chooses_an_agent_by_its_mention(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/exp");
        assert_eq!(menu(&chat, cx), ["[Explore]"]);
        cx.simulate_keystrokes("tab");
        assert_eq!(text(&chat, cx), "@agent-Explore ");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), "/exp", "choosing wasn't one undo step");
    }

    #[gpui::test]
    fn escape_closes_the_menu_until_the_word_is_left(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/c");
        cx.simulate_keystrokes("escape");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        assert_eq!(text(&chat, cx), "/c");
        // Typing on in the word keeps it closed.
        cx.simulate_input("o");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        // Enter sends what is typed.
        cx.simulate_keystrokes("enter");
        assert_eq!(sent(cx), 1);
    }

    /// The rows after a send of `id`: its row's index, and that the status
    /// row ends them and nothing shows in the dock.
    fn sent_frame(
        chat: &Entity<ChatView>,
        id: chasm_model::ActionId,
        cx: &mut VisualTestContext,
    ) -> usize {
        cx.run_until_parked();
        let bubble = cx.debug_bounds("prompt-bubble").unwrap();
        chat.update_in(cx, |chat, window, cx| {
            let origin = bubble
                .origin
                .scale(window.scale_factor())
                .map(|p| p.round());
            let fill = window
                .painted_quads()
                .into_iter()
                .find(|q| q.bounds.origin == origin)
                .expect("painted prompt bubble")
                .background
                .as_solid();
            assert_eq!(
                fill,
                Some(style::panel2().into()),
                "prompt changed brightness"
            );
            let key = RowKey::Item(ScopeId::Main {}, ItemId::for_action(id));
            let rows: Vec<&RowKey> = chat.rows.iter().map(|r| &r.key).collect();
            assert_eq!(rows.last(), Some(&&RowKey::Status), "{rows:?}");
            assert!(chat.dock(window, cx).is_none(), "the dock showed");
            chat.rows
                .iter()
                .position(|r| r.key == key)
                .unwrap_or_else(|| panic!("the prompt's row is missing: {rows:?}"))
        })
    }

    /// A chat's rows are as tall when it takes input as when another
    /// pane does, so focus moving between panes moves nothing in it.
    #[gpui::test]
    fn rows_are_as_tall_whichever_pane_has_focus(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let chat = chats[0].clone();
        // Taller than the viewport, which the rows below it end.
        let filler = (1..=120)
            .map(|n| format!("line {n}\n\n"))
            .collect::<String>();
        let earlier = reply(1, &filler, ItemStatus::Complete);
        let action: chasm_model::ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let mut prompt = reply(2, "", ItemStatus::Complete);
        prompt.item.body = ItemBody::UserMessage {
            text: "change it".into(),
            attachments: Vec::new(),
            action: Some(action),
            source: None,
            steers: None,
        };
        let mut answer = reply(3, "", ItemStatus::Complete);
        answer.item.body = ItemBody::AssistantText {
            text: "Done.".into(),
            resume_at: Some("u3".into()),
        };
        serve_timeline(cx, 1, vec![earlier, prompt, answer]);
        // How far the list scrolls: the rows' heights less the viewport's.
        let height = |cx: &mut VisualTestContext| {
            chat.update(cx, |_, cx| cx.notify());
            cx.update(|window, _| window.refresh());
            find::tests::frames(cx);
            chat.read_with(cx, |chat, _| chat.list.max_offset_for_scrollbar().y)
        };
        let active = height(cx);
        assert!(active > px(0.), "the transcript fits its viewport");
        for mode in [Mode::ReadOnly, Mode::Suspended, Mode::Active] {
            chat.update(cx, |chat, cx| chat.set_mode(mode, cx));
            assert_eq!(height(cx), active, "{mode:?}");
        }
    }

    /// A turn's end changes what the status row shows, from what the turn
    /// is doing to what its reply offers, in place: every row keeps its
    /// bounds, so nothing moves.
    #[gpui::test]
    fn a_turns_end_moves_nothing(cx: &mut TestAppContext) {
        use chasm_model::{TurnCause, TurnEnd, TurnId, TurnOutcome, TurnState, WorkClock};
        let (chats, cx) = mount_split(cx);
        let chat = chats[0].clone();
        let turn = TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        let mut l = live(1, "");
        l.state.turn = TurnState::Running {
            turn,
            cause: TurnCause::Prompt {
                action: None,
                message: None,
            },
            since_ms: 7,
            work: WorkClock::start(7),
        };
        l.state.last_turn = Some(turn);
        serve_live(
            cx,
            vec![(1, l.clone()), (2, live(1, "")), (3, live(1, ""))],
            0,
        );
        // Taller than the viewport, so the list scrolls to its end.
        let filler = (1..=120)
            .map(|n| format!("line {n}\n\n"))
            .collect::<String>();
        let earlier = reply(0, &filler, ItemStatus::Complete);
        let mut prompt = reply(1, "", ItemStatus::Complete);
        prompt.item.body = ItemBody::UserMessage {
            text: "change it".into(),
            attachments: Vec::new(),
            action: None,
            source: None,
            steers: None,
        };
        let mut answer = reply(2, "", ItemStatus::Complete);
        answer.item.body = ItemBody::AssistantText {
            text: "Done.".into(),
            resume_at: Some("u2".into()),
        };
        for row in [&mut prompt, &mut answer] {
            row.item.turn = Some(turn);
        }
        serve_timeline(cx, 1, vec![earlier, prompt, answer]);
        // How tall the transcript is, and where its status row is.
        let layout = |cx: &mut VisualTestContext| {
            chat.update(cx, |_, cx| cx.notify());
            cx.update(|window, _| window.refresh());
            find::tests::frames(cx);
            let height = chat.read_with(cx, |chat, _| chat.list.max_offset_for_scrollbar().y);
            (height, cx.debug_bounds("status-row"))
        };
        let running = layout(cx);
        assert!(running.0 > px(0.), "the transcript fits its viewport");
        assert!(running.1.is_some(), "no status row");
        assert!(cx.debug_bounds("copy-reply").is_none(), "offered mid-turn");

        l.state.turn = TurnState::Idle {};
        l.state.last_turn_end = Some(TurnEnd {
            turn,
            outcome: TurnOutcome::Completed {},
            since_ms: 7,
            at_ms: 4007,
        });
        l.state.last_worked_ms = Some(4000);
        serve_live(cx, vec![(1, l)], 1);
        assert_eq!(layout(cx), running);
        let copy = cx.debug_bounds("copy-reply").expect("the reply's actions");
        let status = running.1.unwrap();
        assert!(
            status.contains(&copy.center()),
            "{copy:?} not in {status:?}"
        );
    }

    #[gpui::test]
    fn steer_clock_skips_fast_pickup_and_clears_without_moving_the_bubble(cx: &mut TestAppContext) {
        use std::time::Duration;
        let mut l = running_live();
        let (chats, cx) = mount_split(cx);
        serve_live(
            cx,
            vec![(1, l.clone()), (2, live(1, "")), (3, live(1, ""))],
            0,
        );
        let action = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let mut row = reply(1, "", ItemStatus::Complete);
        row.item.id = ItemId::for_action(action);
        row.item.body = ItemBody::UserMessage {
            text: "Make it teal.".into(),
            attachments: vec![],
            action: Some(action),
            source: None,
            steers: None,
        };
        serve_timeline(cx, 1, vec![row]);
        let layout = |cx: &mut VisualTestContext, ms| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            chats[0].update(cx, |_, cx| cx.notify());
            cx.update(|window, _| window.refresh());
            find::tests::frames(cx);
            (
                cx.debug_bounds("prompt-bubble").unwrap(),
                cx.debug_bounds("steer-clock").is_some(),
            )
        };
        // Keep the full delay on the test executor's clock.
        l.state.pending_steers.push(chasm_model::PendingSteer {
            action,
            turn: chasm_model::TurnId {
                run: chasm_model::RunSeq(1),
                n: 2,
            },
            since_ms: i64::MAX,
        });
        serve_live(cx, vec![(1, l.clone())], 1);
        let (bubble, clock) = layout(cx, 0);
        assert!(!clock);
        assert_eq!(layout(cx, 171), (bubble, false));
        serve_live(cx, vec![(1, running_live())], 2);
        assert_eq!(layout(cx, 250), (bubble, false));

        serve_live(cx, vec![(1, l)], 3);
        assert_eq!(layout(cx, 249), (bubble, false));
        assert_eq!(layout(cx, 1), (bubble, true));
        serve_live(cx, vec![(1, running_live())], 4);
        assert_eq!(layout(cx, 0), (bubble, false));
    }

    #[gpui::test]
    fn rejecting_a_prompt_restores_it_before_new_typing(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        cx.simulate_input("first");
        cx.simulate_keystrokes("enter");
        assert!(cx.debug_bounds("stop-live").is_some());
        cx.simulate_input("second");
        assert!(cx.debug_bounds("stop-live").is_none());
        assert!(cx.debug_bounds("Queue").is_some());
        assert_eq!(text(&chat, cx), "second");
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let action_id = hub
                .acted()
                .iter()
                .find(|(_, a)| matches!(a, chasm_protocol::Action::Send { .. }))
                .unwrap()
                .0;
            hub.apply_events(
                vec![chasm_client::Event::Ack {
                    action_id,
                    result: chasm_protocol::ActResult::Rejected {
                        reason: chasm_protocol::Rejection::RunUnavailable {},
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "first\n\nsecond");
        assert!(cx.debug_bounds("prompt-bubble").is_none());
        assert!(cx.debug_bounds("status-row").is_none());
        cx.simulate_keystrokes(chasm_editor::secondary!("a"));
        cx.simulate_keystrokes("backspace");
        assert_eq!(text(&chat, cx), "");
        assert!(cx.debug_bounds("Write a follow-up").is_none());
        assert!(cx.debug_bounds("stop-live").is_none());
    }

    /// Enter on an idle session shows the prompt in the transcript at once,
    /// as the user message it becomes, and keeps that row at that place
    /// through chasmd's queue, the write, the turn's start and the echo,
    /// with the status row under it and nothing in the dock.
    #[gpui::test]
    fn a_prompt_sent_in_this_view_lands_and_the_button_swaps(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        // The view has been open a while.
        chat.update(cx, |c, _| {
            c.opened = std::time::Instant::now() - std::time::Duration::from_secs(5)
        });
        // Nothing was sent: nothing lands, and the button has settled.
        chat.read_with(cx, |c, _| assert!(c.landing.is_empty()));
        cx.simulate_input("hello");
        cx.simulate_keystrokes("enter");
        let id = cx.update(|_, cx| {
            let a = Actions::global(cx).read(cx);
            a.prompts.all(session(1)).next().unwrap().id
        });
        cx.run_until_parked();
        let item = ItemId::for_action(id);
        chat.read_with(cx, |c, _| assert!(c.landing.contains_key(&item)));
        let (t, swap) = cx.update(|_, cx| {
            chat.read_with(cx, |c, cx| {
                (c.landing_progress(&item, cx), c.action_swap(true, cx))
            })
        });
        assert!(t.is_some_and(|t| t < 1.), "{t:?}");
        assert!(swap.is_some_and(|t| t < 1.), "{swap:?}");
        // With reduced motion both are at their end at once.
        cx.update(|_, cx| cx.set_reduce_motion(true));
        let (t, swap) = cx.update(|_, cx| {
            chat.read_with(cx, |c, cx| {
                (c.landing_progress(&item, cx), c.action_swap(true, cx))
            })
        });
        assert_eq!((t, swap), (None, None));
        // A prompt this view never saw go out, such as one it loaded, is
        // at rest.
        cx.update(|_, cx| cx.set_reduce_motion(false));
        let other = ItemId::user("loaded");
        assert_eq!(
            cx.update(|_, cx| chat.read_with(cx, |c, cx| c.landing_progress(&other, cx))),
            None
        );
    }

    /// An idle session whose last turn ended as `outcome`, and its
    /// transcript: the turn's prompt, then an error notice of `notice_turn`.
    fn errored(
        outcome: chasm_model::TurnOutcome,
        notice_turn: Option<chasm_model::TurnId>,
    ) -> (
        chasm_protocol::LiveSnapshot,
        Vec<chasm_protocol::TimelineRow>,
    ) {
        let turn = chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        let mut l = live(1, "");
        l.state.last_turn = Some(turn);
        l.state.last_turn_end = Some(chasm_model::TurnEnd {
            turn,
            outcome,
            since_ms: 0,
            at_ms: 1000,
        });
        let mut prompt = reply(0, "", ItemStatus::Complete);
        prompt.item.turn = Some(turn);
        prompt.item.body = ItemBody::UserMessage {
            text: "fix the lexer".into(),
            attachments: Vec::new(),
            action: None,
            source: None,
            steers: None,
        };
        let mut error = reply(1, "", ItemStatus::Complete);
        error.item.turn = notice_turn;
        error.item.body = ItemBody::Notice {
            notice: chasm_model::Notice::Error {
                message: "API Error: 529 overloaded".into(),
            },
        };
        (l, vec![prompt, error])
    }

    /// `session(1)`'s chat, focused, with `live` and `rows`.
    fn transcript(
        cx: &mut TestAppContext,
        live: chasm_protocol::LiveSnapshot,
        rows: Vec<chasm_protocol::TimelineRow>,
    ) -> (Entity<ChatView>, &mut VisualTestContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(
            cx,
            vec![(1, live), (2, self::live(1, "")), (3, self::live(1, ""))],
            0,
        );
        serve_timeline(cx, 1, rows);
        for n in 2..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        find::tests::frames(cx);
        (chat, cx)
    }

    fn sends(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).acted().iter())
                .filter_map(|(_, a)| match a {
                    chasm_protocol::Action::Send { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    /// Try again resends a failed turn's prompt once: the prompt on its
    /// way takes the button away until the turn it starts ends.
    #[gpui::test]
    fn try_again_resends_a_failed_turn_s_prompt_once(cx: &mut TestAppContext) {
        let failed = chasm_model::TurnOutcome::Error {
            message: "API Error: 529 overloaded".into(),
        };
        let turn = chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        let (l, rows) = errored(failed, Some(turn));
        let (chat, cx) = transcript(cx, l.clone(), rows);
        let again = cx
            .debug_bounds("retry")
            .expect("Try again on a failed turn");
        cx.simulate_click(again.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(sends(cx), ["fix the lexer"]);
        // Pressed again while the resend is on its way.
        let press = |cx: &mut VisualTestContext| {
            if let Some(again) = cx.debug_bounds("retry") {
                cx.simulate_click(again.center(), Default::default());
                cx.run_until_parked();
            }
        };
        press(cx);
        assert_eq!(text(&chat, cx), "");

        // chasmd takes it and queues it; the agent is still idle.
        let id = cx.update(|_, cx| {
            Actions::global(cx)
                .read(cx)
                .prompts
                .all(session(1))
                .next()
                .unwrap()
                .id
        });
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let ack = chasm_client::Event::Ack {
                action_id: id,
                result: chasm_protocol::ActResult::Done {
                    created: None,
                    draft_rev: Some(chasm_protocol::DraftRev(2)),
                },
            };
            hub.apply_events(vec![ack], cx);
        });
        let mut queued = l.clone();
        queued.queued.push(chasm_protocol::QueuedPrompt {
            action: id,
            text: "fix the lexer".into(),
            attachments: Vec::new(),
            mode: chasm_protocol::SendMode::Queue,
            queued_ms: 0,
        });
        serve_live(cx, vec![(1, queued)], 1);
        press(cx);
        // Written, before the agent starts its turn or echoes it.
        serve_live(cx, vec![(1, l)], 2);
        press(cx);
        assert_eq!(sends(cx), ["fix the lexer"]);
        assert_eq!(text(&chat, cx), "");
    }

    /// An error that didn't end a failed turn, such as a speed change the
    /// agent refused, has no prompt to try again.
    #[gpui::test]
    fn try_again_is_only_for_a_failed_turn(cx: &mut TestAppContext) {
        let turn = chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        // Reported while idle, after the turn completed.
        let (l, rows) = errored(chasm_model::TurnOutcome::Completed {}, None);
        let (_, cx) = transcript(cx, l, rows);
        assert!(cx.debug_bounds("retry").is_none(), "offered while idle");
        // Reported during a turn that then completed.
        let (l, rows) = errored(chasm_model::TurnOutcome::Completed {}, Some(turn));
        serve_live(cx, vec![(1, l)], 1);
        serve_timeline(cx, 1, rows);
        find::tests::frames(cx);
        assert!(cx.debug_bounds("retry").is_none(), "offered mid-turn");
    }

    #[gpui::test]
    fn the_paperclip_attaches_the_files_picked(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        let clip = cx.debug_bounds("composer-attach").expect("a paperclip");
        cx.simulate_click(clip.center(), gpui::Modifiers::none());
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && options.multiple && !options.directories);
            Some(vec!["/tmp/notes.txt".into(), "/tmp/x.rs".into()])
        });
        cx.run_until_parked();
        let text = chat.read_with(cx, |c, cx| c.editor.read(cx).text().to_owned());
        assert_eq!(text, "@/tmp/notes.txt @/tmp/x.rs ");
        // Cancelled, the dialog leaves the draft as it was.
        cx.simulate_click(clip.center(), gpui::Modifiers::none());
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        let after = chat.read_with(cx, |c, cx| c.editor.read(cx).text().to_owned());
        assert_eq!(after, text);
        // Files chosen after focus moved to another pane land once the
        // chat has it back.
        cx.simulate_click(clip.center(), gpui::Modifiers::none());
        chat.update(cx, |c, cx| c.set_mode(Mode::ReadOnly, cx));
        cx.simulate_path_prompt_response(|_| Some(vec!["/tmp/late.md".into()]));
        find::tests::frames(cx);
        chat.update(cx, |c, cx| c.set_mode(Mode::Active, cx));
        find::tests::frames(cx);
        let late = chat.read_with(cx, |c, cx| c.editor.read(cx).text().to_owned());
        assert_eq!(late, format!("{text}@/tmp/late.md "));
        // Under the palette, which runs "Attach files…", the command waits
        // only on a worktree that is there.
        chat.update(cx, |c, cx| c.set_mode(Mode::Suspended, cx));
        assert_eq!(chat.read_with(cx, |c, cx| c.attach_blocked(cx)), None);
        chat.update(cx, |c, cx| c.set_checkout_missing(true, cx));
        assert!(chat.read_with(cx, |c, cx| c.attach_blocked(cx)).is_some());
    }

    #[gpui::test]
    fn a_prompt_sent_to_an_idle_session_keeps_its_row(cx: &mut TestAppContext) {
        use chasm_protocol::{OutboxRow, OutboxStatus, QueuedPrompt, SendMode};
        let (chat, cx) = asked(cx, live(1, ""));
        cx.update(|_, cx| cx.set_reduce_motion(true));
        assert!(chat.read_with(cx, |c, _| c.rows.iter().all(|r| r.key != RowKey::Status)));
        cx.simulate_input("hello");
        let slot = cx.debug_bounds("composer-action").unwrap();
        cx.simulate_keystrokes("enter");
        let id = cx.update(|_, cx| {
            let a = Actions::global(cx).read(cx);
            let ids: Vec<_> = a.prompts.all(session(1)).map(|p| p.id).collect();
            assert_eq!(ids.len(), 1);
            ids[0]
        });
        let at = sent_frame(&chat, id, cx);
        let bubble = cx.debug_bounds("prompt-bubble").unwrap();
        let stop = cx
            .debug_bounds("stop-live")
            .expect("stoppable before its turn");
        let check_composer = |cx: &mut VisualTestContext, selector| {
            assert_eq!(cx.debug_bounds("prompt-bubble"), Some(bubble));
            assert_eq!(cx.debug_bounds("composer-action"), Some(slot));
            assert_eq!(cx.debug_bounds(selector), Some(stop));
            assert!(cx.debug_bounds("Write a follow-up").is_some());
        };
        check_composer(cx, "stop-live");
        assert_eq!(
            chat.read_with(cx, |c, _| c.status),
            Some(model::Status::Working {
                since_ms: chat.read_with(cx, |c, _| c.sent[0].sent_ms),
                prior_ms: 0,
            })
        );

        let mut l = live(1, "");
        l.queued.push(QueuedPrompt {
            action: id,
            text: "hello".into(),
            attachments: Vec::new(),
            mode: SendMode::Queue,
            queued_ms: 0,
        });
        serve_live(cx, vec![(1, l.clone())], 1);
        assert_eq!(sent_frame(&chat, id, cx), at, "queued");
        check_composer(cx, "stop-live");

        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            let ack = chasm_client::Event::Ack {
                action_id: id,
                result: chasm_protocol::ActResult::Done {
                    created: None,
                    draft_rev: Some(chasm_protocol::DraftRev(2)),
                },
            };
            hub.apply_events(vec![ack], cx);
        });
        assert_eq!(sent_frame(&chat, id, cx), at, "acknowledged");
        check_composer(cx, "stop-live");

        l.queued.clear();
        l.outbox.push(OutboxRow {
            intent_id: "dispatch".into(),
            kind: "user".into(),
            status: OutboxStatus::Pending,
            created_ms: 0,
            text: Some("hello".into()),
            attachments: Vec::new(),
            action: Some(id),
        });
        serve_live(cx, vec![(1, l.clone())], 2);
        assert_eq!(sent_frame(&chat, id, cx), at, "being written");
        check_composer(cx, "stop-live");

        l.outbox.clear();
        let turn = chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        l.state.turn = chasm_model::TurnState::Running {
            turn,
            cause: chasm_model::TurnCause::Prompt {
                action: Some(id),
                message: None,
            },
            since_ms: 7,
            work: chasm_model::WorkClock::start(7),
        };
        l.state.last_turn = Some(turn);
        serve_live(cx, vec![(1, l.clone())], 3);
        assert_eq!(sent_frame(&chat, id, cx), at, "written, its turn runs");
        check_composer(cx, "stop-live");

        let echo = chasm_protocol::TimelineRow {
            pos: chasm_protocol::TimelinePos(0),
            rev: chasm_protocol::ItemRev { epoch: 1, n: 1 },
            item: chasm_model::Item {
                id: ItemId::for_action(id),
                scope: ScopeId::Main {},
                parent: None,
                turn: Some(turn),
                status: ItemStatus::Complete,
                at_ms: 0,
                body: ItemBody::UserMessage {
                    text: "hello".into(),
                    attachments: Vec::new(),
                    action: Some(id),
                    source: None,
                    steers: None,
                },
            },
            text_total: None,
        };
        {
            use chasm_client::Event;
            use chasm_protocol::{Op, Row as WireRow, ServerMsg, SubId};
            let handle = hub.read_with(cx, |hub, _| {
                hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
            });
            let msg = ServerMsg::Delta {
                sub: SubId(201),
                seq: 1,
                ops: vec![Op::Upsert(Box::new(WireRow::Item(echo)))],
            };
            hub.update(cx, |hub, cx| {
                hub.apply_events(vec![Event::Topic { handle, msg }], cx)
            });
        }
        assert_eq!(sent_frame(&chat, id, cx), at, "echoed");
        check_composer(cx, "stop-live");
        cx.simulate_click(stop.center(), Default::default());
        assert!(interrupting(cx));
        cx.update(|_, cx| {
            assert_eq!(
                Actions::global(cx).read(cx).prompts.all(session(1)).count(),
                0
            );
        });

        l.state.turn = chasm_model::TurnState::Idle {};
        l.state.last_turn_end = Some(chasm_model::TurnEnd {
            turn,
            outcome: chasm_model::TurnOutcome::Completed {},
            since_ms: 1000,
            at_ms: 5000,
        });
        l.state.last_worked_ms = Some(4000);
        serve_live(cx, vec![(1, l)], 4);
        assert_eq!(sent_frame(&chat, id, cx), at, "the turn ended");
        assert!(cx.debug_bounds("Write a follow-up").is_none());
        assert_eq!(
            chat.read_with(cx, |c, _| c.status),
            Some(model::Status::Ended {
                turn,
                outcome: model::Outcome::Completed,
                ms: Some(4000),
            })
        );
    }

    /// Answers the composer's ask for earlier prompts with `prompts`.
    fn list_prompts(chat: &Entity<ChatView>, prompts: &[&str], cx: &mut VisualTestContext) {
        chat.update(cx, |chat, cx| {
            let (req, ..) = chat.recall.asked.clone().expect("prompts asked for");
            let body = Ok(chasm_protocol::FetchBody::PromptHistory {
                prompts: prompts.iter().map(|p| (*p).to_owned()).collect(),
            });
            chat.recall_listed(&crate::sync::Fetched { req, body }, cx);
        });
        cx.run_until_parked();
    }

    fn asked_prompts(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        chat.read_with(cx, |chat, _| chat.recall.asked.is_some())
    }

    fn caret(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> usize {
        chat.read_with(cx, |chat, cx| chat.editor.read(cx).selected_range().start)
    }

    /// PageUp and PageDown in a draft that fits page the transcript: up
    /// leaves its end and stops following it, and down back to the end
    /// follows it again. A draft that scrolls keeps the keys.
    #[gpui::test]
    fn page_keys_in_the_composer_page_the_transcript(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let rows = (1..200)
            .map(|n| {
                reply(
                    n,
                    "a reply\n\nwith lines",
                    chasm_model::ItemStatus::Complete,
                )
            })
            .collect();
        serve_timeline(cx, 1, rows);
        for n in 2..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        find::tests::frames(cx);
        let top = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| {
                let top = chat.list.logical_scroll_top();
                (top.item_ix, top.offset_in_item)
            })
        };
        let following = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| chat.list.is_following_tail())
        };
        assert!(following(cx));
        let end = top(cx);

        cx.simulate_input("short draft");
        cx.simulate_keystrokes("pageup");
        find::tests::frames(cx);
        assert!(!following(cx));
        let up = top(cx);
        assert!(up < end, "{up:?} from {end:?}");
        assert_eq!(text(&chat, cx), "short draft");
        cx.simulate_keystrokes("pageup");
        find::tests::frames(cx);
        assert!(top(cx) < up);

        cx.simulate_keystrokes("pagedown pagedown");
        find::tests::frames(cx);
        assert!(following(cx));

        // A draft taller than the composer pages itself.
        cx.simulate_keystrokes("pageup");
        find::tests::frames(cx);
        let read_at = top(cx);
        chat.update(cx, |chat, cx| {
            chat.editor
                .update(cx, |e, cx| e.set_text(&"line\n".repeat(60), cx));
        });
        find::tests::frames(cx);
        assert!(chat.read_with(cx, |chat, cx| chat.editor.read(cx).overflows()));
        let at = caret(&chat, cx);
        cx.simulate_keystrokes("pagedown");
        find::tests::frames(cx);
        assert_ne!(caret(&chat, cx), at);
        assert_eq!(top(cx), read_at);
        assert!(!following(cx));
    }

    /// With the completion menu open, the page keys page its choices and
    /// leave the transcript where it is.
    #[gpui::test]
    fn page_keys_page_an_open_completion_menu(cx: &mut TestAppContext) {
        use chasm_model::{AgentCommand, CommandKind};
        let mut l = commanding();
        l.state.commands = (0..40)
            .map(|n| AgentCommand {
                kind: CommandKind::Command,
                name: format!("cmd{n:02}"),
                description: None,
                argument_hint: None,
                source: None,
            })
            .collect();
        let rows = (1..200)
            .map(|n| {
                reply(
                    n,
                    "a reply\n\nwith lines",
                    chasm_model::ItemStatus::Complete,
                )
            })
            .collect();
        let (chat, cx) = transcript(cx, l, rows);
        let following = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| chat.list.is_following_tail())
        };
        let selected =
            |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.completing.selected);
        cx.simulate_input("/cmd");
        find::tests::frames(cx);
        assert_eq!(selected(cx), 0);
        cx.simulate_keystrokes("pagedown");
        find::tests::frames(cx);
        let page = selected(cx);
        assert!(page > 1 && page < 39, "paged to {page}");
        assert!(following(cx));
        cx.simulate_keystrokes("pagedown pagedown pagedown pagedown pagedown");
        find::tests::frames(cx);
        // Paging stops at the ends rather than wrapping.
        assert_eq!(selected(cx), 39);
        cx.simulate_keystrokes("pageup");
        find::tests::frames(cx);
        let up = selected(cx);
        assert!(up > 0 && up < 38, "paged up to {up}");
        cx.simulate_keystrokes("pageup pageup pageup pageup pageup");
        find::tests::frames(cx);
        assert_eq!(selected(cx), 0);
        assert!(following(cx));
        assert_eq!(text(&chat, cx), "/cmd");
    }

    #[gpui::test]
    fn up_recalls_earlier_prompts_and_down_brings_back_the_draft(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("my draft");
        cx.simulate_keystrokes("up");
        list_prompts(&chat, &["newest", "older\nsecond line", "oldest"], cx);
        assert_eq!(text(&chat, cx), "newest");
        // The recalled prompt previews: the draft saved is still the one
        // typed.
        assert_eq!(follow_up(cx), "my draft");
        cx.simulate_keystrokes("up");
        // A multi-line prompt shows with the caret at its start, so ↑
        // goes on walking back.
        assert_eq!(text(&chat, cx), "older\nsecond line");
        assert_eq!(caret(&chat, cx), 0);
        cx.simulate_keystrokes("up up");
        assert_eq!(text(&chat, cx), "oldest");
        // The oldest stays.
        cx.simulate_keystrokes("up");
        assert_eq!(text(&chat, cx), "oldest");
        cx.simulate_keystrokes("down");
        assert_eq!(text(&chat, cx), "older\nsecond line");
        // With the caret at its end, ↓ goes on walking forward.
        assert_eq!(caret(&chat, cx), "older\nsecond line".len());
        cx.simulate_keystrokes("down");
        assert_eq!(text(&chat, cx), "newest");
        cx.simulate_keystrokes("down");
        assert_eq!(text(&chat, cx), "my draft");
        // ↓ past the draft is the editor's again.
        cx.simulate_keystrokes("down");
        assert_eq!(text(&chat, cx), "my draft");
        assert!(!asked_prompts(&chat, cx));
    }

    #[gpui::test]
    fn a_recalled_prompt_is_the_draft_once_edited_or_sent(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("my draft");
        cx.simulate_keystrokes("up");
        list_prompts(&chat, &["newest", "older"], cx);
        // Undo takes the walk back to the draft.
        chat.update(cx, |chat, cx| {
            chat.editor.update(cx, |e, cx| assert!(e.undo(cx)))
        });
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "my draft");
        chat.read_with(cx, |chat, _| assert!(!chat.recall.walking()));
        // An edit makes the recalled prompt the draft.
        cx.simulate_keystrokes("up");
        list_prompts(&chat, &["newest", "older"], cx);
        cx.simulate_keystrokes("end");
        cx.simulate_input("!");
        assert_eq!(follow_up(cx), "newest!");
        // Sending one unedited sends it, in place of the draft.
        chat.update(cx, |chat, cx| {
            chat.editor.update(cx, |e, cx| e.replace_all("", cx))
        });
        cx.simulate_input("other draft");
        cx.simulate_keystrokes("up");
        list_prompts(&chat, &["newest", "older"], cx);
        cx.simulate_keystrokes("up");
        assert_eq!(text(&chat, cx), "older");
        assert_eq!(follow_up(cx), "other draft");
        cx.simulate_keystrokes("enter");
        let sent: Vec<String> = cx.update(|_, cx| {
            let actions = Actions::global(cx).read(cx);
            actions
                .prompts
                .all(session(1))
                .map(|p| p.text.clone())
                .collect()
        });
        assert_eq!(sent, ["older"]);
    }

    #[gpui::test]
    fn up_and_down_move_in_a_multi_line_draft_first(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("first");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("second");
        assert_eq!(text(&chat, cx), "first\nsecond");
        // From the last line, ↑ moves the caret up a line.
        cx.simulate_keystrokes("up");
        assert!(!asked_prompts(&chat, cx));
        assert!(caret(&chat, cx) <= "first".len());
        // From the first, it recalls.
        cx.simulate_keystrokes("up");
        list_prompts(&chat, &["earlier"], cx);
        assert_eq!(text(&chat, cx), "earlier");
        cx.simulate_keystrokes("down");
        assert_eq!(text(&chat, cx), "first\nsecond");
    }

    #[gpui::test]
    fn a_late_list_leaves_a_caret_that_moved_on(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("first");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("second");
        cx.simulate_keystrokes("up up");
        assert!(asked_prompts(&chat, cx));
        // Down to the second line before the list comes.
        cx.simulate_keystrokes("down");
        list_prompts(&chat, &["earlier"], cx);
        assert_eq!(text(&chat, cx), "first\nsecond");
        // The list is kept: the next ↑ from the first line walks at once.
        cx.simulate_keystrokes("up up");
        assert!(!asked_prompts(&chat, cx));
        assert_eq!(text(&chat, cx), "earlier");
    }

    #[gpui::test]
    fn up_and_down_stay_in_an_open_menu(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/com");
        assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
        cx.simulate_keystrokes("down");
        assert_eq!(menu(&chat, cx), ["/commit", "[/compact]"]);
        cx.simulate_keystrokes("up");
        assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
        assert!(!asked_prompts(&chat, cx));
        assert_eq!(text(&chat, cx), "/com");
        // A recalled command opens no menu, so ↑ walks on.
        cx.simulate_keystrokes("escape");
        cx.simulate_keystrokes("up");
        list_prompts(&chat, &["/compact now", "/commit"], cx);
        assert_eq!(text(&chat, cx), "/compact now");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        cx.simulate_keystrokes("up");
        assert_eq!(text(&chat, cx), "/commit");
        // Editing it ends the walk, and the menu answers it again.
        cx.simulate_keystrokes(chasm_editor::by_platform!("cmd-right", "end"));
        cx.simulate_keystrokes("backspace");
        assert_eq!(text(&chat, cx), "/commi");
        chat.read_with(cx, |chat, _| assert!(!chat.recall.walking()));
        assert_eq!(menu(&chat, cx), ["[/commit]"]);
    }

    pub(crate) fn running_live() -> chasm_protocol::LiveSnapshot {
        let mut l = live(1, "");
        l.state.turn = chasm_model::TurnState::Running {
            turn: chasm_model::TurnId {
                run: chasm_model::RunSeq(1),
                n: 1,
            },
            cause: chasm_model::TurnCause::Prompt {
                action: None,
                message: None,
            },
            since_ms: 0,
            work: chasm_model::WorkClock::start(0),
        };
        l
    }

    fn interrupting(cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| {
            Actions::global(cx)
                .read(cx)
                .is_busy(&crate::actions::Busy::Interrupt(session(1)))
        })
    }

    /// From its send, before its turn starts, Stop stops the prompt on its
    /// way. One chasmd gives back to the draft is no longer on its way; one
    /// it had written stays shown, stopping, until its turn, which chasmd
    /// interrupts.
    #[gpui::test]
    fn stop_before_the_turn_starts_stops_the_prompt_on_its_way(cx: &mut TestAppContext) {
        let (_chat, cx) = asked(cx, live(1, ""));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let ack = |cx: &mut VisualTestContext, action_id, draft_rev| {
            let result = chasm_protocol::ActResult::Done {
                created: None,
                draft_rev,
            };
            hub.update(cx, |hub, cx| {
                hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
            });
            cx.run_until_parked();
        };
        let stops = |cx: &mut VisualTestContext| {
            hub.read_with(cx, |hub, _| {
                (hub.acted().iter())
                    .filter_map(|(id, a)| match a {
                        chasm_protocol::Action::StopPrompt { session, prompt } => {
                            Some((*id, *session, *prompt))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
        };
        let send = |cx: &mut VisualTestContext, text: &str| {
            cx.simulate_input(text);
            cx.simulate_keystrokes("enter");
            let prompt = hub.read_with(cx, |hub, _| {
                (hub.acted().iter())
                    .rfind(|(_, a)| matches!(a, chasm_protocol::Action::Send { .. }))
                    .unwrap()
                    .0
            });
            ack(cx, prompt, Some(chasm_protocol::DraftRev(2)));
            prompt
        };
        let pending = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| Actions::global(cx).read(cx).prompts.all(session(1)).count())
        };

        let held = send(cx, "hello");
        let stop = cx.debug_bounds("stop-live").unwrap();
        cx.simulate_click(stop.center(), Default::default());
        assert!(interrupting(cx));
        let [(withdrawn, session_id, stopped)] = stops(cx)[..] else {
            panic!("one StopPrompt: {:?}", stops(cx));
        };
        assert_eq!((session_id, stopped), (session(1), held));
        ack(cx, withdrawn, Some(chasm_protocol::DraftRev(3)));
        assert!(!interrupting(cx));
        assert_eq!(pending(cx), 0, "back in the draft");
        assert!(cx.debug_bounds("prompt-bubble").is_none());
        assert!(cx.debug_bounds("status-row").is_none());

        let written = send(cx, "again");
        cx.simulate_keystrokes("escape");
        assert!(interrupting(cx));
        let (stop_id, _, stopped) = stops(cx)[1];
        assert_eq!(stopped, written);
        ack(cx, stop_id, None);
        assert!(!interrupting(cx));
        assert_eq!(pending(cx), 1, "written, its turn is to come");
        assert!(cx.debug_bounds("prompt-bubble").is_some());
        assert!(
            cx.debug_bounds("stop-live").is_none(),
            "stopping until its turn starts"
        );
    }

    #[gpui::test]
    fn esc_stops_a_running_turn_and_keeps_the_draft(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, running_live());
        cx.simulate_input("half a correction");
        cx.simulate_keystrokes("escape");
        assert!(interrupting(cx));
        assert_eq!(text(&chat, cx), "half a correction");
    }

    #[gpui::test]
    fn esc_closes_the_completion_menu_before_stopping(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, running_live());
        cx.simulate_input("/");
        assert!(chat.read_with(cx, |c, _| c.completing.showing()));
        cx.simulate_keystrokes("escape");
        assert!(!chat.read_with(cx, |c, _| c.completing.showing()));
        assert!(!interrupting(cx));
        cx.simulate_keystrokes("escape");
        assert!(interrupting(cx));
    }

    #[gpui::test]
    fn send_keys_wait_for_what_is_being_attached(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, running_live());
        cx.update(|_, cx| {
            Actions::global(cx).update(cx, |a, _| a.hold_import(session(1)));
        });
        cx.simulate_input("see this");
        cx.simulate_keystrokes("enter alt-enter");
        assert_eq!(sent(cx), 0);
        assert_eq!(text(&chat, cx), "see this");
        assert_eq!(follow_up(cx), "see this");
    }

    #[gpui::test]
    fn without_a_match_the_keys_do_what_they_did(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/zz");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        cx.simulate_keystrokes("enter");
        assert_eq!(sent(cx), 1);
        // A slash later in the prompt opens nothing.
        cx.simulate_input("see /co");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
    }

    fn emphasized(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<(usize, usize)> {
        chat.read_with(cx, |c, cx| {
            (c.editor.read(cx).emphasis().iter())
                .map(|(r, _)| (r.start, r.end))
                .collect()
        })
    }

    #[gpui::test]
    fn a_recognized_command_is_drawn_as_one_and_an_unknown_one_is_not(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/commit the fix");
        assert_eq!(emphasized(&chat, cx), [(0, 7)]);
        // The arguments stay plain, and the caret still sits in the text.
        assert_eq!(text(&chat, cx), "/commit the fix");
        cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
        cx.simulate_input("/zzz fix");
        assert_eq!(emphasized(&chat, cx), []);
        // Chasm's own commands count as recognized too.
        cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
        cx.simulate_input("/btw why");
        assert_eq!(emphasized(&chat, cx), [(0, 4)]);
        let label = chat.read_with(cx, |c, cx| c.own_send_label(&c.draft_text(cx)));
        assert_eq!(label, Some("Run"));
    }

    #[gpui::test]
    fn commands_dont_answer_a_file_mention(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        cx.simulate_input("/co");
        assert_eq!(menu(&chat, cx).len(), 3);
        // Without a worktree there are no files to list.
        cx.simulate_input(" @co");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "");
        assert_eq!(sent(cx), 1);
    }

    /// `chat` working in a new directory holding `files`, kept while the
    /// returned guard lives.
    fn in_files(
        chat: &Entity<ChatView>,
        files: &[&str],
        cx: &mut VisualTestContext,
    ) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            let path = dir.path().join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let cwd = dir.path().to_str().unwrap().to_owned();
        chat.update(cx, |chat, _| {
            chat.facts = Some(facts(chasm_model::Harness::Claude, cwd));
        });
        dir
    }

    #[gpui::test]
    fn ime_suspends_file_completion_through_a_delayed_search(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let names: Vec<String> = (0..5_000).map(|n| format!("f{n}.rs")).collect();
        let mut files: Vec<&str> = names.iter().map(String::as_str).collect();
        files.push("日本語.md");
        let _dir = in_files(&chat, &files, cx);
        cx.simulate_input("@");
        assert!(chat.read_with(cx, |c, _| c.completing.showing()));

        // Start another background search, then mark text before letting
        // the executor deliver its answer.
        let searches = chat.update(cx, |c, cx| {
            c.complete(true, cx);
            c.completing.detach_search();
            c.completing.searches()
        });
        let editor = chat.read_with(cx, |c, _| c.editor.clone());
        for (text, selection) in [("にほん", 3..3), ("日本", 0..2), ("日本", 2..2)] {
            cx.update(|window, cx| {
                editor.update(cx, |e, cx| {
                    e.replace_and_mark_text_in_range(None, text, Some(selection), window, cx);
                });
            });
            cx.run_until_parked();
            chat.read_with(cx, |c, _| {
                assert!(!c.completing.showing());
                assert!(c.completing.entries.is_empty());
                assert_eq!(c.completing.searches(), searches);
            });
        }
        // Even if Enter reaches the composer while the candidate is marked,
        // it must neither pick a file nor submit the draft.
        cx.simulate_keystrokes("enter");
        assert_eq!(sent(cx), 0);
        assert_eq!(text(&chat, cx), "@日本");
        assert!(editor.read_with(cx, |e, _| e.is_composing()));
        // The IME commits the same candidate with the caret already at its end.
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_text_in_range(None, "日本", window, cx)
            });
        });
        cx.run_until_parked();
        assert!(!editor.read_with(cx, |e, _| e.is_composing()));
        assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
        assert_eq!(sent(cx), 0);
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "@日本語.md ");
        assert_eq!(editor_chips(&chat, cx).len(), 1);
    }

    #[gpui::test]
    fn ime_rechecks_completion_on_unmark_and_cancel(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let _dir = in_files(&chat, &["日本語.md"], cx);
        cx.simulate_input("@日");
        assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
        let editor = chat.read_with(cx, |c, _| c.editor.clone());
        // Marking existing text and unmarking it change neither text nor caret.
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_and_mark_text_in_range(Some(1..2), "日", Some(1..1), window, cx);
            });
        });
        assert!(!chat.read_with(cx, |c, _| c.completing.showing()));
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| e.unmark_text(window, cx));
        });
        assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
        for candidate in ["ほん", ""] {
            cx.update(|window, cx| {
                editor.update(cx, |e, cx| {
                    e.replace_and_mark_text_in_range(None, candidate, None, window, cx);
                });
            });
        }
        assert_eq!(text(&chat, cx), "@日");
        assert_eq!(menu(&chat, cx), ["[日本語.md]"]);
    }

    #[gpui::test]
    fn a_keystroke_starts_one_search_of_a_large_worktree(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        // More than are searched on the main thread.
        let names: Vec<String> = (0..5_001).map(|n| format!("f{n}.rs")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let _dir = in_files(&chat, &names, cx);
        cx.simulate_input("@");
        cx.run_until_parked();
        let before = chat.read_with(cx, |c, _| c.completing.searches());
        cx.simulate_input("f");
        cx.run_until_parked();
        let after = chat.read_with(cx, |c, _| c.completing.searches());
        assert_eq!(after - before, 1);
        assert!(chat.read_with(cx, |c, _| c.completing.showing()));
    }

    #[gpui::test]
    fn an_at_browses_files_tab_opens_a_folder_and_enter_mentions(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let _dir = in_files(&chat, &["src/main.rs", "src/lib.rs", "README.md"], cx);
        cx.simulate_input("see @");
        cx.run_until_parked();
        assert_eq!(menu(&chat, cx), ["[src/]", "README.md"]);
        // Tab goes into a folder, and the menu lists what it holds.
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "see @src/");
        assert_eq!(menu(&chat, cx), ["[src/lib.rs]", "src/main.rs"]);
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "see @src/lib.rs ");
        assert_eq!(menu(&chat, cx), Vec::<String>::new());
        // Backspace takes the space, then the whole mention.
        cx.simulate_keystrokes("backspace");
        assert_eq!(text(&chat, cx), "see @src/lib.rs");
        assert_eq!(
            menu(&chat, cx),
            Vec::<String>::new(),
            "a finished mention is no query"
        );
        cx.simulate_keystrokes("backspace");
        assert_eq!(text(&chat, cx), "see ");
        // Enter on a folder mentions it.
        cx.simulate_input("@");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "see @src/ ");
        // A mention of something that isn't there is plain text.
        cx.simulate_input("@nope");
        cx.run_until_parked();
        cx.simulate_keystrokes("backspace");
        assert_eq!(text(&chat, cx), "see @src/ @nop");
    }

    fn editor_chips(
        chat: &Entity<ChatView>,
        cx: &mut VisualTestContext,
    ) -> Vec<chasm_editor::Chip> {
        chat.read_with(cx, |chat, cx| chat.editor.read(cx).chips().to_vec())
    }

    fn caret_range(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> std::ops::Range<usize> {
        chat.read_with(cx, |chat, cx| chat.editor.read(cx).selected_range())
    }

    #[gpui::test]
    fn a_mentioned_session_goes_in_at_the_caret_as_a_chip(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let other = crate::sidebar::model::tests::id(9);
        let mention = format!("@session:{other}");
        cx.simulate_input("ask");
        chat.update_in(cx, |chat, window, cx| {
            chat.insert_mention(chasm_model::session_mention(other), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), format!("ask {mention} "));
        // Between words it is set apart on both sides. The caret steps
        // over the chip whole.
        cx.simulate_keystrokes("left left");
        let at = caret_range(&chat, cx);
        chat.update_in(cx, |chat, window, cx| {
            chat.editor
                .update(cx, |e, cx| e.paste_text("x", window, cx));
            chat.insert_mention(chasm_model::session_mention(other), window, cx);
        });
        cx.run_until_parked();
        assert_eq!(at, 4..4);
        assert_eq!(text(&chat, cx), format!("ask x {mention} {mention} "));
        // A session the Index doesn't list shows muted, by its ID.
        let shown = editor_chips(&chat, cx);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].range, 6..6 + mention.len());
        assert_eq!(
            shown[0].icon.as_deref(),
            Some(crate::icons::Icon::Warn.path())
        );
    }

    #[gpui::test]
    fn a_pasted_message_link_is_a_chip_and_opens_no_file_menu(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let other = crate::sidebar::model::tests::id(9);
        let link = chasm_model::SessionMention::turn(other, 2).to_string();
        chat.update_in(cx, |chat, window, cx| {
            chat.editor
                .update(cx, |e, cx| e.paste_text(&link, window, cx));
        });
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), link);
        assert!(!chat.read_with(cx, |chat, _| chat.completing.showing()));
        let shown = editor_chips(&chat, cx);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].range, 0..link.len());
    }

    #[gpui::test]
    fn a_mention_is_a_chip_the_caret_and_backspace_take_whole(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let note = "Mobile Documents/Notes/Some note title.md";
        let dir = in_files(&chat, &[note], cx);
        let mention = format!("@\"{}\"", dir.path().join(note).display());
        let draft = format!("{mention} hi");
        chat.update_in(cx, |chat, window, cx| {
            chat.editor
                .update(cx, |e, cx| e.paste_text(&draft, window, cx))
        });
        cx.run_until_parked();
        let shown = editor_chips(&chat, cx);
        assert_eq!(shown.len(), 1);
        let chip = &shown[0];
        assert_eq!(chip.range, 0..mention.len());
        let label: Vec<&str> = chip.label.iter().map(|(t, _)| t.as_ref()).collect();
        assert_eq!(label, ["Some note title.md", " Notes"]);
        assert_eq!(chip.icon.as_deref(), Some(crate::icons::Icon::File.path()));
        // The text sent stays as typed.
        assert_eq!(text(&chat, cx), draft);

        // The caret steps over the chip in one go, both ways.
        cx.simulate_keystrokes("left left left");
        assert_eq!(caret_range(&chat, cx), mention.len()..mention.len());
        cx.simulate_keystrokes("left");
        assert_eq!(caret_range(&chat, cx), 0..0);
        cx.simulate_keystrokes("right");
        assert_eq!(caret_range(&chat, cx), mention.len()..mention.len());
        // A selection takes it whole, and copying copies its text.
        cx.simulate_keystrokes("shift-left");
        assert_eq!(caret_range(&chat, cx), 0..mention.len());
        cx.simulate_keystrokes(chasm_editor::secondary!("c"));
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(copied.as_deref(), Some(mention.as_str()));
        // Backspace after it deletes it whole, and undo brings it back.
        cx.simulate_keystrokes("right backspace");
        assert_eq!(text(&chat, cx), " hi");
        cx.simulate_keystrokes(chasm_editor::secondary!("z"));
        assert_eq!(text(&chat, cx), draft);
        cx.run_until_parked();
        assert_eq!(editor_chips(&chat, cx).len(), 1);
        // Delete before it does too.
        cx.simulate_keystrokes(chasm_editor::by_platform!("cmd-up", "ctrl-home"));
        cx.simulate_keystrokes("delete");
        assert_eq!(text(&chat, cx), " hi");
    }

    #[gpui::test]
    fn clicking_a_file_chip_edits_its_path_in_place(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let _dir = in_files(&chat, &["docs/old note.md", "other.rs"], cx);
        let draft = r#"see @"docs/old note.md" and @other.rs "#;
        cx.simulate_input(draft);
        find::tests::frames(cx);
        let chips = editor_chips(&chat, cx);
        assert_eq!(chips.len(), 2);
        let range = &chips[0].range;
        let click_chip = |offset, cx: &mut VisualTestContext| {
            let at = chat.read_with(cx, |chat, cx| {
                chat.editor.read(cx).offset_bounds(offset).unwrap().center()
            });
            cx.simulate_click(at + gpui::point(px(3.), px(0.)), gpui::Modifiers::none());
            find::tests::frames(cx);
        };
        click_chip(range.start, cx);
        assert_eq!(text(&chat, cx), draft);
        assert_eq!(editor_chips(&chat, cx), chips[1..]);
        let caret = range.end - 1;
        assert_eq!(caret_range(&chat, cx), caret..caret);

        cx.simulate_keystrokes("shift-left shift-left");
        cx.simulate_input("txt");
        assert_eq!(
            text(&chat, cx),
            r#"see @"docs/old note.txt" and @other.rs "#
        );
        assert_eq!(editor_chips(&chat, cx).len(), 1);
        find::tests::frames(cx);

        let other = editor_chips(&chat, cx)[0].range.clone();
        click_chip(other.start, cx);
        assert_eq!(editor_chips(&chat, cx)[0].range.start, range.start);
        assert_eq!(caret_range(&chat, cx), other.end..other.end);
        cx.simulate_input("x");
        assert_eq!(
            text(&chat, cx),
            r#"see @"docs/old note.txt" and @other.rsx "#
        );
        cx.simulate_keystrokes("right");
        assert_eq!(editor_chips(&chat, cx).len(), 2);
    }

    #[gpui::test]
    fn a_mention_of_a_missing_path_is_a_muted_chip(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, commanding());
        let dir = in_files(&chat, &["here.md"], cx);
        cx.simulate_input("see @here.md and @gone.md ok");
        cx.run_until_parked();
        let shown = editor_chips(&chat, cx);
        let tips: Vec<String> = shown
            .iter()
            .map(|c| c.tooltip.as_deref().unwrap_or_default().to_owned())
            .collect();
        let at = |name: &str| crate::paths::tilde(&dir.path().join(name).display().to_string());
        assert_eq!(
            tips,
            [at("here.md"), format!("{} — not found", at("gone.md"))]
        );
        assert_eq!(
            shown[0].icon.as_deref(),
            Some(crate::icons::Icon::File.path())
        );
        assert_eq!(
            shown[1].icon.as_deref(),
            Some(crate::icons::Icon::Warn.path())
        );
        assert_ne!(shown[0].background, shown[1].background);
    }

    /// `chat` as a session of `harness`, working in `cwd`.
    pub(super) fn facts(harness: chasm_model::Harness, cwd: String) -> Facts {
        Facts {
            harness,
            approvals: chasm_model::ApprovalMode::default(),
            run_approvals: None,
            model: None,
            mode: None,
            effort: None,
            defaults: Default::default(),
            recall: Vec::new(),
            blank: false,
            side_chat_of: None,
            harnesses: Vec::new(),
            other_account: None,
            last_harness: None,
            project: None,
            project_name: None,
            worktree: None,
            place: None,
            cwd,
            worktrees: Vec::new(),
            setup: None,
        }
    }

    /// The follow-up draft as `Actions` holds it.
    fn follow_up(cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| {
            (Actions::global(cx).read(cx).draft(session(1)))
                .map(|d| d.text().to_owned())
                .unwrap_or_default()
        })
    }

    /// `session(1)` asking a form, its follow-up draft `draft`.
    fn asking_form(draft: &str) -> chasm_protocol::LiveSnapshot {
        let mut live = asking(&[(2, false), (2, true)]);
        live.draft.text = draft.into();
        live
    }

    /// A Codex session with `draft` as its follow-up, the caret after its
    /// fourth byte, then asking a form.
    fn form_over<'a>(
        cx: &'a mut TestAppContext,
        draft: &str,
    ) -> (Entity<ChatView>, &'a mut VisualTestContext) {
        let (chat, cx) = asked(cx, live(1, draft));
        chat.update(cx, |chat, cx| {
            chat.facts = Some(facts(chasm_model::Harness::Codex, String::new()));
            chat.editor.update(cx, |e, cx| e.select_range(4..4, cx));
        });
        serve_live(cx, vec![(1, asking_form(draft))], 1);
        (chat, cx)
    }

    fn own(chat: &Entity<ChatView>, qi: usize, cx: &mut VisualTestContext) -> String {
        chat.read_with(cx, |chat, _| {
            (chat.forms.get(&ask_id()))
                .and_then(|f| f.own.get(qi))
                .map(|o| o.text.clone())
                .unwrap_or_default()
        })
    }

    #[gpui::test]
    fn a_form_is_answered_in_its_own_drafts_and_gives_the_follow_up_back(cx: &mut TestAppContext) {
        let (chat, cx) = form_over(cx, "half-written follow-up");
        // The follow-up is set aside, not taken as the answer.
        assert_eq!(text(&chat, cx), "");
        // Enter on an empty answer does nothing.
        cx.simulate_keystrokes("enter");
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.answering, Some((ask_id(), 0)))
        });
        cx.simulate_input("mine");
        // ⇧↵ is a new line: it neither sends nor moves the form on.
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("two");
        assert_eq!(own(&chat, 0, cx), "mine\ntwo");
        assert_eq!(follow_up(cx), "half-written follow-up");
        assert_eq!(sent(cx), 0);
        // ↵ answers: on to the next question, with its own draft.
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&chat, cx), "");
        cx.simulate_input("other");
        assert_eq!(own(&chat, 1, cx), "other");
        // Back on the first, its draft shows again.
        chat.update(cx, |chat, cx| {
            chat.forms.get_mut(&ask_id()).unwrap().open = Some(0);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "mine\ntwo");
        // Picking an option of a single-choice question clears its own
        // answer; typing again clears the pick.
        cx.simulate_keystrokes("escape 1");
        assert_eq!(picks(&chat, cx)[0], ["o0"]);
        assert_eq!(own(&chat, 0, cx), "");
        assert!(!answering(cx));
        // The form closes: the follow-up is back, caret and all.
        serve_live(cx, vec![(1, live(1, "half-written follow-up"))], 2);
        assert_eq!(text(&chat, cx), "half-written follow-up");
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.editor.read(cx).selected_range(), 4..4);
            assert!(chat.answering.is_none());
            assert_eq!(chat.restored, 1);
        });
        assert_eq!(sent(cx), 0);
    }

    #[gpui::test]
    fn answer_does_nothing_until_the_question_has_an_answer(cx: &mut TestAppContext) {
        let (chat, cx) = form_over(cx, "follow-up");
        cx.simulate_keystrokes("enter");
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.answering, Some((ask_id(), 0)));
        });
        // Typed text replaces the question's pick.
        cx.simulate_keystrokes("escape 2");
        chat.update_in(cx, |chat, window, cx| {
            let focus = chat.editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        assert_eq!(picks(&chat, cx)[0], ["o1"]);
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.answering, Some((ask_id(), 1)));
            assert_eq!(chat.forms[&ask_id()].open, Some(1));
        });
        // The second question takes several: text joins the picks, and
        // the last answer submits the form.
        cx.simulate_input("also this");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(answering(cx));
        assert_eq!(follow_up(cx), "follow-up");
    }

    #[gpui::test]
    fn an_answer_waits_on_the_files_it_attaches(cx: &mut TestAppContext) {
        let (chat, cx) = form_over(cx, "follow-up");
        cx.simulate_input("see this");
        chat.update(cx, |chat, _| chat.own_mut(&ask_id(), 0).importing = 1);
        for key in ["enter", "alt-enter", "escape enter"] {
            cx.simulate_keystrokes(key);
            chat.read_with(cx, |chat, _| {
                assert!(!chat.answered(&ask_id(), 0));
                assert_eq!(chat.answering, Some((ask_id(), 0)), "{key}");
            });
            assert!(!answering(cx));
            assert_eq!(sent(cx), 0);
            assert_eq!(text(&chat, cx), "see this");
            assert_eq!(own(&chat, 0, cx), "see this");
            assert_eq!(follow_up(cx), "follow-up");
        }
        chat.update(cx, |chat, _| chat.own_mut(&ask_id(), 0).importing = 0);
        cx.simulate_keystrokes("enter");
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.answering, Some((ask_id(), 1)))
        });
    }

    #[gpui::test]
    fn backspace_removes_a_chip_of_the_own_answer(cx: &mut TestAppContext) {
        let (chat, cx) = form_over(cx, "follow-up");
        let (_home, paths) = store(cx);
        let file =
            attachments::import(&paths, attachments::Pending::Text("details".into())).unwrap();
        chat.update(cx, |chat, cx| {
            chat.own_mut(&ask_id(), 0).attachments.push(file);
            cx.notify();
        });
        let own_chips = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| chat.forms[&ask_id()].own[0].attachments.len())
        };
        cx.simulate_keystrokes("backspace");
        assert_eq!(picked(&chat, cx), Some(0));
        cx.simulate_keystrokes("backspace");
        assert_eq!(own_chips(cx), 0);
        assert_eq!(picked(&chat, cx), None);
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.answering, Some((ask_id(), 0)))
        });
    }

    #[gpui::test]
    fn a_form_submits_with_its_attachment_while_the_follow_up_imports(cx: &mut TestAppContext) {
        let (chat, cx) = form_over(cx, "follow-up");
        let (_home, paths) = store(cx);
        cx.simulate_input("first");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("second");
        chat.update(cx, |chat, _| chat.own_mut(&ask_id(), 1).importing = 1);
        cx.simulate_keystrokes("enter alt-enter");
        assert!(!answering(cx));
        assert_eq!(text(&chat, cx), "second");

        let file =
            attachments::import(&paths, attachments::Pending::Text("details".into())).unwrap();
        let path = chasm_core::attachments::path(&paths, file.blob().unwrap().as_str());
        chat.update(cx, |chat, cx| {
            let own = chat.own_mut(&ask_id(), 1);
            own.importing = 0;
            own.attachments.push(file);
            chat.actions.update(cx, |a, _| a.hold_import(chat.session));
        });
        cx.simulate_keystrokes("alt-enter");
        cx.update(|_, cx| {
            let hub = SyncHub::global(cx);
            let answers: Vec<_> = hub
                .read(cx)
                .acted()
                .iter()
                .filter_map(|(_, action)| match action {
                    chasm_protocol::Action::Answer { answers, .. } => Some(answers),
                    _ => None,
                })
                .collect();
            assert_eq!(answers.len(), 1);
            assert_eq!(answers[0][0].text.as_deref(), Some("first"));
            assert_eq!(
                answers[0][1].text,
                Some(format!("second\n{}", path.display()))
            );
        });
        assert_eq!(sent(cx), 0);
        assert_eq!(follow_up(cx), "follow-up");
    }

    /// A card's question takes the user's own words too: the number after
    /// its options has the composer write them, the follow-up set aside,
    /// and ↵ sends them as the answer.
    #[gpui::test]
    fn a_card_question_is_answered_in_the_users_own_words(cx: &mut TestAppContext) {
        let mut asking = asking(&[(2, false)]);
        asking.draft.text = "follow-up".into();
        let (chat, cx) = asked(cx, asking);
        assert_eq!(text(&chat, cx), "follow-up");
        chat.read_with(cx, |chat, _| assert!(chat.answering.is_none()));
        cx.simulate_keystrokes("escape 3");
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.answering, Some((ask_id(), 0)))
        });
        assert_eq!(text(&chat, cx), "");
        cx.simulate_input("Redis");
        assert_eq!(follow_up(cx), "follow-up");
        cx.simulate_keystrokes("enter");
        assert!(answering(cx));
        cx.update(|_, cx| {
            let hub = SyncHub::global(cx);
            let answers: Vec<_> = (hub.read(cx).acted().iter())
                .filter_map(|(_, action)| match action {
                    chasm_protocol::Action::Answer { answers, .. } => Some(answers),
                    _ => None,
                })
                .collect();
            assert_eq!(answers.len(), 1);
            assert!(answers[0][0].labels.is_empty());
            assert_eq!(answers[0][0].text.as_deref(), Some("Redis"));
        });
        assert_eq!(sent(cx), 0);
        assert_eq!(follow_up(cx), "follow-up");
    }

    /// `session(1)` showing `live` with its draft `draft`, run by `harness`.
    fn asked_of<'a>(
        cx: &'a mut TestAppContext,
        harness: chasm_model::Harness,
        mut live: chasm_protocol::LiveSnapshot,
        draft: &str,
    ) -> (Entity<ChatView>, &'a mut VisualTestContext) {
        live.draft.text = draft.into();
        let (chat, cx) = asked(cx, live);
        chat.update(cx, |chat, cx| {
            chat.facts = Some(facts(harness, String::new()));
            cx.notify();
        });
        cx.run_until_parked();
        (chat, cx)
    }

    fn acted(cx: &mut VisualTestContext) -> Vec<chasm_protocol::Action> {
        cx.update(|_, cx| {
            let hub = SyncHub::global(cx);
            (hub.read(cx).acted().iter())
                .map(|(_, action)| action.clone())
                .collect()
        })
    }

    /// The follow-up sent while a card question is open answers it in the
    /// user's own words, as its "Something else" row would, instead of
    /// going to an agent that waits on the answer.
    fn follow_up_answers(cx: &mut TestAppContext, harness: chasm_model::Harness) {
        let live = if harness == chasm_model::Harness::Pi {
            // Pi's text dialog has no options.
            asking(&[(0, false)])
        } else {
            asking(&[(2, false)])
        };
        let (chat, cx) = asked_of(cx, harness, live, "Yes, add it");
        cx.simulate_keystrokes("enter");
        let answers: Vec<_> = (acted(cx).into_iter())
            .filter_map(|action| match action {
                chasm_protocol::Action::Answer { answers, .. } => Some(answers),
                _ => None,
            })
            .collect();
        assert_eq!(answers.len(), 1);
        assert!(answers[0][0].labels.is_empty());
        assert_eq!(answers[0][0].text.as_deref(), Some("Yes, add it"));
        assert_eq!(sent(cx), 0);
        assert_eq!(follow_up(cx), "");
        assert_eq!(text(&chat, cx), "");
    }

    #[gpui::test]
    fn an_agy_follow_up_answers_its_question(cx: &mut TestAppContext) {
        follow_up_answers(cx, chasm_model::Harness::Agy);
    }

    #[gpui::test]
    fn a_claude_follow_up_answers_its_question(cx: &mut TestAppContext) {
        follow_up_answers(cx, chasm_model::Harness::Claude);
    }

    #[gpui::test]
    fn a_codex_follow_up_answers_its_question(cx: &mut TestAppContext) {
        follow_up_answers(cx, chasm_model::Harness::Codex);
    }

    #[gpui::test]
    fn a_pi_follow_up_answers_its_text_dialog(cx: &mut TestAppContext) {
        follow_up_answers(cx, chasm_model::Harness::Pi);
    }

    /// A question that takes only its options, as Pi's selection does,
    /// offers no own answer: a follow-up declines it and goes as a prompt.
    #[gpui::test]
    fn a_follow_up_declines_a_question_without_an_own_answer(cx: &mut TestAppContext) {
        let (chat, cx) = asked_of(cx, chasm_model::Harness::Pi, asking(&[(2, false)]), "no");
        cx.simulate_keystrokes("escape 3");
        assert!(!answering(cx), "the number after the options is no row");
        chat.update_in(cx, |chat, window, cx| {
            let focus = chat.editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("enter");
        let actions = acted(cx);
        assert!(
            (actions.iter())
                .any(|a| matches!(a, chasm_protocol::Action::Deny { message: None, .. })),
            "{actions:?}"
        );
        assert!(!(actions.iter()).any(|a| matches!(a, chasm_protocol::Action::Answer { .. })));
        assert_eq!(sent(cx), 1);
    }

    /// A follow-up sent while an approval is open denies it: Claude takes
    /// the text as the denial's feedback, the others get it as a prompt
    /// after the denial.
    fn follow_up_denies(cx: &mut TestAppContext, harness: chasm_model::Harness) {
        let mut live = live(1, "");
        live.state.open_requests = vec![approval("perm-1", "rm -rf build")];
        let (_chat, cx) = asked_of(cx, harness, live, "use cargo clean");
        cx.simulate_keystrokes("enter");
        let denials: Vec<_> = (acted(cx).into_iter())
            .filter_map(|action| match action {
                chasm_protocol::Action::Deny { message, .. } => Some(message),
                _ => None,
            })
            .collect();
        if harness == chasm_model::Harness::Claude {
            assert_eq!(denials, [Some("use cargo clean".to_owned())]);
            assert_eq!(sent(cx), 0);
        } else {
            assert_eq!(denials, [None]);
            assert_eq!(sent(cx), 1);
        }
        assert_eq!(follow_up(cx), "");
    }

    #[gpui::test]
    fn a_claude_follow_up_denies_an_approval_with_feedback(cx: &mut TestAppContext) {
        follow_up_denies(cx, chasm_model::Harness::Claude);
    }

    #[gpui::test]
    fn an_agy_follow_up_denies_an_approval_then_goes(cx: &mut TestAppContext) {
        follow_up_denies(cx, chasm_model::Harness::Agy);
    }

    #[gpui::test]
    fn a_codex_follow_up_denies_an_approval_then_goes(cx: &mut TestAppContext) {
        follow_up_denies(cx, chasm_model::Harness::Codex);
    }

    /// Picking an option instead gives the follow-up back.
    #[gpui::test]
    fn a_pick_over_an_own_answer_gives_the_follow_up_back(cx: &mut TestAppContext) {
        let mut asking = asking(&[(2, false), (2, false)]);
        asking.draft.text = "follow-up".into();
        let (chat, cx) = asked(cx, asking);
        cx.simulate_keystrokes("escape 3");
        cx.simulate_input("mine");
        assert_eq!(own(&chat, 0, cx), "mine");
        cx.simulate_keystrokes("escape 1");
        assert_eq!(picks(&chat, cx)[0], ["o0"]);
        assert_eq!(own(&chat, 0, cx), "");
        assert_eq!(text(&chat, cx), "follow-up");
        chat.read_with(cx, |chat, _| assert!(chat.answering.is_none()));
    }

    #[gpui::test]
    fn up_in_an_answer_recalls_no_prompt(cx: &mut TestAppContext) {
        let (chat, cx) = form_over(cx, "follow-up");
        cx.simulate_input("answer");
        cx.simulate_keystrokes("up");
        assert_eq!(text(&chat, cx), "answer");
        chat.read_with(cx, |chat, _| assert!(chat.recall.asked.is_none()));
        assert_eq!(follow_up(cx), "follow-up");
    }

    /// Longer than a key's pick shows before it answers.
    const KEY_PICK_TIME: std::time::Duration = std::time::Duration::from_millis(250);

    #[gpui::test]
    fn theme_switch_updates_chat_markup_diffs_and_editor_preserving_state(cx: &mut TestAppContext) {
        use chasm_config::{ThemeId, ThemeSetting};
        use chasm_ui::scheme;
        use std::cell::Cell;

        cx.update(chasm_ui::theme::init);
        let (host, cx) = mount(cx);
        let left = host.read_with(cx, |h, _| h.left.clone());
        let editor = left.read_with(cx, |chat, _| chat.editor.clone());

        let editor_notified = Rc::new(Cell::new(0usize));
        let notified = editor_notified.clone();
        let _sub =
            cx.update(|_, cx| cx.observe(&editor, move |_, _| notified.set(notified.get() + 1)));

        // Type draft text into the composer, select a range, focus it, and seed DiffCache.
        editor.update_in(cx, |e, window, cx| {
            e.set_text("keep this draft", cx);
            e.select_range(5..9, cx);
            window.focus(&e.focus_handle(cx), cx);
        });
        let edit_id = chasm_model::ItemId::tool(chasm_model::RunSeq(1), "edit-1");
        let input = serde_json::json!({
            "file_path": "src/main.rs",
            "old_string": "let a = 1;",
            "new_string": "let a = 2;"
        });
        left.update(cx, |chat, cx| {
            let edit = diff::Edit {
                id: &edit_id,
                rev: chasm_protocol::ItemRev { epoch: 1, n: 1 },
                tool: chasm_model::ToolKind::Edit,
                input: &input,
                result: None,
                cumulative: None,
            };
            let view = cx.entity_id();
            let colors = chat.markup.syntax.as_ref();
            let _ = chat.diffs.get(&edit).segments(0..2, colors, view, cx);
        });
        cx.run_until_parked();

        let (initial_prepares, initial_renders, initial_editor_notifies) = (
            left.read_with(cx, |chat, _| chat.diffs.prepares),
            renders(&left),
            editor_notified.get(),
        );
        assert_eq!(initial_prepares, 1);
        left.read_with(cx, |chat, _| {
            assert_eq!(
                chat.markup.text_color,
                gpui::Hsla::from(scheme::DEFAULT.text)
            );
            assert_eq!(
                chat.markup_prompt.background,
                gpui::Hsla::from(scheme::DEFAULT.panel2)
            );
            assert_eq!(
                chat.markup_thought.text_color,
                gpui::Hsla::from(scheme::DEFAULT.muted)
            );
        });

        // Switch Default -> CatppuccinLatte -> CatppuccinMocha -> Default.
        for (target, expected) in [
            (ThemeId::CatppuccinLatte, &scheme::LATTE),
            (ThemeId::CatppuccinMocha, &scheme::MOCHA),
            (ThemeId::Default, &scheme::DEFAULT),
        ] {
            let before_notifies = editor_notified.get();
            let before_renders = renders(&left);
            cx.update(|_, cx| {
                chasm_ui::theme::set_theme_config(
                    ThemeSetting::Fixed(target),
                    ThemeId::CatppuccinLatte,
                    ThemeId::Default,
                    cx,
                );
            });
            cx.run_until_parked();

            assert!(renders(&left) > before_renders);
            assert!(editor_notified.get() > before_notifies);
            left.read_with(cx, |chat, cx| {
                assert_eq!(chat.markup.text_color, gpui::Hsla::from(expected.text));
                assert_eq!(
                    chat.markup_plain.text_color,
                    gpui::Hsla::from(expected.text)
                );
                assert_eq!(
                    chat.markup_prompt.background,
                    gpui::Hsla::from(expected.panel2)
                );
                assert_eq!(
                    chat.markup_thought.text_color,
                    gpui::Hsla::from(expected.muted)
                );
                assert_eq!(
                    chat.markup_thought_plain.text_color,
                    gpui::Hsla::from(expected.muted)
                );
                assert!(chat.markup.image.is_some());
                assert!(chat.markup_prompt.image.is_some());
                assert_eq!(chat.diffs.prepares, initial_prepares);
                assert_eq!(chat.editor.read(cx).text(), "keep this draft");
                assert_eq!(chat.editor.read(cx).selected_range(), 5..9);
            });
            cx.update(|window, cx| {
                assert!(editor.read(cx).focus_handle(cx).is_focused(window));
            });
        }
        assert!(renders(&left) > initial_renders);
        assert!(editor_notified.get() > initial_editor_notifies);
    }
}
