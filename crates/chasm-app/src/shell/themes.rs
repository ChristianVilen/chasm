//! Keeping a tried theme: [`crate::themes`]' steps and the picker's
//! choice, written to the config as the settings page writes `ui.theme`.

use chasm_config::{ThemeId, ThemeSetting};
use chasm_protocol::{ActResult, Action};
use chasm_ui::theme::{self, Preview};
use gpui::{Context, Task};

use super::Shell;
use crate::themes;

/// The steps' toast, and the theme stepped to that isn't written yet
/// with the wait for the steps to pause.
#[derive(Default)]
pub(super) struct ThemeSteps {
    toast: Option<u64>,
    unsaved: Option<(ThemeId, Task<()>)>,
}

impl Shell {
    /// Shows the theme after or before the one shown, says which, and
    /// writes it once the steps pause for [`themes::SAVE_AFTER`].
    pub(super) fn step_theme(&mut self, forward: bool, cx: &mut Context<Self>) {
        let id = themes::step(theme::resolved(cx), forward, theme::custom_themes(cx));
        theme::set_preview(Some(Preview { id, saving: false }), cx);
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
            self.keep_theme(id, cx);
        }
    }

    /// Keeps `id` shown and writes it as `ui.theme`. Until the config
    /// names it, config updates leave it shown; if chasmd won't write
    /// it, the configured theme shows again.
    pub(super) fn keep_theme(&mut self, id: ThemeId, cx: &mut Context<Self>) {
        self.theme_steps.unsaved = None;
        theme::set_preview(Some(Preview { id, saving: true }), cx);
        let same = move |t: ThemeId| t.same_name(id);
        if matches!(theme::get(cx).setting, ThemeSetting::Fixed(t) if same(t)) {
            return;
        }
        let action = Action::SetConfig {
            key: "ui.theme".to_owned(),
            value: Some(id.as_str().to_owned()),
        };
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this, _, result, cx| {
                if let ActResult::Rejected { reason } = result {
                    if theme::preview(cx).is_some_and(|p| p.saving && same(p.id)) {
                        theme::set_preview(None, cx);
                    }
                    let why = crate::actions::draft::describe(&reason);
                    this.toast(format!("Theme not saved: {why}"), None, cx);
                }
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::Action;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::chooser::{Confirm, Dismiss, Next};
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

    fn theme_writes(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
        let hub = shell.read_with(cx, |shell, _| shell.hub.clone());
        hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(_, action)| match action {
                    Action::SetConfig { key, value } if key == "ui.theme" => value.clone(),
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
            assert_eq!(
                theme::preview(cx),
                Some(Preview {
                    id: tried,
                    saving: false
                })
            );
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
        // It stays shown over the old config until the new one names it.
        cx.update(|_, cx| {
            assert_eq!(theme::resolved(cx), kept);
            theme::set_theme_config(ThemeSetting::System, LIGHT, DARK, cx);
            assert_eq!(theme::resolved(cx), kept);
            theme::set_theme_config(ThemeSetting::Fixed(kept), LIGHT, DARK, cx);
            assert_eq!(theme::preview(cx), None);
            assert_eq!(theme::resolved(cx), kept);
        });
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
            assert_eq!(
                theme::preview(cx),
                Some(Preview {
                    id: order[1],
                    saving: true
                })
            );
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
}
