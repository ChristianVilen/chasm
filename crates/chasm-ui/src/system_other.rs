//! The system appearance the theme follows, from gpui's window appearance.
//! These platforms report no Reduce Transparency or Reduce Motion setting.

use gpui::App;

pub struct AppearanceObserver;

pub fn observe_appearance(_: &mut App) -> AppearanceObserver {
    AppearanceObserver
}

pub fn window_dark(window: &gpui::Window, _: &App) -> bool {
    matches!(
        window.appearance(),
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    )
}

pub fn system_dark(cx: &App) -> bool {
    matches!(
        cx.window_appearance(),
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    )
}

pub fn reduce_transparency() -> bool {
    false
}

pub fn reduce_motion() -> bool {
    false
}

/// Drops whatever an input method is composing in `window`; elsewhere
/// than macOS, a composition goes with the input that had it.
pub fn discard_composition(_: &gpui::Window) {}
