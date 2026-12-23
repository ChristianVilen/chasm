//! Trying the themes. "Select theme…" lists them in the
//! [picker](crate::theme_picker) and shows each in place of the configured
//! one as it is highlighted; Enter keeps it as `ui.theme`, Esc goes back to
//! what was shown. The settings page opens the same picker for the themes
//! the system's light and dark mode show ([`Target`]). `next-theme` and
//! `previous-theme` step through the same order and keep where they stop
//! once the steps pause for [`SAVE_AFTER`].
//!
//! While a theme is tried it is [`chasm_ui::theme::preview`], which the
//! config's updates leave alone, so ending the trial shows the chosen
//! theme as it is, `system` included. One kept counts as chosen, as
//! [`chasm_ui::theme::Saving`], until chasmd has written or refused it.

use std::time::Duration;

use chasm_config::ThemeId;

/// How long `next-theme` and `previous-theme` wait for another step
/// before writing the theme reached to the config.
pub const SAVE_AFTER: Duration = Duration::from_millis(1500);

/// The setting a theme is chosen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// The one shown, whatever the system's appearance.
    Theme,
    /// The one shown while the system is light, as the app follows it.
    Light,
    /// The one shown while the system is dark, likewise.
    Dark,
}

impl Target {
    /// Its key in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Self::Theme => "ui.theme",
            Self::Light => "ui.light_theme",
            Self::Dark => "ui.dark_theme",
        }
    }

    /// The themes to offer first.
    pub fn kinds(self) -> Kinds {
        match self {
            Self::Theme => Kinds::All,
            Self::Light => Kinds::Light,
            Self::Dark => Kinds::Dark,
        }
    }
}

/// Which themes the picker lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kinds {
    All,
    Dark,
    Light,
}

impl Kinds {
    pub const EACH: [Self; 3] = [Self::All, Self::Dark, Self::Light];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub fn has(self, id: ThemeId) -> bool {
        match self {
            Self::All => true,
            Self::Dark => id.is_dark(),
            Self::Light => !id.is_dark(),
        }
    }

    /// The one after or before this, wrapping.
    pub fn step(self, forward: bool) -> Self {
        let n = Self::EACH.len();
        let by = if forward { 1 } else { n - 1 };
        Self::EACH[(self as usize + by) % n]
    }
}

/// The themes as the picker lists them and the steps go: `custom`, the
/// user's, then the built-in ones, each the dark before the light.
pub fn order(custom: &[ThemeId]) -> Vec<ThemeId> {
    let of = |themes: &[ThemeId]| {
        let mut themes = themes.to_vec();
        themes.sort_by_key(|t| !t.is_dark());
        themes
    };
    [of(custom), of(ThemeId::ALL)].concat()
}

/// The heading `id` is listed under in [`order`].
pub fn section(id: ThemeId) -> &'static str {
    match id {
        ThemeId::Custom(_) => "Yours",
        _ => polarity(id),
    }
}

/// Whether `query` finds `id`: every word of it starts one of the theme's
/// name, its name in the config, its polarity or `custom`, or its name
/// written as one word, as `onedark` is.
pub fn found(id: ThemeId, query: &str) -> bool {
    let slug = id.as_str();
    let text = format!(
        "{} {} {} {} {}",
        id.label(),
        slug.replace(['-', '_'], " "),
        slug.replace(['-', '_'], ""),
        polarity(id),
        if id.is_custom() { "custom yours" } else { "" }
    );
    let query = query.replace(['-', '_'], " ");
    crate::palette::words_match(&text, &query)
}

/// The theme after or before `from` in [`order`], wrapping.
pub fn step(from: ThemeId, forward: bool, custom: &[ThemeId]) -> ThemeId {
    let order = order(custom);
    let at = order.iter().position(|t| t.same_name(from)).unwrap_or(0) as isize;
    let n = order.len() as isize;
    order[(at + if forward { 1 } else { -1 }).rem_euclid(n) as usize]
}

/// What a step says: `Theme: Tokyo Night (7 of 101)`.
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

    fn custom(slug: &str, dark: bool) -> ThemeId {
        let theme = chasm_config::CustomTheme {
            slug: slug.into(),
            name: slug.into(),
            dark,
            colors: Default::default(),
        };
        ThemeId::Custom(theme.intern())
    }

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
    fn the_users_themes_come_first() {
        let (night, day) = (custom("my-night", true), custom("my-day", false));
        let mine = [day, night];
        let order = order(&mine);
        assert_eq!(order.len(), ThemeId::ALL.len() + 2);
        assert_eq!(order[..3], [night, day, ThemeId::Default]);
        assert_eq!(section(night), "Yours");
        assert_eq!(section(ThemeId::Default), "Dark");
        assert_eq!(step(day, true, &mine), ThemeId::Default);
        assert_eq!(
            announce(day, &mine),
            format!("Theme: my-day (2 of {})", order.len())
        );
    }

    #[test]
    fn a_theme_is_found_by_its_names_and_kind() {
        let finds = |query: &str| -> Vec<&str> {
            (order(&[custom("my-night", true)]).iter())
                .filter(|t| found(**t, query))
                .map(|t| t.as_str())
                .collect()
        };
        assert_eq!(finds("tokyo storm"), ["tokyo-night-storm"]);
        assert_eq!(finds("rose dawn"), ["rose-pine-dawn"]);
        assert_eq!(finds("Rosé light"), ["rose-pine-dawn"]);
        assert_eq!(finds("gruvbox-light"), finds("gruvbox light"));
        assert!(finds("tokyonight").contains(&"tokyo-night"));
        assert!(finds("onedark").contains(&"one-dark"));
        assert_eq!(finds("custom"), ["my-night"]);
        assert_eq!(finds("my_night"), ["my-night"]);
        assert!(finds("zzz").is_empty());
    }

    #[test]
    fn the_kinds_split_the_themes_and_go_round() {
        for id in ThemeId::ALL {
            assert!(Kinds::All.has(*id));
            assert_ne!(Kinds::Dark.has(*id), Kinds::Light.has(*id), "{id}");
        }
        assert_eq!(Kinds::All.step(true), Kinds::Dark);
        assert_eq!(Kinds::All.step(false), Kinds::Light);
        assert_eq!(Kinds::Light.step(true), Kinds::All);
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
