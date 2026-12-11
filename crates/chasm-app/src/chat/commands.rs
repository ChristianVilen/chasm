//! What the window's session commands ask of the chat that shows the
//! session: its latest reply to fork from, its latest prompt to edit from,
//! stopping its turn, focusing its composer and opening the composer's
//! menus. Each says why it can't, in a sentence a palette row shows.

use chasm_model::{ItemBody, ItemId, ItemStatus, ScopeId};
use gpui::{App, Context, Focusable as _, Window};

use super::composer::Turn;
use super::settings::Setting;
use super::{ChatView, Mode, model};
use crate::rewind::Prompt;

/// A menu of the composer's foot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerMenu {
    Model,
    Mode,
    Effort,
    /// The agent a session that hasn't started will run.
    Agent,
}

const NOT_ACTIVE: &str = "The session's chat isn't the one taking input.";

impl ChatView {
    /// Why the chat can't act for a command; `None` if it can. The
    /// selected chat can, though an overlay such as the palette has input
    /// while it is asked: the host makes it active before running one.
    fn inactive(&self, cx: &App) -> Option<&'static str> {
        if self.mode == Mode::ReadOnly {
            return Some(NOT_ACTIVE);
        }
        (!self.hub.read(cx).state().can_act()).then_some("chasmd isn't connected.")
    }

    /// The latest reply of the main conversation that a fork can start
    /// from, as its "Fork from here" offers.
    pub fn fork_point(&self, cx: &App) -> Result<ItemId, &'static str> {
        if let Some(why) = self.inactive(cx) {
            return Err(why);
        }
        if self.forking.is_some() {
            return Err("A fork of this session is on its way.");
        }
        let view = self.view(self.hub.read(cx), &ScopeId::Main {});
        (view.into_iter().flat_map(|v| v.rows.values().rev()))
            .find(|r| {
                matches!(
                    &r.item.body,
                    ItemBody::AssistantText {
                        resume_at: Some(_),
                        ..
                    }
                ) && !model::is_blank(r)
            })
            .map(|r| r.item.id.clone())
            .ok_or("No reply of this session can be forked from.")
    }

    fn rewind_eligible(&self, cx: &App) -> Result<(), &'static str> {
        if let Some(why) = self.inactive(cx) {
            return Err(why);
        }
        if self.is_side_chat() {
            return Err("A side chat can't be rewound.");
        }
        if matches!(
            self.status,
            Some(model::Status::Working { .. } | model::Status::Waiting)
        ) {
            return Err("Available when the agent is idle.");
        }
        Ok(())
    }

    /// Why the session can't be rewound now; `None` if it can.
    pub fn rewind_blocked(&self, cx: &App) -> Option<&'static str> {
        if let Err(why) = self.rewind_eligible(cx) {
            return Some(why);
        }
        let view = self.view(self.hub.read(cx), &ScopeId::Main {});
        let any = (view.into_iter().flat_map(|v| v.rows.values().rev())).any(is_rewindable);
        (!any).then_some("No prompt of this session can be edited from.")
    }

    /// The latest prompt of the main conversation that the session can be
    /// rewound to before, as its "Edit from here" offers.
    pub fn rewind_point(&self, cx: &App) -> Result<ItemId, &'static str> {
        self.rewind_eligible(cx)?;
        let view = self.view(self.hub.read(cx), &ScopeId::Main {});
        (view.into_iter().flat_map(|v| v.rows.values().rev()))
            .find(|r| is_rewindable(r))
            .map(|r| r.item.id.clone())
            .ok_or("No prompt of this session can be edited from.")
    }

    /// The prompts of the main conversation that the session can be
    /// rewound to before, oldest first; never none.
    pub fn rewind_prompts(&self, cx: &App) -> Result<Vec<Prompt>, &'static str> {
        self.rewind_eligible(cx)?;
        let view = self.view(self.hub.read(cx), &ScopeId::Main {});
        let prompts: Vec<Prompt> = (view.into_iter().flat_map(|v| v.rows.values()))
            .filter(|r| r.item.status == ItemStatus::Complete)
            .filter_map(|r| match &r.item.body {
                ItemBody::UserMessage {
                    text,
                    action: Some(_),
                    attachments,
                    ..
                } => Some(Prompt::from_message(
                    r.item.id.clone(),
                    text,
                    attachments.len(),
                    r.item.at_ms,
                )),
                _ => None,
            })
            .collect();
        if prompts.is_empty() {
            return Err("No prompt of this session can be edited from.");
        }
        Ok(prompts)
    }

    /// Why the turn can't be stopped, as the composer's Stop does it.
    pub fn stop_blocked(&self, cx: &App) -> Option<&'static str> {
        self.inactive(cx).or_else(|| {
            Turn::of(self.live_snapshot(cx).as_deref())
                .running
                .is_none()
                .then_some("No turn is running.")
        })
    }

    /// Stops the running turn, as the composer's Stop does.
    pub fn stop_turn(&mut self, cx: &mut Context<Self>) {
        self.interrupt(cx);
    }

    /// Gives the composer focus.
    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Why `menu` can't open now.
    pub fn menu_blocked(&self, menu: ComposerMenu, cx: &App) -> Option<&'static str> {
        if let Some(why) = self.inactive(cx) {
            return Some(why);
        }
        let open = match menu {
            ComposerMenu::Model => self.model_view(cx).is_some_and(|(_, choosable)| choosable),
            ComposerMenu::Agent => self.agents_choosable(cx),
            ComposerMenu::Mode => {
                self.mode_state(cx).is_some()
                    && self
                        .facts
                        .as_ref()
                        .is_some_and(|f| !f.harness.modes().is_empty())
            }
            ComposerMenu::Effort => {
                self.effort_text(cx).is_some() && self.efforts(cx).is_some_and(|e| !e.is_empty())
            }
        };
        (!open).then_some(match menu {
            ComposerMenu::Model => "The session's models aren't known yet.",
            ComposerMenu::Mode => "The session's agent has no modes to choose.",
            ComposerMenu::Effort => "The session's model has no efforts to choose.",
            ComposerMenu::Agent if self.blank_facts(cx).is_some() => {
                "No other agent is ready to run."
            }
            ComposerMenu::Agent => "Only a session that hasn't started can change its agent.",
        })
    }

    /// Opens `menu` under its pill, closing the others, and gives the
    /// window's focus to the composer so the menu takes the keys from it;
    /// closes `menu` if it is open.
    pub fn open_menu(&mut self, menu: ComposerMenu, window: &mut Window, cx: &mut Context<Self>) {
        let setting = match menu {
            ComposerMenu::Model | ComposerMenu::Agent => None,
            ComposerMenu::Mode => Some(Setting::Mode),
            ComposerMenu::Effort => Some(Setting::Effort),
        };
        let open = match menu {
            ComposerMenu::Model => self.model_menu,
            ComposerMenu::Agent => self.agent_menu,
            _ => self.setting_menu == setting,
        };
        self.focus_composer(window, cx);
        self.close_launch_picker();
        self.model_menu = !open && menu == ComposerMenu::Model;
        self.agent_menu = !open && menu == ComposerMenu::Agent;
        self.setting_menu = setting.filter(|_| !open);
        cx.notify();
    }
}

fn is_rewindable(row: &chasm_protocol::TimelineRow) -> bool {
    row.item.status == ItemStatus::Complete
        && matches!(
            &row.item.body,
            ItemBody::UserMessage {
                action: Some(_),
                ..
            }
        )
}
