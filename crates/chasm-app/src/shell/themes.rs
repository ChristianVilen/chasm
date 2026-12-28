//! Trying and keeping themes: [`crate::themes`]' steps, and the picker and
//! its choice, written to the config as the settings page writes a setting.

use std::collections::HashMap;

use chasm_config::{ThemeId, ThemeSetting};
use chasm_protocol::{ActResult, Action, ActionId};
use chasm_ui::theme;
use gpui::{App, Context, Modifiers, Task, Window, prelude::*};

use super::Shell;
use crate::prefix::Held;
use crate::theme_picker::{ThemePicker, ThemePickerEvent};
use crate::themes::{self, Target};

/// The steps' toast, and the theme stepped to that isn't written yet
/// with the wait for the steps to pause.
#[derive(Default)]
pub(super) struct ThemeSteps {
    toast: Option<u64>,
    unsaved: Option<(ThemeId, Task<()>)>,
    /// The latest write of each target chasmd hasn't answered.
    saving: HashMap<Target, ActionId>,
}

impl Shell {
    /// Shows the theme after or before the one shown, says which, and
    /// writes it once the steps pause for [`themes::SAVE_AFTER`].
    pub(super) fn step_theme(&mut self, forward: bool, cx: &mut Context<Self>) {
        let id = themes::step(theme::resolved(cx), forward, theme::custom_themes(cx));
        theme::set_preview(Some(id), cx);
        let toast = self.theme_steps.toast;
        let says = themes::announce(id, theme::custom_themes(cx));
        self.theme_steps.toast = Some(self.toast_in_place(toast, says, cx));
        let wait = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(themes::SAVE_AFTER).await;
            let _ = this.update(cx, |this, cx| this.save_stepped_theme(cx));
        });
        self.theme_steps.unsaved = Some((id, wait));
    }

    /// Writes the theme stepped to now, if one isn't written yet.
    pub(super) fn save_stepped_theme(&mut self, cx: &mut Context<Self>) {
        if let Some((id, _)) = self.theme_steps.unsaved.take() {
            self.keep_theme(id, Target::Theme, cx);
        }
    }

    /// Opens the picker to choose the theme for `target`. Dismissed, it
    /// goes back to the command palette if that opened it.
    pub(super) fn pick_theme(
        &mut self,
        target: Target,
        from_palette: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A step not yet written is the theme the picker starts from, and
        // stays if the picker is left.
        self.save_stepped_theme(cx);
        let restore = window.focused(cx);
        let picker = cx.new(|cx| ThemePicker::new(target, from_palette, window, cx));
        let events = cx.subscribe_in(
            &picker,
            window,
            |this, picker, event: &ThemePickerEvent, window, cx| {
                let Some(open) = this.chooser.take() else {
                    return;
                };
                let (ThemePickerEvent::Keep(_, key) | ThemePickerEvent::Dismissed(key)) = event;
                // The key that ended it is still down: its repeats aren't
                // for what gets focus next.
                if let Some(key) = key {
                    this.prefix.held = Some(Held::new(key, Modifiers::default()));
                }
                // Focus goes back where it was, unless the selection moved
                // meanwhile.
                let back = open.restore.filter(|_| open.over == this.leaf_in_view());
                let (target, from_palette) = picker.read_with(cx, |picker, _| {
                    (picker.target(), picker.came_from_palette())
                });
                match (back, event) {
                    (Some(handle), ThemePickerEvent::Dismissed(Some(_))) if from_palette => {
                        window.focus(&handle, cx);
                        this.open_palette(None, window, cx);
                    }
                    (Some(handle), ThemePickerEvent::Dismissed(_)) => this.refocus = Some(handle),
                    (Some(handle), ThemePickerEvent::Keep(..)) => window.focus(&handle, cx),
                    (None, _) => this.focus_selected = true,
                }
                if let ThemePickerEvent::Keep(id, _) = event {
                    this.keep_theme(*id, target, cx);
                }
                this.mark_seen();
                cx.notify();
            },
        );
        self.chooser = Some(super::keys::Open::new(
            picker.into(),
            restore,
            self.leaf_in_view(),
            events,
        ));
        cx.notify();
    }

    /// Writes `id` as `target`'s theme, which counts as chosen until chasmd
    /// answers: from then on the config says what is.
    pub(super) fn keep_theme(&mut self, id: ThemeId, target: Target, cx: &mut Context<Self>) {
        self.theme_steps.unsaved = None;
        let (setting, light, dark) = theme::get(cx).chosen();
        let chosen = match target {
            Target::Theme => match setting {
                ThemeSetting::Fixed(theme) => Some(theme),
                ThemeSetting::System => None,
            },
            Target::Light => Some(light),
            Target::Dark => Some(dark),
        };
        if !chosen.is_some_and(|theme| theme.same_name(id)) {
            self.save_theme(id, target, cx);
        }
        // Last, so that what it covered doesn't show in between.
        theme::set_preview(None, cx);
    }

    fn save_theme(&mut self, id: ThemeId, target: Target, cx: &mut Context<Self>) {
        set_saving(target, Some(id), cx);
        let action = Action::SetConfig {
            key: target.key().to_owned(),
            value: Some(id.as_str().to_owned()),
        };
        let this = cx.weak_entity();
        let sent = self.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this, sent, result, cx| {
                // One sent since has yet to be answered.
                if this.theme_steps.saving.get(&target) == Some(&sent) {
                    this.theme_steps.saving.remove(&target);
                    set_saving(target, None, cx);
                }
                if let ActResult::Rejected { reason } = result {
                    let why = crate::actions::draft::describe(&reason);
                    this.toast(format!("Theme not saved: {why}"), None, cx);
                }
            })
        });
        self.theme_steps.saving.insert(target, sent);
    }
}

/// Has `id` count as chosen for `target`, or what the config says.
fn set_saving(target: Target, id: Option<ThemeId>, cx: &mut App) {
    let mut saving = theme::saving(cx);
    match target {
        Target::Theme => saving.setting = id.map(ThemeSetting::Fixed),
        Target::Light => saving.light_theme = id,
        Target::Dark => saving.dark_theme = id,
    }
    theme::set_saving(saving, cx);
}

#[cfg(test)]
mod tests {
    use chasm_client::Event;
    use chasm_protocol::{Action, Rejection};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::chooser::{Confirm, Dismiss, Next, Previous};
    use crate::prefix::Cmd;
    use crate::shell::sidebar_view::tests::mount;

    const LIGHT: ThemeId = ThemeId::CatppuccinLatte;
    const DARK: ThemeId = ThemeId::Default;

    /// A shell whose config follows a light OS: Catppuccin Latte shows.
    fn following_the_system(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
        cx.update(theme::init);
        let (shell, mut window_cx) = mount(cx);
        let cx = &mut window_cx;
        cx.update(|_, cx| {
            theme::set_system_dark(false, cx);
            theme::set_theme_config(ThemeSetting::System, LIGHT, DARK, cx);
            assert_eq!(theme::resolved(cx), LIGHT);
        });
        (shell, window_cx)
    }

    fn run(shell: &Entity<Shell>, cmd: Cmd, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| shell.run(cmd, window, cx));
        cx.run_until_parked_with_frame();
    }

    /// The themes written as `ui.theme`.
    fn theme_writes(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
        writes(shell, Target::Theme, cx)
    }

    fn writes(shell: &Entity<Shell>, target: Target, cx: &mut VisualTestContext) -> Vec<String> {
        let hub = shell.read_with(cx, |shell, _| shell.hub.clone());
        hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(_, action)| match action {
                    Action::SetConfig { key, value } if key == target.key() => value.clone(),
                    _ => None,
                })
                .collect()
        })
    }

    fn open(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |shell, _| shell.chooser.is_some())
    }

    fn toasts(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
        shell.read_with(cx, |shell, _| {
            (shell.toasts.toasts.iter())
                .filter(|t| t.leaving.is_none())
                .map(|t| t.text.to_string())
                .collect()
        })
    }

    #[gpui::test]
    fn enter_keeps_the_highlighted_theme_and_writes_it(cx: &mut TestAppContext) {
        let (shell, mut cx) = following_the_system(cx);
        let cx = &mut cx;
        run(&shell, Cmd::SelectTheme, cx);
        cx.dispatch_action(Next);
        cx.dispatch_action(Next);
        cx.run_until_parked_with_frame();
        let kept = themes::step(themes::step(LIGHT, true, &[]), true, &[]);
        cx.dispatch_action(Confirm);
        cx.run_until_parked_with_frame();
        assert!(!open(&shell, cx), "the picker stayed");
        assert_eq!(theme_writes(&shell, cx), [kept.as_str()]);
        // It stays shown over the old config until chasmd has written it.
        config(ThemeSetting::System, cx);
        assert_eq!(shown(cx), kept);
        config(ThemeSetting::Fixed(kept), cx);
        answer(&shell, written(), cx);
        assert_eq!(shown(cx), kept);
        config(ThemeSetting::System, cx);
        assert_eq!(shown(cx), LIGHT, "the config says what shows again");
    }

    fn config(setting: ThemeSetting, cx: &mut VisualTestContext) {
        cx.update(|_, cx| theme::set_theme_config(setting, LIGHT, DARK, cx));
        cx.run_until_parked_with_frame();
    }

    /// Has chasmd answer the oldest write it hasn't.
    fn answer(shell: &Entity<Shell>, result: ActResult, cx: &mut VisualTestContext) {
        let hub = shell.read_with(cx, |shell, _| shell.hub.clone());
        hub.update(cx, |hub, cx| {
            let (action_id, _) = (hub.pending().into_iter())
                .find(|(_, action)| matches!(action, Action::SetConfig { .. }))
                .expect("a write to answer");
            hub.apply_events(vec![Event::Ack { action_id, result }], cx);
        });
        cx.run_until_parked_with_frame();
    }

    fn refused() -> ActResult {
        let reason = Rejection::NotReady {};
        ActResult::Rejected { reason }
    }

    fn written() -> ActResult {
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    }

    #[gpui::test]
    fn a_refused_theme_shows_no_longer_even_after_the_picker_that_was_open(
        cx: &mut TestAppContext,
    ) {
        let (shell, mut cx) = following_the_system(cx);
        let cx = &mut cx;
        run(&shell, Cmd::StepTheme { forward: true }, cx);
        // The picker writes the step, and tries another theme over it.
        run(&shell, Cmd::SelectTheme, cx);
        cx.dispatch_action(Next);
        cx.run_until_parked_with_frame();
        let tried = shown(cx);
        answer(&shell, refused(), cx);
        assert_eq!(shown(cx), tried, "the one tried shows on");
        assert!(
            (toasts(&shell, cx).iter()).any(|t| t.starts_with("Theme not saved")),
            "{:?}",
            toasts(&shell, cx)
        );
        cx.dispatch_action(Dismiss);
        cx.run_until_parked_with_frame();
        assert_eq!(shown(cx), LIGHT);
    }

    #[gpui::test]
    fn the_theme_chosen_last_wins_over_one_still_being_written(cx: &mut TestAppContext) {
        let (shell, mut cx) = following_the_system(cx);
        let cx = &mut cx;
        let (a, b) = (ThemeId::Nord, ThemeId::Dracula);
        config(ThemeSetting::Fixed(a), cx);
        let keep = |id, cx: &mut VisualTestContext| {
            shell.update(cx, |shell, cx| shell.keep_theme(id, Target::Theme, cx));
            cx.run_until_parked_with_frame();
        };
        // The theme the config has needs no writing, unless another is on
        // its way there.
        keep(a, cx);
        assert!(theme_writes(&shell, cx).is_empty());
        keep(b, cx);
        keep(a, cx);
        assert_eq!(theme_writes(&shell, cx), [b.as_str(), a.as_str()]);
        config(ThemeSetting::Fixed(b), cx);
        answer(&shell, written(), cx);
        assert_eq!(shown(cx), a);
        config(ThemeSetting::Fixed(a), cx);
        answer(&shell, written(), cx);
        assert_eq!(shown(cx), a);
    }

    #[gpui::test]
    fn steps_wrap_say_where_they_are_and_write_once_they_pause(cx: &mut TestAppContext) {
        let (shell, mut cx) = following_the_system(cx);
        let cx = &mut cx;
        let order = themes::order(&[]);
        let n = order.len();
        // From the theme the system shows, backwards then around the end.
        run(&shell, Cmd::StepTheme { forward: false }, cx);
        let back = themes::step(LIGHT, false, &[]);
        assert_eq!(cx.update(|_, cx| theme::resolved(cx)), back);
        let last = order.len() - 1;
        let mut at = order.iter().position(|t| *t == back).unwrap();
        while at != last {
            run(&shell, Cmd::StepTheme { forward: true }, cx);
            at += 1;
        }
        run(&shell, Cmd::StepTheme { forward: true }, cx);
        assert_eq!(cx.update(|_, cx| theme::resolved(cx)), order[0]);
        // One toast, saying the latest step.
        assert_eq!(
            toasts(&shell, cx),
            [format!("Theme: {} (1 of {n})", order[0].label())]
        );
        // Nothing is written while the steps go on.
        cx.advance_clock(themes::SAVE_AFTER - std::time::Duration::from_millis(1));
        cx.run_until_parked_with_frame();
        assert!(theme_writes(&shell, cx).is_empty());
        run(&shell, Cmd::StepTheme { forward: true }, cx);
        cx.advance_clock(themes::SAVE_AFTER - std::time::Duration::from_millis(1));
        cx.run_until_parked_with_frame();
        assert!(theme_writes(&shell, cx).is_empty());
        // Once they pause, the theme reached is written, once.
        cx.advance_clock(std::time::Duration::from_millis(2));
        cx.run_until_parked_with_frame();
        assert_eq!(theme_writes(&shell, cx), [order[1].as_str()]);
        cx.advance_clock(themes::SAVE_AFTER * 2);
        cx.run_until_parked_with_frame();
        assert_eq!(theme_writes(&shell, cx).len(), 1);
        cx.update(|_, cx| {
            assert_eq!(theme::preview(cx), None);
            assert_eq!(theme::chosen(cx), order[1]);
        });
    }

    #[gpui::test]
    fn the_picker_writes_a_pending_step_and_esc_keeps_it(cx: &mut TestAppContext) {
        let (shell, mut cx) = following_the_system(cx);
        let cx = &mut cx;
        run(&shell, Cmd::StepTheme { forward: true }, cx);
        let stepped = themes::step(LIGHT, true, &[]);
        run(&shell, Cmd::SelectTheme, cx);
        assert_eq!(theme_writes(&shell, cx), [stepped.as_str()]);
        cx.dispatch_action(Next);
        cx.run_until_parked_with_frame();
        cx.dispatch_action(Dismiss);
        cx.run_until_parked_with_frame();
        assert_eq!(cx.update(|_, cx| theme::resolved(cx)), stepped);
        assert_eq!(theme_writes(&shell, cx), [stepped.as_str()]);
    }

    fn pick(shell: &Entity<Shell>, target: Target, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| {
            shell.pick_theme(target, false, window, cx)
        });
        cx.run_until_parked_with_frame();
    }

    fn shown(cx: &mut VisualTestContext) -> ThemeId {
        cx.update(|_, cx| theme::resolved(cx))
    }

    #[gpui::test]
    fn a_theme_for_light_or_dark_mode_is_written_as_that_modes(cx: &mut TestAppContext) {
        let (shell, mut cx) = following_the_system(cx);
        let cx = &mut cx;
        // The dark mode's theme shows while it is chosen for, among the
        // dark ones, and goes as it isn't the mode in force.
        pick(&shell, Target::Dark, cx);
        assert_eq!(shown(cx), DARK);
        cx.dispatch_action(Previous);
        cx.run_until_parked_with_frame();
        let dark = shown(cx);
        assert!(dark.is_dark(), "{dark} is listed for dark mode");
        cx.dispatch_action(Confirm);
        cx.run_until_parked_with_frame();
        assert_eq!(writes(&shell, Target::Dark, cx), [dark.as_str()]);
        assert_eq!(shown(cx), LIGHT);

        // The light mode's is in force, so it stays until the config has it.
        pick(&shell, Target::Light, cx);
        cx.dispatch_action(Next);
        cx.run_until_parked_with_frame();
        let light = shown(cx);
        assert!(!light.is_dark(), "{light} is listed for light mode");
        cx.dispatch_action(Confirm);
        cx.run_until_parked_with_frame();
        assert_eq!(writes(&shell, Target::Light, cx), [light.as_str()]);
        cx.update(|_, cx| {
            assert_eq!(theme::resolved(cx), light);
            theme::set_theme_config(ThemeSetting::System, light, dark, cx);
            assert_eq!(theme::resolved(cx), light);
        });
        assert!(theme_writes(&shell, cx).is_empty());
    }
}
