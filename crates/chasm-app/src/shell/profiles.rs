//! What the window does with profiles: it shows one profile's rows at a
//! time, switches between them, and shows another profile's agent or
//! shell by switching to that profile first.

use std::rc::Rc;

use chasm_model::ActionId;
use chasm_protocol::{ActResult, Action, ProjectId};
use gpui::{AppContext as _, Context, Entity, FocusHandle, Subscription, Window, px};

use super::Shell;
use crate::actions::draft::describe;
use crate::prefix::Held;
use crate::sidebar::SidebarModel;
use crate::sidebar::traversal;
use crate::switcher::{self, ButtonState, Switcher, SwitcherEvent};
use crate::titlebar;
use crate::workspace::Selection;

/// The profile switcher, open over the window.
pub(super) struct OpenSwitcher {
    pub view: Entity<Switcher>,
    /// What had the keys before it opened.
    restore: Option<FocusHandle>,
    _events: Subscription,
}

/// An agent or shell of another profile, shown once the window shows
/// that profile.
pub(super) struct PendingJump {
    profile: String,
    selection: Selection,
}

impl Shell {
    /// The rows the sidebar lists: the profile shown's alone, once there
    /// are profiles to tell apart.
    pub(super) fn scoped(&self) -> Rc<SidebarModel> {
        match &self.profile {
            Some(profile) if self.all.multi() => Rc::new(self.all.scoped(profile)),
            _ => Rc::clone(&self.all),
        }
    }

    /// Whether `project` is the profile shown's to show, or isn't known.
    pub(super) fn in_scope(&self, project: &ProjectId) -> bool {
        self.model.scope.is_none()
            || self.model.projects.iter().any(|p| &p.id == project)
            || !self.all.projects.iter().any(|p| &p.id == project)
    }

    /// What the sidebar's profile button shows, if it shows.
    pub(super) fn profile_button(&self) -> Option<ButtonState> {
        ButtonState::of(&self.all, self.profile.as_deref(), self.switcher.is_some())
    }

    /// The profile the window shows, or is on its way to.
    fn target_profile(&self) -> Option<&str> {
        match &self.switching {
            Some((_, profile)) => Some(profile),
            None => self.profile.as_deref(),
        }
    }

    /// Whether a switch is on its way: the profile shown takes no new
    /// selection meanwhile, which chasmd would apply to the next one's.
    pub(super) fn switch_pending(&self) -> bool {
        self.target_profile() != self.profile.as_deref()
    }

    /// Opens the profile switcher under its button, or closes it. Not over
    /// a sheet, the chooser, the popup or a rename, which have the keys.
    pub(super) fn toggle_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.switcher.take() {
            self.restore_after_switcher(open.restore);
            cx.notify();
            return;
        }
        if self.sheet.is_some()
            || self.chooser.is_some()
            || self.popup.is_some()
            || self.renaming.is_some()
        {
            return;
        }
        let Some(active) = self
            .target_profile()
            .map(str::to_owned)
            .filter(|_| self.all.multi())
        else {
            return self.hint("There is only one profile.", cx);
        };
        self.cancel_prefix(window, cx);
        self.menu = None;
        self.close_processes(cx);
        self.refocus = None;
        let restore = window.focused(cx);
        let left = px(if self.fullscreen {
            titlebar::PLAIN_INSET
        } else {
            titlebar::LIGHTS_INSET
        });
        let entries = switcher::entries(&self.all);
        let view = cx.new(|cx| Switcher::new(entries, &active, left, window, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &SwitcherEvent, window, cx| {
                let Some(open) = this.switcher.take() else {
                    return;
                };
                // The key that ended it is still down: its repeats aren't for
                // what gets focus next.
                let (SwitcherEvent::Chose(_, key) | SwitcherEvent::Dismissed(key)) = event;
                if let Some(key) = key {
                    this.prefix.held = Some(Held::new(key, window.modifiers()));
                }
                match event {
                    SwitcherEvent::Chose(profile, _)
                        if this.target_profile() != Some(profile.as_str()) =>
                    {
                        this.pending_jump = None;
                        this.switch_profile(profile, cx);
                        this.focus_selected = true;
                    }
                    SwitcherEvent::Chose(..) | SwitcherEvent::Dismissed(_) => {
                        this.restore_after_switcher(open.restore)
                    }
                }
                cx.notify();
            },
        );
        self.switcher = Some(OpenSwitcher {
            view,
            restore,
            _events: events,
        });
        cx.notify();
    }

    fn restore_after_switcher(&mut self, restore: Option<FocusHandle>) {
        match restore {
            Some(handle) => self.refocus = Some(handle),
            None => self.focus_selected = true,
        }
    }

    /// Asks chasmd to show `profile`'s rows, the folds and text size of
    /// the profile shown stored first; `false` if none is asked for.
    pub(super) fn switch_profile(&mut self, profile: &str, cx: &mut Context<Self>) -> bool {
        if !self.all.multi()
            || self.target_profile() == Some(profile)
            || self.all.profile(profile).is_none()
        {
            return false;
        }
        if !self.hub.read(cx).state().can_act() {
            self.hint("chasmd isn't connected; the profile can't change now.", cx);
            return false;
        }
        // Stored even while an earlier store is on its way: the next
        // profile's replace them once it shows.
        if self.ui_dirty {
            self.ui_sent = None;
        }
        self.save_ui_state(cx);
        // A selection on its way is the profile shown's, not the next one's.
        self.ops.supersede_selections();
        let action = Action::SetActiveProfile {
            profile: profile.to_owned(),
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.switching = Some((id, profile.to_owned()));
        true
    }

    /// Whether `id` is the `SetActiveProfile` on its way.
    pub(super) fn is_switch(&self, id: ActionId) -> bool {
        self.switching.as_ref().is_some_and(|(s, _)| *s == id)
    }

    /// chasmd answered the `SetActiveProfile` on its way.
    pub(super) fn switched(&mut self, result: &ActResult, cx: &mut Context<Self>) {
        self.switching = None;
        if let ActResult::Rejected { reason } = result {
            self.pending_jump = None;
            traversal::refused(&mut self.traversal);
            self.notice = Some(format!("Couldn't switch profile: {}", describe(reason)));
            cx.notify();
        }
    }

    /// Shows `selection` once its profile shows, if it is another
    /// profile's; `false` if it is the profile shown's.
    pub(super) fn jump_elsewhere(&mut self, selection: Selection, cx: &mut Context<Self>) -> bool {
        self.pending_jump = None;
        if self.model.scope.is_none() {
            return false;
        }
        let Some(profile) = self.all.profile_of(selection) else {
            return false;
        };
        if self.profile.as_deref() == Some(profile) && !self.switch_pending() {
            return false;
        }
        let profile = profile.to_owned();
        self.traversal = None;
        // Back to the profile shown, a switch away on its way, is a switch
        // too: its `Workspace` comes after the other's.
        if self.switch_profile(&profile, cx) {
            self.pending_jump = Some(PendingJump { profile, selection });
        }
        true
    }

    /// Shows the agent or shell waiting for its profile, once that shows.
    /// ⌃F Space's cursor stays, as the jump may be its step.
    pub(super) fn run_pending_jump(&mut self, cx: &mut Context<Self>) {
        if (self.pending_jump.as_ref()).is_none_or(|j| self.profile.as_ref() != Some(&j.profile)) {
            return;
        }
        if self.switch_pending() {
            return;
        }
        let Some(jump) = self.pending_jump.take() else {
            return;
        };
        // What went or settled meanwhile isn't shown.
        let there = match jump.selection {
            Selection::Agent(id) => self.model.agent(id).is_some_and(|a| !a.settled()),
            Selection::Terminal(id) => self.model.shell(id).is_some(),
        };
        if !there {
            return self.hint("That agent or shell is gone", cx);
        }
        let cursor = self.traversal.take();
        self.show(jump.selection, cx);
        self.traversal = cursor;
    }

    /// The window shows another profile: what showed of the last one goes.
    pub(super) fn left_profile(&mut self, cx: &mut Context<Self>) {
        self.loose = None;
        self.loose_after.clear();
        self.showing = None;
        self.menu = None;
        self.switcher = None;
        self.chooser = None;
        self.refocus = None;
        self.restore = None;
        self.notice = None;
        self.pending_insert = None;
        // chasmd's switch, from elsewhere too: the last profile's
        // selections on their way aren't this one's.
        self.ops.supersede_selections();
        self.hide_popup(cx);
        self.close_processes(cx);
        self.close_history(cx);
        self.commit_rename(cx);
        self.focus_selected = true;
    }

    /// Brings the open switcher's counts up to date, or closes it once
    /// there aren't two profiles.
    pub(super) fn refresh_switcher(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.switcher else {
            return;
        };
        if !self.all.multi() {
            let open = self.switcher.take();
            self.restore_after_switcher(open.and_then(|o| o.restore));
            return;
        }
        let entries = switcher::entries(&self.all);
        open.view
            .update(cx, |view, cx| view.set_entries(entries, cx));
    }
}
