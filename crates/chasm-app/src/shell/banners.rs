//! What the window does for a notification banner: open its agent or
//! shell.

use gpui::{Context, Window};

use super::Shell;
use crate::workspace::Selection;

impl Shell {
    /// Opens a clicked banner's agent or shell as a click on its sidebar
    /// line does, or says why it can't. The popup, the chooser, a menu and an armed
    /// prefix, which a sidebar click couldn't get past, go first; a sheet
    /// being filled in stays.
    pub(crate) fn open_from_banner(
        &mut self,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_prefix(window, cx);
        self.menu = None;
        if self.chooser.take().is_some() | self.switcher.take().is_some() {
            self.focus_selected = true;
        }
        if let Selection::Terminal(id) = target
            && let Some(popup) = self.all.popups.iter().find(|p| p.id == id)
        {
            let worktree = popup.worktree.clone();
            if self.popup.as_ref().is_some_and(|p| p.worktree == worktree) {
                return;
            }
            self.hide_popup(cx);
            if self.selected_worktree().as_ref() == Some(&worktree) {
                self.toggle_popup(window, cx);
            } else {
                self.hint("That shell is another worktree's popup", cx);
            }
            return;
        }
        self.hide_popup(cx);
        match target {
            // Every profile's: another's shows once its profile does.
            Selection::Agent(session) => match self.all.agent(session) {
                None => self.hint("That agent is gone", cx),
                Some(agent) if agent.archived() => self.hint("That agent is archived", cx),
                Some(_) => self.show(target, cx),
            },
            Selection::Terminal(id) => match self.all.shell(id) {
                None => self.hint("That shell is gone", cx),
                Some(_) => self.show(target, cx),
            },
        }
    }

    /// Says `text` for a moment.
    pub(crate) fn say(&mut self, text: &'static str, cx: &mut Context<Self>) {
        self.hint(text, cx);
    }
}
