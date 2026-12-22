//! Trying the themes. "Select theme…" lists them in the palette
//! and shows each in place of the configured one as it is highlighted;
//! Enter keeps it as `ui.theme`, Esc goes back to what was shown.
//! `next-theme` and `previous-theme` step through the same order and
//! keep where they stop once the steps pause for [`SAVE_AFTER`].
//!
//! While a theme is tried it is a [`chasm_ui::theme::Preview`], which
//! the config's updates leave alone, so ending the trial shows the
//! configured theme as it is, `system` included.

use std::time::Duration;

use chasm_config::ThemeId;

/// How long `next-theme` and `previous-theme` wait for another step
/// before writing the theme reached to the config.
pub const SAVE_AFTER: Duration = Duration::from_millis(1500);

/// The themes as the picker lists them and the steps go: the dark ones,
/// then the light ones, each in [`ThemeId::ALL`]'s order and then those of
/// `custom`, the user's.
pub fn order(custom: &[ThemeId]) -> Vec<ThemeId> {
    let all = || ThemeId::ALL.iter().chain(custom).copied();
    let dark = all().filter(|t| t.is_dark());
    let light = all().filter(|t| !t.is_dark());
    dark.chain(light).collect()
}

/// The theme after or before `from` in [`order`], wrapping.
pub fn step(from: ThemeId, forward: bool, custom: &[ThemeId]) -> ThemeId {
    let order = order(custom);
    let at = order.iter().position(|t| t.same_name(from)).unwrap_or(0) as isize;
    let n = order.len() as isize;
    order[(at + if forward { 1 } else { -1 }).rem_euclid(n) as usize]
}

/// What a step says: `Theme: Tokyo Night (7 of 21)`.
pub fn announce(id: ThemeId, custom: &[ThemeId]) -> String {
    let order = order(custom);
    let at = order.iter().position(|t| t.same_name(id)).unwrap_or(0);
    format!("Theme: {} ({} of {})", id.label(), at + 1, order.len())
}

/// The polarity a theme is listed under.
pub fn polarity(id: ThemeId) -> &'static str {
    if id.is_dark() { "Dark" } else { "Light" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_lists_dark_then_light_and_every_theme_once() {
        let order = order(&[]);
        assert_eq!(order.len(), ThemeId::ALL.len());
        let first_light = order.iter().position(|t| !t.is_dark()).unwrap();
        assert!(order[..first_light].iter().all(|t| t.is_dark()));
        assert!(order[first_light..].iter().all(|t| !t.is_dark()));
        for id in ThemeId::ALL {
            assert_eq!(order.iter().filter(|t| *t == id).count(), 1, "{id}");
        }
        assert_eq!(order[0], ThemeId::Default);
    }

    #[test]
    fn the_users_themes_end_the_list_of_their_polarity() {
        let custom = |slug: &str, dark| {
            let theme = chasm_config::CustomTheme {
                slug: slug.into(),
                name: slug.into(),
                dark,
                colors: Default::default(),
            };
            ThemeId::Custom(theme.intern())
        };
        let (night, day) = (custom("my-night", true), custom("my-day", false));
        let order = order(&[day, night]);
        assert_eq!(order.len(), ThemeId::ALL.len() + 2);
        assert_eq!(*order.last().unwrap(), day);
        let first_light = order.iter().position(|t| !t.is_dark()).unwrap();
        assert_eq!(order[first_light - 1], night);
        assert_eq!(step(night, true, &[day, night]), order[first_light]);
        assert_eq!(
            announce(day, &[day, night]),
            format!("Theme: my-day ({0} of {0})", order.len())
        );
        // The picker finds them by name and as custom.
        let found = crate::palette::theme_lines(&order, "custom dark");
        assert_eq!(found, [first_light - 1]);
    }

    #[test]
    fn steps_follow_the_order_and_wrap() {
        let order = order(&[]);
        let last = *order.last().unwrap();
        assert_eq!(step(order[0], true, &[]), order[1]);
        assert_eq!(step(order[1], false, &[]), order[0]);
        assert_eq!(step(last, true, &[]), order[0]);
        assert_eq!(step(order[0], false, &[]), last);
        // A full round in either direction comes back.
        let mut at = ThemeId::TokyoNight;
        for _ in 0..order.len() {
            at = step(at, true, &[]);
        }
        assert_eq!(at, ThemeId::TokyoNight);
        for _ in 0..order.len() {
            at = step(at, false, &[]);
        }
        assert_eq!(at, ThemeId::TokyoNight);
    }
}
