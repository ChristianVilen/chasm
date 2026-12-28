//! The window while the app restarts itself for a chasmd that refused it
//! ([`crate::relaunch`]): what it hands to the next process, what holds
//! the restart, and what covers the panes meanwhile. Nothing in a refused
//! window reaches chasmd, so it is dimmed and takes no input, but for
//! while something in it waits for the user.

use super::*;
use crate::kept::Unsaved;
use crate::relaunch::{Phase, Relaunch};

/// What the window holding `window`'s views has typed.
pub(crate) fn typed_in(window: &Window, cx: &App) -> Unsaved {
    (window.root::<Root>().flatten())
        .map(|root| root.read(cx).typed(cx))
        .unwrap_or_default()
}

/// Leaves what is typed in `window`, which closes, and chasmd isn't told of
/// for the next window: answers being written, comments on changes and changes
/// to automations.
pub(crate) fn leave_typed(window: &Window, cx: &mut App) {
    let Some(root) = window.root::<Root>().flatten() else {
        return;
    };
    let shell = root.read(cx).shell().clone();
    let chats: Vec<_> = shell.read(cx).mounted_chats().cloned().collect();
    for chat in chats {
        chat.update(cx, |chat, cx| chat.leave_answers(cx));
    }
    let shells: Vec<_> = root.read(cx).shells().cloned().collect();
    for shell in shells {
        let shell = shell.read(cx);
        // Without the panel those it would take up are still left.
        if shell.changes.is_some() {
            let (host, comments) = (shell.host.id().clone(), shell.kept_comments(cx));
            crate::kept::leave_comments(&host, comments, cx);
        }
    }
    let automations = root.read(cx).unsaved_automations(cx);
    crate::kept::leave_automations(automations, cx);
}

impl Root {
    /// What the window's views hold typed that [`crate::kept`] keeps: of a
    /// server's only the comments and the changes to automations. A panel
    /// with none says so.
    pub(crate) fn typed(&self, cx: &App) -> Unsaved {
        let mut typed = Unsaved {
            automations: self.unsaved_automations(cx),
            ..self.shell().read(cx).typed(cx)
        };
        for shell in self.shells().map(|shell| shell.read(cx)) {
            if shell.changes.is_some() {
                let comments = shell.kept_comments(cx).unwrap_or_default();
                typed.put_comments(shell.host.id(), comments);
            }
        }
        typed
    }

    fn unsaved_automations(&self, cx: &App) -> Vec<(String, AutomationDraft)> {
        (self.shells())
            .flat_map(|shell| {
                let shell = shell.read(cx);
                let host = shell.host.id().to_string();
                let drafts = shell.unsaved_automations(cx).into_iter();
                drafts.map(move |draft| (host.clone(), draft))
            })
            .collect()
    }
}

impl Shell {
    pub(super) fn mounted_chats(&self) -> impl Iterator<Item = &Entity<ChatView>> {
        (self.slots.values().filter_map(|slot| slot.chat.as_ref())).chain(self.loose_chat.as_ref())
    }

    fn kept_comments(&self, cx: &App) -> Option<crate::changes::KeptComments> {
        let changes = self.changes.as_ref()?;
        changes.view.read(cx).kept_comments(changes.open, cx)
    }

    /// Has what the changes panel holds of comments on disk soon, as it may
    /// have changed.
    pub(super) fn keep_comments(&mut self, cx: &mut Context<Self>) {
        let Some(changes) = self.changes.as_mut().filter(|c| c.keeping.is_none()) else {
            return;
        };
        changes.keeping = Some(cx.spawn(async move |this, cx| {
            (cx.background_executor())
                .timer(crate::actions::draft::SAVE_DELAY)
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(changes) = &mut this.changes {
                    changes.keeping = None;
                }
                let (host, comments) = (this.host.id().clone(), this.kept_comments(cx));
                crate::kept::keep_comments(&host, comments, cx);
            });
        }));
    }

    /// What the chats hold typed. The drafts are [`Actions`]'.
    fn typed(&self, cx: &App) -> Unsaved {
        let answers = self.mounted_chats().filter_map(|chat| {
            let chat = chat.read(cx);
            Some((chat.session(), chat.kept_answers(cx)?))
        });
        Unsaved {
            answers: answers.collect(),
            ..Default::default()
        }
    }

    pub(super) fn reopen_kept_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reopen_changes || self.tab.is_none() {
            return;
        }
        self.reopen_changes = false;
        if self.changes.is_none() {
            self.toggle_changes(window, cx);
            // It leaves the keys where the restart did.
            self.focus_selected = true;
        }
    }

    /// What the user is in the middle of that a restart would lose, as the
    /// words after "restarts once".
    pub(crate) fn restart_blocker(&self, cx: &App) -> Option<&'static str> {
        if self.mounted_chats().any(|c| c.read(cx).marking_up()) {
            return Some("the image you are marking up is saved or closed");
        }
        if self.mounted_chats().any(|c| c.read(cx).answer_importing()) {
            return Some("the files you attached are read");
        }
        if (self.browsers.values()).any(|b| b.read(cx).has_unsent_notes(cx)) {
            return Some("your notes on the page are removed; they can't be sent until then");
        }
        if (self.renaming.as_ref()).is_some_and(|r| r.editor.read(cx).text() != r.initial) {
            return Some("the name you are typing is entered");
        }
        let adding_folder = (self.settings.as_ref())
            .is_some_and(|s| s.view.read(cx).adding_folder(cx))
            || (self.chooser.as_ref())
                .and_then(|c| c.view.clone().downcast::<crate::chooser::Chooser>().ok())
                .is_some_and(|c| c.read(cx).adding_folder(cx));
        adding_folder.then_some("the folder you are adding is entered or dismissed")
    }

    /// Whether a remote host's shell has something typed that is neither in
    /// a draft nor a comment. [`crate::kept`] keeps only the local host's.
    pub(crate) fn typed_on_remote(&self, cx: &App) -> bool {
        !self.host.id().is_local() && !self.typed(cx).is_empty()
    }

    /// Where the restart stands, while the local chasmd refuses the app.
    pub(super) fn restart_phase(&self, cx: &App) -> Option<Phase> {
        let phase = Relaunch::try_global(cx).map_or(Phase::Idle, |r| r.read(cx).phase().clone());
        let refused = SyncHub::try_global(cx).is_some_and(|h| h.read(cx).state().superseded());
        (refused || phase != Phase::Idle).then_some(phase)
    }

    /// Whether the refused window is dimmed and takes no input: not while
    /// the user has something to finish in it, or reads the diagnostics.
    pub(super) fn restart_covers(&self, cx: &App) -> bool {
        match self.restart_phase(cx) {
            Some(Phase::Updating) => true,
            Some(Phase::Failed(_)) => self.diagnostics.is_none(),
            Some(Phase::Idle | Phase::Held(_)) | None => false,
        }
    }

    pub(super) fn restart(&mut self, cx: &mut Context<Self>) {
        if let Some(relaunch) = Relaunch::try_global(cx) {
            relaunch.update(cx, |r, cx| r.restart(cx));
        }
    }

    fn can_restart(&self, cx: &App) -> bool {
        Relaunch::try_global(cx).is_some_and(|r| r.read(cx).supported())
    }

    /// The Restart Chasm button, with its key when the keymap leaves it
    /// free.
    fn restart_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        chat::ui::button("restart", "Restart Chasm", chat::ui::Tone::Primary, true)
            .debug_selector(|| "restart-app".to_owned())
            .children(
                crate::keymap::restart_shortcut(cx)
                    .map(|key| chat::ui::kbd(key, chat::ui::Cap::OnAccent)),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.restart(cx)))
    }

    /// The banner of a refused window that isn't covered.
    pub(super) fn restart_banner(&self, cx: &Context<Self>) -> AnyElement {
        let message = match self.restart_phase(cx) {
            Some(Phase::Held(why)) => format!(
                "Chasm was updated and restarts once {why}. Until then nothing here reaches \
                 chasmd. Restarting now discards it."
            ),
            _ => "Chasm was updated. Restart to reconnect.".to_owned(),
        };
        strip(style::accent(), message, None, cx)
            .children(self.diagnose_button("diagnose", cx))
            .children(self.can_restart(cx).then(|| self.restart_button(cx)))
            .into_any_element()
    }

    /// Dims the window and says that the app restarts, or what the user is
    /// to do as it couldn't.
    pub(super) fn restart_cover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.restart_covers(cx) {
            // What had the keys has them again.
            if self.restart_focus.is_focused(window) && !self.focus_selected {
                self.focus_selected = true;
                // This frame gave the keys already: the next one does. Asked
                // once, as what holds them may hold them for long.
                cx.defer_in(window, |_, _, cx| cx.notify());
            }
            return None;
        }
        // No key goes to what is under it.
        if !self.restart_focus.is_focused(window) {
            window.focus(&self.restart_focus, cx);
        }
        let phase = self.restart_phase(cx)?;
        let line = |text: SharedString| {
            div()
                .ty(style::ty::UI)
                .text_color(style::muted())
                .child(text)
        };
        let title = |text: &'static str| {
            div()
                .ty(style::ty::TITLE)
                .text_color(style::strong())
                .child(text)
        };
        let keeps = "Agents and shells keep running, and what you typed is kept.";
        let body = match phase {
            Phase::Failed(why) => vec![
                title("Chasm was updated and needs a restart").into_any_element(),
                line(why.into()).into_any_element(),
                line("Agents and shells keep running.".into()).into_any_element(),
                div()
                    .pt(style::space::S6)
                    .flex()
                    .justify_end()
                    .gap(style::space::S8)
                    .children(self.diagnose_button("diagnose", cx))
                    .children(self.can_restart(cx).then(|| self.restart_button(cx)))
                    .into_any_element(),
            ],
            _ => vec![
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S10)
                    .child(chat::ui::spinner(style::icon::I14, style::accent()))
                    .child(title("Updating Chasm…"))
                    .into_any_element(),
                line(keeps.into()).into_any_element(),
            ],
        };
        let focus = self.restart_focus.clone();
        Some(
            crate::sheet::modal_shell(
                crate::sheet::ModalShell {
                    backdrop_id: "restart-cover".into(),
                    panel_id: "restart-panel".into(),
                    key_context: "RestartCover",
                    focus: &focus,
                    width: style::r(420.),
                    align: crate::sheet::ModalAlign::Center,
                    clip: false,
                    stop_panel_click: true,
                    in_place: false,
                },
                window,
                |panel| {
                    panel
                        .p(style::space::S20)
                        .gap(style::space::S8)
                        .children(body)
                        .into_any_element()
                },
            )
            .debug_selector(|| "restart-cover".to_owned())
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests;
