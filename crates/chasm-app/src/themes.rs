//! Trying the built-in themes. "Select theme…" lists them in the palette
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

/// The built-in themes as the picker lists them and the steps go: the
/// dark ones, then the light ones, each in [`ThemeId::ALL`]'s order.
pub fn order() -> Vec<ThemeId> {
    let dark = ThemeId::ALL.iter().copied().filter(|t| t.is_dark());
    let light = ThemeId::ALL.iter().copied().filter(|t| !t.is_dark());
    dark.chain(light).collect()
}

/// The theme after or before `from` in [`order`], wrapping.
pub fn step(from: ThemeId, forward: bool) -> ThemeId {
    let order = order();
    let at = order.iter().position(|t| *t == from).unwrap_or(0) as isize;
    let n = order.len() as isize;
    order[(at + if forward { 1 } else { -1 }).rem_euclid(n) as usize]
}

/// What a step says: `Theme: Tokyo Night (7 of 21)`.
pub fn announce(id: ThemeId) -> String {
    let order = order();
    let at = order.iter().position(|t| *t == id).unwrap_or(0);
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
        let order = order();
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
    fn steps_follow_the_order_and_wrap() {
        let order = order();
        let last = *order.last().unwrap();
        assert_eq!(step(order[0], true), order[1]);
        assert_eq!(step(order[1], false), order[0]);
        assert_eq!(step(last, true), order[0]);
        assert_eq!(step(order[0], false), last);
        // A full round in either direction comes back.
        let mut at = ThemeId::TokyoNight;
        for _ in 0..order.len() {
            at = step(at, true);
        }
        assert_eq!(at, ThemeId::TokyoNight);
        for _ in 0..order.len() {
            at = step(at, false);
        }
        assert_eq!(at, ThemeId::TokyoNight);
    }

    #[test]
    fn a_step_says_the_theme_and_where_it_is() {
        let order = order();
        let n = order.len();
        let tokyo = order
            .iter()
            .position(|t| *t == ThemeId::TokyoNight)
            .unwrap();
        assert_eq!(
            announce(ThemeId::TokyoNight),
            format!("Theme: Tokyo Night ({} of {n})", tokyo + 1)
        );
        assert_eq!(
            announce(order[0]),
            format!("Theme: Default Dark (1 of {n})")
        );
    }
}
