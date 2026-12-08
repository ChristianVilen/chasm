//! The prefix key's mode: arming it, the card listing what the next key
//! does, and running that key's command.

use super::*;

impl Shell {
    pub(super) fn arm_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn prefix_here(&self, cx: &App) -> prefix::Here {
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
    pub(super) fn prefix_card(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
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
    pub(super) fn cancel_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(origin) = self.prefix.disarm() {
            self.give_focus(origin, window, cx);
            cx.notify();
        }
    }

    pub(super) fn give_focus(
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
    pub(super) fn prefix_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    /// Sends a literal ⌃F to what has focus: the terminal's program, or
    /// the editor, where it moves forward a character.
    pub(super) fn send_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
}
