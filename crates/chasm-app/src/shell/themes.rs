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
                let back = open.restore.filter(|_| open.over == this.selected());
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
            self.selected(),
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
    use crate::chooser::{Complete, Confirm, Dismiss, Next, Previous};
    use crate::prefix::Cmd;
    use crate::shell::sidebar_view::tests::mount;

    const LIGHT: ThemeId = ThemeId::CatppuccinLatte;
    const DARK: ThemeId = ThemeId::Default;

    /// A shell whose config follows a light OS: Catppuccin Latte shows.
    fn following_the_system(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.update(theme::init);
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| {
            theme::set_system_dark(false, cx);
            theme::set_theme_config(ThemeSetting::System, LIGHT, DARK, cx);
            assert_eq!(theme::resolved(cx), LIGHT);
        });
        (shell, cx)
    }

    fn run(shell: &Entity<Shell>, cmd: Cmd, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| shell.run(cmd, window, cx));
        cx.run_until_parked();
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
    fn the_picker_previews_the_highlighted_theme_and_esc_restores_the_system_one(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::SelectTheme, cx);
        assert!(open(&shell, cx), "no picker");
        // The theme shown is highlighted and shows on.
        assert_eq!(cx.update(|_, cx| theme::resolved(cx)), LIGHT);

        cx.dispatch_action(Next);
        cx.run_until_parked();
        let tried = themes::step(LIGHT, true, &[]);
        cx.update(|_, cx| {
            assert_eq!(theme::resolved(cx), tried);
            assert_eq!(theme::preview(cx), Some(tried));
        });

        cx.dispatch_action(Dismiss);
        cx.run_until_parked();
        assert!(!open(&shell, cx), "the picker stayed");
        cx.update(|_, cx| {
            assert_eq!(theme::preview(cx), None);
            assert_eq!(theme::resolved(cx), LIGHT);
            assert!(theme::follows_system(cx));
        });
        assert!(theme_writes(&shell, cx).is_empty());

        // However else the picker goes, so does the theme tried.
        run(&shell, Cmd::SelectTheme, cx);
        cx.dispatch_action(Next);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| theme::resolved(cx)), tried);
        shell.update(cx, |shell, _| shell.chooser = None);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| theme::resolved(cx)), LIGHT);
        assert!(theme_writes(&shell, cx).is_empty());
    }

    #[gpui::test]
    fn enter_keeps_the_highlighted_theme_and_writes_it(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::SelectTheme, cx);
        cx.dispatch_action(Next);
        cx.dispatch_action(Next);
        cx.run_until_parked();
        let kept = themes::step(themes::step(LIGHT, true, &[]), true, &[]);
        cx.dispatch_action(Confirm);
        cx.run_until_parked();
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
        cx.run_until_parked();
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
        cx.run_until_parked();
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
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::StepTheme { forward: true }, cx);
        // The picker writes the step, and tries another theme over it.
        run(&shell, Cmd::SelectTheme, cx);
        cx.dispatch_action(Next);
        cx.run_until_parked();
        let tried = shown(cx);
        answer(&shell, refused(), cx);
        assert_eq!(shown(cx), tried, "the one tried shows on");
        assert!(
            (toasts(&shell, cx).iter()).any(|t| t.starts_with("Theme not saved")),
            "{:?}",
            toasts(&shell, cx)
        );
        cx.dispatch_action(Dismiss);
        cx.run_until_parked();
        assert_eq!(shown(cx), LIGHT);
    }

    #[gpui::test]
    fn the_theme_chosen_last_wins_over_one_still_being_written(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        let (a, b) = (ThemeId::Nord, ThemeId::Dracula);
        config(ThemeSetting::Fixed(a), cx);
        let keep = |id, cx: &mut VisualTestContext| {
            shell.update(cx, |shell, cx| shell.keep_theme(id, Target::Theme, cx));
            cx.run_until_parked();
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
    fn the_light_modes_theme_goes_with_light_mode_while_it_is_written(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        let light = ThemeId::GitHubLight;
        shell.update(cx, |shell, cx| shell.keep_theme(light, Target::Light, cx));
        assert_eq!(shown(cx), light);
        cx.update(|_, cx| theme::set_system_dark(true, cx));
        assert_eq!(shown(cx), DARK);
        cx.update(|_, cx| theme::set_theme_config(ThemeSetting::System, light, DARK, cx));
        answer(&shell, written(), cx);
        assert_eq!(shown(cx), DARK);
        cx.update(|_, cx| theme::set_system_dark(false, cx));
        assert_eq!(shown(cx), light);
    }

    #[gpui::test]
    fn the_open_picker_follows_the_theme_files(cx: &mut TestAppContext) {
        use chasm_config::{CustomColors, CustomTheme};
        let mine = |accent| {
            let theme = CustomTheme {
                slug: "mine".to_owned(),
                name: "Mine".to_owned(),
                dark: true,
                colors: CustomColors {
                    foreground: [0xdd; 3],
                    accent,
                    ..CustomColors::default()
                },
            };
            ThemeId::Custom(theme.intern())
        };
        let publish = |themes, cx: &mut VisualTestContext| {
            cx.update(|_, cx| theme::set_custom_themes(themes, cx));
            cx.run_until_parked();
        };
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::SelectTheme, cx);
        assert!(cx.debug_bounds("theme-mine").is_none());
        let (first, edited) = (mine([0x66, 0xaa, 0xff]), mine([0xff, 0xaa, 0x66]));
        publish(vec![first], cx);
        assert_eq!(shown(cx), LIGHT, "the highlight stays");
        cx.simulate_input("mine");
        cx.run_until_parked();
        assert_eq!(shown(cx), first);
        publish(vec![edited], cx);
        assert_eq!(shown(cx), edited);
        publish(Vec::new(), cx);
        assert!(cx.debug_bounds("theme-mine").is_none());
        cx.dispatch_action(Dismiss);
        cx.run_until_parked();
        assert_eq!(shown(cx), LIGHT);
    }

    #[gpui::test]
    fn the_sample_leaves_out_what_the_window_has_no_room_for(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::SelectTheme, cx);
        for ((width, height), shows) in [
            (
                (1280., 900.),
                ["theme-sample", "sample-sidebar", "sample-composer"].as_slice(),
            ),
            ((1280., 700.), &["theme-sample", "sample-sidebar"]),
            ((900., 900.), &["theme-sample", "sample-composer"]),
            ((600., 900.), &[]),
        ] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height)));
            cx.run_until_parked();
            for part in ["theme-sample", "sample-sidebar", "sample-composer"] {
                let drawn = cx.debug_bounds(part).is_some();
                assert_eq!(drawn, shows.contains(&part), "{part} at {width}x{height}");
            }
        }
    }

    #[gpui::test]
    fn steps_wrap_say_where_they_are_and_write_once_they_pause(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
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
        cx.executor()
            .advance_clock(themes::SAVE_AFTER - std::time::Duration::from_millis(1));
        cx.run_until_parked();
        assert!(theme_writes(&shell, cx).is_empty());
        run(&shell, Cmd::StepTheme { forward: true }, cx);
        cx.executor()
            .advance_clock(themes::SAVE_AFTER - std::time::Duration::from_millis(1));
        cx.run_until_parked();
        assert!(theme_writes(&shell, cx).is_empty());
        // Once they pause, the theme reached is written, once.
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(2));
        cx.run_until_parked();
        assert_eq!(theme_writes(&shell, cx), [order[1].as_str()]);
        cx.executor().advance_clock(themes::SAVE_AFTER * 2);
        cx.run_until_parked();
        assert_eq!(theme_writes(&shell, cx).len(), 1);
        cx.update(|_, cx| {
            assert_eq!(theme::preview(cx), None);
            assert_eq!(theme::chosen(cx), order[1]);
        });
    }

    #[gpui::test]
    fn the_picker_writes_a_pending_step_and_esc_keeps_it(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::StepTheme { forward: true }, cx);
        let stepped = themes::step(LIGHT, true, &[]);
        run(&shell, Cmd::SelectTheme, cx);
        assert_eq!(theme_writes(&shell, cx), [stepped.as_str()]);
        cx.dispatch_action(Next);
        cx.run_until_parked();
        cx.dispatch_action(Dismiss);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| theme::resolved(cx)), stepped);
        assert_eq!(theme_writes(&shell, cx), [stepped.as_str()]);
    }

    fn pick(shell: &Entity<Shell>, target: Target, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| {
            shell.pick_theme(target, false, window, cx)
        });
        cx.run_until_parked();
    }

    fn click(on: &str, times: usize, cx: &mut VisualTestContext) {
        // A leaked name: `debug_bounds` takes a static one.
        let at = cx.debug_bounds(on.to_owned().leak()).expect(on).center();
        for click_count in 1..=times {
            cx.simulate_event(gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: at,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position: at,
                click_count,
                ..Default::default()
            });
        }
        cx.run_until_parked();
    }

    fn shown(cx: &mut VisualTestContext) -> ThemeId {
        cx.update(|_, cx| theme::resolved(cx))
    }

    #[gpui::test]
    fn a_theme_for_light_or_dark_mode_is_written_as_that_modes(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        // The dark mode's theme shows while it is chosen for, among the
        // dark ones, and goes as it isn't the mode in force.
        pick(&shell, Target::Dark, cx);
        assert_eq!(shown(cx), DARK);
        cx.dispatch_action(Previous);
        cx.run_until_parked();
        let dark = shown(cx);
        assert!(dark.is_dark(), "{dark} is listed for dark mode");
        cx.dispatch_action(Confirm);
        cx.run_until_parked();
        assert_eq!(writes(&shell, Target::Dark, cx), [dark.as_str()]);
        assert_eq!(shown(cx), LIGHT);

        // The light mode's is in force, so it stays until the config has it.
        pick(&shell, Target::Light, cx);
        cx.dispatch_action(Next);
        cx.run_until_parked();
        let light = shown(cx);
        assert!(!light.is_dark(), "{light} is listed for light mode");
        cx.dispatch_action(Confirm);
        cx.run_until_parked();
        assert_eq!(writes(&shell, Target::Light, cx), [light.as_str()]);
        cx.update(|_, cx| {
            assert_eq!(theme::resolved(cx), light);
            theme::set_theme_config(ThemeSetting::System, light, dark, cx);
            assert_eq!(theme::resolved(cx), light);
        });
        assert!(theme_writes(&shell, cx).is_empty());
    }

    #[gpui::test]
    fn typing_and_the_kinds_narrow_the_list(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::SelectTheme, cx);
        assert!(cx.debug_bounds("theme-catppuccin-latte").is_some());
        // The light theme shown stays while light ones are listed.
        cx.dispatch_action(Complete);
        cx.run_until_parked();
        assert!(shown(cx).is_dark(), "Tab lists the dark ones");
        cx.dispatch_action(Complete);
        cx.run_until_parked();
        assert_eq!(shown(cx), LIGHT);
        assert!(cx.debug_bounds("theme-default").is_none());

        click("themes-All", 1, cx);
        cx.simulate_input("nord");
        cx.run_until_parked();
        assert_eq!(shown(cx), ThemeId::Nord);
        // Without a match the last theme tried stays, and Enter does nothing.
        cx.simulate_input("zzz");
        cx.run_until_parked();
        assert!(cx.debug_bounds("themes-empty").is_some());
        cx.dispatch_action(Confirm);
        cx.run_until_parked();
        assert!(open(&shell, cx));
        assert!(theme_writes(&shell, cx).is_empty());
    }

    #[gpui::test]
    fn a_click_tries_a_theme_and_a_double_click_or_the_button_keeps_it(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(900.)));
        run(&shell, Cmd::SelectTheme, cx);
        cx.simulate_input("rose pine");
        cx.run_until_parked();
        click("theme-rose-pine-moon", 1, cx);
        assert!(open(&shell, cx));
        assert_eq!(shown(cx), ThemeId::RosePineMoon);
        click("theme-rose-pine-dawn", 2, cx);
        assert!(!open(&shell, cx));
        assert_eq!(theme_writes(&shell, cx), ["rose-pine-dawn"]);

        run(&shell, Cmd::SelectTheme, cx);
        cx.simulate_input("nord");
        cx.run_until_parked();
        click("theme-keep", 1, cx);
        assert!(!open(&shell, cx));
        assert_eq!(theme_writes(&shell, cx), ["rose-pine-dawn", "nord"]);
    }

    #[gpui::test]
    fn esc_goes_back_to_the_palette_that_opened_it(cx: &mut TestAppContext) {
        let (shell, cx) = following_the_system(cx);
        run(&shell, Cmd::CommandPalette, cx);
        cx.simulate_input("select theme");
        cx.run_until_parked();
        cx.dispatch_action(Confirm);
        cx.run_until_parked();
        assert!(cx.debug_bounds("theme-catppuccin-latte").is_some());
        cx.dispatch_action(Dismiss);
        cx.run_until_parked();
        assert!(open(&shell, cx), "back in the palette");
        assert!(cx.debug_bounds("theme-catppuccin-latte").is_none());
        cx.dispatch_action(Dismiss);
        cx.run_until_parked();
        assert!(!open(&shell, cx));
        assert!(theme_writes(&shell, cx).is_empty());
    }
}
