//! Icons compiled into the binary, served to `svg()` and `img()` by path.
//! A host with images of its own serves them beside these through
//! [`Assets::load`].

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub const CHECK_ICON: &str = "icons/check.svg";
/// GitHub's alert octicons (Primer, MIT).
pub const ALERT_NOTE_ICON: &str = "icons/alert-note.svg";
pub const ALERT_TIP_ICON: &str = "icons/alert-tip.svg";
pub const ALERT_IMPORTANT_ICON: &str = "icons/alert-important.svg";
pub const ALERT_WARNING_ICON: &str = "icons/alert-warning.svg";
pub const ALERT_CAUTION_ICON: &str = "icons/alert-caution.svg";

/// The find bar's glyphs.
pub const SEARCH_ICON: &str = "icons/search.svg";
pub const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
/// Ends a menu row that leads to another menu.
pub const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
pub const X_ICON: &str = "icons/x.svg";

const ASSETS: &[(&str, &[u8])] = &[
    (CHECK_ICON, include_bytes!("../assets/icons/check.svg")),
    (SEARCH_ICON, include_bytes!("../assets/icons/search.svg")),
    (
        CHEVRON_DOWN_ICON,
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
    (
        CHEVRON_RIGHT_ICON,
        include_bytes!("../assets/icons/chevron-right.svg"),
    ),
    (X_ICON, include_bytes!("../assets/icons/x.svg")),
    (
        ALERT_NOTE_ICON,
        include_bytes!("../assets/icons/alert-note.svg"),
    ),
    (
        ALERT_TIP_ICON,
        include_bytes!("../assets/icons/alert-tip.svg"),
    ),
    (
        ALERT_IMPORTANT_ICON,
        include_bytes!("../assets/icons/alert-important.svg"),
    ),
    (
        ALERT_WARNING_ICON,
        include_bytes!("../assets/icons/alert-warning.svg"),
    ),
    (
        ALERT_CAUTION_ICON,
        include_bytes!("../assets/icons/alert-caution.svg"),
    ),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ASSETS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ASSETS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::new_static(name))
            .collect())
    }
}
