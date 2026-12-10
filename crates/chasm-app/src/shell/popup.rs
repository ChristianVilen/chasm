//! The shell popup: toggling it over the selected worktree, keeping it in
//! step with its terminal and drawing it.

use super::*;

impl Shell {
    /// Shows the selected worktree's popup shell, starting one if it has
    /// none, or hides the popup.
    pub(super) fn toggle_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        if self.popup.is_some() {
            self.hide_popup(cx);
            return;
        }
        // A sheet or the chooser keeps the keys until it is done.
        if self.keys_taken() {
            return;
        }
        let Some(worktree) = self.selected_worktree() else {
            self.notice = Some(Notice::Failed(
                "A popup shell opens in a worktree, and this selection has none.".into(),
            ));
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
                    self.notice = Some(Notice::Failed(
                        "A new popup shell waits until chasmd is back.".to_owned(),
                    ));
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
    pub(super) fn hide_popup(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn popup_live(&self, row: &ShellRow, cx: &App) -> bool {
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
    pub(super) fn reconcile_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    self.notice = Some(Notice::Failed(notice));
                    return;
                }
                Some((
                    _,
                    _,
                    TerminalLifecycle::Exited { .. } | TerminalLifecycle::Failed { .. },
                )) => {
                    self.hide_popup(cx);
                    self.notice = Some(Notice::Failed(
                        "The popup shell ended as it started.".to_owned(),
                    ));
                    return;
                }
                // chasmd answered, and the current Index has no run for it:
                // it ended, or was closed, before it ran.
                None if !self.ensuring.contains_key(&popup.worktree) && self.index_current(cx) => {
                    self.hide_popup(cx);
                    self.notice = Some(Notice::Failed(
                        "The popup shell ended as it started.".to_owned(),
                    ));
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

    pub(super) fn popup_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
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
            "Close".to_owned()
        } else {
            match self.keymap.shortcut(prefix::Cmd::TogglePopup) {
                Some(key) => format!("Hide, the shell keeps running ({key})"),
                None => "Hide, the shell keeps running".to_owned(),
            }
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
                    .child(SharedString::from(crate::paths::tilde(&path))),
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
}
