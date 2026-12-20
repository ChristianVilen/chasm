//! What the window's session commands ask of the chat that shows the
//! session: where to fork it, its prompts to rewind to,
//! stopping its turn, focusing its composer, attaching files to it and
//! opening the composer's menus. Each says why it can't, in a sentence a palette row shows.

use chasm_model::{Harness, ItemBody, ItemId, ItemStatus, ScopeId, TurnState};
use gpui::{App, Context, Focusable as _, Window};

use super::composer::Turn;
use super::rewind::Prompt;
use super::settings::Setting;
use super::{ChatView, Mode, model};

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
    pub(super) fn inactive(&self, cx: &App) -> Option<&'static str> {
        if self.mode == Mode::ReadOnly {
            return Some(NOT_ACTIVE);
        }
        if self.archived {
            return Some("The session is archived.");
        }
        (!self.hub.read(cx).state().can_act()).then_some("chasmd isn't connected.")
    }

    /// Where the session's Fork command starts. OpenCode forks the whole
    /// session; for other harnesses this looks for the latest forkable reply.
    pub fn fork_point(&self, cx: &App) -> Result<Option<ItemId>, &'static str> {
        if let Some(why) = self.inactive(cx) {
            return Err(why);
        }
        if self.forking.is_some() {
            return Err("A fork of this session is on its way.");
        }
        if self.harness() == Harness::OpenCode {
            let live = self.live_ref(cx).ok_or("The session is still loading.")?;
            if matches!(live.state.turn, TurnState::Running { .. })
                || matches!(
                    self.status,
                    Some(model::Status::Working { .. } | model::Status::Waiting)
                )
            {
                return Err("Available when the agent is idle.");
            }
            return live
                .state
                .provider_session
                .as_ref()
                .map(|_| None)
                .ok_or("The agent hasn't opened a session yet.");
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
            .map(|r| Some(r.item.id.clone()))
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
        let any = (view.into_iter().flat_map(|v| v.rows.values().rev())).any(is_rewindable)
            || self.minimap.earlier.iter().any(|p| p.rewindable);
        (!any).then_some("No prompt of this session can be edited from.")
    }

    /// The prompts of the main conversation that the session can be
    /// rewound to before, oldest first; never none. Those on pages the
    /// transcript hasn't loaded are as chasmd listed them; each loaded one
    /// has what its turn did too.
    pub fn rewind_prompts(&self, cx: &App) -> Result<Vec<Prompt>, &'static str> {
        self.rewind_eligible(cx)?;
        let earlier = (self.minimap.earlier.iter())
            .filter(|p| p.rewindable)
            .map(|p| {
                Prompt::from_message(
                    p.id.clone(),
                    &p.text,
                    &p.attachments,
                    String::new(),
                    p.at_ms,
                )
            });
        let view = self.view(self.hub.read(cx), &ScopeId::Main {});
        let rows: Vec<&chasm_protocol::TimelineRow> =
            view.into_iter().flat_map(|v| v.rows.values()).collect();
        let harness = self.harness();
        // Each prompt's turn runs to the next prompt, whoever sent it.
        let turns =
            rows.chunk_by(|_, next| !matches!(next.item.body, ItemBody::UserMessage { .. }));
        let loaded = turns.filter_map(|turn| {
            let (first, work) = turn.split_first()?;
            if !is_rewindable(first) {
                return None;
            }
            let ItemBody::UserMessage {
                text, attachments, ..
            } = &first.item.body
            else {
                return None;
            };
            let calls: Vec<&chasm_protocol::TimelineRow> = (work.iter().copied())
                .filter(|r| {
                    matches!(
                        r.item.body,
                        ItemBody::ToolCall { .. } | ItemBody::Subagent { .. }
                    )
                })
                .collect();
            let work = match calls.is_empty() {
                true => String::new(),
                false => super::rows::run_sentence(&calls, harness, false),
            };
            Some(Prompt::from_message(
                first.item.id.clone(),
                text,
                attachments,
                work,
                first.item.at_ms,
            ))
        });
        let prompts: Vec<Prompt> = earlier.chain(loaded).collect();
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

    /// Whether the session's state has come and shows no turn running.
    pub fn turn_over(&self, cx: &App) -> bool {
        (self.live_ref(cx)).is_some_and(|live| Turn::of(Some(live)).running.is_none())
    }

    /// Stops the running turn, as the composer's Stop does.
    pub fn stop_turn(&mut self, cx: &mut Context<Self>) {
        self.interrupt(cx);
    }

    /// Gives the composer focus, or the rewind dock in its place.
    pub fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self
            .rewind_focus(cx)
            .unwrap_or_else(|| self.editor.read(cx).focus_handle(cx));
        window.focus(&focus, cx);
    }

    /// Why files can't be attached to the composer now.
    pub fn attach_blocked(&self, cx: &App) -> Option<&'static str> {
        if self.is_remote(cx) {
            return Some("Local file attachments aren't available on remote servers.");
        }
        if let Some(why) = self.inactive(cx) {
            return Some(why);
        }
        (self.checkout_missing && self.answering.is_none())
            .then_some("The session's worktree is missing.")
    }

    /// Opens the system's file picker and takes the files chosen into the
    /// composer as dropping them would: images and videos as attachments,
    /// other files as their mentions.
    pub fn attach_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_remote(cx) {
            return;
        }
        let Some(chosen) = crate::folder_dialog::choose_files(cx) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(paths) = chosen.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                // The picker doesn't hold the window: another pane may have
                // taken focus meanwhile.
                this.picked.extend(paths);
                if this.take_picked(window, cx) {
                    this.focus_composer(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Takes the files picked into the composer, once the chat is active.
    /// Whether it took any.
    pub(super) fn take_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.picked.is_empty() || self.mode != super::Mode::Active {
            return false;
        }
        let paths = std::mem::take(&mut self.picked);
        // A worktree gone meanwhile takes no files.
        if !self.takes_drops() {
            return false;
        }
        self.take_in(super::attachments::dropped(&paths), window, cx);
        true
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
