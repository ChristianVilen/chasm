//! Built-in preset colour schemes derived from upstream developer palettes.
//!
//! Each family submodule supplies its upstream swatches and 16-colour terminal
//! ANSI table (documenting verbatim vs derived ANSI slots), while
//! [`build_preset`] assembles the complete static [`ColorScheme`] and applies
//! minimal compile-time WCAG contrast calibration only where a raw swatch falls
//! below target contrast on an app surface.

mod alabaster;
mod andromeda;
mod apprentice;
mod aura;
mod ayu;
mod cobalt2;
mod cyberdream;
mod doom_one;
mod dracula;
mod everforest;
mod flexoki;
mod github;
mod gruvbox;
mod gruvbox_material;
mod halcyon;
mod horizon;
mod houston;
mod iceberg;
mod kanagawa;
mod material;
mod melange;
mod moonfly;
mod moonlight;
mod night_owl;
mod nightfly;
mod nightfox;
mod noctis;
mod nord;
mod nordic;
mod oceanic_next;
mod one_dark;
mod one_half;
mod one_light;
mod oxocarbon;
mod railscasts;
mod rose_pine;
mod selenized;
mod seti;
mod shades_of_purple;
mod snazzy;
mod solarized;
mod sonokai;
mod spacegray;
mod srcery;
mod synthwave_84;
mod tender;
mod tokyo_night;
mod tomorrow;
mod vague;
mod vesper;
mod vitesse;
mod vs_code;
mod xcode;
mod zenbones;
mod zero_x96f;

use chasm_config::ThemeId;
use gpui::Rgba;

use super::contrast::{
    cap_highlight_alpha, composite_over, ensure_contrast_on_all, ensure_readable,
};
use super::{
    ChartScheme, ColorScheme, HighlightScheme, MarkupScheme, SyntaxScheme, TerminalScheme, alpha,
    mix, rgb, rgb_bytes, rgba, rgba_to_bytes,
};
use super::{DIFF_ADDED_TINT, DIFF_REMOVED_TINT, diff_mark};

pub use alabaster::ALABASTER;
pub use andromeda::ANDROMEDA;
pub use apprentice::APPRENTICE;
pub use aura::AURA;
pub use ayu::{AYU_DARK, AYU_LIGHT, AYU_MIRAGE};
pub use cobalt2::COBALT2;
pub use cyberdream::CYBERDREAM;
pub use doom_one::DOOM_ONE;
pub use dracula::DRACULA;
pub use everforest::{EVERFOREST_DARK, EVERFOREST_LIGHT};
pub use flexoki::{FLEXOKI_DARK, FLEXOKI_LIGHT};
pub use github::{GITHUB_DARK, GITHUB_DARK_DIMMED, GITHUB_DARK_HIGH_CONTRAST, GITHUB_LIGHT};
pub use gruvbox::{GRUVBOX_DARK, GRUVBOX_LIGHT};
pub use gruvbox_material::{GRUVBOX_MATERIAL_DARK, GRUVBOX_MATERIAL_LIGHT};
pub use halcyon::HALCYON;
pub use horizon::HORIZON;
pub use houston::HOUSTON;
pub use iceberg::{ICEBERG_DARK, ICEBERG_LIGHT};
pub use kanagawa::{KANAGAWA, KANAGAWA_DRAGON, KANAGAWA_LOTUS};
pub use material::{MATERIAL_DARKER, MATERIAL_OCEAN, MATERIAL_PALENIGHT};
pub use melange::{MELANGE_DARK, MELANGE_LIGHT};
pub use moonfly::MOONFLY;
pub use moonlight::MOONLIGHT;
pub use night_owl::{LIGHT_OWL, NIGHT_OWL};
pub use nightfly::NIGHTFLY;
pub use nightfox::{CARBONFOX, DAWNFOX, DAYFOX, DUSKFOX, NIGHTFOX, TERAFOX};
pub use noctis::{NOCTIS, NOCTIS_LUX};
pub use nord::NORD;
pub use nordic::NORDIC;
pub use oceanic_next::OCEANIC_NEXT;
pub use one_dark::ONE_DARK;
pub use one_half::{ONE_HALF_DARK, ONE_HALF_LIGHT};
pub use one_light::ONE_LIGHT;
pub use oxocarbon::OXOCARBON;
pub use railscasts::RAILSCASTS;
pub use rose_pine::{ROSE_PINE, ROSE_PINE_DAWN, ROSE_PINE_MOON};
pub use selenized::{SELENIZED_DARK, SELENIZED_LIGHT};
pub use seti::SETI;
pub use shades_of_purple::SHADES_OF_PURPLE;
pub use snazzy::SNAZZY;
pub use solarized::{SOLARIZED_DARK, SOLARIZED_LIGHT};
pub use sonokai::SONOKAI;
pub use spacegray::SPACEGRAY;
pub use srcery::SRCERY;
pub use synthwave_84::SYNTHWAVE_84;
pub use tender::TENDER;
pub use tokyo_night::{TOKYO_NIGHT, TOKYO_NIGHT_DAY, TOKYO_NIGHT_MOON, TOKYO_NIGHT_STORM};
pub use tomorrow::{TOMORROW, TOMORROW_NIGHT, TOMORROW_NIGHT_BLUE, TOMORROW_NIGHT_EIGHTIES};
pub use vague::VAGUE;
pub use vesper::VESPER;
pub use vitesse::{VITESSE_DARK, VITESSE_LIGHT};
pub use vs_code::{ABYSS, KIMBIE_DARK, MONOKAI, QUIET_LIGHT, VS_CODE_DARK, VS_CODE_LIGHT};
pub use xcode::{XCODE_DARK, XCODE_LIGHT};
pub use zenbones::{ZENBONES_DARK, ZENBONES_LIGHT};
pub use zero_x96f::HEX_96F;

pub(crate) const BLACK: Rgba = rgb(0x000000);
pub(crate) const WHITE: Rgba = rgb(0xffffff);

/// Primary text reserves extra headroom above 4.5:1 on the surfaces it is read on
/// so `text` stays visually stronger than `text2` and translucent selection /
/// search highlights retain usable alpha without eroding readability.
pub(crate) const MIN_PRIMARY_TEXT_CONTRAST: f64 = 5.4;

/// Primary text's floor where it only passes: hovered and selected rows, and
/// diffs. Above [`MIN_AA_CONTRAST`], or `text2` would catch up with it there.
const MIN_ROW_TEXT_CONTRAST: f64 = 5.0;

/// WCAG AA contrast floor for secondary text, accents, alerts, diffs,
/// highlights, and terminal foregrounds.
const MIN_AA_CONTRAST: f64 = 4.5;

/// Muted text sits strictly above [`MIN_FAINT_CONTRAST`] so dim palettes never
/// collapse `muted` and `faint` onto the same luminance stop.
const MIN_MUTED_CONTRAST: f64 = 4.35;

/// Minimum contrast floor for faint metadata and subtle status roles.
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
    /// As upstream has them: [`build_preset`] moves those hard to read.
    pub syntax: SyntaxScheme,
    pub terminal: TerminalSpec,
}

const fn ensure_neutral(fg: Rgba, bgs: &[Rgba], text: Rgba, pole: Rgba, min_ratio: f64) -> Rgba {
    let lifted = ensure_contrast_on_all(fg, bgs, text, min_ratio);
    ensure_contrast_on_all(lifted, bgs, pole, min_ratio)
}

const fn lesser(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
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
    let accent = ensure_readable(
        a.accent,
        &[s.bg, s.panel, on_accent],
        is_dark,
        MIN_AA_CONTRAST,
    );
    let red = ensure_readable(a.red, &[s.bg, s.panel, s.well], is_dark, MIN_AA_CONTRAST);
    let green = ensure_readable(a.green, &[s.bg, s.panel, s.well], is_dark, MIN_AA_CONTRAST);
    let yellow = ensure_readable(a.yellow, &[s.bg, s.panel], is_dark, MIN_AA_CONTRAST);
    let orange = ensure_readable(a.orange, &[s.bg, s.panel], is_dark, MIN_AA_CONTRAST);
    let purple = ensure_readable(a.purple, &[s.bg, s.panel], is_dark, MIN_AA_CONTRAST);
    let cyan = ensure_readable(a.cyan, &[s.bg, s.panel], is_dark, MIN_AA_CONTRAST);
    let ask = ensure_readable(a.ask, &[s.bg], is_dark, MIN_FAINT_CONTRAST);

    let diff_add_bg = composite_over(alpha(green, DIFF_ADDED_TINT), s.well);
    let diff_rem_bg = composite_over(alpha(red, DIFF_REMOVED_TINT), s.well);

    // On light themes text is also what code in no class is drawn in, on wells
    // that may be darker than any row.
    let (deepest, added, removed) = if is_dark {
        (s.bg, s.bg, s.bg)
    } else {
        (s.well, diff_add_bg, diff_rem_bg)
    };
    let text = ensure_readable(
        ensure_readable(
            t.text,
            &[s.bg, s.panel, s.panel2],
            is_dark,
            MIN_PRIMARY_TEXT_CONTRAST,
        ),
        &[s.hover, s.sel, deepest, added, removed],
        is_dark,
        MIN_ROW_TEXT_CONTRAST,
    );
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
    let text2 = ensure_readable(
        t.text2,
        &[s.bg, s.panel, s.hover, s.sel, deepest, added, removed],
        is_dark,
        MIN_AA_CONTRAST,
    );
    let soft = ensure_readable(t.text2, &[s.well], is_dark, MIN_AA_CONTRAST);
    let muted = ensure_readable(t.muted, &[s.bg, s.well], is_dark, MIN_MUTED_CONTRAST);
    let faint = ensure_readable(t.faint, &[s.bg, s.well], is_dark, MIN_FAINT_CONTRAST);

    let syntax = p.syntax.readable(&[s.bg, s.panel], is_dark);
    let well_syntax = p
        .syntax
        .readable(&[s.well, diff_add_bg, diff_rem_bg], is_dark);
    let (diff_added, diff_removed) = if is_dark {
        (
            ensure_contrast_on_all(mix(green, 0.72, text), &[s.bg], WHITE, MIN_AA_CONTRAST),
            ensure_contrast_on_all(mix(red, 0.72, text), &[s.bg], WHITE, MIN_AA_CONTRAST),
        )
    } else {
        (
            ensure_readable(
                green,
                &[s.bg, s.well, diff_add_bg],
                is_dark,
                MIN_AA_CONTRAST,
            ),
            ensure_readable(red, &[s.bg, s.well, diff_rem_bg], is_dark, MIN_AA_CONTRAST),
        )
    };

    let hl_surfaces = [s.bg, s.panel2];
    let highlights = if is_dark {
        // The match at hand is as strong as text on it allows, and the others
        // stay clearly weaker, where dim text leaves room for little.
        let found_current = cap_highlight_alpha(
            mix(orange, 0.50, s.well),
            0.85,
            text,
            &hl_surfaces,
            MIN_AA_CONTRAST,
        );
        let found = cap_highlight_alpha(
            mix(yellow, 0.50, s.well),
            lesser(found_current.a * 0.6, 0.32),
            text,
            &hl_surfaces,
            MIN_AA_CONTRAST,
        );
        HighlightScheme {
            selection: cap_highlight_alpha(
                mix(accent, 0.55, s.well),
                0.42,
                text,
                &hl_surfaces,
                MIN_AA_CONTRAST,
            ),
            inactive_selection: s.sel,
            found,
            found_current,
            find_bar_found: found,
            find_bar_current: found_current,
        }
    } else {
        // Light-mode highlights use brighter washes (yellow for ordinary
        // matches, warm orange for the active match) so the focused match stays
        // clearly stronger than ordinary matches without eroding text contrast.
        let found_tint = mix(a.yellow, 0.95, WHITE);
        let current_tint = mix(a.orange, 0.72, WHITE);
        let found_current =
            cap_highlight_alpha(current_tint, 0.44, text, &hl_surfaces, MIN_AA_CONTRAST);
        let found_cap = lesser(found_current.a * 0.65, 0.34);
        let find_bar_current =
            cap_highlight_alpha(current_tint, 0.48, text, &hl_surfaces, MIN_AA_CONTRAST);
        let find_bar_cap = lesser(find_bar_current.a * 0.65, 0.38);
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
        diff_added_mark: diff_mark(green, DIFF_ADDED_TINT, s.well, &well_syntax, text2, is_dark),
        diff_removed_mark: diff_mark(red, DIFF_REMOVED_TINT, s.well, &well_syntax, text2, is_dark),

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

        chart: ChartScheme::on(is_dark),

        highlights,

        syntax,
        well_syntax,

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
