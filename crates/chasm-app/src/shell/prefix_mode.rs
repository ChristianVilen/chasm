//! The prefix key's mode: arming it, the card listing what the next key
//! does, and running that key's command.

use super::*;
use crate::keymap::{Leader, Step};
use chasm_ui::float::Floats as _;
use gpui::Keystroke;

impl Shell {
    pub(super) fn arm_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefix_blocked() {
            return;
        }
        self.prefix.arm(window.focused(cx));
        self.armed_over = self.leaf_in_view();
        window.focus(&self.prefix.focus, cx);
        cx.notify();
    }

    /// Where the armed prefix's keys act, for its card.
    pub(super) fn prefix_here(&self, cx: &App) -> prefix::Here {
        let zooms = self.blocked(prefix::Cmd::ToggleZoom, cx).is_none();
        if self.panes_covered() {
            return prefix::Here {
                zooms,
                ..prefix::Here::default()
            };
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
        if let Some(loose) = self.loose.and(self.leaf_in_view()) {
            let title = match loose {
                Selection::Automation { .. } => Some("this automation".to_owned()),
                _ => title(loose.binding().as_ref()),
            };
            return prefix::Here {
                title,
                panes: 1,
                window: None,
                closes: loose.terminal().is_some(),
                zooms,
            };
        }
        let Some(tab) = &self.tab else {
            return prefix::Here {
                zooms,
                ..prefix::Here::default()
            };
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
            zooms,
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
        let terminal = self.prefix.origin().is_some_and(|origin| {
            self.terminals
                .values()
                .any(|m| &m.pane.focus_handle(cx) == origin)
        });
        let keymap = self.keymap.for_hints(terminal);
        let popups = self.interaction.popups.clone();
        let here = self.prefix_here(cx);
        let keys = self.prefix.viewing_keys();
        let scroll = self.prefix.card_scroll.clone();
        let cancel = cx.listener(|this, _: &MouseDownEvent, window, cx| {
            this.cancel_prefix(window, cx);
        });
        let place = move |_, window: &mut Window, cx: &mut App| {
            let rem = window.rem_size();
            let content = titlebar::content_bounds(window);
            let (left, width) = main.get().map_or(
                (content.left() + sidebar, content.size.width - sidebar),
                |e| (e.left(), e.size.width),
            );
            // Under the tab strip and banners, else clear of the title bar.
            let top = main.get().map_or(px(0.), |e| e.top());
            let margin = style::r(12.).to_pixels(rem);
            let gap = style::r(8.).to_pixels(rem);
            let (left, width) = (left + margin, (width - margin * 2.).max(px(0.)));
            let top = if top > px(0.) {
                top
            } else {
                content.top() + px(titlebar::ROW_HEIGHT)
            } + gap;
            let mut bottom = content.bottom() - style::height::H26.to_pixels(rem);
            for composer in composers.iter().filter_map(|c| c.get()) {
                if composer.left() < left + width && composer.right() > left {
                    bottom = bottom.min(composer.top());
                }
            }
            // As wide as its columns need, centred in the room it has.
            let (card_width, columns) = prefix::card_size(width, rem);
            let (left, width) = (left + (width - card_width) / 2., card_width);
            let mut card = if keys {
                prefix::keys_card(&keymap, &popups, &here, columns, &scroll, cx)
            } else {
                prefix::card(&keymap, &popups, &here, columns, &scroll, cx)
            }
            .w(width)
            .max_h((bottom - gap - top).max(px(0.)))
            .occlude()
            .floats()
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

    /// Opens the list of every key, or closes it: it takes the keyboard
    /// as the armed prefix does, until Esc, its own key or a click.
    pub(super) fn toggle_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefix.viewing_keys() {
            return self.cancel_prefix(window, cx);
        }
        if self.prefix_blocked() {
            return;
        }
        self.prefix.open_keys(window.focused(cx));
        self.armed_over = self.leaf_in_view();
        window.focus(&self.prefix.focus, cx);
        cx.notify();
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
    /// was armed; a sequence's first key waits for the one after it; any
    /// other key only disarms it. None is typed.
    pub(super) fn prefix_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        // The list of every key takes no key but the ones that close it.
        if self.prefix.viewing_keys() {
            let key = &event.keystroke;
            let closes = key.key == "escape"
                || self.keymap.direct_command(key) == Some(prefix::Cmd::ShowKeys);
            if closes && !event.is_held {
                self.cancel_prefix(window, cx);
            }
            return;
        }
        let leader = self.prefix.leader().cloned();
        if let Some(leader) = leader.as_ref().filter(|l| l.sticky) {
            return self.sticky_key(leader, event, window, cx);
        }
        if event.is_held {
            return;
        }
        // `?` shows every key and leaves the prefix armed for one.
        if self.prefix.is_armed()
            && leader.is_none()
            && self.popup.is_none()
            && prefix::asks_for_card(&self.keymap, &event.keystroke)
        {
            self.prefix.show_card();
            cx.notify();
            return;
        }
        let step = self.keymap.step(leader.as_ref(), &event.keystroke);
        // A sequence's first key waits for the next, but not over a popup,
        // where only the popup's own keys work.
        if let Step::Leader(next) = &step
            && self.prefix.is_armed()
            && self.popup.is_none()
        {
            match self.leader_blocked(next, window, cx) {
                Some(why) => {
                    self.cancel_prefix(window, cx);
                    self.hint(why, cx);
                }
                None => {
                    self.prefix.lead(next.clone());
                    cx.notify();
                }
            }
            return;
        }
        let command = match step {
            Step::Run(cmd) => Some(cmd),
            _ => None,
        };
        let Some(origin) = self.prefix.disarm() else {
            return;
        };
        self.prefix.held = Some(Held::new(&event.keystroke.key, window.modifiers()));
        // NextAttention walks the active profile even if the selection
        // moved after the prefix was armed.
        if command.is_some_and(|c| c != prefix::Cmd::NextAttention)
            && self.armed_over != self.leaf_in_view()
        {
            return self.selection_moved(window, cx);
        }
        self.give_focus(origin, window, cx);
        match command {
            // Its own key passes on where it can't act; run from here it
            // says why, or waits for the page to show.
            Some(cmd @ (prefix::Cmd::AnnotatePage | prefix::Cmd::TerminalSendToChat)) => {
                self.run(cmd, window, cx)
            }
            Some(command) => window.dispatch_action(Box::new(Run(command)), cx),
            None => {}
        }
        cx.notify();
    }

    /// A key while a sequence's first key that stays on is down, as `r`
    /// resizing: a key after it runs its command, held ones again and
    /// again, and the prefix stays armed with focus on it; a fresh other
    /// key only disarms it.
    fn sticky_key(
        &mut self,
        leader: &Leader,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.keymap.step(Some(leader), &event.keystroke) {
            Step::Run(cmd) => {
                if self.armed_over != self.leaf_in_view() {
                    self.prefix.disarm();
                    return self.selection_moved(window, cx);
                }
                // A pane at the edge has nothing to swap with: the key
                // does nothing and the mode stays on.
                if self.key_blocked(cmd, window, cx).is_none() {
                    self.run(cmd, window, cx);
                }
                cx.notify();
            }
            // The first key, held down, repeats.
            _ if event.is_held => {}
            _ => {
                let Some(origin) = self.prefix.disarm() else {
                    return;
                };
                self.prefix.held = Some(Held::new(&event.keystroke.key, window.modifiers()));
                self.give_focus(origin, window, cx);
                cx.notify();
            }
        }
    }

    /// Why `cmd` can't run from where the prefix was armed: in the changes
    /// panel, the resize keys need no second pane.
    fn key_blocked(&self, cmd: prefix::Cmd, window: &Window, cx: &App) -> Option<SharedString> {
        match self.resizes_changes(cmd, window, cx) {
            true => None,
            false => self.blocked(cmd, cx),
        }
    }

    /// Why no key after `leader` can do anything here, as when there is
    /// one pane to resize; `None` if one can.
    fn leader_blocked(&self, leader: &Leader, window: &Window, cx: &App) -> Option<SharedString> {
        let mut why = None;
        for (_, cmd) in self.keymap.keys_after(leader) {
            let text = self.key_blocked(cmd, window, cx)?;
            why.get_or_insert(text);
        }
        why
    }

    /// Says that the selection moved after the prefix was armed, so its
    /// key did nothing, and gives the selection focus.
    fn selection_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_selected = true;
        window.focus(&self.focus, cx);
        let prefix = crate::keymap::prefix_label(&self.keymap);
        self.hint(
            format!("The selection changed after {prefix}, so the key did nothing."),
            cx,
        );
    }

    /// Sends the prefix key itself to what has focus: the terminal's
    /// program, or the editor, where ⌃F moves forward a character.
    pub(super) fn send_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(keystroke)) = (self.keymap.prefix_key.as_deref())
            .map(|key| Keystroke::parse_with_os(key, crate::keymap::KEY_OS))
        else {
            return;
        };
        let focused = window.focused(cx);
        let pane = self
            .terminals
            .values()
            .map(|m| &m.pane)
            .chain(self.opening_panes())
            .chain(self.popup.as_ref().and_then(|p| p.pane.as_ref()))
            .find(|pane| Some(pane.focus_handle(cx)) == focused)
            .cloned();
        let Some(pane) = pane else {
            if let Some(action) = chasm_editor::action_for(&keystroke) {
                window.dispatch_action(action, cx);
            }
            return;
        };
        // The release reaches only programs that asked for releases.
        let Some(events) = chasm_terminal_view::key_events(&keystroke) else {
            return;
        };
        pane.update(cx, |pane, cx| {
            for event in events {
                pane.send_input(event, cx);
            }
        });
    }
}
