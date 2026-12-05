//! What the window does for a notification banner: open its agent.

use chasm_model::SessionId;
use gpui::{Context, Window};

use super::Shell;
use crate::workspace::Selection;

impl Shell {
    /// Opens a clicked banner's agent as a click on its sidebar line does,
    /// or says why it can't. The popup, the chooser, a menu and an armed
    /// prefix, which a sidebar click couldn't get past, go first; a sheet
    /// being filled in stays.
    pub(crate) fn open_from_banner(
        &mut self,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_prefix(window, cx);
        self.menu = None;
        if self.chooser.take().is_some() {
            self.focus_selected = true;
        }
        self.hide_popup(cx);
        match self.model.agent(session) {
            None => self.hint("That agent is gone", cx),
            Some(agent) if agent.settled() => self.hint("That agent is settled", cx),
            Some(_) => self.show(Selection::Agent(session), cx),
        }
    }

    /// Says `text` for a moment.
    pub(crate) fn say(&mut self, text: &'static str, cx: &mut Context<Self>) {
        self.hint(text, cx);
    }
}
