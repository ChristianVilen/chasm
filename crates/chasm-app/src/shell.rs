//! The main window: connection banner, sidebar, the selected worktree's
//! tab strip and its selected tab's panes.
//!
//! What is selected comes from chasmd's `Workspace` topic: a click asks
//! chasmd to select, and the window follows once it has. The one exception
//! is an agent or shell outside every worktree, which no tab can show: it
//! shows in the main area by itself until something else is selected.

mod banners;
mod command_popup;
mod commands;
mod config_banner;
mod crash_banner;
mod debug_info;
mod keys;
mod marks;
mod processes;
mod replay;
mod sidebar_view;
mod split;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use chasm_client::terminal::Status;
use chasm_client::{ConnState, Incompatible, View};
use chasm_config::Ui;
use chasm_core::channel::ChannelPaths;
use chasm_editor::Editor;
use chasm_model::{ActionId, Harness, ItemId, PaneId, RunSeq, SessionId, TerminalId, WindowId};
use chasm_protocol::layout::{Binding, LayoutAction, LayoutRev, PlaceResource, Placement};
use chasm_protocol::{
    ActResult, Action, Created, DaemonPhase, HistoryHit, Interaction, Key, ProjectId, Refusal,
    Rejection, Row, TerminalLifecycle, Topic, WorktreeRef, WorktreeStage,
};
use chasm_shim_protocol::{InputEvent, Key as TermKey, KeyKind, Mods, Rgb};
use chasm_terminal_view::{TerminalPane, TerminalPaneEvent, TerminalTheme};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, EntityId, FocusHandle,
    Focusable, KeyBinding, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, Pixels, Point, PromptLevel, Render, SharedString, StyleRefinement,
    Subscription, Task, WeakEntity, Window, actions, div, prelude::*, px, relative,
};

use crate::actions::Actions;
use crate::actions::draft::describe;
use crate::actions::focus::{FocusOp, Undo, UndoOffer};
use crate::chat::{self, ChatView};
use crate::chooser::Opens;
use crate::cleanup::{Cleanup, CleanupEvent};
use crate::history::delete::{DeleteEvent, DeleteHistory};
use crate::icons::{Icon, Spinners, forget_spin_scope, icon, spin_scope};
use crate::keymap::Keymap;
use crate::new_worktree::{NewWorktree, SheetEvent};
use crate::prefix::{self, ArmPrefix, Held, Prefix, Run};
use crate::remove_worktree::{RecentlyRemoved, RemoveEvent, RemoveWorktree};
use crate::rewind::{Rewind, RewindEvent};
use crate::sidebar::close::Closing;
use crate::sidebar::folds::Folds;
use crate::sidebar::menu::{self, MenuTarget};
use crate::sidebar::model::{AgentRow, ShellRow};
use crate::sidebar::peek::{self, HoverPeek};
use crate::sidebar::traversal;
use crate::sidebar::worktree_hover::WorktreeHover;
use crate::sidebar::{self, Mark, SidebarEvent, SidebarModel};
use crate::status_bar::{self, StatusBar};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, AttentionEdge, AttentionEdges, Fetched, Lease, SyncHub};
use crate::tabs::{self, CancelRename, CommitRename, TabEvent};
use crate::text_size::{self, TextSize};
use crate::titlebar;
use crate::workspace::{self, LayoutOps, Outcome, Overlay, Place, Selection};
use marks::Seen;
use sidebar_view::{ActionsShown, Peekable, SidebarView};

actions!(
    shell,
    [
        NewAgent,
        NewWorktreeAgent,
        Quit,
        TextLarger,
        TextSmaller,
        TextReset
    ]
);

/// ⌘= / ⌘+, ⌘- and ⌘0: the text size, from anywhere but the armed prefix.
const TEXT_SIZE_KEYS: [&str; 4] = ["cmd-=", "cmd-+", "cmd--", "cmd-0"];

/// Binds the window's keys. ⌃T and ⌃N reach the shell from the composer
/// too, over the editor's own uses of them, but not from a terminal, whose
/// program owns every Ctrl chord but the ⌃F prefix; ⌘T and ⌘N and the
/// ⌘ window shortcuts work everywhere. None of them run while the prefix
/// is armed, its next key being its own, or while the chooser is open.
/// ⌘1-9 and ⌥1-9 select the numbered sidebar lines, ⌥ not from a
/// terminal.
pub fn init(cx: &mut App) {
    let shell = format!(
        "Shell && !{} && !{}",
        prefix::KEY_CONTEXT,
        crate::chooser::KEY_CONTEXT
    );
    // Over the editor's own uses of them in the composer and History's
    // search field.
    let history_field = format!("{} > Editor", crate::history::KEY_CONTEXT);
    for ctx in [
        Some(shell.as_str()),
        Some("Composer > Editor"),
        Some(history_field.as_str()),
    ] {
        cx.bind_keys([KeyBinding::new("cmd-t", NewAgent, ctx)]);
    }
    let not_terminal = format!("{shell} && !{}", chasm_terminal_view::KEY_CONTEXT);
    // Not while the composer's completion menu shows: its ctrl-n moves in it.
    for ctx in [
        Some(not_terminal.as_str()),
        Some("Composer && !Completion > Editor"),
    ] {
        cx.bind_keys([
            KeyBinding::new("ctrl-t", NewAgent, ctx),
            KeyBinding::new("ctrl-n", NewWorktreeAgent, ctx),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new(TEXT_SIZE_KEYS[0], TextLarger, None),
        KeyBinding::new(TEXT_SIZE_KEYS[1], TextLarger, None),
        KeyBinding::new(TEXT_SIZE_KEYS[2], TextSmaller, None),
        KeyBinding::new(TEXT_SIZE_KEYS[3], TextReset, None),
    ]);
    // The editor's undo and redo are bound outside every context too.
    let global = [
        ["cmd-q", "cmd-z", "cmd-shift-z"].as_slice(),
        &TEXT_SIZE_KEYS,
    ]
    .concat();
    prefix::bind_keys(&global, cx);
    // The prefix and the shortcuts: the built-in ones until chasmd
    // publishes the config.
    crate::keymap::apply(&Keymap::default(), cx);
    chasm_terminal_view::bind_keys(cx);
}

/// A shell's live view, kept while the shell is listed so switching back
/// to it keeps its screen, scrollback and connection.
struct Mounted {
    run: RunSeq,
    pane: Entity<TerminalPane>,
    _events: Subscription,
    /// A popup's: follows its pane so the popup ends when its shell does.
    _observe: Option<Subscription>,
}

/// The popup shell over the window, shown or waiting for its shell.
struct Popup {
    worktree: WorktreeRef,
    /// What had focus when it opened, given back when it hides.
    restore: Option<FocusHandle>,
    /// The selection it opened over.
    over: Option<Selection>,
    /// The shell's run it shows, once it has one.
    shown: Option<(TerminalId, RunSeq)>,
    /// Holds the keys while the shell starts.
    focus: FocusHandle,
    /// The shown pane takes focus once.
    focus_pane: bool,
    /// The run that had ended when it opened: it waits for another.
    after: Option<(TerminalId, RunSeq)>,
    /// What a configured popup runs; the popup shell has none.
    command: Option<Box<command_popup::CommandRun>>,
}

/// An `EnsurePopup` waiting for its result.
#[derive(Clone, Copy)]
struct Ensuring {
    action: ActionId,
    /// The run that had ended when it was asked: rows of it, or older
    /// runs of its terminal, aren't the popup it starts.
    after: Option<(TerminalId, RunSeq)>,
}

/// A tab being renamed in the strip.
struct Renaming {
    target: RenameTarget,
    editor: Entity<Editor>,
    /// The name the editor opened with.
    initial: String,
    _blur: Subscription,
}

/// What a [`Renaming`] names.
#[derive(Clone, Debug, PartialEq)]
enum RenameTarget {
    /// A window's tab, in the tab strip.
    Tab {
        worktree: WorktreeRef,
        window: WindowId,
    },
    /// A session, in its pane's header.
    Session(SessionId),
}

impl Renaming {
    /// The tab it renames, if it renames one.
    fn tab(&self) -> Option<(&WorktreeRef, WindowId)> {
        match &self.target {
            RenameTarget::Tab { worktree, window } => Some((worktree, *window)),
            RenameTarget::Session(_) => None,
        }
    }

    /// The session it renames, if it renames one.
    fn session(&self) -> Option<SessionId> {
        match self.target {
            RenameTarget::Session(session) => Some(session),
            RenameTarget::Tab { .. } => None,
        }
    }
}

/// A sheet a menu asked for.
enum PendingSheet {
    Remove(WorktreeRef),
    RecentlyRemoved(ProjectId),
    /// Cleanup of the project's worktrees, else of every project's.
    Cleanup(Option<ProjectId>),
    /// Rewinding `session` to before its prompt `to`, of `text`.
    Rewind {
        session: SessionId,
        to: ItemId,
        text: String,
    },
    /// Deleting a past session from History.
    DeleteHistory(Box<HistoryHit>),
}

/// A session menu open in the window.
/// A job the user asked chasmd to stop, until it answers.
struct StoppingJob {
    id: ActionId,
    pid: i32,
    start_us: u64,
    command: String,
}

struct OpenMenu {
    target: MenuTarget,
    /// Where, in window coordinates.
    at: Point<Pixels>,
    /// When it opened: its snooze times are from then.
    opened: chrono::DateTime<chrono::Local>,
    /// Which opening it is.
    key: usize,
    /// What its items do, as first shown.
    picks: Option<Vec<Option<menu::Pick>>>,
}

pub struct Shell {
    hub: Entity<SyncHub>,
    paths: ChannelPaths,
    /// A press on the top rows' empty space, which moves the window.
    drag: titlebar::Drag,
    index: Lease,
    workspace: Lease,
    /// Shared with what the sidebar lists, which keeps the model it was
    /// found from.
    model: Rc<SidebarModel>,
    /// The `Index` view arrived at least once.
    loaded: bool,
    /// The `Workspace` view arrived at least once.
    workspace_loaded: bool,
    /// chasmd's selected worktree.
    worktree: Option<WorktreeRef>,
    /// Its active tab's selected pane, as chasmd has it.
    recorded: Option<Place>,
    /// Its active tab's selected pane as shown: a pane picked in it
    /// shows before chasmd has the pick.
    place: Option<Place>,
    /// Its active tab.
    tab: Option<split::Tab>,
    /// The views of the active tab's leaves.
    slots: HashMap<PaneId, split::Slot>,
    /// A dragged divider, drawn where it was let go until chasmd has it.
    preview: Option<split::Preview>,
    /// Where the splits were laid out, and a divider pressed.
    dividers: split::Dividers,
    /// An agent or shell outside every worktree, shown instead of `place`.
    loose: Option<Selection>,
    /// Selections on their way to chasmd when `loose` was picked: where
    /// they move chasmd's selection to doesn't replace it. Each goes with
    /// its Ack, which follows its Workspace update.
    loose_after: Vec<ActionId>,
    /// What the user last asked to bring into view, until another pick
    /// replaces it: a late refusal of an older ask doesn't override it.
    showing: Option<Selection>,
    ops: LayoutOps,
    renaming: Option<Renaming>,
    /// Session cwds resolved as chasmd resolves them.
    canonical: HashMap<String, PathBuf>,
    /// The conversation of an agent outside every worktree.
    loose_chat: Option<Entity<ChatView>>,
    /// Each terminal's one view, of its current run.
    terminals: HashMap<TerminalId, Mounted>,
    /// `ReopenTerminal`s waiting for their result, with the run they
    /// reopen.
    reopening: HashMap<ActionId, (TerminalId, RunSeq)>,
    /// Ended terminals whose directory is gone.
    cwd_gone: HashMap<TerminalId, split::CwdGone>,
    /// The selected terminal's run: a new one takes focus.
    selected_run: Option<(TerminalId, RunSeq)>,
    /// Each shell's marks.
    seen: HashMap<TerminalId, Seen>,
    /// The `Index` snapshot the marks last took as a baseline.
    index_snapshot: u64,
    window_active: bool,
    /// The window is on screen, not minimized or fully covered.
    window_visible: bool,
    /// The selection takes focus once its view exists.
    focus_selected: bool,
    focus: FocusHandle,
    /// A `NewSession` whose session is shown once created.
    new_agent: Option<ActionId>,
    /// A `ForkSession` waiting for its session, to show it, and the chat
    /// whose reply it forks from.
    forking: Option<(ActionId, WeakEntity<ChatView>)>,
    /// A `HandOver` waiting for its session, to show it.
    handing_over: Option<ActionId>,
    /// `CloseTerminal`s waiting for their result.
    closing: HashMap<ActionId, TerminalId>,
    /// A worktree still being created after its sheet was dismissed.
    creating: Option<ActionId>,
    /// A repository being registered, to open a shell or an agent in
    /// once it is.
    opening: Option<(ActionId, Opens)>,
    /// Why the last new agent wasn't created.
    notice: Option<String>,
    /// The notice of a removal on merge, and its worktree's project, whose
    /// Recently removed restores it.
    restore: Option<(String, ProjectId)>,
    /// The config file's problems whose banner was dismissed.
    config_dismissed: config_banner::Dismissed,
    /// The last commands run from the palette, newest first.
    palette_recent: Vec<String>,
    /// Crash reports not seen yet, as of startup.
    crash: Option<crash_banner::CrashNotice>,
    /// The keys in force: the built-in ones with the config's over them.
    keymap: Keymap,
    /// The config's keys and popups the keymap was made from.
    interaction: Interaction,
    sheet: Option<(gpui::AnyView, Subscription)>,
    /// The cleanup sheet, kept while its removals run hidden.
    cleanup: Option<(Entity<Cleanup>, Subscription)>,
    /// A sheet a menu asked for, opened at the next render, which has the
    /// window.
    pending_sheet: Option<PendingSheet>,
    /// A session to rename once its pane's header renders, which holds
    /// the editor: focus given to an editor not yet drawn is lost.
    pending_rename: Option<SessionId>,
    chooser: Option<keys::Open>,
    /// History, shown in the main area over what's selected.
    history: Option<keys::OpenHistory>,
    /// The changes panel, kept while hidden so its comments stay.
    changes: Option<keys::Changes>,
    /// A brief word shown in the prefix bar's place, until its task ends.
    hint: Option<(SharedString, Task<()>)>,
    /// Where ⌃F Space last went.
    traversal: Option<traversal::Cursor>,
    prefix: Prefix,
    /// The selection the prefix was armed over.
    armed_over: Option<Selection>,
    popup: Option<Popup>,
    peek: Entity<HoverPeek>,
    /// What Chasm's processes use: the `Jobs` topic.
    jobs: Lease,
    /// The runaways the sidebar shows, as of the latest jobs.
    chips: crate::resources::Chips,
    /// The ports the sidebar's lines show, as of the latest jobs.
    ports: crate::resources::Ports,
    /// The lines of processes Chasm didn't start, as of the latest jobs.
    strays: crate::resources::Strays,
    /// What of [`Self::strays`] decides the sidebar's cards.
    stray_shape: crate::resources::StrayShape,
    /// `sidebar.outside_processes`: which of them get a line.
    outside_processes: chasm_config::OutsideProcesses,
    /// The hover over worktree headings, whose card the shell draws.
    worktree_hover: Entity<WorktreeHover>,
    /// The Processes popover, while open.
    processes: Option<processes::Open>,
    /// What this window last asked chasmd to sample often.
    jobs_watch: (Vec<WorktreeRef>, bool, bool),
    /// What chasmd was last told this window shows.
    told_showing: Option<chasm_client::Showing>,
    ensuring: HashMap<WorktreeRef, Ensuring>,
    /// `RunPopup`s of popups closed before chasmd answered: the terminal each
    /// started is closed when it is named.
    orphaned_popups: Vec<ActionId>,
    /// A popup's result for a composer that isn't taking input yet.
    pending_insert: Option<command_popup::PendingInsert>,
    /// The sidebar's folds, kept in the `Workspace`'s `ui_state`.
    folds: Folds,
    /// The text size: `ui.text_size` from chasmd's config, and the offset
    /// ⌘= and ⌘- keep in the `ui_state`.
    text_size: TextSize,
    /// Folds or the text size changed since last stored.
    ui_dirty: bool,
    /// The `ui_state` the folds and text size were last read from; `None`
    /// before the first `Workspace`.
    ui_state_seen: Option<Option<String>>,
    /// The `SetUiState` storing them, while on its way.
    ui_sent: Option<ActionId>,
    /// Each `StopJob` chasmd hasn't answered, with the command it stops.
    stopping_jobs: Vec<StoppingJob>,
    /// The session menu open.
    menu: Option<OpenMenu>,
    /// How many menus were opened, each one's panel state its own.
    menus_opened: usize,
    /// The session debug info asked for, to copy once it comes.
    debug_info: Option<chasm_protocol::FetchId>,
    /// Sessions restored here, shown once the Index has them back.
    restoring: HashSet<SessionId>,
    /// Focus to give back once rendered.
    refocus: Option<FocusHandle>,
    /// The sidebar and the layer turning its spinners, created by the
    /// first render, which has the shell's entity.
    sidebar: Option<(Entity<SidebarView>, Entity<Spinners>)>,
    peekable: Peekable,
    /// What the pane was last rendered for.
    pane_drawn: Option<PaneStamp>,
    /// Whether the chats and terminals in the pane, which is cached in
    /// some frames only, may replay their caches.
    pane_replay: replay::ReplayGuard,
    /// Whether the window was fullscreen when last drawn.
    fullscreen: bool,
    /// The sidebar's width as last drawn, in design px.
    sidebar_width: f32,
    /// The top edge of the tabs' column, across its width, as last
    /// painted; `None` while the changes panel covers it.
    main_edge: Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>,
    /// Counts the `Index` and `Workspace` views taken in.
    sidebar_rev: u64,
    /// The window's bottom bar, drawn only when what it shows changes.
    status_bar: Entity<StatusBar>,
    /// When a plan usage window next resets, and the wait for it.
    status_reset: Option<(i64, Task<()>)>,
    /// Whether the `Index` view last taken in was current, and its
    /// snapshot count.
    index_seen: (bool, u64),
    /// What it showed of `Actions` when last notified by them.
    actions_shown: ActionsShown,
    _intercept: Subscription,
}

impl Shell {
    pub fn new(paths: ChannelPaths, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.subscribe(&hub, |this: &mut Self, _, fetched: &Fetched, cx| {
            this.debug_info_fetched(fetched, cx)
        })
        .detach();
        cx.subscribe(&hub, |this: &mut Self, _, edges: &AttentionEdges, cx| {
            for edge in &edges.0 {
                if let AttentionEdge::WorktreeRemoved {
                    worktree,
                    branch,
                    pr,
                } = edge
                {
                    let notice = format!("Removed {branch} · PR #{pr} merged");
                    this.notice = Some(notice.clone());
                    this.restore = Some((notice, worktree.project.clone()));
                    cx.notify();
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let (index, workspace, jobs) = hub.update(cx, |hub, cx| {
            (
                hub.acquire(Topic::Index {}, cx),
                hub.acquire(Topic::Workspace {}, cx),
                hub.acquire(Topic::Jobs {}, cx),
            )
        });
        // Folds changed while chasmd was away are stored once it's back.
        cx.observe(&hub, |this, _, cx| {
            this.save_ui_state(cx);
            this.refresh_status(cx);
            cx.notify()
        })
        .detach();
        // The sidebar draws the frame again for the peek; the pane
        // doesn't show it.
        let peek = cx.new(|cx| HoverPeek::new(hub.clone(), cx));
        // The pane's spinners are kept while the shell is.
        let scope = cx.entity_id();
        cx.on_release(move |_: &mut Self, cx| forget_spin_scope(scope, cx))
            .detach();
        // Typing changes a draft, which only its chat shows.
        cx.observe(&Actions::global(cx), |this, actions, cx| {
            let shown = ActionsShown::of(actions.read(cx));
            if shown != this.actions_shown {
                this.actions_shown = shown;
                cx.notify();
            }
            // A close waiting on a draft goes once it is saved.
            this.send_layout(cx);
        })
        .detach();
        cx.observe(index.cell(), |this, _, cx| this.index_changed(cx))
            .detach();
        cx.observe(workspace.cell(), |this, _, cx| this.workspace_changed(cx))
            .detach();
        cx.observe(jobs.cell(), |this, _, cx| this.jobs_changed(cx))
            .detach();
        let worktree_hover = cx.new(|_| WorktreeHover::new());
        cx.observe(&worktree_hover, |this, _, cx| {
            this.sync_jobs_watch(cx);
            cx.notify()
        })
        .detach();
        // Its views gone, the window asks for nothing to be sampled often.
        let owner = cx.entity_id();
        cx.on_release(move |this: &mut Self, cx| {
            this.hub
                .update(cx, |hub, _| hub.watch_jobs(owner, Vec::new(), false, false))
        })
        .detach();
        // A key the prefix took doesn't repeat into what has focus now,
        // nor run what it's bound to there. Until it's released, its next
        // press is a repeat.
        let this = cx.entity().downgrade();
        let intercept = cx.intercept_keystrokes(move |event, _, cx| {
            let held = this.upgrade().is_some_and(|this| {
                (this.read(cx).prefix.held.as_ref()).is_some_and(|h| h.is(&event.keystroke.key))
            });
            if held {
                cx.stop_propagation();
            }
        });
        let prefix_focus = cx.focus_handle();
        // Focus went elsewhere: a click, or the window's own doing.
        cx.on_blur(&prefix_focus, window, |this, _, cx| {
            if this.prefix.disarm().is_some() {
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            let was_active = this.window_active;
            this.window_active = window.is_window_active();
            if this.window_active && !was_active {
                this.hub.update(cx, |hub, _| hub.focused());
                // A reset passed while the Mac slept, which the timer's
                // clock didn't count, shows now.
                this.status_reset = None;
                this.refresh_status(cx);
            }
            if !this.window_active {
                // Another app's window may cover the heading without the
                // pointer leaving it.
                this.worktree_hover.update(cx, |h, cx| h.dismiss(false, cx));
                this.cancel_prefix(window, cx);
                this.prefix.held = None;
                this.settle_preview(false);
                cx.stop_active_drag(window);
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_visibility(window, |this, _, window, cx| {
            this.window_visible = crate::dev_control::shown(window);
            // A hidden window may draw no frame to say so.
            this.park_hidden(cx);
            this.sync_jobs_watch(cx);
            cx.notify();
        })
        .detach();
        let crash = crash_banner::CrashNotice::scan(paths.crashes_dir());
        let status_bar = cx.new(|_| StatusBar::new());
        cx.subscribe_in(
            &status_bar,
            window,
            |this: &mut Self, _, e: &status_bar::OpenProcesses, window, cx| {
                this.toggle_processes(e.x, window, cx)
            },
        )
        .detach();
        let mut shell = Self {
            hub,
            paths,
            drag: titlebar::Drag::default(),
            index,
            workspace,
            model: Rc::default(),
            loaded: false,
            workspace_loaded: false,
            worktree: None,
            recorded: None,
            place: None,
            tab: None,
            slots: HashMap::new(),
            preview: None,
            dividers: split::Dividers::default(),
            loose: None,
            loose_after: Vec::new(),
            showing: None,
            ops: LayoutOps::default(),
            renaming: None,
            canonical: HashMap::new(),
            loose_chat: None,
            terminals: HashMap::new(),
            reopening: HashMap::new(),
            cwd_gone: HashMap::new(),
            selected_run: None,
            seen: HashMap::new(),
            index_snapshot: 0,
            window_active: window.is_window_active(),
            window_visible: crate::dev_control::shown(window),
            focus_selected: false,
            focus,
            new_agent: None,
            forking: None,
            handing_over: None,
            closing: HashMap::new(),
            creating: None,
            opening: None,
            notice: None,
            restore: None,
            config_dismissed: config_banner::Dismissed::default(),
            palette_recent: Vec::new(),
            crash,
            keymap: Keymap::default(),
            interaction: Interaction::default(),
            sheet: None,
            pending_sheet: None,
            cleanup: None,
            pending_rename: None,
            chooser: None,
            history: None,
            changes: None,
            hint: None,
            traversal: None,
            prefix: Prefix::new(prefix_focus),
            armed_over: None,
            popup: None,
            peek,
            jobs,
            chips: crate::resources::Chips::default(),
            ports: crate::resources::Ports::default(),
            strays: crate::resources::Strays::default(),
            stray_shape: Default::default(),
            outside_processes: Default::default(),
            worktree_hover,
            processes: None,
            jobs_watch: (Vec::new(), false, false),
            told_showing: None,
            ensuring: HashMap::new(),
            orphaned_popups: Vec::new(),
            pending_insert: None,
            folds: Folds::default(),
            text_size: TextSize::default(),
            ui_dirty: false,
            ui_state_seen: None,
            ui_sent: None,
            stopping_jobs: Vec::new(),
            menu: None,
            menus_opened: 0,
            debug_info: None,
            restoring: HashSet::new(),
            refocus: None,
            sidebar: None,
            peekable: Peekable::default(),
            pane_drawn: None,
            pane_replay: replay::ReplayGuard::default(),
            fullscreen: false,
            sidebar_width: sidebar::WIDTH,
            main_edge: Rc::default(),
            sidebar_rev: 0,
            status_bar,
            status_reset: None,
            index_seen: (false, 0),
            actions_shown: ActionsShown::of(Actions::global(cx).read(cx)),
            _intercept: intercept,
        };
        // A topic another view holds or that lingers already has its view.
        shell.index_changed(cx);
        shell.workspace_changed(cx);
        shell.jobs_changed(cx);
        shell.sync_jobs_watch(cx);
        shell
    }

    fn index_changed(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let Some((View::Index(rows), current)) = hub.view(&self.index) else {
            self.sidebar_rev += 1;
            self.refresh_status(cx);
            cx.notify();
            return;
        };
        let snapshot = hub.snapshots(&self.index);
        let mut cache = std::mem::take(&mut self.canonical);
        let mut resolved = HashMap::new();
        let model = SidebarModel::build(rows.values(), |cwd| {
            if let Some(path) = resolved.get(cwd) {
                return PathBuf::clone(path);
            }
            let path = match cache.remove(cwd) {
                Some(path) => path,
                None => match std::fs::canonicalize(cwd) {
                    Ok(path) => path,
                    // Unresolved paths are tried again next time.
                    Err(_) => return cwd.into(),
                },
            };
            resolved.insert(cwd.to_owned(), path.clone());
            path
        });
        // Only the cwds still in the index stay cached.
        self.canonical = resolved;
        // The model keeps only what the app shows or acts on: a change to
        // nothing else, as a terminal's last output time, draws nothing.
        let seen = (current, snapshot);
        if self.loaded
            && self.index_seen == seen
            && self.restoring.is_empty()
            && model == *self.model
        {
            // The selection may have moved since; its run is the baseline
            // for the next one.
            self.selected_run = self.selected_terminal_run();
            // The daemon row's plan usage isn't in the model.
            self.refresh_status(cx);
            return;
        }
        self.index_seen = seen;
        self.sidebar_rev += 1;
        self.model = Rc::new(model);
        self.jobs_model_changed(cx);
        self.loaded = true;
        if let Some(open) = &self.history {
            let model = self.model.clone();
            open.view.update(cx, |view, cx| view.set_model(model, cx));
        }
        if current {
            // Only chasmd's current word removes a shell: a stale view may
            // miss one created since, and its shim still answers.
            let runs: HashMap<TerminalId, RunSeq> = self
                .model
                .shells()
                .chain(self.model.popups.iter().filter(|p| p.is_live()))
                .chain(self.model.command_popups.iter())
                .map(|s| (s.id, s.run))
                .collect();
            self.terminals
                .retain(|id, mounted| runs.get(id) == Some(&mounted.run));
            self.seen.retain(|id, _| runs.contains_key(id));
            self.cwd_gone
                .retain(|id, gone| runs.get(id) == Some(&gone.run));
            // A shell outside every worktree that is gone, or an agent
            // there that is settled, isn't shown.
            let gone = match self.loose {
                Some(Selection::Terminal(id)) => self.model.shell(id).is_none(),
                Some(Selection::Agent(id)) => self.model.agent(id).is_some_and(AgentRow::settled),
                None => false,
            };
            if gone {
                self.loose = None;
                self.focus_selected = true;
            }
            // A restored session needs no pane to be back, so it is shown;
            // one still settled once nothing is on its way wasn't restored.
            let actions = Actions::global(cx).read(cx);
            let (back, keep): (Vec<_>, Vec<_>) = self
                .restoring
                .drain()
                .filter(|&id| {
                    self.model
                        .agent(id)
                        .is_some_and(|a| !a.settled() || actions.focus().is_pending(id))
                })
                .partition(|&id| self.model.agent(id).is_some_and(|a| !a.settled()));
            self.restoring.extend(keep);
            for id in back {
                self.show(Selection::Agent(id), cx);
            }
        }
        // A new run of the selected terminal, reopened here or not, takes
        // focus once it shows.
        let run = self.selected_terminal_run();
        if let (Some((was, before)), Some((id, now))) = (self.selected_run, run)
            && was == id
            && before != now
        {
            self.focus_selected = true;
        }
        self.selected_run = run;
        self.update_marks(current, snapshot);
        self.refresh_status(cx);
        cx.notify();
    }

    /// Brings the bottom bar up to date with the connection, the index and
    /// the worktree shown, and has it draw again if that changed what it
    /// shows. A plan usage window's reset changes it too: it is refreshed
    /// then.
    fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let now_ms = sidebar::now_ms();
        let hub = self.hub.read(cx);
        let daemon = match hub.view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::Daemon {}) {
                Some(Row::Daemon(daemon)) => Some(daemon),
                _ => None,
            },
            _ => None,
        };
        let usage = daemon.map_or(&[][..], |d| d.usage.as_slice());
        let worktree = self.selected_worktree();
        let jobs = crate::resources::Latest::get(cx);
        let state = status_bar::derive(&status_bar::Inputs {
            sync: hub.state(),
            channel: self.paths.channel.as_str(),
            model: self.loaded.then_some(&*self.model),
            worktree: worktree.as_ref(),
            usage,
            plugin_problem: daemon.and_then(|d| d.plugin_problem.as_deref()),
            jobs: jobs.as_deref(),
            processes_open: self.processes.is_some(),
            now_ms,
        });
        let reset = status_bar::next_reset(usage, now_ms);
        self.status_bar.update(cx, |bar, cx| bar.show(state, cx));
        if self.status_reset.as_ref().map(|(at, _)| *at) != reset {
            self.status_reset = reset.map(|at| {
                let wait = Duration::from_millis(u64::try_from(at - now_ms).unwrap_or(0));
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |this, cx| {
                        this.status_reset = None;
                        this.refresh_status(cx);
                    });
                });
                (at, task)
            });
        }
    }

    /// The selected terminal and its current run, if a terminal is
    /// selected.
    fn selected_terminal_run(&self) -> Option<(TerminalId, RunSeq)> {
        let id = self.selected()?.terminal()?;
        Some((id, self.model.shell(id)?.run))
    }

    /// Follows the shells' bells and finished commands, marking those not
    /// in view. A stale view tells nothing new; a new snapshot, `snapshot`
    /// by count, is a baseline.
    fn update_marks(&mut self, current: bool, snapshot: u64) {
        if !current {
            return;
        }
        let fresh = snapshot != self.index_snapshot;
        self.index_snapshot = snapshot;
        let in_view = self.in_view();
        for shell in self.model.shells() {
            let visible = in_view.contains(&shell.id);
            self.seen
                .entry(shell.id)
                .and_modify(|seen| {
                    if fresh {
                        seen.rebase(shell);
                    }
                    seen.observe(shell, visible);
                })
                .or_insert_with(|| Seen::new(shell));
        }
    }

    /// The agents and terminals the user can see now: the leaves of the
    /// tab on screen, a read-only split pane's too, or what shows by
    /// itself; none under a sheet or the chooser, only the popup's
    /// terminal under the popup, and none while the window isn't key or is
    /// off screen.
    pub(crate) fn visible_leaves(&self) -> Vec<Selection> {
        let covered = self.sheet.is_some() || self.chooser.is_some();
        // History covers the tabs, and a popup shows over it.
        let overlay = match &self.popup {
            _ if covered => Overlay::Sheet,
            Some(popup) => Overlay::Popup(popup.shown.map(|(id, _)| id)),
            None if self.history.is_some() => Overlay::Sheet,
            None => Overlay::None,
        };
        workspace::visible_leaves(
            self.tab.as_ref().map(|t| &t.window),
            self.loose,
            overlay,
            self.window_active && self.window_visible,
        )
    }

    /// Tells each terminal view whether the window draws it, so a hidden
    /// one stops taking frames a while after.
    fn park_hidden(&mut self, cx: &mut Context<Self>) {
        let mut drawn = Vec::new();
        if self.window_visible {
            // History covers the tabs' terminals.
            if self.history.is_none() {
                drawn = self.visible_terminals();
            }
            drawn.extend(self.popup.as_ref().and_then(|p| p.shown).map(|(id, _)| id));
        }
        for (id, mounted) in &self.terminals {
            let shown = drawn.contains(id);
            mounted
                .pane
                .update(cx, |pane, cx| pane.set_shown(shown, cx));
        }
    }

    /// The terminals the user can see now.
    fn in_view(&self) -> Vec<TerminalId> {
        self.visible_leaves()
            .into_iter()
            .filter_map(Selection::terminal)
            .collect()
    }

    /// What the main area shows.
    fn selected(&self) -> Option<Selection> {
        self.loose.or(self.place.as_ref().map(|p| p.shows))
    }

    /// The worktree the main area is in: a popup shell's, a new agent's.
    fn selected_worktree(&self) -> Option<WorktreeRef> {
        match self.loose {
            Some(loose) => self.model.selected_worktree(Some(loose)),
            None => self.worktree.clone(),
        }
    }

    /// Clears the marks of the shells in view.
    fn mark_seen(&mut self) {
        for id in self.in_view() {
            if let Some(seen) = self.seen.get_mut(&id) {
                seen.mark = Mark::None;
            }
        }
    }

    fn mark(&self, id: TerminalId) -> Mark {
        self.seen.get(&id).map_or(Mark::None, |s| s.mark)
    }

    fn workspace_changed(&mut self, cx: &mut Context<Self>) {
        self.sidebar_rev += 1;
        let hub = self.hub.read(cx);
        let Some((View::Workspace(view), _)) = hub.view(&self.workspace) else {
            cx.notify();
            return;
        };
        let worktree = workspace::selected_worktree(view).cloned();
        let recorded = workspace::selected_place(view);
        let mut place = recorded.clone();
        let mut tab = worktree.as_ref().and_then(|w| {
            let layout = view.layouts.get(w)?;
            Some(split::Tab {
                worktree: w.clone(),
                rev: layout.rev,
                window: layout.window(layout.active?)?.clone(),
            })
        });
        // A pane picked in the tab on screen shows picked at once, not
        // once chasmd's record of it comes back.
        if let (Some(tab), Some(place)) = (&mut tab, &mut place)
            && let Some((window, pane)) = self.ops.selecting_pane(&tab.worktree)
            && tab.window.id == window
            && let Some(binding) = tab.window.root.binding(pane)
        {
            place.pane = pane;
            place.shows = binding.into();
            tab.window.selected = pane;
        }
        // The stored folds and text size, first; then another's, unless
        // the app's own are on their way. An unchanged `ui_state` leaves
        // those the app couldn't store in it.
        let mut text_size = self.text_size;
        text_size.base = (view.config.as_ref()).map_or(Ui::DEFAULT_TEXT_SIZE, |c| c.text_size);
        let terminal_font = (view.config.as_ref())
            .map(|c| c.terminal_font.clone())
            .unwrap_or_default();
        if let Some(config) = &view.config {
            self.config_dismissed.read(&config.diagnostics);
        }
        let blink =
            chasm_terminal_view::CursorBlink(view.config.as_ref().is_some_and(|c| c.cursor_blink));
        let idle_stop = sidebar::IdleStop(view.config.as_ref().and_then(|c| c.idle_stop_secs));
        let outside_processes = (view.config.as_ref())
            .map(|c| c.outside_processes)
            .unwrap_or_default();
        let interaction = (view.config.as_ref())
            .map(|c| (*c.interaction).clone())
            .unwrap_or_default();
        let new_keys = (interaction != self.interaction).then_some(interaction);
        if self.ui_state_seen.as_ref() != Some(&view.ui_state) {
            let first = self.ui_state_seen.is_none();
            self.ui_state_seen = Some(view.ui_state.clone());
            if first || (self.ui_sent.is_none() && !self.ui_dirty) {
                self.folds = Folds::parse(view.ui_state.as_deref());
                text_size.offset = text_size::parse(view.ui_state.as_deref());
                self.ui_dirty = false;
            }
        }
        self.text_size = text_size;
        // A renamed tab that went away takes its editor with it.
        let renamed_gone = self.renaming.as_ref().is_some_and(|r| match &r.target {
            RenameTarget::Tab { worktree, window } => view
                .layouts
                .get(worktree)
                .is_none_or(|l| l.window(*window).is_none()),
            RenameTarget::Session(session) => self.model.agent(*session).is_none(),
        });
        // Only chasmd moving on, not a pick of the app's showing or
        // giving way, takes the main area back from a loose selection.
        let moved = worktree != self.worktree || recorded != self.recorded;
        let left = worktree != self.worktree;
        // chasmd moved on, the app's doing or not: it shows what chasmd
        // selected. A selection sent before the loose pick doesn't undo
        // the pick.
        if moved
            && self.workspace_loaded
            && self.loose_after.is_empty()
            && self.loose.take().is_some()
        {
            self.focus_selected = true;
        }
        // The pane shown selected takes focus.
        if left || place != self.place {
            self.focus_selected = true;
        }
        if left {
            // A rename keeps what was typed; a popup goes with its
            // worktree. A session's rename waiting for this move waits on.
            let pending = self.pending_rename;
            self.commit_rename(cx);
            self.pending_rename = pending;
            if self
                .popup
                .as_ref()
                .is_some_and(|p| worktree.as_ref() != Some(&p.worktree))
            {
                self.hide_popup(cx);
            }
        }
        // chasmd moved, the app's doing or not: its project opens.
        if moved
            && self.workspace_loaded
            && let Some(w) = &worktree
        {
            self.unfold(&w.project);
        }
        self.worktree = worktree;
        self.recorded = recorded;
        self.place = place;
        self.tab = tab;
        let shown = self.selected();
        traversal::observe(&mut self.traversal, shown);
        self.settle_preview(true);
        self.workspace_loaded = true;
        self.save_ui_state(cx);
        chasm_ui::theme::set_zoom(self.text_size.scale(), cx);
        if cx.try_global::<chasm_terminal_view::CursorBlink>() != Some(&blink) {
            cx.set_global(blink);
        }
        cx.set_global(idle_stop);
        if outside_processes != self.outside_processes {
            self.outside_processes = outside_processes;
            self.jobs_changed(cx);
        }
        chasm_ui::theme::set_terminal_font(terminal_font, cx);
        if let Some(interaction) = new_keys {
            self.keymap = Keymap::new(&interaction);
            self.interaction = interaction;
            crate::keymap::apply(&self.keymap, cx);
        }
        if renamed_gone {
            self.renaming = None;
            self.focus_selected = true;
        }
        self.send_layout(cx);
        self.refresh_status(cx);
        cx.notify();
    }

    /// Asks for a layout edit; it goes once its record's earlier ones are
    /// done.
    fn layout(&mut self, action: LayoutAction, cx: &mut Context<Self>) {
        self.notice = None;
        self.ops.push(action);
        self.send_layout(cx);
    }

    /// Asks for a layout edit against revision `rev` of its record, which
    /// chasmd refuses once that record moved on.
    fn layout_pinned(&mut self, action: LayoutAction, rev: LayoutRev, cx: &mut Context<Self>) {
        self.notice = None;
        self.ops.push_pinned(action, rev);
        self.send_layout(cx);
    }

    /// Asks for a layout edit that brings `selection` into view. If chasmd
    /// can't find where to put it, it shows by itself.
    fn layout_showing(
        &mut self,
        action: LayoutAction,
        selection: Selection,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        self.ops.push_showing(action, selection);
        self.send_layout(cx);
    }

    /// Sends the layout edits that can go now, against the current view.
    /// A close goes once the drafts of the agents it closes are saved, so
    /// chasmd discards a blank tab's session only if it holds no draft.
    fn send_layout(&mut self, cx: &mut Context<Self>) {
        let closing = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), true)) => self.ops.closing(view),
            _ => return,
        };
        let actions = Actions::global(cx);
        if !closing.is_empty() {
            actions.update(cx, |actions, cx| {
                for session in closing {
                    actions.flush(session, cx);
                }
            });
        }
        let ready = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), true)) => {
                let actions = actions.read(cx);
                self.ops.ready(view, |s| actions.readiness(s))
            }
            _ => return,
        };
        if let Some(why) = self.ops.take_blocked() {
            self.notice = Some(format!("It stays open: {why}."));
            cx.notify();
        }
        if self.ops.take_outdated() > 0 {
            self.notice = Some("The tab changed before it closed, so it stays open.".to_owned());
            cx.notify();
        }
        self.hub.update(cx, |hub, _| {
            for (id, action) in ready {
                hub.act_with_id(id, action);
            }
        });
    }

    /// Selects `worktree`; it shows its active tab, and its project
    /// opens.
    fn select_worktree(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.select_worktree_showing(worktree, None, cx);
    }

    /// Selects `worktree` to bring `shows` into view; if chasmd no longer
    /// finds the worktree, `shows` shows by itself.
    fn select_worktree_showing(
        &mut self,
        worktree: WorktreeRef,
        shows: Option<Selection>,
        cx: &mut Context<Self>,
    ) {
        self.close_history(cx);
        self.traversal = None;
        self.commit_rename(cx);
        self.leave_loose(cx);
        self.showing = shows;
        self.unfold(&worktree.project);
        self.save_ui_state(cx);
        let action = LayoutAction::SelectWorktree {
            worktree,
            base_rev: None,
        };
        match shows {
            Some(selection) => self.layout_showing(action, selection, cx),
            None => self.layout(action, cx),
        }
    }

    /// Stops showing an agent or shell outside every worktree.
    fn leave_loose(&mut self, cx: &mut Context<Self>) {
        self.loose_after.clear();
        if self.loose.take().is_some() {
            self.focus_selected = true;
            self.refresh_status(cx);
            cx.notify();
        }
    }

    /// Shows an agent or shell: the pane that shows it, else a new tab of
    /// its worktree. One outside every worktree shows by itself.
    fn show(&mut self, selection: Selection, cx: &mut Context<Self>) {
        self.close_history(cx);
        self.traversal = None;
        self.commit_rename(cx);
        let found = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => workspace::find(view, selection),
            _ => None,
        };
        if let Some(place) = found {
            // The pane shown takes focus again now; another once it shows.
            let shown = self.loose.is_none() && self.place.as_ref() == Some(&place);
            self.leave_loose(cx);
            // Sent even when it shows already: a selection on its way
            // may be about to move away from it.
            self.layout(
                LayoutAction::SelectPane {
                    target: workspace::target(&place.worktree),
                    window: place.window,
                    pane: place.pane,
                },
                cx,
            );
            self.select_worktree_showing(place.worktree, Some(selection), cx);
            if shown {
                self.focus_selected = true;
            }
            cx.notify();
            return;
        }
        let Some(worktree) = self.model.selected_worktree(Some(selection)) else {
            self.show_loose(selection, cx);
            return;
        };
        if !self.hub.read(cx).state().can_act() {
            self.notice = Some("Opening it in a tab waits until chasmd is back.".to_owned());
            cx.notify();
            return;
        }
        let target = workspace::target(&worktree);
        let action = match selection {
            Selection::Agent(session) => LayoutAction::OpenAgent { target, session },
            Selection::Terminal(_) => LayoutAction::Place {
                target,
                resource: PlaceResource::Existing {
                    binding: selection.binding(),
                },
                at: Placement::NewTab {
                    name: None,
                    activate: true,
                },
            },
        };
        self.layout_showing(action, selection, cx);
        self.select_worktree_showing(worktree, Some(selection), cx);
    }

    /// Whether the sidebar has a row for `selection`.
    fn listed(&self, selection: Selection) -> bool {
        match selection {
            Selection::Agent(id) => self.model.agent(id).is_some(),
            Selection::Terminal(id) => self.model.shell(id).is_some(),
        }
    }

    /// Shows an agent or shell by itself, outside any tab: no tab can
    /// show it, as when its worktree is gone.
    fn show_loose(&mut self, selection: Selection, cx: &mut Context<Self>) {
        let project = match selection {
            Selection::Agent(id) => self.model.agent(id).and_then(|a| a.project.clone()),
            Selection::Terminal(id) => self.model.shell(id).map(|s| s.worktree.project.clone()),
        };
        if let Some(project) = project {
            self.unfold(&project);
            self.save_ui_state(cx);
        }
        self.notice = None;
        self.showing = Some(selection);
        self.loose = Some(selection);
        self.loose_after = self.ops.supersede_selections();
        self.focus_selected = true;
        self.refresh_status(cx);
        cx.notify();
    }

    fn tab_event(&mut self, event: TabEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        let target = workspace::target(&worktree);
        // Any other click in the strip ends a rename, keeping its name.
        if self
            .renaming
            .as_ref()
            .is_some_and(|r| r.tab().is_none_or(|(_, w)| event != TabEvent::Rename(w)))
        {
            self.commit_rename(cx);
        }
        match event {
            TabEvent::Select(id) => {
                self.showing = None;
                self.traversal = None;
                self.leave_loose(cx);
                // A click on the selected tab gives its pane focus again;
                // another tab's pane takes it once it shows. It's sent even
                // then: a selection on its way may be about to move away.
                if self.place.as_ref().is_some_and(|p| p.window == id) {
                    self.focus_selected = true;
                }
                self.layout(LayoutAction::SelectTab { target, window: id }, cx);
                cx.notify();
            }
            TabEvent::Close(id, panes) => {
                if self.hub.read(cx).state().can_act() {
                    self.notice = None;
                    self.ops.push_close(target, id, panes);
                    self.send_layout(cx);
                }
            }
            TabEvent::Rename(id) if self.renaming.is_none() => {
                self.start_rename(worktree, id, window, cx)
            }
            TabEvent::Rename(_) => {}
            TabEvent::NewShell => self.new_shell(worktree, cx),
            TabEvent::TogglePopup => self.toggle_popup(window, cx),
            TabEvent::Menu(id, at) => {
                if let Some(session) = self.tab_session(&worktree, id, cx) {
                    self.sidebar_event(
                        SidebarEvent::OpenMenu(MenuTarget::Session(session), at),
                        cx,
                    );
                }
            }
        }
    }

    /// The session tab `id` is named after: its first agent pane's, as
    /// [`workspace::tab_name`] takes it.
    fn tab_session(&self, worktree: &WorktreeRef, id: WindowId, cx: &App) -> Option<SessionId> {
        let Some((View::Workspace(view), _)) = self.hub.read(cx).view(&self.workspace) else {
            return None;
        };
        let tab = view.layouts.get(worktree)?.window(id)?;
        let agent = |binding: Option<&Binding>| match binding {
            Some(Binding::Agent { session }) => Some(*session),
            _ => None,
        };
        (tab.root.leaves().into_iter()).find_map(|(_, binding)| agent(Some(binding)))
    }

    fn start_rename(
        &mut self,
        worktree: WorktreeRef,
        id: WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().can_act()
            || self.popup.is_some()
            || self.sheet.is_some()
            || self.chooser.is_some()
        {
            return;
        }
        let name = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view
                .layouts
                .get(&worktree)
                .and_then(|l| l.window(id))
                .map(|w| workspace::tab_name(w, &self.model)),
            _ => None,
        };
        let Some(name) = name else {
            return;
        };
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(&name, cx);
            editor.set_markdown(false, cx);
            chasm_ui::theme::follow_zoom(&mut editor, |_| rename_style(), cx);
            editor.select_range(0..name.len(), cx);
            editor
        });
        let handle = editor.read(cx).focus_handle(cx);
        // Clicking elsewhere keeps the name typed so far.
        let blur = cx.on_blur(&handle, window, |this, _, cx| this.commit_rename(cx));
        self.renaming = Some(Renaming {
            target: RenameTarget::Tab {
                worktree,
                window: id,
            },
            editor,
            initial: name,
            _blur: blur,
        });
        window.focus(&handle, cx);
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        self.pending_rename = None;
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let text = renaming.editor.read(cx).text().trim().to_owned();
        self.focus_selected = true;
        cx.notify();
        let (worktree, window) = match renaming.target {
            RenameTarget::Tab { worktree, window } => (worktree, window),
            RenameTarget::Session(session) => {
                // An untouched name stays as it is; clearing it gives the
                // session its other title back.
                if text != renaming.initial.trim() && self.hub.read(cx).state().can_act() {
                    let action = Action::RenameSession {
                        session,
                        title: text,
                    };
                    self.hub.update(cx, |hub, _| hub.act(action));
                }
                return;
            }
        };
        let name = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view
                .layouts
                .get(&worktree)
                .and_then(|l| l.window(window))
                .map(|w| w.name.clone()),
            _ => None,
        };
        // An untouched name stays as it is, automatic or not, whatever
        // changed it meanwhile. Clearing it goes back to the automatic one.
        let Some(name) = name else {
            return;
        };
        let next = (!text.is_empty()).then_some(text);
        if next.as_deref() == Some(renaming.initial.trim()) || next == name {
            return;
        }
        self.layout(
            LayoutAction::RenameTab {
                target: workspace::target(&worktree),
                window,
                name: next,
            },
            cx,
        );
    }

    /// Opens the editor that renames `session` in its pane's header,
    /// showing it first.
    fn start_session_rename(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act()
            || self.popup.is_some()
            || self.sheet.is_some()
            || self.chooser.is_some()
        {
            return;
        }
        if self.model.agent(session).is_none() {
            return;
        }
        self.show(Selection::Agent(session), cx);
        self.pending_rename = Some(session);
        cx.notify();
    }

    /// Opens the editor a rename waits with, once its session shows.
    fn open_pending_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.pending_rename else {
            return;
        };
        if self.selected() != Some(Selection::Agent(session)) || self.selected_chat().is_none() {
            return;
        }
        self.pending_rename = None;
        let Some(agent) = self.model.agent(session) else {
            return;
        };
        // An untitled session's placeholder isn't a name to edit.
        let name = if agent.titled {
            agent.title.clone()
        } else {
            String::new()
        };
        if self.changes_maximised() {
            // The changes panel would cover the header.
            self.maximise_changes(Some(false), window, cx);
        }
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(&name, cx);
            editor.set_markdown(false, cx);
            chasm_ui::theme::follow_zoom(&mut editor, |_| header_rename_style(), cx);
            editor.select_range(0..name.len(), cx);
            editor
        });
        let handle = editor.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&handle, window, |this, _, cx| this.commit_rename(cx));
        self.renaming = Some(Renaming {
            target: RenameTarget::Session(session),
            editor,
            initial: name,
            _blur: blur,
        });
        window.focus(&handle, cx);
    }

    /// The editor of `renaming`, taking its keys.
    fn rename_editor(&self, renaming: &Renaming, cx: &Context<Self>) -> AnyElement {
        div()
            .key_context(tabs::RENAME_CONTEXT)
            .on_action(cx.listener(|this, _: &CommitRename, _, cx| this.commit_rename(cx)))
            .on_action(cx.listener(|this, _: &CancelRename, _, cx| this.cancel_rename(cx)))
            .child(renaming.editor.clone())
            .into_any_element()
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            self.focus_selected = true;
            cx.notify();
        }
    }

    fn sidebar_event(&mut self, event: SidebarEvent, cx: &mut Context<Self>) {
        match event {
            SidebarEvent::Select(selection) => self.show(selection, cx),
            SidebarEvent::SelectWorktree(worktree) => self.select_worktree(worktree, cx),
            SidebarEvent::OpenQuiet(worktree) => self.open_quiet(worktree, cx),
            SidebarEvent::NewShell(worktree) => self.new_shell(worktree, cx),
            SidebarEvent::CloseShell(id) => self.close_shell(id, cx),
            SidebarEvent::ToggleFold(project) => {
                self.folds.toggle_fold(&project);
                self.ui_dirty = true;
                self.save_ui_state(cx);
                cx.notify();
            }
            SidebarEvent::ToggleQuiet(project) => {
                self.folds.toggle_quiet(&project);
                self.ui_dirty = true;
                self.save_ui_state(cx);
                cx.notify();
            }
            SidebarEvent::ToggleSnoozed => {
                self.folds.toggle_snoozed();
                self.ui_dirty = true;
                self.save_ui_state(cx);
                cx.notify();
            }
            SidebarEvent::ToggleFocus => self.toggle_focus(cx),
            SidebarEvent::ShowAllProjects => self.set_focused(false, cx),
            SidebarEvent::NewAgent => self.new_agent(cx),
            // It needs the window, so it is taken where it arrives.
            SidebarEvent::OpenProject | SidebarEvent::Search | SidebarEvent::History => {}
            SidebarEvent::Act(session, op) => self.focus_act(session, op, cx),
            SidebarEvent::OpenMenu(target, at) => {
                self.worktree_hover.update(cx, |h, cx| h.dismiss(false, cx));
                self.menus_opened += 1;
                self.menu = Some(OpenMenu {
                    target,
                    at,
                    opened: sidebar::local_now(),
                    key: self.menus_opened,
                    picks: None,
                });
                cx.notify();
            }
        }
    }

    /// ⌘= (`Some(true)`), ⌘- (`Some(false)`) or ⌘0 (`None`): the text
    /// size a step larger, smaller or back at `ui.text_size`, stored, and
    /// said for a moment.
    fn step_text_size(&mut self, larger: Option<bool>, cx: &mut Context<Self>) {
        // Until the workspace is in, neither the size to step from nor the
        // state to keep it in is known.
        if !self.workspace_loaded {
            return;
        }
        let next = match larger {
            Some(up) => self.text_size.step(up),
            None => Some(self.text_size.reset()),
        };
        let Some(next) = next else {
            let limit = if larger == Some(true) {
                "largest"
            } else {
                "smallest"
            };
            let percent = self.text_size.percent();
            return self.hint(format!("Text size {percent}%, the {limit}"), cx);
        };
        if next != self.text_size {
            self.text_size = next;
            chasm_ui::theme::set_zoom(next.scale(), cx);
            self.ui_dirty = true;
            self.save_ui_state(cx);
        }
        self.hint(format!("Text size {}%", next.percent()), cx);
    }

    /// Turns focus mode on or off, to be stored.
    fn set_focused(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.folds.focused != on {
            self.folds.focused = on;
            self.ui_dirty = true;
            self.save_ui_state(cx);
            cx.notify();
        }
    }

    /// ⌃F F: focus on the project in view, or list every project again.
    /// With no listed project in view there is none to focus on, and
    /// focus mode, on or off, stays as it is.
    pub(super) fn toggle_focus(&mut self, cx: &mut Context<Self>) {
        if let Some(why) = self.focus_blocked(cx) {
            return self.hint(why, cx);
        }
        let focused = self.focus_model(cx).focused;
        self.set_focused(!focused, cx);
    }

    /// Focus mode on `project`, going to it unless it is in view: to its
    /// first worktree with tabs, else with lines, else its main one.
    fn focus_on(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if self.shown_worktree().is_none_or(|w| w.project != project) {
            let busy = (self.all_projects(cx).projects.iter())
                .find(|p| p.group.id == project)
                .and_then(|p| {
                    (p.cards.iter().find(|c| c.tabs))
                        .or_else(|| p.cards.iter().find(|c| !c.lines.is_empty()))
                })
                .map(|c| c.worktree.clone());
            let Some(worktree) = busy.or_else(|| self.main_worktree(&project)) else {
                return;
            };
            self.select_worktree(worktree, cx);
        }
        self.set_focused(true, cx);
    }

    /// Unfolds `project`, to be stored.
    fn unfold(&mut self, project: &ProjectId) {
        if self.folds.unfold(project) {
            self.ui_dirty = true;
        }
    }

    /// Stores the folds and the text size if they changed, one
    /// `SetUiState` at a time, into the `ui_state` as last seen so the
    /// rest of it stays. A `ui_state` the app can't read keeps them in the
    /// app alone.
    fn save_ui_state(&mut self, cx: &mut Context<Self>) {
        if !self.ui_dirty || self.ui_sent.is_some() || !self.workspace_loaded {
            return;
        }
        let hub = self.hub.read(cx);
        if !hub.state().connected() {
            return;
        }
        let Some((View::Workspace(view), true)) = hub.view(&self.workspace) else {
            return;
        };
        let current = view.ui_state.as_deref();
        self.ui_dirty = false;
        let Some(blob) = (self.folds.patch(current))
            .and_then(|blob| text_size::patch(self.text_size.offset, Some(&blob)))
        else {
            return;
        };
        if Some(blob.as_str()) == current {
            return;
        }
        let action = Action::SetUiState { ui_state: blob };
        self.ui_sent = Some(self.hub.update(cx, |hub, _| hub.act(action)));
    }

    /// A quiet worktree's line: selects it, with a shell in a new tab
    /// while it has none and none is on its way.
    fn open_quiet(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let empty = match hub.view(&self.workspace) {
            Some((View::Workspace(view), _)) => view
                .layouts
                .get(&worktree)
                .is_none_or(|l| l.windows.is_empty()),
            _ => false,
        };
        if empty && hub.state().can_act() && !self.ops.creating_in(&worktree) {
            self.commit_rename(cx);
            self.ops.push_when_empty(LayoutAction::Place {
                target: workspace::target(&worktree),
                resource: PlaceResource::Shell { cwd: None },
                at: Placement::NewTab {
                    name: None,
                    activate: true,
                },
            });
            self.send_layout(cx);
        }
        self.select_worktree(worktree, cx);
    }

    /// Snoozes, wakes, settles or restores the session.
    fn focus_act(&mut self, session: SessionId, op: FocusOp, cx: &mut Context<Self>) {
        let title = sidebar::model::agent_name(self.model.agent(session));
        if op == FocusOp::Restore {
            self.restoring.insert(session);
        }
        Actions::global(cx).update(cx, |a, cx| a.focus_act(session, title, op, cx));
    }

    /// The open menu's items, while its target is there to act on.
    fn menu_items(
        &self,
        menu: &OpenMenu,
        cx: &Context<Self>,
    ) -> Option<Vec<chasm_ui::menu::MenuItem<menu::Pick>>> {
        let can_act = self.hub.read(cx).state().can_act();
        let ctx = |id: SessionId| self.actions_shown.sidebar.menu_ctx(id, can_act);
        // Only the lists need the sidebar's lines, which take finding.
        let focus = || self.focus_model(cx);
        match &menu.target {
            MenuTarget::Session(id) => {
                let row = self.model.agent(*id).filter(|r| !r.settled())?;
                let process = self.agent_process(row, cx);
                Some(menu::session_menu(row, ctx(*id), &process, &menu.opened))
            }
            MenuTarget::Process { pid, start_us } => {
                let jobs = crate::resources::Latest::get(cx)?;
                let job = jobs
                    .jobs
                    .iter()
                    .find(|j| j.pid == *pid && j.start_us == *start_us)?;
                let scope = live_scope(&jobs, job.worktree.as_ref());
                Some(menu::process_menu(job, scope, can_act, sidebar::now_ms()))
            }
            MenuTarget::Jobs(keys) => {
                let jobs = crate::resources::Latest::get(cx)?;
                let listed: Vec<&chasm_protocol::Job> = (keys.iter())
                    .filter_map(|&(pid, start_us)| {
                        jobs.jobs
                            .iter()
                            .find(|j| j.pid == pid && j.start_us == start_us)
                    })
                    .collect();
                let first = listed.first()?.worktree.as_ref();
                let same = listed.iter().all(|j| j.worktree.as_ref() == first);
                let scope = live_scope(&jobs, first.filter(|_| same));
                Some(match listed.as_slice() {
                    [one] => menu::process_menu(one, scope, can_act, sidebar::now_ms()),
                    _ => menu::jobs_menu(&listed, scope),
                })
            }
            MenuTarget::NeedsYou(project) => {
                // The list belongs to the folded project's pill, and goes
                // when the pill does.
                let focus = focus();
                let project = focus
                    .projects
                    .iter()
                    .find(|p| p.group.id == *project && p.folded)?;
                let waiting = project.waiting();
                let now = sidebar::now_ms();
                (!waiting.is_empty()).then(|| menu::needs_menu(&project.group.name, &waiting, now))
            }
            MenuTarget::Project(id) => {
                let group = self.model.projects.iter().find(|p| p.id == *id)?;
                let closing = self.closing(id, cx);
                // Its heading shows, so focus on it is in effect.
                let here = self.shown_worktree().is_some_and(|w| w.project == *id);
                let focus = match () {
                    _ if here && self.folds.focused => menu::FocusItem::Unfocus,
                    _ if here || can_act => menu::FocusItem::Focus,
                    _ => menu::FocusItem::Unavailable,
                };
                Some(menu::project_menu(
                    id,
                    &group.name,
                    &closing,
                    can_act,
                    focus,
                ))
            }
            MenuTarget::Elsewhere(project) => {
                // The list belongs to the focused project's pill, and
                // goes when the pill does.
                let focus = focus();
                let shown = focus.projects.first().map(|p| &p.group.id);
                if !focus.focused || shown != Some(project) || focus.waiting_elsewhere.is_empty() {
                    return None;
                }
                let now = sidebar::now_ms();
                Some(menu::elsewhere_menu(&focus.waiting_elsewhere, now))
            }
            MenuTarget::Settled => {
                let focus = focus();
                let now = sidebar::now_ms();
                (!focus.settled.is_empty()).then(|| menu::settled_menu(&focus.settled, ctx, now))
            }
            MenuTarget::Harness(id) => {
                let row = self.model.agent(*id).filter(|r| !r.settled())?;
                let mut ctx = ctx(*id);
                ctx.pending |= self.handing_over.is_some();
                Some(menu::handover_menu(row, &self.model.harnesses, ctx))
            }
            MenuTarget::Worktree(worktree) => {
                let main = self
                    .model
                    .projects
                    .iter()
                    .flat_map(|p| &p.worktrees)
                    .any(|w| w.main && w.path == worktree.path);
                Some(menu::worktree_menu(worktree, main))
            }
        }
    }

    /// The open menu, over everything.
    fn menu_overlay(
        &self,
        menu: &OpenMenu,
        items: Vec<chasm_ui::menu::MenuItem<menu::Pick>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let pick = cx.entity().downgrade();
        let dismiss = pick.clone();
        menu::overlay(
            menu.key,
            items,
            menu.at,
            move |pick_, window, cx| {
                let _ = pick.update(cx, |this, cx| {
                    let target = this.menu.take().map(|m| m.target);
                    match pick_ {
                        menu::Pick::Act(session, op) => this.focus_act(session, op, cx),
                        menu::Pick::Show(session) => this.show(Selection::Agent(session), cx),
                        menu::Pick::HandOver(session, to) => this.hand_over(session, to, cx),
                        menu::Pick::Rename(session) => this.start_session_rename(session, cx),
                        menu::Pick::CopyDebugInfo(session) => this.copy_debug_info(session, cx),
                        menu::Pick::OpenIn(how) => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.open_worktree(&worktree.path, how, cx);
                            }
                        }
                        menu::Pick::RemoveWorktree => {
                            if let Some(MenuTarget::Worktree(worktree)) = target {
                                this.pending_sheet = Some(PendingSheet::Remove(worktree));
                            }
                        }
                        menu::Pick::RecentlyRemoved(project) => {
                            this.pending_sheet = Some(PendingSheet::RecentlyRemoved(project));
                        }
                        menu::Pick::CleanUp(project) => {
                            this.pending_sheet = Some(PendingSheet::Cleanup(Some(project)));
                        }
                        menu::Pick::NewAgent(project) => {
                            if let Some(worktree) = this.main_worktree(&project) {
                                this.place_agent(worktree, cx);
                            }
                        }
                        menu::Pick::NewShell(project) => {
                            if let Some(worktree) = this.main_worktree(&project) {
                                this.new_shell(worktree, cx);
                            }
                        }
                        menu::Pick::CloseProject(project) => {
                            this.close_project(project, window, cx)
                        }
                        menu::Pick::Focus(Some(project)) => this.focus_on(project, cx),
                        menu::Pick::Focus(None) => this.set_focused(false, cx),
                        menu::Pick::Processes(scope) => this.open_processes(scope, window, cx),
                        menu::Pick::OpenUrl(url) => cx.open_url(&url),
                        menu::Pick::Copy(text) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text))
                        }
                        menu::Pick::DismissRunaway { pid, start_us } => {
                            this.hub.update(cx, |hub, _| {
                                hub.act(chasm_protocol::Action::DismissRunaway { pid, start_us })
                            });
                        }
                        menu::Pick::StopJob {
                            pid,
                            start_us,
                            command,
                        } => this.stop_job(pid, start_us, command, cx),
                    }
                    cx.notify();
                });
            },
            move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                });
            },
        )
    }

    /// The toast undoing the last snooze or settle, while it can.
    fn undo_toast(
        this: &WeakEntity<Self>,
        offer: Option<&UndoOffer>,
        cx: &App,
    ) -> Option<AnyElement> {
        let offer = offer?.clone();
        let actions = Actions::global(cx);
        let (undo, dismiss) = (actions.clone(), actions);
        let (session, offered) = (offer.session, offer.undo);
        let this = this.clone();
        Some(menu::toast(
            &offer,
            move |_, _, cx| {
                if matches!(offered, Undo::Settle(_)) {
                    let _ = this.update(cx, |this, _| this.restoring.insert(session));
                }
                undo.update(cx, |a, cx| a.undo(offered, cx));
            },
            move |_, _, cx| dismiss.update(cx, |a, cx| a.dismiss_undo(offered, cx)),
        ))
    }

    /// Opens a new shell in a new tab of `worktree`, and shows it.
    fn new_shell(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        self.layout(
            LayoutAction::Place {
                target: workspace::target(&worktree),
                resource: PlaceResource::Shell { cwd: None },
                at: Placement::NewTab {
                    name: None,
                    activate: true,
                },
            },
            cx,
        );
        self.select_worktree(worktree, cx);
    }

    /// The main worktree of `project`, where its menu starts things.
    fn main_worktree(&self, project: &ProjectId) -> Option<WorktreeRef> {
        let group = self.model.projects.iter().find(|p| p.id == *project)?;
        let main = group.worktrees.iter().find(|w| w.main)?;
        Some(WorktreeRef {
            project: project.clone(),
            path: main.path.clone(),
        })
    }

    /// What closing `project` would do now.
    fn closing(&self, project: &ProjectId, cx: &App) -> Closing {
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        let focus = self.all_projects(cx);
        let agents = (focus.projects.iter())
            .find(|p| p.group.id == *project)
            .map_or_else(Vec::new, |p| p.agents());
        Closing::plan(&self.model, view, project, &agents)
    }

    /// Closes `project`, asking first when a shell it closes runs a
    /// command.
    fn close_project(&mut self, project: ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        let closing = self.closing(&project, cx);
        let name = (self.model.projects.iter())
            .find(|p| p.id == project)
            .map_or_else(|| "the project".to_owned(), |p| p.name.clone());
        if closing.running.is_empty() {
            self.close(&project, &name, cx);
            return;
        }
        let running = match closing.running.as_slice() {
            [one] => format!("{one} is still running."),
            many => format!("{} are still running.", many.join(", ")),
        };
        cx.spawn_in(window, async move |this, cx| {
            let answer = this.update_in(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    &format!("Close {name}?"),
                    Some(&format!("{running} Closing the project ends it.")),
                    &["Close", "Cancel"],
                    cx,
                )
            });
            if let Ok(answer) = answer
                && answer.await == Ok(0)
            {
                this.update(cx, |this, cx| this.close(&project, &name, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Settles what of `project` can be, closes its tabs and shells, and
    /// says which agents it kept.
    fn close(&mut self, project: &ProjectId, name: &str, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        // As it is now: something may have started while it asked. Its
        // tabs close before the settles, which take their agents' panes
        // out of the tabs, and a close of a changed tab is refused.
        let closing = self.closing(project, cx);
        for (worktree, window, panes) in &closing.tabs {
            self.ops
                .push_close(workspace::target(worktree), *window, panes.clone());
        }
        self.send_layout(cx);
        for terminal in &closing.shells {
            self.close_shell(*terminal, cx);
        }
        for session in &closing.settle {
            self.focus_act(*session, FocusOp::Settle, cx);
        }
        self.notice = closing.kept(name);
        cx.notify();
    }

    /// Opens a shell in the main worktree of the repository holding
    /// `path`, once chasmd has it as a project.
    fn open_repo(&mut self, path: String, opens: Opens, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        let action = Action::OpenProject { path };
        self.opening = Some((self.hub.update(cx, |hub, _| hub.act(action)), opens));
    }

    /// Opens a shell, or an agent as ⌃T does, in a new tab of `worktree`,
    /// and shows it.
    fn open_in(&mut self, worktree: WorktreeRef, opens: Opens, cx: &mut Context<Self>) {
        match opens {
            Opens::Shell => self.new_shell(worktree, cx),
            Opens::Agent => {
                self.commit_rename(cx);
                self.place_agent(worktree.clone(), cx);
                // Shown even when already selected: History may cover it.
                self.select_worktree(worktree, cx);
            }
        }
    }

    fn close_shell(&mut self, terminal: TerminalId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.closing.values().any(|t| *t == terminal) {
            return;
        }
        let action = Action::CloseTerminal { terminal };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.closing.insert(id, terminal);
        cx.notify();
    }

    /// Starts a session continuing `session`'s conversation from its reply
    /// `at`, in a new tab beside it, and shows it once chasmd made it.
    /// `chat` shows the reply's fork as pending until chasmd answers.
    pub(super) fn fork(
        &mut self,
        session: SessionId,
        at: ItemId,
        chat: &Entity<ChatView>,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().can_act() || self.forking.is_some() {
            return;
        }
        self.notice = None;
        chat.update(cx, |chat, cx| chat.set_forking(Some(at.clone()), cx));
        let action = Action::ForkSession { session, at };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.forking = Some((id, chat.downgrade()));
        cx.notify();
    }

    /// Starts an agent of `to` that carries on `session`'s conversation,
    /// in a new tab beside it, and shows it once chasmd made it.
    fn hand_over(&mut self, session: SessionId, to: Harness, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.handing_over.is_some() {
            return;
        }
        self.notice = None;
        let action = Action::HandOver { session, to };
        self.handing_over = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    /// Starts an agent in a new tab of `worktree`, and shows it.
    fn place_agent(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() {
            return;
        }
        let select = self.worktree.as_ref() != Some(&worktree);
        self.layout(
            LayoutAction::Place {
                target: workspace::target(&worktree),
                resource: PlaceResource::Agent {
                    cwd: None,
                    harness: self.new_harness(Some(&worktree.project)),
                    ask_approvals: false,
                },
                at: Placement::NewTab {
                    name: None,
                    activate: true,
                },
            },
            cx,
        );
        if select {
            self.select_worktree(worktree, cx);
        }
    }

    /// Starts an agent in a new tab of the selected worktree, or of the
    /// default one when none is. Outside every worktree, it starts where
    /// the shown agent works.
    fn new_agent(&mut self, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if !self.hub.read(cx).state().can_act()
            || self.new_agent.is_some()
            || self.sheet.is_some()
            || self.popup.is_some()
            || self.chooser.is_some()
        {
            return;
        }
        let worktree = match &self.loose {
            Some(_) => None,
            None => self.worktree.clone().or_else(|| {
                let target = self.model.new_agent_target(None)?;
                self.model.worktree_at(&target.cwd)
            }),
        };
        if let Some(worktree) = worktree {
            self.place_agent(worktree, cx);
            return;
        }
        let Some(target) = self.model.new_agent_target(self.selected()) else {
            self.notice = Some("No project to start an agent in.".into());
            cx.notify();
            return;
        };
        let action = Action::NewSession {
            cwd: target.cwd,
            harness: self.new_harness(target.project.as_ref()),
            project: target.project,
            resume: None,
            fork: false,
            ask_approvals: false,
        };
        self.notice = None;
        self.new_agent = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    /// What a new agent in `project` runs: what it last ran, if that can
    /// run. Its blank session's form can change it before its first turn.
    fn new_harness(&self, project: Option<&ProjectId>) -> Harness {
        crate::harness::default_for(&self.model, project).0
    }

    fn new_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if self.sheet.is_some()
            || self.popup.is_some()
            || self.chooser.is_some()
            || !self.hub.read(cx).state().can_act()
        {
            return;
        }
        let in_view = self
            .selected_worktree()
            .and_then(|w| self.model.projects.iter().find(|p| p.id == w.project));
        let Some(project) = in_view.or_else(|| self.model.new_worktree_project(self.selected()))
        else {
            self.notice = Some("No project to create a worktree in.".into());
            cx.notify();
            return;
        };
        let (id, name) = (project.id.clone(), project.name.clone());
        // What a new agent in the project runs, as ⌃T starts it.
        let harness = self.new_harness(Some(&id));
        let sheet = cx.new(|cx| NewWorktree::new(id, name, harness, window, cx));
        let subscription = cx.subscribe_in(&sheet, window, |this, _, event, _, cx| {
            match event {
                SheetEvent::Created(session) => this.show(Selection::Agent(*session), cx),
                SheetEvent::OpenWorktree(worktree) => this.select_worktree(worktree.clone(), cx),
                SheetEvent::DismissedCreating(id) => this.creating = Some(*id),
                SheetEvent::Dismissed => {}
            }
            this.sheet = None;
            // Focus goes back to what is selected.
            this.focus_selected = true;
            cx.notify();
        });
        self.sheet = Some((sheet.into(), subscription));
        cx.notify();
    }

    fn cleanup_event(
        &mut self,
        view: &Entity<Cleanup>,
        event: &CleanupEvent,
        cx: &mut Context<Self>,
    ) {
        let shown = (self.sheet.as_ref()).is_some_and(|(s, _)| s.entity_id() == view.entity_id());
        match event {
            // Shown, the sheet says it itself.
            CleanupEvent::Finished(_) if shown => return,
            CleanupEvent::Finished(summary) => {
                self.notice = Some(format!(
                    "{summary}. Restore one from Recently removed in its project's menu."
                ));
                self.cleanup = None;
                cx.notify();
                return;
            }
            CleanupEvent::Dismissed => {}
            CleanupEvent::Review(worktree) => {
                self.pending_sheet = Some(PendingSheet::Remove(worktree.clone()))
            }
            CleanupEvent::Restore(project) => {
                self.pending_sheet = Some(PendingSheet::RecentlyRemoved(project.clone()))
            }
        }
        if shown {
            self.sheet = None;
            self.focus_selected = true;
        }
        // Kept only while its removals run.
        if !view.read(cx).running() {
            self.cleanup = None;
        }
        cx.notify();
    }

    /// Opens the sheet a menu asked for.
    fn open_pending_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_sheet.take() else {
            return;
        };
        if self.sheet.is_some() || self.popup.is_some() || self.chooser.is_some() {
            return;
        }
        let on_event = |this: &mut Self, event: &RemoveEvent, cx: &mut Context<Self>| {
            match event {
                RemoveEvent::Dismissed => {}
                RemoveEvent::Removed { name, kept } => {
                    this.notice = Some(match kept {
                        Some(kept) => format!(
                            "Removed {name}, but {kept}. Restore it from Recently removed in its \
                             project's menu."
                        ),
                        None => format!(
                            "Removed {name}. Restore it from Recently removed in its project's menu."
                        ),
                    });
                }
                RemoveEvent::OpenTerminal(worktree) => this.new_shell(worktree.clone(), cx),
                RemoveEvent::Restored(worktree) => this.select_worktree(worktree.clone(), cx),
            }
            this.sheet = None;
            this.focus_selected = true;
            cx.notify();
        };
        let sheet: (gpui::AnyView, Subscription) = match pending {
            PendingSheet::Remove(worktree) => {
                let group = self
                    .model
                    .projects
                    .iter()
                    .flat_map(|p| &p.worktrees)
                    .find(|w| w.path == worktree.path);
                if group.is_some_and(|w| w.main) {
                    return;
                }
                let name = group.map_or_else(
                    || worktree.path.rsplit('/').next().unwrap_or("").to_owned(),
                    |w| w.label.clone(),
                );
                let titles = self
                    .model
                    .agents()
                    .map(|a| (a.id, a.title.clone()))
                    .collect();
                let view = cx.new(|cx| RemoveWorktree::new(worktree, name, titles, window, cx));
                let sub = cx.subscribe_in(&view, window, move |this, _, e, _, cx| {
                    on_event(this, e, cx)
                });
                (view.into(), sub)
            }
            PendingSheet::Rewind { session, to, text } => {
                let view = cx.new(|cx| Rewind::new(session, to, text, window, cx));
                let sub = cx.subscribe_in(&view, window, |this, _, _: &RewindEvent, _, cx| {
                    this.sheet = None;
                    this.focus_selected = true;
                    cx.notify();
                });
                (view.into(), sub)
            }
            PendingSheet::DeleteHistory(hit) => {
                let view = cx.new(|cx| DeleteHistory::new(*hit, window, cx));
                let sub = cx.subscribe_in(&view, window, |this, _, e: &DeleteEvent, _, cx| {
                    if let DeleteEvent::Deleted { harness, native_id } = e
                        && let Some(open) = &this.history
                    {
                        open.view
                            .update(cx, |h, cx| h.forget(*harness, native_id, cx));
                    }
                    this.sheet = None;
                    this.focus_selected = true;
                    cx.notify();
                });
                (view.into(), sub)
            }
            PendingSheet::Cleanup(scope) => {
                let view = match &self.cleanup {
                    Some((view, _)) => {
                        view.update(cx, |c, cx| c.show(scope, window, cx));
                        view.clone()
                    }
                    None => {
                        let names = (self.model.projects.iter())
                            .map(|p| (p.id.clone(), p.name.clone()))
                            .collect();
                        let view = cx.new(|cx| Cleanup::new(scope, names, window, cx));
                        let sub = cx.subscribe_in(&view, window, |this, view, e, _, cx| {
                            this.cleanup_event(view, e, cx)
                        });
                        self.cleanup = Some((view.clone(), sub));
                        view
                    }
                };
                let shown = cx.observe(&view, |_, _, cx| cx.notify());
                (view.into(), shown)
            }
            PendingSheet::RecentlyRemoved(project) => {
                let name = self
                    .model
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .map_or_else(String::new, |p| p.name.clone());
                let view = cx.new(|cx| RecentlyRemoved::new(project, name, window, cx));
                let sub = cx.subscribe_in(&view, window, move |this, _, e, _, cx| {
                    on_event(this, e, cx)
                });
                (view.into(), sub)
            }
        };
        self.commit_rename(cx);
        self.sheet = Some(sheet);
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let before_loose = self.loose_after.contains(&acked.id);
        let picking = |this: &Self| {
            let tab = this.tab.as_ref()?;
            this.ops.selecting_pane(&tab.worktree)
        };
        let picked = picking(self);
        let outcome = self.ops.acked(acked.id, &acked.result);
        if before_loose {
            self.loose_after.retain(|id| *id != acked.id);
            // Not tried again after a conflict either.
            self.ops.supersede_selections();
        }
        // A pick shown before chasmd had it gives way to chasmd's record,
        // which may have moved on since, or never taken it.
        if picking(self) != picked {
            self.workspace_changed(cx);
        }
        if let Some(outcome) = outcome {
            // A divider let go is drawn from its record again once its
            // ratio is refused; one taken shows with its new revision.
            if matches!(outcome, Outcome::Rejected { .. })
                && self.preview.as_ref().is_some_and(|p| p.released())
            {
                self.preview = None;
            }
            match outcome {
                Outcome::Done(_) => {}
                // A selection or a divider of something gone since, or
                // moved on, isn't news.
                // Its worktree is gone from chasmd's view, though the
                // sidebar still lists the row: the row shows it itself.
                Outcome::Rejected {
                    reason: Rejection::NotFound {},
                    shows: Some(selection),
                    ..
                } if self.showing == Some(selection) && self.listed(selection) => {
                    traversal::refused(&mut self.traversal);
                    self.show_loose(selection, cx);
                }
                Outcome::Rejected {
                    reason: Rejection::NotFound {} | Rejection::LayoutConflict { .. },
                    quiet: true,
                    ..
                } => traversal::refused(&mut self.traversal),
                Outcome::Rejected { reason, .. } => {
                    traversal::refused(&mut self.traversal);
                    self.notice =
                        Some(format!("Couldn't change the layout: {}", describe(&reason)));
                }
            }
            self.send_layout(cx);
            cx.notify();
            return;
        }
        // A conflict it sends again.
        self.send_layout(cx);
        if self.ui_sent == Some(acked.id) {
            self.ui_sent = None;
            if let ActResult::Rejected { reason } = &acked.result {
                self.notice = Some(format!(
                    "Couldn't keep the folds and text size: {}",
                    describe(reason)
                ));
                cx.notify();
            }
            // What changed meanwhile.
            self.save_ui_state(cx);
            return;
        }
        if self.command_acked(acked.id, &acked.result, cx) {
            return;
        }
        if self.job_stop_acked(acked, cx) {
            return;
        }
        let ensured = self
            .ensuring
            .iter()
            .find(|(_, e)| e.action == acked.id)
            .map(|(w, _)| w.clone());
        if let Some(worktree) = ensured {
            self.ensuring.remove(&worktree);
            // Its shell shows through the Index; only a refusal is news.
            if let ActResult::Rejected { reason } = &acked.result
                && self
                    .popup
                    .as_ref()
                    .is_some_and(|p| p.worktree == worktree && p.shown.is_none())
            {
                self.hide_popup(cx);
                self.notice = Some(format!("No popup shell: {}", describe(reason)));
            }
            cx.notify();
            return;
        }
        let rejection = match &acked.result {
            ActResult::Rejected { reason } => Some(reason),
            ActResult::Done { .. } => None,
        };
        if self.reopened(acked.id, rejection, cx) {
            return;
        }
        if let Some((_, opens)) = self.opening.filter(|(id, _)| *id == acked.id) {
            self.opening = None;
            match &acked.result {
                ActResult::Done {
                    created: Some(Created::Project { project, root }),
                    ..
                } => {
                    let worktree = WorktreeRef {
                        project: project.clone(),
                        path: root.clone(),
                    };
                    self.open_in(worktree, opens, cx);
                }
                ActResult::Done { .. } => {}
                ActResult::Rejected { reason } => {
                    self.notice = Some(format!("Couldn't open the project: {}", describe(reason)));
                }
            }
            cx.notify();
            return;
        }
        if self.creating == Some(acked.id) {
            self.creating = None;
            match &acked.result {
                // Its checkout's setup failed; the agent's chat shows it.
                ActResult::Rejected {
                    reason: Rejection::WorktreeFailed(failure),
                } if !matches!(
                    failure.stage,
                    WorktreeStage::Plan
                        | WorktreeStage::Fetch
                        | WorktreeStage::Create
                        | WorktreeStage::Session
                ) =>
                {
                    self.notice = Some(format!(
                        "The new worktree's setup failed: {}",
                        failure.message
                    ));
                    cx.notify();
                }
                ActResult::Rejected { reason } => {
                    self.notice = Some(format!("No new worktree: {}", describe(reason)));
                    cx.notify();
                }
                ActResult::Done { .. } => {}
            }
            return;
        }
        if let Some(terminal) = self.closing.remove(&acked.id) {
            if let ActResult::Rejected { reason } = &acked.result {
                let name = self.model.shell(terminal).map_or("shell", |s| s.name());
                self.notice = Some(format!("Couldn't close {name}: {}", describe(reason)));
            }
            cx.notify();
            return;
        }
        if self.handing_over == Some(acked.id) {
            self.handing_over = None;
            match &acked.result {
                ActResult::Done {
                    created: Some(Created::Session { session }),
                    ..
                } => self.show(Selection::Agent(*session), cx),
                ActResult::Done { .. } => {}
                ActResult::Rejected { reason } => {
                    self.notice = Some(format!("Couldn't hand over: {}", describe(reason)));
                }
            }
            cx.notify();
            return;
        }
        if let Some((id, chat)) = &self.forking
            && *id == acked.id
        {
            chat.update(cx, |chat, cx| chat.set_forking(None, cx)).ok();
            self.forking = None;
            match &acked.result {
                ActResult::Done {
                    created: Some(Created::Session { session }),
                    ..
                } => self.show(Selection::Agent(*session), cx),
                ActResult::Done { .. } => {}
                ActResult::Rejected { reason } => {
                    self.notice = Some(format!("Couldn't fork: {}", describe(reason)));
                }
            }
            cx.notify();
            return;
        }
        if self.new_agent != Some(acked.id) {
            return;
        }
        self.new_agent = None;
        match &acked.result {
            ActResult::Done {
                created: Some(Created::Session { session }),
                ..
            } => self.show(Selection::Agent(*session), cx),
            ActResult::Done { .. } => {}
            ActResult::Rejected { reason } => {
                self.notice = Some(format!("No new agent: {}", describe(reason)));
            }
        }
        cx.notify();
    }

    /// Opens a view of terminal `id`'s run `run`. A popup's view is
    /// followed so the popup ends when its shell does.
    fn mount(
        &mut self,
        id: TerminalId,
        run: RunSeq,
        popup: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.paths.clone();
        let pane = cx.new(|cx| {
            let mut pane = TerminalPane::open(paths, id, run, window, cx);
            pane.set_theme(theme(), cx);
            // A split pane's own line says it ended, and how to go on.
            if !popup {
                pane.hide_exit_notice();
            }
            pane
        });
        let events = cx.subscribe(&pane, move |this, _, event, cx| match event {
            // The shim keeps a hidden view the owner until another takes
            // over, so only the shell on screen may set the clipboard.
            TerminalPaneEvent::Clipboard(text) => {
                if this.shown_terminal() == Some(id) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
            }
            // The `Index` row's counters mark the shell, whether or not
            // a view hears the bell.
            TerminalPaneEvent::Bell | TerminalPaneEvent::Notify { .. } => {}
        });
        let observe = popup.then(|| {
            cx.observe(&pane, move |this, pane, cx| {
                let shown = this.popup.as_ref().and_then(|p| p.shown) == Some((id, run));
                if shown && matches!(pane.read(cx).status(), Status::Exited { .. }) {
                    cx.notify();
                }
            })
        });
        self.terminals.insert(
            id,
            Mounted {
                run,
                pane,
                _events: events,
                _observe: observe,
            },
        );
    }

    /// The terminal on screen, whose clipboard writes are honoured: the
    /// popup's, else the selected shell's.
    fn shown_terminal(&self) -> Option<TerminalId> {
        match &self.popup {
            Some(popup) => popup.shown.map(|(id, _)| id),
            None if self.history.is_some() => None,
            None => self.selected().and_then(Selection::terminal),
        }
    }

    /// Gives focus to the selection once, when its view exists.
    fn focus_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The popup and the armed prefix keep focus until they're done.
        if !self.focus_selected
            || self.sheet.is_some()
            || self.chooser.is_some()
            || self.popup.is_some()
            || self.renaming.is_some()
            || self.prefix.is_armed()
            || self.menu.is_some()
            || self.processes.is_some()
        {
            return;
        }
        if let Some(open) = &self.history {
            self.focus_selected = false;
            let handle = open.view.read(cx).query_focus(cx);
            return window.focus(&handle, cx);
        }
        let handle = match self.selected() {
            Some(Selection::Terminal(id)) => match self.terminals.get(&id) {
                Some(mounted) => mounted.pane.focus_handle(cx),
                // Waits for the shell to start or for its Index row, with
                // the window's keys, not the last terminal's.
                None if self.model.shell(id).is_none_or(|s| s.is_live())
                    || !self.index_current(cx) =>
                {
                    if !self.focus.is_focused(window) {
                        window.focus(&self.focus, cx);
                    }
                    return;
                }
                // An ended shell's pane takes Enter to open another.
                None => self
                    .selected_slot()
                    .map_or_else(|| self.focus.clone(), |s| s.focus.clone()),
            },
            Some(Selection::Agent(_)) => match self.selected_chat() {
                // A press in the transcript keeps focus there, for copying.
                Some(chat) if chat.read(cx).transcript_focused(window, cx) => {
                    self.focus_selected = false;
                    return;
                }
                Some(chat) => match chat.read(cx).composer_focus(cx) {
                    Some(handle) => handle,
                    None => return,
                },
                None => return,
            },
            None => self.focus.clone(),
        };
        self.focus_selected = false;
        window.focus(&handle, cx);
    }

    /// The selected leaf's views, unless what's shown is outside every
    /// worktree.
    fn selected_slot(&self) -> Option<&split::Slot> {
        match self.loose {
            Some(_) => None,
            None => self.slots.get(&self.tab.as_ref()?.window.selected),
        }
    }

    /// The selected agent's chat.
    fn selected_chat(&self) -> Option<&Entity<ChatView>> {
        match self.loose {
            Some(_) => self.loose_chat.as_ref(),
            None => self.selected_slot()?.chat.as_ref(),
        }
    }

    fn arm_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some()
            || self.chooser.is_some()
            || self.renaming.is_some()
            || self.prefix.is_armed()
            || self.menu.is_some()
        {
            return;
        }
        self.prefix.arm(window.focused(cx));
        self.armed_over = self.selected();
        window.focus(&self.prefix.focus, cx);
        cx.notify();
    }

    /// Where the armed prefix's keys act, for its card.
    fn prefix_here(&self, cx: &App) -> prefix::Here {
        // History, or the changes panel maximised, covers the panes.
        if self.history.is_some() || self.changes_maximised() {
            return prefix::Here::default();
        }
        let title = |binding: Option<&Binding>| match binding {
            Some(Binding::Terminal { terminal }) => Some(
                self.model
                    .shell(*terminal)
                    .map_or("shell", |s| s.name())
                    .to_owned(),
            ),
            Some(Binding::Agent { .. }) => Some("this chat".to_owned()),
            None => None,
        };
        if let Some(loose) = self.loose {
            let binding = match loose {
                Selection::Terminal(terminal) => Binding::Terminal { terminal },
                Selection::Agent(session) => Binding::Agent { session },
            };
            return prefix::Here {
                title: title(Some(&binding)),
                panes: 1,
                window: None,
                closes: loose.terminal().is_some(),
            };
        }
        let Some(tab) = &self.tab else {
            return prefix::Here::default();
        };
        let layout = match (self.hub.read(cx).view(&self.workspace), &self.worktree) {
            (Some((View::Workspace(view), _)), Some(worktree)) => view.layouts.get(worktree),
            _ => None,
        };
        let window = layout.and_then(|layout| {
            let at = layout.windows.iter().position(|w| w.id == tab.window.id)?;
            Some((at + 1, layout.windows.len()))
        });
        prefix::Here {
            title: title(tab.window.root.binding(tab.window.selected)),
            panes: tab.window.root.leaves().len(),
            window,
            closes: true,
        }
    }

    /// The card of every key `?` opens while the prefix is armed, over the
    /// tabs' column under its strip, stopping above a composer under it.
    /// It is laid out once the panes are, in this frame, so it goes by
    /// where they are now.
    fn prefix_card(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.prefix.card_open() || self.popup.is_some() {
            return None;
        }
        let rem = window.rem_size();
        let main = self.main_edge.clone();
        let visible = self.visible_chats();
        let composers: Vec<_> = (self.loose_chat.iter())
            .chain(self.slots.values().filter_map(|s| s.chat.as_ref()))
            .filter(|chat| visible.contains(&chat.entity_id()))
            .map(|chat| chat.read(cx).composer_edge())
            .collect();
        let sidebar = style::r(self.sidebar_width).to_pixels(rem);
        let keymap = self.keymap.clone();
        let popups = self.interaction.popups.clone();
        let here = self.prefix_here(cx);
        let cancel = cx.listener(|this, _: &MouseDownEvent, window, cx| {
            this.cancel_prefix(window, cx);
        });
        let place = move |_, window: &mut Window, cx: &mut App| {
            let rem = window.rem_size();
            let viewport = window.viewport_size();
            let (left, width) = main.get().map_or((sidebar, viewport.width - sidebar), |e| {
                (e.left(), e.size.width)
            });
            // Under the tab strip and banners, else clear of the title bar.
            let top = main.get().map_or(px(0.), |e| e.top());
            let margin = style::r(12.).to_pixels(rem);
            let gap = style::r(8.).to_pixels(rem);
            let (left, width) = (left + margin, (width - margin * 2.).max(px(0.)));
            let top = if top > px(0.) {
                top
            } else {
                px(titlebar::ROW_HEIGHT)
            } + gap;
            let mut bottom = viewport.height - style::height::H26.to_pixels(rem);
            for composer in composers.iter().filter_map(|c| c.get()) {
                if composer.left() < left + width && composer.right() > left {
                    bottom = bottom.min(composer.top());
                }
            }
            let inner = width - style::r(32.).to_pixels(rem);
            let mut card = prefix::card(&keymap, &popups, &here, prefix::card_columns(inner, rem))
                .w(width)
                .max_h((bottom - gap - top).max(px(0.)))
                .occlude()
                .capture_any_mouse_down(cancel)
                .into_any_element();
            let space = gpui::size(width.into(), gpui::AvailableSpace::MinContent);
            card.prepaint_as_root(gpui::point(left, top), space, window, cx);
            card
        };
        Some(
            gpui::canvas(place, |_, mut card, window, cx| card.paint(window, cx))
                .absolute()
                .size_0(),
        )
    }

    /// Disarms the prefix, giving focus back to where it was armed.
    fn cancel_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(origin) = self.prefix.disarm() {
            self.give_focus(origin, window, cx);
            cx.notify();
        }
    }

    fn give_focus(
        &mut self,
        origin: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match origin {
            Some(origin) => window.focus(&origin, cx),
            None => {
                self.focus_selected = true;
                window.focus(&self.focus, cx);
            }
        }
    }

    /// The armed prefix's next key: a command runs from where the prefix
    /// was armed; any other key only disarms it. Neither is typed.
    fn prefix_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        // `?` shows every key and leaves the prefix armed for one.
        if self.prefix.is_armed()
            && self.popup.is_none()
            && prefix::asks_for_card(&self.keymap, &event.keystroke)
        {
            self.prefix.show_card();
            cx.notify();
            return;
        }
        let Some(origin) = self.prefix.disarm() else {
            return;
        };
        let command = self.keymap.command(&event.keystroke);
        self.prefix.held = Some(Held::new(&event.keystroke.key, window.modifiers()));
        // What the command would act on isn't what it was armed over. The
        // next agent that needs the user is the channel's, not the
        // selection's.
        if command.is_some_and(|c| c != prefix::Cmd::NextAttention)
            && self.armed_over != self.selected()
        {
            self.focus_selected = true;
            window.focus(&self.focus, cx);
            self.hint(
                "The selection changed after ⌃F, so the key did nothing.",
                cx,
            );
            return;
        }
        self.give_focus(origin, window, cx);
        if let Some(command) = command {
            window.dispatch_action(Box::new(Run(command)), cx);
        }
        cx.notify();
    }

    /// Shows the selected worktree's popup shell, starting one if it has
    /// none, or hides the popup.
    fn toggle_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if self.popup.is_some() {
            self.hide_popup(cx);
            return;
        }
        if self.sheet.is_some() {
            return;
        }
        let Some(worktree) = self.selected_worktree() else {
            self.notice =
                Some("A popup shell opens in a worktree, and this selection has none.".into());
            cx.notify();
            return;
        };
        let row = self.model.popup(&worktree);
        let ensuring = self.ensuring.get(&worktree).copied();
        let after = match (ensuring, row) {
            (Some(e), _) => e.after,
            (None, Some(row)) if self.popup_live(row, cx) => None,
            (None, row) => {
                if !self.hub.read(cx).state().can_act() {
                    self.notice = Some("A new popup shell waits until chasmd is back.".to_owned());
                    cx.notify();
                    return;
                }
                // A blocked run may recover and be the popup chasmd names.
                let after = row
                    .filter(|r| !matches!(r.lifecycle, TerminalLifecycle::Blocked { .. }))
                    .map(|r| (r.id, r.run));
                let action = Action::EnsurePopup {
                    worktree: worktree.clone(),
                };
                let action = self.hub.update(cx, |hub, _| hub.act(action));
                self.ensuring
                    .insert(worktree.clone(), Ensuring { action, after });
                after
            }
        };
        let restore = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.notice = None;
        self.popup = Some(Popup {
            worktree,
            restore,
            over: self.selected(),
            shown: None,
            focus,
            focus_pane: true,
            after,
            command: None,
        });
        cx.notify();
    }

    /// Hides the popup; its shell keeps running. Focus goes back to where
    /// it was, or to the selection if that changed meanwhile.
    fn hide_popup(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = self.popup.take() else {
            return;
        };
        if let Some(command) = &popup.command {
            self.end_command(command, cx);
        }
        let restore = popup.restore.filter(|_| popup.over == self.selected());
        // The armed prefix was armed in the popup: it gives focus back
        // there instead.
        if self.prefix.is_armed() {
            self.prefix.retarget(restore);
        } else {
            match restore {
                Some(handle) => self.refocus = Some(handle),
                None => self.focus_selected = true,
            }
        }
        cx.notify();
    }

    /// Whether `row`'s run is live, as far as the app knows: its view may
    /// have seen it exit before the `Index` says so, and may still reach a
    /// shell chasmd can't.
    fn popup_live(&self, row: &ShellRow, cx: &App) -> bool {
        let status = (self.terminals.get(&row.id))
            .filter(|m| m.run == row.run)
            .map(|m| m.pane.read(cx).status());
        match row.lifecycle {
            TerminalLifecycle::Starting {} | TerminalLifecycle::Running {} => {
                !matches!(status, Some(Status::Exited { .. }))
            }
            TerminalLifecycle::Blocked { .. } => matches!(status, Some(Status::Ready(_))),
            TerminalLifecycle::Exited { .. } | TerminalLifecycle::Failed { .. } => false,
        }
    }

    /// Shows the popup's shell once it runs, and ends the popup when it
    /// ends.
    fn reconcile_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &self.popup else {
            return;
        };
        if popup.command.is_some() {
            return self.reconcile_command(window, cx);
        }
        let row = self.model.popup(&popup.worktree).filter(|r| {
            popup
                .after
                .is_none_or(|(id, run)| r.id != id || r.run > run)
        });
        match popup.shown {
            Some((id, run)) => {
                let mounted = self.terminals.get(&id).filter(|m| m.run == run);
                let exited = mounted
                    .is_none_or(|m| matches!(m.pane.read(cx).status(), Status::Exited { .. }));
                let ended = self.index_current(cx)
                    && !row.is_some_and(|r| r.id == id && r.run == run && self.popup_live(r, cx));
                // An exited view stays mounted until the Index catches up,
                // so a stale row isn't shown again.
                if exited || ended {
                    self.hide_popup(cx);
                    return;
                }
            }
            None => match row.map(|r| (r.id, r.run, &r.lifecycle)) {
                Some((id, run, TerminalLifecycle::Running {})) => {
                    if !self.terminals.get(&id).is_some_and(|m| m.run == run) {
                        self.mount(id, run, true, window, cx);
                    }
                    if let Some(popup) = &mut self.popup {
                        popup.shown = Some((id, run));
                    }
                }
                Some((id, run, TerminalLifecycle::Blocked { .. }))
                    if row.is_some_and(|r| self.popup_live(r, cx)) =>
                {
                    if let Some(popup) = &mut self.popup {
                        popup.shown = Some((id, run));
                    }
                }
                // chasmd recovers it or replaces it.
                Some((_, _, TerminalLifecycle::Blocked { .. }))
                    if self.ensuring.contains_key(&popup.worktree) => {}
                // Toggled again, it is replaced.
                Some((_, _, TerminalLifecycle::Blocked { message })) => {
                    let notice = format!("chasmd can't reach the popup shell: {message}");
                    self.hide_popup(cx);
                    self.notice = Some(notice);
                    return;
                }
                Some((
                    _,
                    _,
                    TerminalLifecycle::Exited { .. } | TerminalLifecycle::Failed { .. },
                )) => {
                    self.hide_popup(cx);
                    self.notice = Some("The popup shell ended as it started.".to_owned());
                    return;
                }
                // chasmd answered, and the current Index has no run for it:
                // it ended, or was closed, before it ran.
                None if !self.ensuring.contains_key(&popup.worktree) && self.index_current(cx) => {
                    self.hide_popup(cx);
                    self.notice = Some("The popup shell ended as it started.".to_owned());
                    return;
                }
                _ => {}
            },
        }
        let Some(popup) = &mut self.popup else {
            return;
        };
        if let Some((id, _)) = popup.shown
            && popup.focus_pane
            && let Some(mounted) = self.terminals.get(&id)
        {
            popup.focus_pane = false;
            let pane = mounted.pane.focus_handle(cx);
            if self.prefix.is_armed() {
                self.prefix.retarget(Some(pane));
            } else {
                window.focus(&pane, cx);
            }
        }
    }

    /// Sends a literal ⌃F to what has focus: the terminal's program, or
    /// the editor, where it moves forward a character.
    fn send_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.focused(cx);
        let pane = self
            .terminals
            .values()
            .find(|m| Some(m.pane.focus_handle(cx)) == focused)
            .map(|m| m.pane.clone());
        let Some(pane) = pane else {
            window.dispatch_action(Box::new(chasm_editor::Right), cx);
            return;
        };
        pane.update(cx, |pane, cx| {
            let key = |kind| InputEvent::Key {
                key: TermKey::Char("f".into()),
                mods: Mods(Mods::CTRL),
                text: None,
                kind,
                shifted_key: None,
                base_layout_key: None,
            };
            // The release reaches only programs that asked for releases.
            pane.send_input(key(KeyKind::Press), cx);
            pane.send_input(key(KeyKind::Release), cx);
        });
    }

    fn popup_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let popup = self.popup.as_ref()?;
        let row = self.model.popup(&popup.worktree);
        let mounted = popup
            .shown
            .and_then(|(id, run)| self.terminals.get(&id).filter(|m| m.run == run));
        let command = popup.command.as_deref();
        let name = match (command, row, mounted) {
            (Some(command), ..) => command.name.clone(),
            (None, Some(row), Some(_)) => row.name().to_owned(),
            _ => "popup shell".to_owned(),
        };
        let path = match command {
            Some(command) => command.dir.clone(),
            None => row
                .and_then(|r| r.cwd.clone())
                .unwrap_or_else(|| popup.worktree.path.clone()),
        };
        let viewport = window.viewport_size();
        // A configured popup is as big as its size says; the popup shell is
        // a share of the window.
        let (card_w, card_h) = match command {
            Some(command) => {
                let cell = command_popup::cell(window, cx);
                (
                    px(command.size.0 as f32 * cell.0 + 24.).min(viewport.width * 0.96),
                    px(command.size.1 as f32 * cell.1 + 50.).min(viewport.height * 0.96),
                )
            }
            None => (
                (viewport.width * 0.74).min(px(1000.)),
                (viewport.height * 0.66).min(px(620.)),
            ),
        };
        let failed = command.and_then(|c| c.failed.clone());
        let starting = if command.is_some() {
            "Starting…"
        } else {
            "Starting popup shell…"
        };
        let tip = if command.is_some() {
            "Close"
        } else {
            "Hide, the shell keeps running (⌃F p)"
        };
        let hide = cx.listener(|this, _: &ClickEvent, _, cx| this.hide_popup(cx));
        let header = div()
            .flex_none()
            .h(style::r(32.))
            .pl(style::r(12.))
            .pr(style::r(6.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(style::border())
            .bg(style::panel())
            .whitespace_nowrap()
            .child(icon(Icon::Terminal, style::icon::I13).text_color(style::muted()))
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CODE)
                    .text_color(style::strong())
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::faint())
                    .child(SharedString::from(sidebar::tilde(&path))),
            )
            .child(split::pane_button("popup-hide".into(), Icon::X, tip, true).on_click(hide));
        let body = match mounted {
            Some(mounted) => div()
                .flex_1()
                .min_h_0()
                .px(style::r(12.))
                .pt(style::r(8.))
                .pb(style::r(10.))
                // A cached view: output in another pane doesn't repaint this one.
                .child(
                    mounted
                        .pane
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(placeholder(starting)),
        };
        Some(
            div()
                .id("popup-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(style::popup_scrim())
                // It covers the window's own handler.
                .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.cancel_prefix(window, cx)
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| this.hide_popup(cx)),
                )
                .child(
                    div()
                        .id("popup")
                        .track_focus(&popup.focus)
                        .w(card_w)
                        .h(card_h)
                        .flex()
                        .flex_col()
                        .bg(style::well())
                        .border_1()
                        .border_color(style::edge())
                        .rounded(style::radius::R10)
                        .overflow_hidden()
                        .shadow(vec![
                            chasm_ui::shadow(gpui::black().opacity(0.5), 0., 0., 1.),
                            chasm_ui::shadow(gpui::black().opacity(0.55), 24., 64., 0.),
                        ])
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // A command that failed stays until a key.
                        .when(failed.is_some(), |card| {
                            card.on_key_down(cx.listener(|this, _: &KeyDownEvent, _, cx| {
                                this.hide_popup(cx);
                                cx.stop_propagation();
                            }))
                        })
                        .child(header)
                        .child(body)
                        .children(failed.map(|message| {
                            div()
                                .flex_none()
                                .px(style::r(12.))
                                .py(style::r(6.))
                                .border_t_1()
                                .border_color(style::border())
                                .bg(style::panel())
                                .ty(style::ty::CAPTION)
                                .text_color(style::fail())
                                .child(SharedString::from(format!(
                                    "{message}. Press any key to close."
                                )))
                        })),
                )
                .into_any_element(),
        )
    }

    fn index_current(&self, cx: &App) -> bool {
        matches!(
            self.hub.read(cx).view(&self.index),
            Some((View::Index(_), true))
        )
    }

    /// Whether an overlay covers the window and takes the pointer.
    fn covered(&self) -> bool {
        self.processes.is_some()
            || self.sheet.is_some()
            || self.popup.is_some()
            || self.prefix.is_armed()
            || self.renaming.is_some()
            || self.menu.is_some()
    }

    fn banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let held = self.actions_shown.close_held.clone();
        let notice = (self.notice.clone()).or_else(|| self.actions_shown.notice.clone());
        if held.is_none()
            && let Some(notice) = notice
        {
            let restore = (self.restore.as_ref())
                .filter(|(text, _)| *text == notice)
                .map(|(_, project)| project.clone());
            // A removal on merge isn't a failure.
            let tone = if restore.is_some() {
                style::merged()
            } else {
                style::fail()
            };
            return Some(
                strip(tone, notice, None)
                    .when_some(restore, |strip, project| {
                        strip.child(button("restore-removed", "Restore checkout…").on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.notice = None;
                                this.pending_sheet =
                                    Some(PendingSheet::RecentlyRemoved(project.clone()));
                                cx.notify();
                            }),
                        ))
                    })
                    .child(button("dismiss-notice", "Dismiss").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            if this.notice.take().is_none() {
                                Actions::global(cx).update(cx, |a, cx| a.dismiss_focus_notice(cx));
                            }
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        let state = self.hub.read(cx).state();
        let (tone, message, retry) = match state.conn() {
            ConnState::Ready if state.daemon_ready() => {
                return match held {
                    Some(held) => Some(strip(style::wait(), held, None).into_any_element()),
                    None => self.config_banner(cx),
                };
            }
            ConnState::Ready => {
                let progress = match &self.model.daemon {
                    Some(DaemonPhase::Recovering { done, total }) if *total > 0 => {
                        format!(" ({done}/{total})")
                    }
                    _ => String::new(),
                };
                (
                    style::wait(),
                    format!("chasmd is recovering sessions{progress}. Read-only until it is done."),
                    false,
                )
            }
            ConnState::Incompatible(Incompatible::Refused(Refusal::UiLocked {})) => (
                style::wait(),
                "Another Chasm window is connected to this channel.".to_owned(),
                true,
            ),
            ConnState::Incompatible(reason) => (
                style::fail(),
                format!("chasmd refused this app: {reason:?}"),
                true,
            ),
            ConnState::Synchronizing => (style::muted(), "Syncing with chasmd…".to_owned(), false),
            _ if !state.welcomed() && state.error().is_none() => {
                (style::muted(), "Connecting to chasmd…".to_owned(), false)
            }
            _ if state.welcomed() => (
                style::wait(),
                "Lost connection to chasmd. Reconnecting; open shells keep working, but agents, \
                 and creating or closing shells, wait until it is back."
                    .to_owned(),
                state.error().is_some(),
            ),
            _ => (
                style::fail(),
                "Cannot connect to chasmd. Retrying.".to_owned(),
                true,
            ),
        };
        let detail = state.error().map(|e| SharedString::from(e.to_owned()));
        // The held close's notice keeps the connection's Retry, which a
        // save may need first.
        let (tone, message) = match held {
            Some(held) => (style::wait(), held),
            None => (tone, message),
        };
        Some(
            strip(
                tone,
                message,
                detail.map(|d| {
                    chasm_ui::selectable::SelectableText::new("banner-detail-text", d)
                        .into_any_element()
                }),
            )
            .children(retry.then(|| {
                button("retry", "Retry").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.hub.update(cx, |hub, cx| hub.retry(cx))
                }))
            }))
            .into_any_element(),
        )
    }

    /// The main area, with the changes panel at its right when it shows.
    fn pane(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.changes_maximised()
            && let Some(changes) = self.shown_changes()
        {
            self.main_edge.set(None);
            return div().flex_1().min_w_0().h_full().child(changes.clone());
        }
        let main = self.main_area(window, cx);
        let Some(changes) = self.shown_changes() else {
            return main;
        };
        div().flex_1().min_w_0().h_full().flex().child(main).child(
            div()
                .flex_none()
                .w(relative(0.45))
                .min_w(style::r(320.))
                .h_full()
                .border_l_1()
                .border_color(style::border())
                .child(changes.clone()),
        )
    }

    /// A worktree's tab strip at the window's top edge, what the window
    /// has to say under it, then what is in view.
    fn main_area(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let area = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(style::bg());
        if let Some(open) = &self.history {
            return area
                .children(self.crash_banner(cx))
                .children(self.banner(cx))
                .child(edge(self.main_edge.clone()))
                .child(div().flex_1().min_h_0().child(open.view.clone()));
        }
        let worktree = self.worktree.clone().filter(|_| self.loose.is_none());
        let area = area
            .children(worktree.as_ref().map(|w| self.tab_strip(w, window, cx)))
            .children(self.crash_banner(cx))
            .children(self.banner(cx))
            .child(edge(self.main_edge.clone()));
        if let Some(loose) = self.loose {
            return area.child(self.loose_leaf(loose, cx));
        }
        let Some(worktree) = worktree else {
            let text = if self.workspace_loaded {
                "Select a worktree, an agent or a shell"
            } else {
                "Loading…"
            };
            return area.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(placeholder(text))
                    // With no tab strip, the top row is the title bar.
                    .child(
                        self.drag
                            .area("empty-title-space")
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(titlebar::ROW_HEIGHT)),
                    ),
            );
        };
        match &self.tab {
            Some(tab) => area.child(self.render_tab(tab, cx)),
            None => area.child(self.empty_worktree(&worktree, cx)),
        }
    }

    fn tab_strip(
        &self,
        worktree: &WorktreeRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let tabs = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view
                .layouts
                .get(worktree)
                .map(|layout| workspace::tabs(layout, &self.model, |id| self.mark(id))),
            _ => None,
        };
        let renaming = self
            .renaming
            .as_ref()
            .and_then(|r| r.tab().filter(|(w, _)| *w == worktree).map(|t| (r, t.1)))
            .map(|(r, window)| (window, self.rename_editor(r, cx)));
        let popup = self
            .model
            .popup(worktree)
            .filter(|p| p.is_live())
            .map(|p| (p.name().to_owned(), true));
        let _ = window;
        let this = cx.entity().downgrade();
        tabs::render(
            tabs::Props {
                tabs: tabs.unwrap_or_default(),
                can_act: self.hub.read(cx).state().can_act(),
                renaming,
                popup,
                drag: self.drag.clone(),
            },
            move |event, window, cx| {
                let _ = this.update(cx, |this, cx| this.tab_event(event, window, cx));
            },
        )
    }

    /// A worktree without tabs offers to open one.
    fn empty_worktree(&self, worktree: &WorktreeRef, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let label = self
            .model
            .projects
            .iter()
            .flat_map(|p| p.worktrees.iter().map(move |w| (p, w)))
            .find(|(p, w)| p.id == worktree.project && w.path == worktree.path)
            .map_or_else(|| sidebar::tilde(&worktree.path), |(_, w)| w.label.clone());
        let shell = worktree.clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(placeholder(format!("{label} has no tabs.")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("empty-new-shell", "New Shell").when(can_act, |b| {
                        b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.new_shell(shell.clone(), cx)
                        }))
                    }))
                    .child(button("empty-new-agent", "New Agent").when(can_act, |b| {
                        b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.new_agent(cx)))
                    })),
            )
    }
}

/// The terminal's colours on the app's dark background.
fn theme() -> TerminalTheme {
    let rgb = |c: gpui::Rgba| Rgb {
        r: (c.r * 255.).round() as u8,
        g: (c.g * 255.).round() as u8,
        b: (c.b * 255.).round() as u8,
    };
    TerminalTheme {
        foreground: rgb(style::text2()),
        background: rgb(style::well()),
        bright_foreground: rgb(style::strong()),
        cursor: rgb(style::text()),
        cursor_text: rgb(style::well()),
        hollow_cursor: rgb(style::muted()),
        ..TerminalTheme::default()
    }
}

fn placeholder(text: impl Into<SharedString>) -> Div {
    div()
        .ty(style::ty::UI)
        .text_color(style::faint())
        .child(text.into())
}

/// Marks a pane whose daemon actions are unavailable.
fn read_only() -> Div {
    div()
        .flex_none()
        .px(style::r(7.))
        .rounded(style::radius::R9)
        .border_1()
        .border_color(style::edge())
        .ty(style::ty::MICRO)
        .text_color(style::muted())
        .child("read-only")
}

/// A line across the window's top, about the connection or a failure.
fn strip(
    tone: gpui::Rgba,
    message: String,
    detail: Option<gpui::AnyElement>,
) -> gpui::Stateful<Div> {
    div()
        .id("banner")
        .flex_none()
        .flex()
        .items_start()
        .gap_3()
        .px_4()
        .py_2()
        .bg(style::panel2())
        .border_b_1()
        .border_color(style::border())
        .child(
            div()
                .mt(style::r(5.))
                .child(sidebar::status_dot(tone, false)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .ty(style::ty::UI)
                        .text_color(style::text())
                        .child(message),
                )
                .children(detail.map(|d| {
                    div()
                        .id("banner-detail")
                        .max_h(style::r(160.))
                        .overflow_y_scroll()
                        .ty(style::ty::CAPTION.mono())
                        .text_color(style::muted())
                        .child(d)
                })),
        )
}

/// The tab name editor's look: the tab's own text size, no padding.
fn rename_style() -> chasm_editor::EditorStyle {
    rename_style_of(style::ty::LABEL)
}

/// A session's name being edited in its pane's header, as the header
/// sets its title.
fn header_rename_style() -> chasm_editor::EditorStyle {
    chasm_editor::EditorStyle {
        line_height: style::design_px(style::height::H26),
        text: style::strong().into(),
        heading: style::strong().into(),
        ..rename_style_of(style::ty::TITLE)
    }
}

fn rename_style_of(ty: style::ty::Type) -> chasm_editor::EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    chasm_editor::EditorStyle {
        font: gpui::font(chasm_editor::platform::ui_font()),
        font_size: ty.design_size(),
        line_height: ty.design_line(),
        padding_x: px(0.),
        padding_top: px(0.),
        padding_bottom: px(0.),
        text: style::text().into(),
        heading: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some((1, 1)),
        ..palette.editor_style()
    }
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(style::r(10.))
        .py(style::r(3.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(style::edge())
        .ty(style::ty::LABEL)
        .text_color(style::text())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(label)
}

/// The window's root view: the [`Shell`]'s frame, which holds its own
/// pane as a cached view. GPUI renders the root on every frame, so a frame
/// drawn for something outside the pane, as a spinner's tick or the
/// sidebar's scroll, renders this and the frame but not the pane.
pub struct Root {
    shell: Entity<Shell>,
}

impl Root {
    pub fn new(paths: ChannelPaths, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shell = cx.new(|cx| Shell::new(paths, window, cx));
        Self { shell }
    }

    pub fn shell(&self) -> &Entity<Shell> {
        &self.shell
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Before anything lays out: the tokens, in rems, follow it.
        window.set_rem_size(chasm_ui::theme::rem(cx));
        self.shell.update(cx, |shell, cx| shell.frame(window, cx))
    }
}

/// What the pane shows that can change without the shell being notified
/// for the frame drawing it: changes made while drawing, as reconciling
/// the shell or moving focus, take effect for the next frame only. The
/// pane draws from its cache only while this is as it was last rendered.
#[derive(PartialEq)]
struct PaneStamp {
    slots: Vec<(PaneId, Option<(EntityId, chat::Mode)>)>,
    loose_chat: Option<(EntityId, chat::Mode)>,
    focused: Option<FocusHandle>,
    terminals: Vec<(TerminalId, RunSeq)>,
    marks: Vec<(TerminalId, Mark)>,
    preview: bool,
    popup: Option<Option<(TerminalId, RunSeq)>>,
    notice: Option<String>,
    fullscreen: bool,
    history: Option<EntityId>,
    changes: Option<EntityId>,
    renaming: Option<EntityId>,
}

impl Shell {
    fn pane_stamp(&self, window: &Window, cx: &App) -> PaneStamp {
        let chat = |chat: &Entity<ChatView>| (chat.entity_id(), chat.read(cx).mode());
        let mut slots: Vec<_> = (self.slots.iter())
            .map(|(&pane, slot)| (pane, slot.chat.as_ref().map(chat)))
            .collect();
        slots.sort_unstable_by_key(|&(pane, _)| pane);
        let mut terminals: Vec<_> = (self.terminals.iter())
            .map(|(&id, mounted)| (id, mounted.run))
            .collect();
        terminals.sort_unstable();
        PaneStamp {
            slots,
            loose_chat: self.loose_chat.as_ref().map(chat),
            focused: window.focused(cx),
            terminals,
            marks: self.marks(),
            preview: self.preview.is_some(),
            popup: self.popup.as_ref().map(|p| p.shown),
            notice: self.notice.clone(),
            fullscreen: self.fullscreen,
            history: self.history.as_ref().map(|h| h.view.entity_id()),
            changes: self.shown_changes().map(|v| v.entity_id()),
            renaming: self.renaming.as_ref().map(|r| r.editor.entity_id()),
        }
    }

    /// The window's frame: the sidebar, the pane, the spinners' layer and
    /// what covers them, after bringing the shell up to date with the
    /// window.
    fn frame(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        self.open_pending_sheet(window, cx);
        self.sync_showing(cx);
        #[cfg(test)]
        tests::FRAMES.with(|n| n.set(n.get() + 1));
        // A popup that ended gives input back to the chat in this frame.
        self.reconcile_popup(window, cx);
        self.settle_preview(cx.has_active_drag());
        self.reconcile_panes(window, cx);
        self.flush_insert(window, cx);
        self.park_hidden(cx);
        // What shows now is seen, once the overlays and panes settled.
        self.mark_seen();
        if self.popup.is_none()
            && self.sheet.is_none()
            && self.chooser.is_none()
            && !self.prefix.is_armed()
            && let Some(handle) = self.refocus.take()
        {
            window.focus(&handle, cx);
        }
        // After the menu's focus came back, which the rename takes over.
        self.open_pending_rename(window, cx);
        self.focus_selection(window, cx);
        let selected = self.selected();
        let state = self.hub.read(cx).state();
        let connection = state.connected().then(|| state.connection());
        self.fullscreen = window.is_fullscreen() || window.is_simple_fullscreen();
        self.sidebar_width = sidebar::width(
            window.rem_size() / chasm_ui::tokens::REM,
            f32::from(window.viewport_size().width),
        );
        let now = peek::Surroundings {
            selected,
            connection,
            covered: self.covered(),
            active: self.window_active,
        };
        // Only lines the sidebar lists can report the pointer leaving.
        let (target, suppressed) = self.peek.read(cx).hovered();
        let peekable = [target, suppressed].map(|id| {
            id.filter(|&id| selected != Some(Selection::Agent(id)) && self.peekable(id, cx))
        });
        self.peek.update(cx, |peek, _| {
            peek.reconcile(now, |id| peekable.contains(&Some(id)))
        });
        self.reconcile_resources(window, cx);
        let items = self.menu.as_ref().and_then(|m| self.menu_items(m, cx));
        // A menu whose target went, or whose choices changed under it,
        // closes rather than act on what it no longer shows.
        let still = match (&mut self.menu, &items) {
            (Some(open), Some(items)) => {
                let picks: Vec<_> = items.iter().map(|i| i.action.clone()).collect();
                *open.picks.get_or_insert_with(|| picks.clone()) == picks
            }
            _ => false,
        };
        if self.menu.is_some() && !still {
            self.menu = None;
            self.focus_selected = true;
            cx.notify();
        }
        let menu = (self.menu.as_ref())
            .zip(items.filter(|_| still))
            .map(|(open, items)| self.menu_overlay(open, items, cx));
        let (sidebar, spinners) = self.sidebar_child(window, cx);
        let resources = self.resource_overlays(window, cx);
        let chats = self.visible_chats();
        self.show_chat_ink(&chats, cx);
        self.aim_changes(cx);
        let stamp = self.pane_stamp(window, cx);
        // A pane showing more than one chat or terminal isn't cached
        // itself: a cached view that renders again renders every cached
        // view inside it again, so typing in one chat, or one busy
        // terminal, would draw the others again. They keep their own
        // caches. A pane not yet rendered has no cache to replay.
        let leaves = self.visible_terminals().len() + chats.len();
        let cached = leaves < 2 && self.pane_drawn.as_ref().is_none_or(|drawn| *drawn == stamp);
        self.pane_replay.frame(cached);
        let pane = if cached {
            let mut style = div().flex_1().min_w_0().h_full();
            cx.entity().cached(style.style().clone()).into_any_element()
        } else {
            cx.entity().into_any_element()
        };
        self.drag
            .follow(div())
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewAgent, _, cx| this.new_agent(cx)))
            .on_action(
                cx.listener(|this, _: &NewWorktreeAgent, window, cx| this.new_worktree(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ArmPrefix, window, cx| this.arm_prefix(window, cx)))
            .on_action(cx.listener(|this, Run(cmd): &Run, window, cx| this.run(*cmd, window, cx)))
            .on_action(
                cx.listener(|this, _: &TextLarger, _, cx| this.step_text_size(Some(true), cx)),
            )
            .on_action(
                cx.listener(|this, _: &TextSmaller, _, cx| this.step_text_size(Some(false), cx)),
            )
            .on_action(cx.listener(|this, _: &TextReset, _, cx| this.step_text_size(None, cx)))
            // A divider is let go wherever the mouse is, over what lets
            // the window see it or not.
            .capture_any_mouse_up(cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                this.release_drag(event.position, cx)
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                    this.release_drag(event.position, cx)
                }),
            )
            // A click disarms the prefix and goes on to what it clicked.
            .capture_any_mouse_down(
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.cancel_prefix(window, cx)),
            )
            // Repeats of a key the prefix took: see `Self::new`.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if (this.prefix.held.as_ref()).is_some_and(|h| h.is(&event.keystroke.key)) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if (this.prefix.held.as_ref()).is_some_and(|h| h.is(&event.keystroke.key)) {
                    this.prefix.held = None;
                }
            }))
            // Nothing under the shell stops modifier changes.
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                if (this.prefix.held.as_ref()).is_some_and(|h| h.ended_by(event.modifiers)) {
                    this.prefix.held = None;
                }
                // Only the focused pane hears them itself.
                for mounted in this.terminals.values() {
                    mounted
                        .pane
                        .update(cx, |pane, cx| pane.modifiers_changed(cx));
                }
            }))
            .on_action(|_: &Quit, window, cx| {
                if Actions::window_should_close(window, cx) {
                    window.remove_window();
                }
            })
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg())
            .text_color(style::text())
            .ty(style::ty::UI)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(sidebar)
                    .child(pane),
            )
            .child(self.status_bar.clone().cached(StatusBar::frame()))
            .child(spinners)
            .children(menu)
            .children(self.sheet.as_ref().map(|(sheet, _)| sheet.clone()))
            .children(self.popup_overlay(window, cx))
            .children(resources)
            .children(self.chooser.as_ref().map(|open| open.view.clone()))
            .children(
                self.hint
                    .as_ref()
                    .filter(|_| !self.prefix.is_armed())
                    .map(|(text, _)| prefix::hint(text.clone())),
            )
            .children(self.prefix.is_armed().then(|| {
                let over = match &self.popup {
                    Some(popup) => prefix::Over::Popup {
                        shell: popup.command.is_none(),
                    },
                    None => prefix::Over::Panes,
                };
                // It covers what's under it, so it disarms on its own.
                prefix::strip(&self.keymap, over, self.prefix.card_open())
                    .occlude()
                    .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        this.cancel_prefix(window, cx)
                    }))
            }))
            .children(self.prefix_card(window, cx))
            .child(
                div()
                    .absolute()
                    .size_0()
                    .track_focus(&self.prefix.focus)
                    .key_context(prefix::KEY_CONTEXT)
                    .on_key_down(cx.listener(Self::prefix_key)),
            )
    }
}

impl Shell {
    /// Has the spinners' layer draw the ink of `shown`, the chats on
    /// screen, each painted in its own scope, and forgets what hidden
    /// chats last painted.
    fn show_chat_ink(&mut self, shown: &[EntityId], cx: &mut Context<Self>) {
        let mounted = (self.slots.values().filter_map(|slot| slot.chat.as_ref()))
            .chain(self.loose_chat.as_ref())
            .map(Entity::entity_id);
        for hidden in mounted.filter(|id| !shown.contains(id)) {
            forget_spin_scope(hidden, cx);
        }
        if let Some((sidebar, spinners)) = &self.sidebar {
            let scopes = [sidebar.entity_id(), cx.entity_id()]
                .into_iter()
                .chain(shown.iter().copied())
                .collect();
            spinners.update(cx, |spinners, _| spinners.set_scopes(scopes));
        }
    }
}

/// An element of no height that keeps where it was last painted in
/// `cell`: the top edge of what follows it, across its parent's width.
pub(crate) fn edge(cell: Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>) -> impl IntoElement {
    gpui::canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
        .w_full()
        .h_0()
}

impl Render for Shell {
    /// The pane, which [`Root`] holds as a cached view: it renders when
    /// the shell or a view in the pane was notified.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        tests::PANES.with(|n| n.set(n.get() + 1));
        self.pane_drawn = Some(self.pane_stamp(window, cx));
        self.pane_replay.rendered();
        // The splits drawn now lay their dividers out again.
        self.dividers.forget_laid_out();
        // Fills the frame [`Root`] gives it, which isn't a flex row:
        // `flex_1` alone would leave it as narrow as what it shows.
        spin_scope(cx.entity_id(), self.pane(window, cx).size_full())
    }
}

/// The Processes popover's scope for a job's worktree: none, every
/// worktree, for a removed one, which the popover doesn't list.
fn live_scope(
    jobs: &chasm_protocol::JobsSnapshot,
    worktree: Option<&WorktreeRef>,
) -> Option<WorktreeRef> {
    worktree
        .filter(|w| !jobs.removed.iter().any(|g| g.worktree == **w))
        .cloned()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    thread_local! {
        /// How many times a shell drew its frame on this thread.
        pub static FRAMES: Cell<usize> = const { Cell::new(0) };
        /// How many times a shell rendered its pane on this thread.
        pub static PANES: Cell<usize> = const { Cell::new(0) };
    }

    pub fn frames() -> usize {
        FRAMES.with(Cell::get)
    }

    pub fn panes() -> usize {
        PANES.with(Cell::get)
    }
}
