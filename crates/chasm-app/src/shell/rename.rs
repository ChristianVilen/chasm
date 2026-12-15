//! Renaming a tab in the strip or a session in its pane's header: one
//! editor at a time, committed on Enter or blur and dropped on Escape.

use super::*;

/// A tab being renamed in the strip.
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

pub(super) fn rename_style_of(ty: style::ty::Type) -> chasm_editor::EditorStyle {
    chasm_ui::theme::Palette::current().inline_editor_style(ty)
}

impl Renaming {
    /// The tab it renames, if it renames one.
    pub(super) fn tab(&self) -> Option<(&WorktreeRef, WindowId)> {
        match &self.target {
            RenameTarget::Tab { worktree, window } => Some((worktree, *window)),
            RenameTarget::Session(_) => None,
        }
    }

    /// The session it renames, if it renames one.
    pub(super) fn session(&self) -> Option<SessionId> {
        match self.target {
            RenameTarget::Session(session) => Some(session),
            RenameTarget::Tab { .. } => None,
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
        let editor = cx.new(|cx| {
            let mut editor = chasm_ui::theme::editor(&name, |_| rename_style(), cx);
            editor.select_range(0..name.len(), cx);
            editor
        });
        let handle = editor.read(cx).focus_handle(cx);
        // Clicking elsewhere keeps the name typed so far. The field's own
        // right-click menu takes focus inside it, which isn't leaving.
        let blur = cx.on_focus_out(&handle, window, |this, _, _, cx| this.commit_rename(cx));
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
        self.pending_rename = Some(session);
        cx.notify();
    }

    /// Opens the editor a rename waits with, once its session shows.
    pub(super) fn open_pending_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let editor = cx.new(|cx| {
            let mut editor = chasm_ui::theme::editor(&name, |_| header_rename_style(), cx);
            editor.select_range(0..name.len(), cx);
            editor
        });
        let handle = editor.read(cx).focus_handle(cx);
        let blur = cx.on_focus_out(&handle, window, |this, _, _, cx| this.commit_rename(cx));
        self.renaming = Some(Renaming {
            target: RenameTarget::Session(session),
            editor,
            initial: name,
            _blur: blur,
        });
        window.focus(&handle, cx);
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
        if self.renaming.take().is_some() {
            self.focus_selected = true;
            cx.notify();
        }
    }
}
