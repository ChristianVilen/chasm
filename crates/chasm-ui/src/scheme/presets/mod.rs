//! Built-in preset colour schemes derived from upstream developer palettes.
//!
//! Each family submodule supplies its upstream swatches and 16-colour terminal
//! ANSI table (documenting verbatim vs derived ANSI slots), while
//! [`build_preset`] assembles the complete static [`ColorScheme`] and applies
//! minimal compile-time WCAG contrast calibration only where a raw swatch falls
//! below target contrast on an app surface.

mod dracula;
mod github;
mod gruvbox;
mod kanagawa;
mod nord;
mod one_dark;
mod rose_pine;
mod solarized;
mod tokyo_night;

use chasm_config::ThemeId;
use gpui::Rgba;

use super::contrast::{cap_highlight_alpha, composite_over, ensure_contrast_on_all};
use super::{
    ColorScheme, HighlightScheme, MarkupScheme, SyntaxScheme, TerminalScheme, alpha, mix, rgb,
    rgb_bytes, rgba, rgba_to_bytes,
};

pub use dracula::DRACULA;
pub use github::{GITHUB_DARK, GITHUB_LIGHT};
pub use gruvbox::{GRUVBOX_DARK, GRUVBOX_LIGHT};
pub use kanagawa::KANAGAWA;
pub use nord::NORD;
pub use one_dark::ONE_DARK;
pub use rose_pine::{ROSE_PINE, ROSE_PINE_DAWN, ROSE_PINE_MOON};
pub use solarized::{SOLARIZED_DARK, SOLARIZED_LIGHT};
pub use tokyo_night::{TOKYO_NIGHT, TOKYO_NIGHT_DAY, TOKYO_NIGHT_STORM};

pub(crate) const BLACK: Rgba = rgb(0x000000);
pub(crate) const WHITE: Rgba = rgb(0xffffff);

/// Primary text reserves extra headroom above 4.5:1 across interactive surfaces
/// so `text` stays visually stronger than `text2` and translucent selection /
/// search highlights retain usable alpha without eroding readability.
pub(crate) const MIN_PRIMARY_TEXT_CONTRAST: f64 = 5.4;

/// WCAG AA contrast floor for secondary text, accents, syntax, alerts, diffs,
/// highlights, and terminal foregrounds.
const MIN_AA_CONTRAST: f64 = 4.5;

/// Muted text sits strictly above [`MIN_FAINT_CONTRAST`] so dim palettes never
/// collapse `muted` and `faint` onto the same luminance stop.
const MIN_MUTED_CONTRAST: f64 = 4.35;

/// Minimum contrast floor for faint metadata, comments, and subtle status roles.
const MIN_FAINT_CONTRAST: f64 = 4.0;

/// WCAG non-text UI contrast floor for checkbox borders and hollow cursors.
const MIN_CONTROL_CONTRAST: f64 = 3.0;

/// Converts 16 `0xRRGGBB` hex entries into a terminal ANSI byte table.
pub(crate) const fn ansi(hex: [u32; 16]) -> [[u8; 3]; 16] {
    let mut out = [[0; 3]; 16];
    let mut i = 0;
    while i < 16 {
        out[i] = rgb_bytes(hex[i]);
        i += 1;
    }
    out
}

#[derive(Clone, Copy)]
pub(crate) struct SurfaceRamp {
    pub well: Rgba,
    pub bg: Rgba,
    pub panel: Rgba,
    pub panel2: Rgba,
    pub hover: Rgba,
    pub sel: Rgba,
    pub border: Rgba,
    pub edge: Rgba,
    pub edge_hover: Rgba,
}

#[derive(Clone, Copy)]
pub(crate) struct TextRamp {
    pub text: Rgba,
    pub strong: Rgba,
    pub text2: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,
}

#[derive(Clone, Copy)]
pub(crate) struct AccentSet {
    pub accent: Rgba,
    pub red: Rgba,
    pub green: Rgba,
    pub yellow: Rgba,
    pub orange: Rgba,
    pub purple: Rgba,
    pub cyan: Rgba,
    pub ask: Rgba,
    pub variable: Rgba,
}

#[derive(Clone, Copy)]
pub(crate) struct TerminalSpec {
    pub background: Rgba,
    pub foreground: Rgba,
    pub cursor: Rgba,
    pub selection: Rgba,
    pub ansi: [[u8; 3]; 16],
}

#[derive(Clone, Copy)]
pub(crate) struct PresetPalette {
    pub surfaces: SurfaceRamp,
    pub text: TextRamp,
    pub accents: AccentSet,
    pub terminal: TerminalSpec,
}

const fn ensure_neutral(fg: Rgba, bgs: &[Rgba], text: Rgba, pole: Rgba, min_ratio: f64) -> Rgba {
    let lifted = ensure_contrast_on_all(fg, bgs, text, min_ratio);
    ensure_contrast_on_all(lifted, bgs, pole, min_ratio)
}

/// Builds a static [`ColorScheme`] from `p`, deriving dark/light polarity from
/// `id.is_dark()`.
pub(crate) const fn build_preset(id: ThemeId, p: &PresetPalette) -> ColorScheme {
    let is_dark = id.is_dark();
    let pole = if is_dark { WHITE } else { BLACK };
    let s = p.surfaces;
    let t = p.text;
    let a = p.accents;
    let term = p.terminal;

    let on_accent = if is_dark { s.well } else { WHITE };
    let accent =
        ensure_contrast_on_all(a.accent, &[s.bg, s.panel, on_accent], pole, MIN_AA_CONTRAST);
    let red = ensure_contrast_on_all(a.red, &[s.bg, s.panel, s.well], pole, MIN_AA_CONTRAST);
    let green = ensure_contrast_on_all(a.green, &[s.bg, s.panel, s.well], pole, MIN_AA_CONTRAST);
    let yellow = ensure_contrast_on_all(a.yellow, &[s.bg, s.panel], pole, MIN_AA_CONTRAST);
    let orange = ensure_contrast_on_all(a.orange, &[s.bg, s.panel], pole, MIN_AA_CONTRAST);
    let purple = ensure_contrast_on_all(a.purple, &[s.bg, s.panel], pole, MIN_AA_CONTRAST);
    let cyan = ensure_contrast_on_all(a.cyan, &[s.bg, s.panel], pole, MIN_AA_CONTRAST);
    let ask = ensure_contrast_on_all(a.ask, &[s.bg], pole, MIN_FAINT_CONTRAST);
    let variable = ensure_contrast_on_all(a.variable, &[s.panel], pole, MIN_AA_CONTRAST);

    let diff_add_bg = composite_over(alpha(green, 0.13), s.well);
    let diff_rem_bg = composite_over(alpha(red, 0.12), s.well);

    let text = if is_dark {
        ensure_contrast_on_all(
            t.text,
            &[s.bg, s.panel, s.panel2, s.hover, s.sel],
            pole,
            MIN_PRIMARY_TEXT_CONTRAST,
        )
    } else {
        ensure_contrast_on_all(
            t.text,
            &[
                s.bg,
                s.panel,
                s.panel2,
                s.hover,
                s.sel,
                s.well,
                diff_add_bg,
                diff_rem_bg,
            ],
            pole,
            MIN_PRIMARY_TEXT_CONTRAST,
        )
    };
    let strong = if is_dark {
        ensure_contrast_on_all(t.strong, &[s.bg, s.panel2], pole, MIN_PRIMARY_TEXT_CONTRAST)
    } else {
        let base = ensure_contrast_on_all(
            t.strong,
            &[s.bg, s.panel2, s.well, diff_add_bg, diff_rem_bg],
            pole,
            MIN_PRIMARY_TEXT_CONTRAST,
        );
        if super::contrast::luminance(base) > super::contrast::luminance(text) {
            mix(text, 0.85, pole)
        } else {
            base
        }
    };
    let text2 = if is_dark {
        ensure_neutral(
            t.text2,
            &[s.bg, s.panel, s.hover, s.sel],
            text,
            pole,
            MIN_AA_CONTRAST,
        )
    } else {
        ensure_neutral(
            t.text2,
            &[
                s.bg,
                s.panel,
                s.hover,
                s.sel,
                s.well,
                diff_add_bg,
                diff_rem_bg,
            ],
            text,
            pole,
            MIN_AA_CONTRAST,
        )
    };
    let soft = ensure_neutral(t.text2, &[s.well], text, pole, MIN_AA_CONTRAST);
    let muted = ensure_neutral(t.muted, &[s.bg, s.well], text, pole, MIN_MUTED_CONTRAST);
    let faint = ensure_neutral(t.faint, &[s.bg, s.well], text, pole, MIN_FAINT_CONTRAST);

    let (diff_added, diff_removed, syntax) = if is_dark {
        let comment = ensure_neutral(t.faint, &[s.panel], text, pole, MIN_FAINT_CONTRAST);
        (
            ensure_contrast_on_all(mix(green, 0.72, text), &[s.bg], WHITE, MIN_AA_CONTRAST),
            ensure_contrast_on_all(mix(red, 0.72, text), &[s.bg], WHITE, MIN_AA_CONTRAST),
            SyntaxScheme {
                keyword: purple,
                string: green,
                number: orange,
                ty: yellow,
                function: accent,
                comment,
                variable,
                tag: accent,
                heading: accent,
                list_marker: cyan,
                inserted: green,
                deleted: red,
                changed: yellow,
                diff_range: purple,
                invalid: red,
            },
        )
    } else {
        let diff_added =
            ensure_contrast_on_all(green, &[s.bg, s.well, diff_add_bg], pole, MIN_AA_CONTRAST);
        let diff_removed =
            ensure_contrast_on_all(red, &[s.bg, s.well, diff_rem_bg], pole, MIN_AA_CONTRAST);
        let syntax_surfaces = [s.panel, s.well, diff_add_bg, diff_rem_bg];
        let syn_purple = ensure_contrast_on_all(purple, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let syn_green = ensure_contrast_on_all(green, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let syn_orange = ensure_contrast_on_all(orange, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let syn_yellow = ensure_contrast_on_all(yellow, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let syn_accent = ensure_contrast_on_all(accent, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let syn_variable =
            ensure_contrast_on_all(variable, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let syn_cyan = ensure_contrast_on_all(cyan, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let syn_red = ensure_contrast_on_all(red, &syntax_surfaces, pole, MIN_AA_CONTRAST);
        let comment = ensure_neutral(t.faint, &syntax_surfaces, text, pole, MIN_FAINT_CONTRAST);
        (
            diff_added,
            diff_removed,
            SyntaxScheme {
                keyword: syn_purple,
                string: syn_green,
                number: syn_orange,
                ty: syn_yellow,
                function: syn_accent,
                comment,
                variable: syn_variable,
                tag: syn_accent,
                heading: syn_accent,
                list_marker: syn_cyan,
                inserted: syn_green,
                deleted: syn_red,
                changed: syn_yellow,
                diff_range: syn_purple,
                invalid: syn_red,
            },
        )
    };

    let hl_surfaces = [s.bg, s.panel2];
    let highlights = if is_dark {
        HighlightScheme {
            selection: cap_highlight_alpha(
                mix(accent, 0.55, s.well),
                0.42,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
            inactive_selection: s.sel,
            found: cap_highlight_alpha(
                mix(yellow, 0.46, s.well),
                0.34,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
            found_current: cap_highlight_alpha(
                mix(orange, 0.48, s.well),
                0.44,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
            find_bar_found: cap_highlight_alpha(
                mix(yellow, 0.48, s.well),
                0.38,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
            find_bar_current: cap_highlight_alpha(
                mix(orange, 0.50, s.well),
                0.48,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
        }
    } else {
        // Light-mode highlights use brighter washes (yellow for ordinary
        // matches, warm orange for the active match) so the focused match stays
        // clearly stronger than ordinary matches without eroding text contrast.
        let found_tint = mix(a.yellow, 0.65, WHITE);
        let current_tint = mix(a.orange, 0.72, WHITE);
        let found_current =
            cap_highlight_alpha(current_tint, 0.44, text, &hl_surfaces, MIN_AA_CONTRAST);
        let found_cap = if found_current.a * 0.60 < 0.22 {
            found_current.a * 0.60
        } else {
            0.22
        };
        let find_bar_current =
            cap_highlight_alpha(current_tint, 0.48, text, &hl_surfaces, MIN_AA_CONTRAST);
        let find_bar_cap = if find_bar_current.a * 0.60 < 0.24 {
            find_bar_current.a * 0.60
        } else {
            0.24
        };
        HighlightScheme {
            selection: cap_highlight_alpha(
                mix(a.accent, 0.75, WHITE),
                0.24,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
            inactive_selection: s.sel,
            found: cap_highlight_alpha(found_tint, found_cap, text, &hl_surfaces, MIN_AA_CONTRAST),
            found_current,
            find_bar_found: cap_highlight_alpha(
                found_tint,
                find_bar_cap,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
            find_bar_current,
        }
    };

    let checkbox_unchecked_bg = if is_dark { s.panel2 } else { WHITE };
    let checkbox_unchecked_border = ensure_neutral(
        faint,
        &[s.bg, checkbox_unchecked_bg],
        text,
        pole,
        MIN_CONTROL_CONTRAST,
    );

    let term_fg =
        ensure_contrast_on_all(term.foreground, &[term.background], pole, MIN_AA_CONTRAST);
    let term_bright_fg = ensure_contrast_on_all(strong, &[term.background], pole, MIN_AA_CONTRAST);
    let term_cursor =
        ensure_contrast_on_all(term.cursor, &[term.background], pole, MIN_AA_CONTRAST);
    let term_hollow = ensure_neutral(faint, &[term.background], text, pole, MIN_CONTROL_CONTRAST);

    // Light schemes derive their dark annotation veil and lightbox scrim from
    // the theme's own dark ink so warm palettes avoid a cool indigo cast.
    let light_veil = mix(strong, 0.20, BLACK);

    ColorScheme {
        id,
        is_dark,

        bg: s.bg,
        panel: s.panel,
        panel_low: mix(s.bg, 0.45, s.panel),
        panel2: s.panel2,
        hover: s.hover,
        sel: s.sel,
        border: s.border,
        edge: s.edge,
        edge_hover: s.edge_hover,
        ring: alpha(accent, if is_dark { 0.22 } else { 0.28 }),
        stripe: s.edge,
        well: s.well,

        text,
        text2,
        image_canvas: WHITE,
        strong,
        soft,
        muted,
        faint,

        run: green,
        wait: yellow,
        fail: red,
        hot: orange,
        merged: purple,
        draft: muted,
        done: cyan,
        accent,
        on_accent,
        ask,
        claude: orange,

        diff_added,
        diff_removed,

        wash: if is_dark {
            rgba(0xffffff12)
        } else {
            alpha(text, 0.08)
        },
        wash_dark: rgba(0x00000024),
        popup_scrim: if is_dark {
            alpha(s.well, 0.42)
        } else {
            alpha(text, 0.16)
        },
        modal_scrim: if is_dark {
            alpha(s.well, 0.62)
        } else {
            alpha(text, 0.28)
        },
        lightbox_scrim: if is_dark {
            alpha(s.well, 0.86)
        } else {
            alpha(light_veil, 0.83)
        },
        shadow: if is_dark {
            alpha(BLACK, 0.45)
        } else {
            alpha(text, 0.16)
        },
        scroll_edge: if is_dark {
            alpha(BLACK, 0.38)
        } else {
            alpha(text, 0.14)
        },
        modal_ring: if is_dark {
            alpha(BLACK, 0.50)
        } else {
            alpha(text, 0.14)
        },
        modal_shadow: if is_dark {
            alpha(BLACK, 0.55)
        } else {
            alpha(text, 0.20)
        },
        popup_ring: if is_dark {
            alpha(BLACK, 0.45)
        } else {
            alpha(text, 0.12)
        },
        popup_shadow: if is_dark {
            alpha(BLACK, 0.50)
        } else {
            alpha(text, 0.16)
        },
        float_shadow: if is_dark {
            alpha(BLACK, 0.45)
        } else {
            alpha(text, 0.14)
        },
        quote_shadow: if is_dark {
            alpha(BLACK, 0.40)
        } else {
            alpha(text, 0.12)
        },
        annotate_veil: if is_dark { s.well } else { light_veil },

        highlights,

        syntax,

        markup: MarkupScheme {
            checkbox_checked: accent,
            checkbox_check: on_accent,
            checkbox_unchecked_bg,
            checkbox_unchecked_border,
            alert_note: accent,
            alert_tip: green,
            alert_important: purple,
            alert_warning: yellow,
            alert_caution: red,
        },

        terminal: TerminalScheme {
            foreground: rgba_to_bytes(term_fg),
            background: rgba_to_bytes(term.background),
            bright_foreground: rgba_to_bytes(term_bright_fg),
            cursor: rgba_to_bytes(term_cursor),
            cursor_text: rgba_to_bytes(term.background),
            hollow_cursor: rgba_to_bytes(term_hollow),
            selection: rgba_to_bytes(term.selection),
            ansi: term.ansi,
            dim_toward_bg: true,
        },
    }
}
