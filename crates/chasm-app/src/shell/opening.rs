//! Terminals that were asked for and aren't on screen yet: a server takes a
//! while to open one, and what is typed meanwhile is for it. Its pane is
//! there from the start, off screen, and has the keys. Once chasmd names the
//! terminal the pane attaches to it, and takes its place in the tab with the
//! focus it had all along.

use super::*;
use crate::workspace::OpensId;

/// A terminal asked for that isn't on screen yet.
pub(super) struct Opening {
    id: OpensId,
    worktree: WorktreeRef,
    /// Made by the first frame, which comes before the next key.
    pane: Option<Entity<TerminalPane>>,
    /// Which it is, once chasmd said so.
    terminal: Option<TerminalId>,
    keys: Keys,
    /// It couldn't be opened; the pane only keeps the keys from going
    /// elsewhere.
    refused: bool,
}

/// Whether a terminal on its way has the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    /// Its worktree isn't the one shown.
    Unseen,
    /// The next frame gives them to it.
    Wanted,
    Held,
    /// The user went elsewhere.
    LetGo,
}

impl Shell {
    /// Notes the terminal `action` opens in view, if it does, whose name it
    /// returns. Any other action that changes what is shown takes the keys
    /// from the one on its way.
    pub(super) fn opens_terminal(
        &mut self,
        action: &LayoutAction,
        cx: &mut Context<Self>,
    ) -> Option<OpensId> {
        if !workspace::changes_selection(action) {
            return None;
        }
        let LayoutAction::Place {
            target,
            resource: PlaceResource::Shell { .. } | PlaceResource::Command { .. },
            ..
        } = action
        else {
            // Selecting its worktree brings it into view.
            let shows = |o: &Opening| matches!(action, LayoutAction::SelectWorktree { worktree, .. } if o.worktree == *worktree);
            match self.opening_terminals.last_mut() {
                Some(last) if shows(last) => {
                    if last.keys == Keys::Unseen {
                        last.keys = Keys::Wanted;
                    }
                }
                _ => self.stop_typing_ahead(),
            }
            return None;
        };
        self.stop_typing_ahead();
        self.last_opening += 1;
        let id = OpensId(self.last_opening);
        let worktree = target.worktree.clone();
        let shown = self.loose.is_none() && self.worktree.as_ref() == Some(&worktree);
        self.opening_terminals.push(Opening {
            id,
            worktree,
            pane: None,
            terminal: None,
            keys: Keys::Unseen,
            refused: false,
        });
        if shown {
            self.type_in_newest(cx);
        }
        cx.notify();
        Some(id)
    }

    /// Gives the keys to the terminal just asked for, which the user is to
    /// see.
    pub(super) fn type_in_newest(&mut self, cx: &mut Context<Self>) {
        if let Some(last) = self.opening_terminals.last_mut()
            && last.keys == Keys::Unseen
        {
            last.keys = Keys::Wanted;
        }
        if self.typing_ahead() {
            self.uncover_panes(cx);
            cx.notify();
        }
    }

    /// The user went elsewhere: the terminals on their way keep what was
    /// typed, and take no more.
    pub(super) fn stop_typing_ahead(&mut self) {
        self.opening_terminals.retain(|o| !o.refused);
        for opening in &mut self.opening_terminals {
            if matches!(opening.keys, Keys::Wanted | Keys::Held) {
                opening.keys = Keys::LetGo;
            }
        }
    }

    /// Whether a terminal on its way has the keys, or is about to.
    pub(super) fn typing_ahead(&self) -> bool {
        (self.opening_terminals.last()).is_some_and(|o| matches!(o.keys, Keys::Wanted | Keys::Held))
    }

    /// Whether terminal `id`, which shows, is one asked for here, or may be:
    /// its layout comes just before chasmd says which it is.
    pub(super) fn may_be_opening(&self, id: TerminalId) -> bool {
        let shown = self.tab.as_ref().map(|tab| &tab.worktree);
        (self.opening_terminals.iter().filter(|o| !o.refused)).any(|o| match o.terminal {
            Some(terminal) => terminal == id,
            None => Some(&o.worktree) == shown,
        })
    }

    pub(super) fn opening_panes(&self) -> impl Iterator<Item = &Entity<TerminalPane>> {
        self.opening_terminals
            .iter()
            .filter_map(|o| o.pane.as_ref())
    }

    pub(super) fn terminal_opened(&mut self, id: OpensId, terminal: TerminalId) {
        if let Some(opening) = self.opening_terminals.iter_mut().find(|o| o.id == id) {
            opening.terminal = Some(terminal);
        }
    }

    pub(super) fn terminal_refused(&mut self, id: OpensId, cx: &mut Context<Self>) {
        if let Some(opening) = self.opening_terminals.iter_mut().find(|o| o.id == id) {
            opening.refuse(cx);
        }
    }

    /// Has `pane`, of a terminal that couldn't be opened, keep the keys it
    /// has until the user goes elsewhere, and do nothing with them.
    pub(super) fn keep_keys_from(&mut self, pane: Entity<TerminalPane>, cx: &mut Context<Self>) {
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        self.stop_typing_ahead();
        self.last_opening += 1;
        let mut opening = Opening {
            id: OpensId(self.last_opening),
            worktree,
            pane: Some(pane),
            terminal: None,
            keys: Keys::Held,
            refused: false,
        };
        opening.refuse(cx);
        self.opening_terminals.push(opening);
    }

    /// A pane for a terminal that is on its way. `None` for a server that
    /// has been removed or disconnected.
    pub(super) fn awaiting_pane(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalPane>> {
        use chasm_terminal_view::TerminalEndpoint;
        let endpoint = match self.host.id() {
            HostId::Local => TerminalEndpoint::local(self.paths.clone()),
            HostId::Remote(server) => {
                let registry = HostRegistry::try_global(cx)?;
                let config = registry.read(cx).remote_terminal_config(server, cx)?;
                TerminalEndpoint::remote(config).ok()?
            }
        };
        Some(cx.new(|cx| TerminalPane::awaiting(endpoint, window, cx)))
    }

    /// The pane with what was typed for shell `id` while it waited for its
    /// worktree's files, if anything was.
    pub(super) fn typed_pane(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalPane>> {
        let text = self.typed.remove(&id)?;
        let pane = self.awaiting_pane(window, cx)?;
        pane.update(cx, |pane, cx| {
            pane.set_offstage(false, cx);
            pane.type_text(&text, cx);
        });
        Some(pane)
    }

    /// Attaches the terminals on their way that run now, puts those in view
    /// on screen, and gives the keys to the newest.
    pub(super) fn settle_opening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.opening_terminals.is_empty() {
            return;
        }
        if self.panes_covered() {
            self.stop_typing_ahead();
        }
        let visible = self.visible_terminals();
        for mut opening in std::mem::take(&mut self.opening_terminals) {
            if opening.pane.is_none() {
                opening.pane = self.awaiting_pane(window, cx);
            }
            if !self.settle_one(&mut opening, &visible, window, cx) {
                self.opening_terminals.push(opening);
            }
        }
        if self.holds_focus() || !self.active_host {
            return;
        }
        let parked = window.focused(cx).is_none_or(|f| f == self.focus);
        let Some(last) = self.opening_terminals.last_mut() else {
            return;
        };
        let handle = last.pane.as_ref().map(|pane| pane.focus_handle(cx));
        // Without a pane the window's own handle takes them, and no other.
        let handle = handle.unwrap_or_else(|| self.focus.clone());
        let focused = handle.is_focused(window);
        match last.keys {
            Keys::Wanted => {}
            Keys::Held if !focused && (parked || self.focus_selected) => {}
            // The user clicked elsewhere.
            Keys::Held if !focused => return self.stop_typing_ahead(),
            Keys::Held => {
                self.focus_selected = false;
                return;
            }
            Keys::Unseen | Keys::LetGo => return,
        }
        last.keys = Keys::Held;
        self.focus_selected = false;
        window.focus(&handle, cx);
    }

    /// Brings one terminal on its way up to date; true once it needs no
    /// more of that.
    fn settle_one(
        &mut self,
        opening: &mut Opening,
        visible: &[TerminalId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if opening.refused {
            return !matches!(opening.keys, Keys::Wanted | Keys::Held);
        }
        let Some(id) = opening.terminal else {
            return false;
        };
        let pane = opening.pane.clone();
        let focused = (pane.as_ref()).is_some_and(|p| p.focus_handle(cx).is_focused(window));
        let shows = visible.contains(&id);
        let used = |pane: &Entity<TerminalPane>| shows || focused || pane.read(cx).has_ahead();
        let Some(pane) = pane.filter(used) else {
            // Its tab opens a view as any other's does.
            cx.defer_in(window, |_, _, cx| cx.notify());
            return true;
        };
        let selected = self.selected() == Some(Selection::Terminal(id));
        if !self.terminals.contains_key(&id) {
            let row = self.all.shell(id).map(|row| (row.run, &row.lifecycle));
            match row {
                Some((run, TerminalLifecycle::Running {})) => {
                    self.mount(id, run, false, Some(pane.clone()), window, cx);
                }
                // It starts once its worktree has its files: its own pane
                // shows what is typed until then.
                Some((_, TerminalLifecycle::Waiting {})) if selected || !focused => {
                    self.typed.insert(id, pane.read(cx).text_ahead());
                    self.focus_selected |= focused;
                    return true;
                }
                // The Index says when it runs.
                Some((_, TerminalLifecycle::Waiting {} | TerminalLifecycle::Starting {})) => {
                    return false;
                }
                None if !self.index_current(cx) => return false,
                Some(_) | None => {
                    opening.refuse(cx);
                    return false;
                }
            }
        }
        if !self.terminals.contains_key(&id) {
            return false;
        }
        // Off screen it keeps the keys it has until its tab shows.
        if shows || !focused {
            pane.update(cx, |pane, cx| pane.set_offstage(false, cx));
            self.focus_selected |= focused && selected;
            return true;
        }
        false
    }
}

impl Opening {
    fn refuse(&mut self, cx: &mut App) {
        self.refused = true;
        if let Some(pane) = &self.pane {
            pane.update(cx, |pane, cx| pane.refuse(cx));
        }
    }
}
