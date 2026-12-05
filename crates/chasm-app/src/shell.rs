//! The main window: connection banner, sidebar, the selected worktree's
//! tab strip and its selected tab's selected pane.
//!
//! What is selected comes from chasmd's `Workspace` topic: a click asks
//! chasmd to select, and the window follows once it has. The one exception
//! is an agent or shell outside every worktree, which no tab can show: it
//! shows in the main area by itself until something else is selected.

use std::collections::HashMap;
use std::path::PathBuf;

use chasm_client::terminal::Status;
use chasm_client::{ConnState, Incompatible, View};
use chasm_core::channel::ChannelPaths;
use chasm_editor::Editor;
use chasm_model::{ActionId, RunSeq, TerminalId, WindowId};
use chasm_protocol::layout::{LayoutAction, PlaceResource, Placement};
use chasm_protocol::{
    ActResult, Action, Created, DaemonPhase, Refusal, Rejection, TerminalLifecycle, Topic,
    WorktreeRef,
};
use chasm_shim_protocol::{InputEvent, Key as TermKey, KeyKind, Mods, Rgb};
use chasm_terminal_view::{TerminalPane, TerminalPaneEvent, TerminalTheme};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable,
    FontWeight, KeyBinding, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, Render,
    SharedString, Subscription, Window, actions, div, prelude::*, px,
};

use crate::actions::Actions;
use crate::actions::draft::describe;
use crate::chat::{self, ChatView};
use crate::new_worktree::{NewWorktree, SheetEvent};
use crate::prefix::{self, ArmPrefix, Prefix, SendPrefix, TogglePopup};
use crate::sidebar::model::ShellRow;
use crate::sidebar::{self, Mark, SidebarEvent, SidebarModel};
use crate::style;
use crate::sync::{Acked, Lease, SyncHub};
use crate::tabs::{self, CancelRename, CommitRename, TabEvent};
use crate::workspace::{self, LayoutOps, Outcome, Place, Selection};

actions!(shell, [NewAgent, NewWorktreeAgent, Quit]);

/// Binds the window's keys. ⌃T and ⌃N reach the shell from the composer
/// too, over the editor's own uses of them, but not from a terminal, whose
/// program owns every Ctrl chord but the ⌃F prefix; ⌘T and ⌘N work
/// everywhere. None of them run while the prefix is armed: its next key is
/// its own.
pub fn init(cx: &mut App) {
    let shell = format!("Shell && !{}", prefix::KEY_CONTEXT);
    for ctx in [Some(shell.as_str()), Some("Composer > Editor")] {
        cx.bind_keys([
            KeyBinding::new("cmd-t", NewAgent, ctx),
            KeyBinding::new("cmd-n", NewWorktreeAgent, ctx),
        ]);
    }
    let not_terminal = format!("{shell} && !{}", chasm_terminal_view::KEY_CONTEXT);
    for ctx in [Some(not_terminal.as_str()), Some("Composer > Editor")] {
        cx.bind_keys([
            KeyBinding::new("ctrl-t", NewAgent, ctx),
            KeyBinding::new("ctrl-n", NewWorktreeAgent, ctx),
        ]);
    }
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    prefix::bind_keys("Shell", &["cmd-q"], cx);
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
    worktree: WorktreeRef,
    window: WindowId,
    editor: Entity<Editor>,
    /// The name the editor opened with.
    initial: String,
    _blur: Subscription,
}

/// What a shell did since it was last in view, judged from its `Index`
/// row against the values it had then.
#[derive(Clone, Copy, Debug)]
struct Seen {
    run: RunSeq,
    bell_seq: u64,
    activity_ms: i64,
    mark: Mark,
}

pub struct Shell {
    hub: Entity<SyncHub>,
    paths: ChannelPaths,
    index: Lease,
    workspace: Lease,
    model: SidebarModel,
    /// The `Index` view arrived at least once.
    loaded: bool,
    /// The `Workspace` view arrived at least once.
    workspace_loaded: bool,
    /// chasmd's selected worktree.
    worktree: Option<WorktreeRef>,
    /// Its active tab's selected pane.
    place: Option<Place>,
    /// An agent or shell outside every worktree, shown instead of `place`.
    loose: Option<Selection>,
    ops: LayoutOps,
    renaming: Option<Renaming>,
    /// Session cwds resolved as chasmd resolves them.
    canonical: HashMap<String, PathBuf>,
    /// The selected session's conversation.
    chat: Option<Entity<ChatView>>,
    terminals: HashMap<TerminalId, Mounted>,
    seen: HashMap<TerminalId, Seen>,
    window_active: bool,
    /// The selection takes focus once its view exists.
    focus_selected: bool,
    focus: FocusHandle,
    /// A `NewSession` whose session is shown once created.
    new_agent: Option<ActionId>,
    /// `CloseTerminal`s waiting for their result.
    closing: HashMap<ActionId, TerminalId>,
    /// A worktree still being created after its sheet was dismissed.
    creating: Option<ActionId>,
    /// Why the last new agent wasn't created.
    notice: Option<String>,
    sheet: Option<(Entity<NewWorktree>, Subscription)>,
    prefix: Prefix,
    popup: Option<Popup>,
    ensuring: HashMap<WorktreeRef, Ensuring>,
    /// Focus to give back once rendered.
    refocus: Option<FocusHandle>,
    _intercept: Subscription,
}

impl Shell {
    pub fn new(paths: ChannelPaths, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let (index, workspace) = hub.update(cx, |hub, cx| {
            (
                hub.acquire(Topic::Index {}, cx),
                hub.acquire(Topic::Workspace {}, cx),
            )
        });
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        cx.observe(&Actions::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.observe(index.cell(), |this, _, cx| this.index_changed(cx))
            .detach();
        cx.observe(workspace.cell(), |this, _, cx| this.workspace_changed(cx))
            .detach();
        // A key the prefix took doesn't repeat into what has focus now,
        // nor run what it's bound to there. Until it's released, its next
        // press is a repeat.
        let this = cx.entity().downgrade();
        let intercept = cx.intercept_keystrokes(move |event, _, cx| {
            let held = this.upgrade().is_some_and(|this| {
                this.read(cx).prefix.held.as_ref() == Some(&event.keystroke.key)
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
            this.window_active = window.is_window_active();
            if !this.window_active {
                this.cancel_prefix(window, cx);
                this.prefix.held = None;
            }
            this.mark_seen();
            cx.notify();
        })
        .detach();
        let mut shell = Self {
            hub,
            paths,
            index,
            workspace,
            model: SidebarModel::default(),
            loaded: false,
            workspace_loaded: false,
            worktree: None,
            place: None,
            loose: None,
            ops: LayoutOps::default(),
            renaming: None,
            canonical: HashMap::new(),
            chat: None,
            terminals: HashMap::new(),
            seen: HashMap::new(),
            window_active: window.is_window_active(),
            focus_selected: false,
            focus,
            new_agent: None,
            closing: HashMap::new(),
            creating: None,
            notice: None,
            sheet: None,
            prefix: Prefix::new(prefix_focus),
            popup: None,
            ensuring: HashMap::new(),
            refocus: None,
            _intercept: intercept,
        };
        // A topic another view holds or that lingers already has its view.
        shell.index_changed(cx);
        shell.workspace_changed(cx);
        shell
    }

    fn index_changed(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let Some((View::Index(rows), current)) = hub.view(&self.index) else {
            cx.notify();
            return;
        };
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
        self.model = model;
        self.loaded = true;
        if current {
            // Only chasmd's current word removes a shell: a stale view may
            // miss one created since, and its shim still answers.
            let runs: HashMap<TerminalId, RunSeq> = self
                .model
                .shells()
                .chain(self.model.popups.iter().filter(|p| p.is_live()))
                .map(|s| (s.id, s.run))
                .collect();
            self.terminals
                .retain(|id, mounted| runs.get(id) == Some(&mounted.run));
            self.seen.retain(|id, _| runs.contains_key(id));
            // A shell outside every worktree that is gone isn't shown.
            if let Some(Selection::Terminal(id)) = self.loose
                && self.model.shell(id).is_none()
            {
                self.loose = None;
                self.focus_selected = true;
            }
        }
        self.update_marks();
        cx.notify();
    }

    /// Follows the shells' bells and output, marking those not in view.
    fn update_marks(&mut self) {
        let in_view = self.in_view();
        for shell in self.model.shells() {
            let seen = self.seen.entry(shell.id).or_insert(Seen {
                run: shell.run,
                bell_seq: shell.bell_seq,
                activity_ms: shell.last_activity_ms,
                mark: Mark::None,
            });
            // A first sight or a new run is a baseline, not news.
            if seen.run != shell.run {
                *seen = Seen {
                    run: shell.run,
                    bell_seq: shell.bell_seq,
                    activity_ms: shell.last_activity_ms,
                    mark: Mark::None,
                };
            }
            // A shell's open view reports its bells itself, even while
            // chasmd is away; counting chasmd's too would mark one twice.
            let mounted = self
                .terminals
                .get(&shell.id)
                .is_some_and(|m| m.run == shell.run);
            if in_view == Some(shell.id) {
                seen.mark = Mark::None;
            } else if shell.bell_seq > seen.bell_seq && !mounted {
                seen.mark = Mark::Bell;
            } else if shell.last_activity_ms > seen.activity_ms && seen.mark == Mark::None {
                seen.mark = Mark::Activity;
            }
            // A restarted chasmd counts bells from 0 again.
            seen.bell_seq = shell.bell_seq;
            seen.activity_ms = seen.activity_ms.max(shell.last_activity_ms);
        }
    }

    /// The shell on screen: selected in the active window, with no sheet
    /// or popup over it.
    fn in_view(&self) -> Option<TerminalId> {
        let id = self.selected()?.terminal()?;
        (self.window_active && self.sheet.is_none() && self.popup.is_none()).then_some(id)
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

    fn mark_seen(&mut self) {
        if let Some(id) = self.in_view()
            && let Some(seen) = self.seen.get_mut(&id)
        {
            seen.mark = Mark::None;
        }
    }

    fn mark(&self, id: TerminalId) -> Mark {
        self.seen.get(&id).map_or(Mark::None, |s| s.mark)
    }

    fn workspace_changed(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let Some((View::Workspace(view), _)) = hub.view(&self.workspace) else {
            cx.notify();
            return;
        };
        let worktree = workspace::selected_worktree(view).cloned();
        let place = workspace::selected_place(view);
        // A renamed tab that went away takes its editor with it.
        let renamed_gone = self.renaming.as_ref().is_some_and(|r| {
            view.layouts
                .get(&r.worktree)
                .is_none_or(|l| l.window(r.window).is_none())
        });
        let moved = worktree != self.worktree || place != self.place;
        let left = worktree != self.worktree;
        if moved {
            // chasmd moved on, the app's doing or not: it shows what chasmd
            // selected, and its pane takes focus.
            if self.workspace_loaded {
                self.loose = None;
            }
            self.focus_selected = true;
        }
        if left {
            // A rename keeps what was typed; a popup goes with its
            // worktree.
            self.commit_rename(cx);
            if self
                .popup
                .as_ref()
                .is_some_and(|p| worktree.as_ref() != Some(&p.worktree))
            {
                self.hide_popup(cx);
            }
        }
        self.worktree = worktree;
        self.place = place;
        self.workspace_loaded = true;
        if renamed_gone {
            self.renaming = None;
            self.focus_selected = true;
        }
        self.mark_seen();
        self.send_layout(cx);
        cx.notify();
    }

    /// Asks for a layout edit; it goes once its record's earlier ones are
    /// done.
    fn layout(&mut self, action: LayoutAction, cx: &mut Context<Self>) {
        self.notice = None;
        self.ops.push(action);
        self.send_layout(cx);
    }

    /// Sends the layout edits that can go now, against the current view.
    fn send_layout(&mut self, cx: &mut Context<Self>) {
        let ready = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), true)) => self.ops.ready(view),
            _ => return,
        };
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

    /// Selects `worktree`; it shows its active tab.
    fn select_worktree(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        self.leave_loose(cx);
        self.layout(
            LayoutAction::SelectWorktree {
                worktree,
                base_rev: None,
            },
            cx,
        );
    }

    /// Stops showing an agent or shell outside every worktree.
    fn leave_loose(&mut self, cx: &mut Context<Self>) {
        if self.loose.take().is_some() {
            self.focus_selected = true;
            self.mark_seen();
            cx.notify();
        }
    }

    /// Shows an agent or shell: the pane that shows it, else a new tab of
    /// its worktree. One outside every worktree shows by itself.
    fn show(&mut self, selection: Selection, cx: &mut Context<Self>) {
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
            self.select_worktree(place.worktree, cx);
            if shown {
                self.focus_selected = true;
            }
            cx.notify();
            return;
        }
        let Some(worktree) = self.model.selected_worktree(Some(selection)) else {
            // No tab can show it.
            self.loose = Some(selection);
            self.focus_selected = true;
            self.mark_seen();
            cx.notify();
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
        self.layout(action, cx);
        self.select_worktree(worktree, cx);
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
            .is_some_and(|r| event != TabEvent::Rename(r.window))
        {
            self.commit_rename(cx);
        }
        match event {
            TabEvent::Select(id) => {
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
            TabEvent::NewAgent => self.new_agent(cx),
            TabEvent::TogglePopup => self.toggle_popup(window, cx),
        }
    }

    fn start_rename(
        &mut self,
        worktree: WorktreeRef,
        id: WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().can_act() || self.popup.is_some() || self.sheet.is_some() {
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
            editor.set_style(rename_style(), cx);
            editor.select_range(0..name.len(), cx);
            editor
        });
        let handle = editor.read(cx).focus_handle(cx);
        // Clicking elsewhere keeps the name typed so far.
        let blur = cx.on_blur(&handle, window, |this, _, cx| this.commit_rename(cx));
        self.renaming = Some(Renaming {
            worktree,
            window: id,
            editor,
            initial: name,
            _blur: blur,
        });
        window.focus(&handle, cx);
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let text = renaming.editor.read(cx).text().trim().to_owned();
        let name = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => view
                .layouts
                .get(&renaming.worktree)
                .and_then(|l| l.window(renaming.window))
                .map(|w| w.name.clone()),
            _ => None,
        };
        self.focus_selected = true;
        cx.notify();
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
                target: workspace::target(&renaming.worktree),
                window: renaming.window,
                name: next,
            },
            cx,
        );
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
            SidebarEvent::NewShell(worktree) => self.new_shell(worktree, cx),
            SidebarEvent::CloseShell(id) => self.close_shell(id, cx),
        }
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

    fn close_shell(&mut self, terminal: TerminalId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.closing.values().any(|t| *t == terminal) {
            return;
        }
        let action = Action::CloseTerminal { terminal };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.closing.insert(id, terminal);
        cx.notify();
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
            let select = self.worktree.as_ref() != Some(&worktree);
            self.layout(
                LayoutAction::Place {
                    target: workspace::target(&worktree),
                    resource: PlaceResource::Agent { cwd: None },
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
            return;
        }
        let Some(target) = self.model.new_agent_target(self.selected()) else {
            self.notice = Some("No project to start an agent in.".into());
            cx.notify();
            return;
        };
        let action = Action::NewSession {
            cwd: target.cwd,
            project: target.project,
        };
        self.notice = None;
        self.new_agent = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn new_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if self.sheet.is_some() || self.popup.is_some() || !self.hub.read(cx).state().can_act() {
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
        let sheet = cx.new(|cx| NewWorktree::new(id, name, window, cx));
        let subscription = cx.subscribe_in(&sheet, window, |this, _, event, _, cx| {
            match event {
                SheetEvent::Created(session) => this.show(Selection::Agent(*session), cx),
                SheetEvent::DismissedCreating(id) => this.creating = Some(*id),
                SheetEvent::Dismissed => {}
            }
            this.sheet = None;
            this.mark_seen();
            // Focus goes back to what is selected.
            this.focus_selected = true;
            cx.notify();
        });
        self.sheet = Some((sheet, subscription));
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if let Some(outcome) = self.ops.acked(acked.id, &acked.result) {
            match outcome {
                Outcome::Done(_) => {}
                // A selection of something gone since, or moved on twice,
                // isn't news.
                Outcome::Rejected {
                    reason: Rejection::NotFound {} | Rejection::LayoutConflict { .. },
                    selection: true,
                } => {}
                Outcome::Rejected { reason, .. } => {
                    self.notice = Some(format!("Couldn't change the tabs: {}", describe(&reason)));
                }
            }
            self.send_layout(cx);
            cx.notify();
            return;
        }
        // A conflict it sends again.
        self.send_layout(cx);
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
        if self.creating == Some(acked.id) {
            self.creating = None;
            if let ActResult::Rejected { reason } = &acked.result {
                self.notice = Some(format!("No new worktree: {}", describe(reason)));
                cx.notify();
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

    /// Opens the selected shell's view when it has none for its current
    /// run. A view outlives its shell's exit, so its last screen stays.
    fn mount_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected().and_then(Selection::terminal) else {
            return;
        };
        let Some(row) = self.model.shell(id) else {
            return;
        };
        let run = row.run;
        if self.terminals.get(&id).is_some_and(|m| m.run != run) {
            self.terminals.remove(&id);
        }
        // A starting shell has no shim to attach to yet.
        if self.terminals.contains_key(&id) || row.lifecycle != (TerminalLifecycle::Running {}) {
            return;
        }
        self.mount(id, run, false, window, cx);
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
            TerminalPaneEvent::Bell => {
                if this.in_view() != Some(id)
                    && let Some(seen) = this.seen.get_mut(&id)
                {
                    seen.mark = Mark::Bell;
                    cx.notify();
                }
            }
            TerminalPaneEvent::Notify { .. } => {}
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
            None => self.selected().and_then(Selection::terminal),
        }
    }

    /// Mounts the selected agent's chat, active unless a popup or sheet
    /// owns input. The chat it replaces stops being typed into first, so
    /// its draft is saved.
    fn mount_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = self.selected().and_then(Selection::agent);
        let overlay = self.sheet.is_some() || self.popup.is_some() || self.renaming.is_some();
        let mode = chat::Mode::of(true, overlay);
        match &self.chat {
            Some(chat) if Some(chat.read(cx).session()) == agent => {
                chat.update(cx, |chat, cx| chat.set_mode(mode, cx));
            }
            _ => {
                if let Some(old) = self.chat.take() {
                    old.update(cx, |chat, cx| chat.set_mode(chat::Mode::ReadOnly, cx));
                }
                self.chat = agent.map(|id| cx.new(|cx| ChatView::new(id, mode, window, cx)));
            }
        }
    }

    /// Gives focus to the selection once, when its view exists.
    fn focus_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The popup and the armed prefix keep focus until they're done.
        if !self.focus_selected
            || self.sheet.is_some()
            || self.popup.is_some()
            || self.renaming.is_some()
            || self.prefix.is_armed()
        {
            return;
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
                None => self.focus.clone(),
            },
            Some(Selection::Agent(_)) => match self.chat.as_ref() {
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

    fn arm_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() || self.renaming.is_some() || self.prefix.is_armed() {
            return;
        }
        self.prefix.arm(window.focused(cx));
        window.focus(&self.prefix.focus, cx);
        cx.notify();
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
        let Some(origin) = self.prefix.disarm() else {
            return;
        };
        let command = prefix::command(&event.keystroke);
        self.prefix.held = Some(event.keystroke.key.clone());
        self.give_focus(origin, window, cx);
        if let Some(command) = command {
            window.dispatch_action((command.action)(), cx);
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
                let after = row.map(|r| (r.id, r.run));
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
        });
        cx.notify();
    }

    /// Hides the popup; its shell keeps running. Focus goes back to where
    /// it was, or to the selection if that changed meanwhile.
    fn hide_popup(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = self.popup.take() else {
            return;
        };
        self.mark_seen();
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
    /// have seen it exit before the `Index` says so.
    fn popup_live(&self, row: &ShellRow, cx: &App) -> bool {
        row.is_live()
            && !self.terminals.get(&row.id).is_some_and(|m| {
                m.run == row.run && matches!(m.pane.read(cx).status(), Status::Exited { .. })
            })
    }

    /// Shows the popup's shell once it runs, and ends the popup when it
    /// ends.
    fn reconcile_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &self.popup else {
            return;
        };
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
                    && !row.is_some_and(|r| r.id == id && r.run == run && r.is_live());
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
        let name = match (row, mounted) {
            (Some(row), Some(_)) => row.name().to_owned(),
            _ => "popup shell".to_owned(),
        };
        let path = row
            .and_then(|r| r.cwd.clone())
            .unwrap_or_else(|| popup.worktree.path.clone());
        let viewport = window.viewport_size();
        let hide = cx.listener(|this, _: &ClickEvent, _, cx| this.hide_popup(cx));
        let header = div()
            .flex_none()
            .h(px(32.))
            .pl(px(12.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(style::border())
            .bg(style::panel())
            .whitespace_nowrap()
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .font_family(style::MONO)
                    .text_color(style::muted())
                    .child(">_"),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_family(style::MONO)
                    .text_color(style::strong())
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .font_family(style::MONO)
                    .text_color(style::faint())
                    .child(SharedString::from(sidebar::tilde(&path))),
            )
            .child(sidebar::small_button("popup-hide".into(), "Hide", true).on_click(hide));
        let body = match mounted {
            Some(mounted) => div()
                .flex_1()
                .min_h_0()
                .px(px(12.))
                .pt(px(8.))
                .pb(px(10.))
                .child(mounted.pane.clone()),
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(placeholder("Starting popup shell…")),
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
                .bg(gpui::rgba(0x00000052))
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
                        .w((viewport.width * 0.74).min(px(1000.)))
                        .h((viewport.height * 0.66).min(px(620.)))
                        .flex()
                        .flex_col()
                        .bg(style::well())
                        .border_1()
                        .border_color(style::edge())
                        .rounded(px(10.))
                        .overflow_hidden()
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(header)
                        .child(body),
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

    fn banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let held = Actions::global(cx).read(cx).close_held().map(str::to_owned);
        if held.is_none()
            && let Some(notice) = &self.notice
        {
            return Some(
                strip(style::fail(), notice.clone(), None)
                    .child(button("dismiss-notice", "Dismiss").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.notice = None;
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        let state = self.hub.read(cx).state();
        let (tone, message, retry) = match state.conn() {
            ConnState::Ready if state.daemon_ready() => {
                return held.map(|held| strip(style::wait(), held, None).into_any_element());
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
            strip(tone, message, detail)
                .children(retry.then(|| {
                    button("retry", "Retry").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.hub.update(cx, |hub, cx| hub.retry(cx))
                    }))
                }))
                .into_any_element(),
        )
    }

    /// The main area: the selected worktree's tabs over its selected
    /// tab's selected pane.
    fn pane(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let area = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(style::bg());
        if let Some(loose) = self.loose {
            return self.leaf(area, loose, cx);
        }
        let Some(worktree) = self.worktree.clone() else {
            let text = if self.workspace_loaded {
                "Select a worktree, an agent or a shell"
            } else {
                "Loading…"
            };
            return area
                .items_center()
                .justify_center()
                .child(placeholder(text));
        };
        let area = area.child(self.tab_strip(&worktree, window, cx));
        match &self.place {
            Some(place) => self.leaf(area, place.shows, cx),
            None => area.child(self.empty_worktree(&worktree, cx)),
        }
    }

    fn leaf(&self, area: Div, shows: Selection, cx: &Context<Self>) -> Div {
        let pane = div().flex_1().min_h_0().flex().flex_col();
        area.child(match shows {
            Selection::Agent(id) => self.agent_pane(pane, id, cx),
            Selection::Terminal(id) => self.shell_pane(pane, id, cx),
        })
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
            .filter(|r| r.worktree == *worktree)
            .map(|r| {
                let editor = div()
                    .key_context(tabs::RENAME_CONTEXT)
                    .on_action(cx.listener(|this, _: &CommitRename, _, cx| this.commit_rename(cx)))
                    .on_action(cx.listener(|this, _: &CancelRename, _, cx| this.cancel_rename(cx)))
                    .child(r.editor.clone())
                    .into_any_element();
                (r.window, editor)
            });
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

    fn agent_pane(&self, pane: Div, id: chasm_model::SessionId, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let agent = self.model.agent(id);
        let (tag, color) = match agent {
            Some(a) => sidebar::status_tag(&a.status),
            None if !self.loaded => ("loading", style::faint()),
            None => ("pending", style::faint()),
        };
        let title = agent.map_or_else(
            || format!("Session {}", sidebar::model::short_id(id)),
            |a| a.title.clone(),
        );
        let header = div()
            .flex_none()
            .h(px(44.))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(style::border())
            .child(sidebar::status_dot(color, false))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .text_color(style::text())
                    .child(title),
            )
            .child(div().text_size(px(12.)).text_color(color).child(tag))
            .child(div().flex_1())
            .children((!can_act).then(read_only));
        let body = match &self.chat {
            Some(chat) => chat.clone().into_any_element(),
            None => div().flex_1().into_any_element(),
        };
        pane.child(header).child(body)
    }

    /// A shell's pane: a header with what it runs and where, then its
    /// terminal.
    fn shell_pane(&self, pane: Div, id: TerminalId, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let row = self.model.shell(id);
        let mounted = self.terminals.get(&id);
        let name = row.map_or("shell", |r| r.name()).to_owned();
        let path = row
            .and_then(|r| r.cwd.clone().or_else(|| Some(r.worktree.path.clone())))
            .map(|p| sidebar::tilde(&p))
            .unwrap_or_default();
        let tag = row.and_then(|r| sidebar::shell_tag(&r.lifecycle));
        let closing = self.closing.values().any(|t| *t == id);
        let close = sidebar::small_button("close-pane".into(), "Close", can_act && !closing).when(
            can_act && !closing,
            |b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.close_shell(id, cx)))
            },
        );
        let header = div()
            .flex_none()
            .h(px(32.))
            .pl(px(12.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(style::border())
            .bg(style::panel())
            .whitespace_nowrap()
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .font_family(style::MONO)
                    .text_color(style::muted())
                    .child(">_"),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_family(style::MONO)
                    .text_color(style::strong())
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .font_family(style::MONO)
                    .text_color(style::faint())
                    .child(SharedString::from(path)),
            )
            .children(tag.map(|(tag, color)| {
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(color)
                    .child(SharedString::from(tag))
            }))
            .child(close);
        let body = match (mounted, row.map(|r| &r.lifecycle)) {
            (Some(mounted), _) => div()
                .flex_1()
                .min_h_0()
                .px(px(12.))
                .pt(px(8.))
                .pb(px(10.))
                .bg(style::well())
                .child(mounted.pane.clone()),
            (None, lifecycle) => {
                let text = match lifecycle {
                    _ if !self.loaded => "Loading…".to_owned(),
                    None => "Waiting for this shell…".to_owned(),
                    Some(TerminalLifecycle::Starting {} | TerminalLifecycle::Running {}) => {
                        "Starting shell…".to_owned()
                    }
                    Some(TerminalLifecycle::Exited { status, signal }) => match (status, signal) {
                        (_, Some(signal)) => format!("The shell was killed by signal {signal}."),
                        (Some(status), None) => format!("The shell exited with status {status}."),
                        (None, None) => "The shell exited.".to_owned(),
                    },
                    Some(TerminalLifecycle::Failed { message }) => {
                        format!("The shell failed: {message}")
                    }
                };
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(style::well())
                    .child(placeholder(text))
            }
        };
        pane.child(header).child(body)
    }
}

/// The terminal's colours on the app's dark background.
fn theme() -> TerminalTheme {
    let well = style::well();
    let well = Rgb {
        r: (well.r * 255.).round() as u8,
        g: (well.g * 255.).round() as u8,
        b: (well.b * 255.).round() as u8,
    };
    TerminalTheme {
        background: well,
        cursor_text: well,
        ..TerminalTheme::default()
    }
}

fn placeholder(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(style::faint())
        .child(text.into())
}

/// Marks a pane whose daemon actions are unavailable.
fn read_only() -> Div {
    div()
        .flex_none()
        .px(px(7.))
        .rounded(px(9.))
        .border_1()
        .border_color(style::edge())
        .text_size(px(10.5))
        .text_color(style::muted())
        .child("read-only")
}

/// A line across the window's top, about the connection or a failure.
fn strip(tone: gpui::Rgba, message: String, detail: Option<SharedString>) -> gpui::Stateful<Div> {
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
        .child(div().mt(px(5.)).child(sidebar::status_dot(tone, false)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(style::text())
                        .child(message),
                )
                .children(detail.map(|d| {
                    div()
                        .id("banner-detail")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .text_size(px(11.))
                        .font_family(style::MONO)
                        .text_color(style::muted())
                        .child(d)
                })),
        )
}

/// The tab name editor's look: the tab's own text size, no padding.
fn rename_style() -> chasm_editor::EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    chasm_editor::EditorStyle {
        font: gpui::font(chasm_editor::platform::ui_font()),
        font_size: px(12.5),
        line_height: px(17.),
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
        .px(px(10.))
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(style::edge())
        .text_size(px(12.))
        .text_color(style::text())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(label)
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.mount_selected(window, cx);
        // A popup that ended gives input back to the chat in this frame.
        self.reconcile_popup(window, cx);
        self.mount_chat(window, cx);
        if self.popup.is_none()
            && self.sheet.is_none()
            && !self.prefix.is_armed()
            && let Some(handle) = self.refocus.take()
        {
            window.focus(&handle, cx);
        }
        self.focus_selection(window, cx);
        let pane = self.pane(window, cx);
        let this = cx.entity().downgrade();
        let props = sidebar::Props {
            loaded: self.loaded,
            selected: self.selected(),
            worktree: self.worktree.as_ref().filter(|_| self.loose.is_none()),
            can_act: self.hub.read(cx).state().can_act(),
            mark: &|id| self.mark(id),
        };
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        let focus = sidebar::focus::FocusModel::build(&self.model, view);
        let sidebar = sidebar::render(&focus, &props, move |event, _, cx| {
            let _ = this.update(cx, |this, cx| this.sidebar_event(event, cx));
        });
        div()
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewAgent, _, cx| this.new_agent(cx)))
            .on_action(
                cx.listener(|this, _: &NewWorktreeAgent, window, cx| this.new_worktree(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ArmPrefix, window, cx| this.arm_prefix(window, cx)))
            .on_action(
                cx.listener(|this, _: &TogglePopup, window, cx| this.toggle_popup(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SendPrefix, window, cx| this.send_prefix(window, cx)))
            // A click disarms the prefix and goes on to what it clicked.
            .capture_any_mouse_down(
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.cancel_prefix(window, cx)),
            )
            // Repeats of a key the prefix took: see `Self::new`.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.prefix.held.as_ref() == Some(&event.keystroke.key) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if this.prefix.held.as_ref() == Some(&event.keystroke.key) {
                    this.prefix.held = None;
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
            .children(self.banner(cx))
            .child(div().flex_1().min_h_0().flex().child(sidebar).child(pane))
            .children(self.sheet.as_ref().map(|(sheet, _)| sheet.clone()))
            .children(self.popup_overlay(window, cx))
            .children(self.prefix.is_armed().then(|| {
                // It covers what's under it, so it disarms on its own.
                prefix::bar().occlude().capture_any_mouse_down(cx.listener(
                    |this, _: &MouseDownEvent, window, cx| this.cancel_prefix(window, cx),
                ))
            }))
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
