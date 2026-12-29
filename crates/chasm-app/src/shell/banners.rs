//! What the window does for a notification banner: open its agent, shell
//! or automation's run.

use gpui::{Context, Window};

use super::{PopupOf, Shell};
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
            && let Some(of) = self.popup_of(id)
        {
            if self.popup.as_ref().is_some_and(|p| p.of == of) {
                return;
            }
            self.hide_popup(cx);
            match &of {
                PopupOf::Worktree(w) if self.selected_worktree().as_ref() != Some(w) => {
                    self.hint("That shell is another worktree's popup", cx);
                }
                PopupOf::Global(profile) if *profile != self.profile => {
                    self.hint("That shell is another profile's popup", cx);
                }
                _ => {
                    self.commit_rename(cx);
                    if !self.keys_taken() {
                        self.show_popup(of, window, cx);
                    }
                }
            }
            return;
        }
        self.hide_popup(cx);
        match target {
            Selection::Automation { id, .. } if self.all.automation(id).is_none() => {
                self.hint("That automation is gone", cx)
            }
            Selection::Automation { .. } => self.show(target, cx),
            // Every profile's: another's shows once its profile does.
            Selection::Agent(session) => match self.all.agent(session) {
                None => self.hint("That agent is gone", cx),
                Some(agent) if agent.archived() => self.hint("That agent is archived", cx),
                Some(_) => {
                    self.allow_mark_seen_for(session, cx);
                    self.show(target, cx)
                }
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

    /// Says `text` in a toast without an action.
    pub(crate) fn toast_banners(&mut self, text: &'static str, cx: &mut Context<Self>) {
        self.toast(text, None, cx);
    }

    /// Says macOS refuses banners, with a button to System Settings.
    pub(crate) fn say_banners_denied(&mut self, cx: &mut Context<Self>) {
        self.toast(
            "Banners are off in System Settings > Notifications.",
            Some(super::toasts::ToastAction::SystemNotifications),
            cx,
        );
    }
}
