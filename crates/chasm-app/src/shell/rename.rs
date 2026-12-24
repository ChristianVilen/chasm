//! Renaming a tab in the strip, a session in its pane's header, or a
//! project in the sidebar: one editor at a time, committed on Enter or blur
//! and dropped on Escape.

use super::*;

/// A tab, session, or project being renamed inline.
pub(super) struct Renaming {
    pub(super) target: RenameTarget,
    pub(super) editor: Entity<Editor>,
    /// The name the editor opened with.
    pub(super) initial: String,
    pub(super) _blur: Subscription,
}

/// What a [`Renaming`] names.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum RenameTarget {
    /// A window's tab, in the tab strip.
    Tab {
        worktree: WorktreeRef,
        window: WindowId,
    },
    /// A session, in its pane's header.
    Session(SessionId),
    /// A project, in its sidebar heading.
    Project(ProjectId),
}

/// An inline rename waiting for its target surface to paint so the editor
/// keeps focus once mounted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PendingRename {
    Session(SessionId),
    Project {
        project: ProjectId,
        /// Set once the sidebar's reveal confirms the heading painted inside
        /// the viewport.
        ready: bool,
    },
}

/// The tab name editor's look: the tab's own text size, no padding.
pub(super) fn rename_style() -> chasm_editor::EditorStyle {
    rename_style_of(style::ty::LABEL)
}

/// A session's name being edited in its pane's header, as the header
/// sets its title.
pub(super) fn header_rename_style() -> chasm_editor::EditorStyle {
    chasm_editor::EditorStyle {
        line_height: style::design_px(style::height::H26),
        text: style::strong().into(),
        ..rename_style_of(style::ty::TITLE)
    }
}

/// A project's name being edited in its sidebar heading.
pub(super) fn project_rename_style() -> chasm_editor::EditorStyle {
    chasm_editor::EditorStyle {
        text: style::text().into(),
        ..rename_style_of(style::ty::UI)
    }
}

pub(super) fn rename_style_of(ty: style::ty::Type) -> chasm_editor::EditorStyle {
    chasm_ui::theme::Palette::current().inline_editor_style(ty)
}

impl Renaming {
    /// The tab it renames, if it renames one.
    pub(super) fn tab(&self) -> Option<(&WorktreeRef, WindowId)> {
        match &self.target {
            RenameTarget::Tab { worktree, window } => Some((worktree, *window)),
            RenameTarget::Session(_) | RenameTarget::Project(_) => None,
        }
    }

    /// The session it renames, if it renames one.
    pub(super) fn session(&self) -> Option<SessionId> {
        match self.target {
            RenameTarget::Session(session) => Some(session),
            RenameTarget::Tab { .. } | RenameTarget::Project(_) => None,
        }
    }

    /// The project it renames, if it renames one.
    pub(super) fn project(&self) -> Option<&ProjectId> {
        match &self.target {
            RenameTarget::Project(project) => Some(project),
            RenameTarget::Tab { .. } | RenameTarget::Session(_) => None,
        }
    }
}

impl Shell {
    /// The session tab `id` is named after, as [`workspace::tab_name`]
    /// takes it, unless that is a side chat, which has no session menu.
    pub(super) fn tab_session(
        &self,
        worktree: &WorktreeRef,
        id: WindowId,
        cx: &App,
    ) -> Option<SessionId> {
        let Some((View::Workspace(view), _)) = self.hub.read(cx).view(&self.workspace) else {
            return None;
        };
        let tab = view.layouts.get(worktree)?.window(id)?;
        let (_, session) = workspace::tab_agent(tab, &self.model)?;
        let side_chat = self
            .model
            .agent(session)
            .is_some_and(|a| a.side_chat_of.is_some());
        (!side_chat).then_some(session)
    }

    /// Mounts and focuses an inline rename editor for `target`, preselecting
    /// `initial` and committing on focus-out.
    fn open_rename_editor(
        &mut self,
        target: RenameTarget,
        initial: String,
        style: fn() -> chasm_editor::EditorStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.new(|cx| {
            let mut editor = chasm_ui::theme::editor(&initial, move |_| style(), cx);
            editor.select_range(0..initial.len(), cx);
            editor
        });
        let handle = editor.read(cx).focus_handle(cx);
        // Clicking elsewhere keeps the name typed so far. The field's own
        // right-click menu takes focus inside it, which isn't leaving.
        let blur = cx.on_focus_out(&handle, window, |this, _, window, cx| {
            this.commit_rename(cx);
            // Told before the frame is over, when a notification asks for
            // no other.
            cx.defer_in(window, |_, _, cx| cx.notify());
        });
        self.renaming = Some(Renaming {
            target,
            editor,
            initial,
            _blur: blur,
        });
        window.focus(&handle, cx);
    }

    pub(super) fn start_rename(
        &mut self,
        worktree: WorktreeRef,
        id: WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().can_act() || self.modal_open() {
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
        self.open_rename_editor(
            RenameTarget::Tab {
                worktree,
                window: id,
            },
            name,
            rename_style,
            window,
            cx,
        );
        cx.notify();
    }

    pub(super) fn commit_rename(&mut self, cx: &mut Context<Self>) {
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
                        title: text.clone(),
                    };
                    let id = self.act_then(action, cx, move |this, id, _, cx| {
                        if this
                            .submitted_titles
                            .get(&session)
                            .is_some_and(|(latest, _)| *latest == id)
                        {
                            this.submitted_titles.remove(&session);
                            cx.notify();
                        }
                    });
                    self.submitted_titles.insert(session, (id, text));
                }
                return;
            }
            RenameTarget::Project(project) => {
                // Leaving the text unchanged never pins a derived name;
                // clearing it restores the directory-derived name.
                if text != renaming.initial.trim() && self.hub.read(cx).state().can_act() {
                    self.hub.update(cx, |hub, _| {
                        hub.act(Action::RenameProject {
                            project,
                            name: text,
                        })
                    });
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
    pub(super) fn start_session_rename(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.modal_open() {
            return;
        }
        // A side chat's header shows no title to edit.
        if self
            .model
            .agent(session)
            .is_none_or(|a| a.side_chat_of.is_some())
        {
            return;
        }
        self.show(Selection::Agent(session), cx);
        self.pending_rename = Some(PendingRename::Session(session));
        cx.notify();
    }

    /// Opens the inline editor that renames `project` in the sidebar, unhiding
    /// the sidebar and scrolling the heading into view if needed.
    pub(super) fn start_project_rename(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().can_act() || self.modal_open() {
            return;
        }
        let Some(group) = self.model.projects.iter().find(|p| p.id == project) else {
            return;
        };
        if group.kind == ProjectKind::Home {
            return;
        }
        if !self
            .focus_model(cx)
            .projects
            .iter()
            .any(|p| p.group.id == project)
        {
            return;
        }
        if self.sidebar_hidden {
            self.set_sidebar_hidden(false, window, cx);
        }
        self.pending_rename = Some(PendingRename::Project {
            project: project.clone(),
            ready: false,
        });
        self.reveal_project(project, cx);
        cx.notify();
    }

    /// Marks the pending project rename as ready once the sidebar confirms
    /// `project`'s heading painted inside the viewport.
    pub(super) fn project_rename_revealed(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if let Some(PendingRename::Project {
            project: pending,
            ready,
        }) = &mut self.pending_rename
            && *pending == project
        {
            *ready = true;
            cx.notify();
        }
    }

    /// Cancels a pending project rename if its heading could not be revealed.
    pub(super) fn project_rename_reveal_failed(&mut self, project: &ProjectId) {
        if matches!(
            &self.pending_rename,
            Some(PendingRename::Project { project: p, .. }) if p == project
        ) {
            self.pending_rename = None;
        }
    }

    /// Opens the editor a rename waits with, once its surface shows.
    pub(super) fn open_pending_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pending_rename.clone() {
            None => {}
            Some(PendingRename::Session(session)) => {
                if self.selected() != Some(Selection::Agent(session))
                    || self.selected_chat().is_none()
                {
                    return;
                }
                self.pending_rename = None;
                let Some(agent) = self.model.agent(session) else {
                    return;
                };
                // An untitled session's placeholder isn't a name to edit.
                let name = if let Some((_, title)) = self.submitted_titles.get(&session) {
                    title.clone()
                } else if agent.titled {
                    agent.title.clone()
                } else {
                    String::new()
                };
                if self.changes_maximised() {
                    // The changes panel would cover the header.
                    self.maximise_changes(Some(false), window, cx);
                }
                self.unmaximise_browser(cx);
                self.open_rename_editor(
                    RenameTarget::Session(session),
                    name,
                    header_rename_style,
                    window,
                    cx,
                );
            }
            Some(PendingRename::Project { project, ready }) => {
                if self.sidebar_hidden || self.modal_open() || !self.hub.read(cx).state().can_act()
                {
                    self.pending_rename = None;
                    return;
                }
                let Some(group) = self.model.projects.iter().find(|p| p.id == project) else {
                    self.pending_rename = None;
                    return;
                };
                if group.kind == ProjectKind::Home {
                    self.pending_rename = None;
                    return;
                }
                if !ready {
                    self.ensure_reveal_project(project, cx);
                    return;
                }
                self.pending_rename = None;
                let name = group.name.clone();
                self.open_rename_editor(
                    RenameTarget::Project(project),
                    name,
                    project_rename_style,
                    window,
                    cx,
                );
            }
        }
    }

    /// The editor of `renaming`, taking its keys.
    pub(super) fn rename_editor(&self, renaming: &Renaming, cx: &Context<Self>) -> AnyElement {
        div()
            .key_context(tabs::RENAME_CONTEXT)
            .on_action(cx.listener(|this, _: &CommitRename, _, cx| this.commit_rename(cx)))
            .on_action(cx.listener(|this, _: &CancelRename, _, cx| this.cancel_rename(cx)))
            .child(renaming.editor.clone())
            .into_any_element()
    }

    pub(super) fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.pending_rename = None;
        if self.renaming.take().is_some() {
            self.focus_selected = true;
            cx.notify();
        }
    }
}
