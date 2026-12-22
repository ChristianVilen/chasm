//! Colour schemes for the app: chasm's default dark theme, the four official
//! Catppuccin flavours, 16 classic dark and light developer themes, and those
//! derived from the user's theme files ([`custom`]).
//!
//! Each scheme is a plain `'static` [`ColorScheme`] value holding every colour
//! role used across UI chrome, overlays, shadows, selection/find highlights,
//! syntax highlighting, markdown widgets, and terminals.

pub mod catppuccin;
mod contrast;
mod custom;
pub mod default;
pub mod presets;
#[cfg(test)]
mod tests;

use chasm_config::{SpinnerColor, ThemeId};
use gpui::Rgba;

pub use catppuccin::{FRAPPE, LATTE, MACCHIATO, MOCHA};
pub use contrast::contrast;
pub use default::DEFAULT;
pub use presets::{
    DRACULA, GITHUB_DARK, GITHUB_LIGHT, GRUVBOX_DARK, GRUVBOX_LIGHT, KANAGAWA, NORD, ONE_DARK,
    ROSE_PINE, ROSE_PINE_DAWN, ROSE_PINE_MOON, SOLARIZED_DARK, SOLARIZED_LIGHT, TOKYO_NIGHT,
    TOKYO_NIGHT_DAY, TOKYO_NIGHT_STORM,
};

/// Opaque RGB colour from a `0xRRGGBB` hex literal.
pub(crate) const fn rgb(hex: u32) -> Rgba {
    rgba((hex << 8) | 0xff)
}

/// RGBA colour from a `0xRRGGBBAA` hex literal.
pub(crate) const fn rgba(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 24) & 0xff) as f32 / 255.,
        g: ((hex >> 16) & 0xff) as f32 / 255.,
        b: ((hex >> 8) & 0xff) as f32 / 255.,
        a: (hex & 0xff) as f32 / 255.,
    }
}

/// `color` at `alpha` (0 to 1).
pub const fn alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// `a` mixed into `b` at `weight` (0 to 1), as CSS's
/// `color-mix(in srgb, a weight, b)`: the channels are weighted by
/// their alpha, so a transparent side adds no colour.
pub const fn mix(a: Rgba, weight: f32, b: Rgba) -> Rgba {
    let wa = a.a * weight;
    let wb = b.a * (1. - weight);
    let alpha = wa + wb;
    if alpha == 0. {
        return Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 0.,
        };
    }
    Rgba {
        r: (a.r * wa + b.r * wb) / alpha,
        g: (a.g * wa + b.g * wb) / alpha,
        b: (a.b * wa + b.b * wb) / alpha,
        a: alpha,
    }
}

/// `[r, g, b]` bytes from a `0xRRGGBB` hex literal.
pub(crate) const fn rgb_bytes(hex: u32) -> [u8; 3] {
    [
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    ]
}

/// Converts a normalised [`Rgba`] colour's RGB channels to rounded `u8` bytes.
pub(crate) const fn rgba_to_bytes(c: Rgba) -> [u8; 3] {
    const fn chan(v: f32) -> u8 {
        if v <= 0. {
            0
        } else if v >= 1. {
            255
        } else {
            (v * 255. + 0.5) as u8
        }
    }
    [chan(c.r), chan(c.g), chan(c.b)]
}

/// A complete colour scheme for the application.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorScheme {
    pub id: ThemeId,
    pub is_dark: bool,

    // Surfaces and borders
    pub bg: Rgba,
    pub panel: Rgba,
    pub panel_low: Rgba,
    pub panel2: Rgba,
    pub hover: Rgba,
    pub sel: Rgba,
    pub border: Rgba,
    pub edge: Rgba,
    pub edge_hover: Rgba,
    pub ring: Rgba,
    pub stripe: Rgba,
    pub well: Rgba,

    // Text hierarchy
    pub text: Rgba,
    pub text2: Rgba,
    pub image_canvas: Rgba,
    pub strong: Rgba,
    pub soft: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,

    // Semantic accents and status tones
    pub run: Rgba,
    pub wait: Rgba,
    pub fail: Rgba,
    pub hot: Rgba,
    pub merged: Rgba,
    pub draft: Rgba,
    pub done: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub ask: Rgba,
    pub claude: Rgba,

    // Diff text
    pub diff_added: Rgba,
    pub diff_removed: Rgba,

    // Washes, scrims, shadows and veils
    pub wash: Rgba,
    pub wash_dark: Rgba,
    pub popup_scrim: Rgba,
    pub modal_scrim: Rgba,
    pub lightbox_scrim: Rgba,
    pub shadow: Rgba,
    pub scroll_edge: Rgba,
    pub modal_ring: Rgba,
    pub modal_shadow: Rgba,
    pub popup_ring: Rgba,
    pub popup_shadow: Rgba,
    pub float_shadow: Rgba,
    pub quote_shadow: Rgba,
    /// Base opaque RGB combined with a caller-supplied alpha when dimming a
    /// live webpage during browser annotation.
    pub annotate_veil: Rgba,

    // Domain sub-schemes
    pub highlights: HighlightScheme,
    pub syntax: SyntaxScheme,
    pub markup: MarkupScheme,
    pub terminal: TerminalScheme,
}

impl ColorScheme {
    /// Resolves a configured `ui.spinner_color` against this scheme, adjusting
    /// every named colour to the active light or dark theme.
    pub fn spinner_color(&self, color: SpinnerColor) -> Rgba {
        match color {
            SpinnerColor::Green => self.run,
            SpinnerColor::Accent => self.accent,
            SpinnerColor::Cyan => self.cyan(),
            SpinnerColor::Amber => self.wait,
            SpinnerColor::Purple => self.merged,
            SpinnerColor::Coral => self.hot,
            SpinnerColor::Neutral => self.text2,
            SpinnerColor::Hex { r, g, b } => Rgba {
                r: r as f32 / 255.,
                g: g as f32 / 255.,
                b: b as f32 / 255.,
                a: 1.,
            },
        }
    }

    fn cyan(&self) -> Rgba {
        if matches!(self.id, ThemeId::Default) {
            return self.syntax.ty;
        }
        let [r, g, b] = if self.is_dark {
            self.terminal.ansi[14]
        } else {
            self.terminal.ansi[6]
        };
        let raw = Rgba {
            r: r as f32 / 255.,
            g: g as f32 / 255.,
            b: b as f32 / 255.,
            a: 1.,
        };
        let toward = if self.is_dark {
            rgb(0xffffff)
        } else {
            rgb(0x000000)
        };
        contrast::ensure_contrast_on_all(raw, &[self.bg, self.panel, self.sel], toward, 4.5)
    }
}

/// Selection and search-match highlight tints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighlightScheme {
    pub selection: Rgba,
    pub inactive_selection: Rgba,
    pub found: Rgba,
    pub found_current: Rgba,
    pub find_bar_found: Rgba,
    pub find_bar_current: Rgba,
}

/// Syntax highlighting tokens for code blocks and diffs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntaxScheme {
    pub keyword: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub ty: Rgba,
    pub function: Rgba,
    pub comment: Rgba,
    pub variable: Rgba,
    pub tag: Rgba,
    pub heading: Rgba,
    pub list_marker: Rgba,
    pub inserted: Rgba,
    pub deleted: Rgba,
    pub changed: Rgba,
    pub diff_range: Rgba,
    pub invalid: Rgba,
}

/// Colours for markdown task checkboxes and GitHub-style alerts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkupScheme {
    pub checkbox_checked: Rgba,
    pub checkbox_check: Rgba,
    pub checkbox_unchecked_bg: Rgba,
    pub checkbox_unchecked_border: Rgba,
    pub alert_note: Rgba,
    pub alert_tip: Rgba,
    pub alert_important: Rgba,
    pub alert_warning: Rgba,
    pub alert_caution: Rgba,
}

/// Dependency-neutral RGB triples for terminal rendering and OSC palette
/// replies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalScheme {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub bright_foreground: [u8; 3],
    pub cursor: [u8; 3],
    pub cursor_text: [u8; 3],
    pub hollow_cursor: [u8; 3],
    pub selection: [u8; 3],
    /// ANSI palette entries 0..8 (normal) followed by 8..16 (bright).
    pub ansi: [[u8; 3]; 16],
    /// Whether `Dim*` named colours blend toward `background` instead of
    /// scaling toward black.
    pub dim_toward_bg: bool,
}

/// Returns the [`ColorScheme`] for `id`.
pub fn get(id: ThemeId) -> &'static ColorScheme {
    match id {
        ThemeId::Default => &DEFAULT,
        ThemeId::CatppuccinLatte => &LATTE,
        ThemeId::CatppuccinFrappe => &FRAPPE,
        ThemeId::CatppuccinMacchiato => &MACCHIATO,
        ThemeId::CatppuccinMocha => &MOCHA,
        ThemeId::TokyoNight => &TOKYO_NIGHT,
        ThemeId::TokyoNightStorm => &TOKYO_NIGHT_STORM,
        ThemeId::TokyoNightDay => &TOKYO_NIGHT_DAY,
        ThemeId::GruvboxDark => &GRUVBOX_DARK,
        ThemeId::GruvboxLight => &GRUVBOX_LIGHT,
        ThemeId::Nord => &NORD,
        ThemeId::Dracula => &DRACULA,
        ThemeId::RosePine => &ROSE_PINE,
        ThemeId::RosePineMoon => &ROSE_PINE_MOON,
        ThemeId::RosePineDawn => &ROSE_PINE_DAWN,
        ThemeId::OneDark => &ONE_DARK,
        ThemeId::SolarizedDark => &SOLARIZED_DARK,
        ThemeId::SolarizedLight => &SOLARIZED_LIGHT,
        ThemeId::GitHubDark => &GITHUB_DARK,
        ThemeId::GitHubLight => &GITHUB_LIGHT,
        ThemeId::Kanagawa => &KANAGAWA,
        ThemeId::Custom(theme) => custom::scheme(theme),
    }
}
