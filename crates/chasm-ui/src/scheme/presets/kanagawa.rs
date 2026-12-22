//! Official Kanagawa Wave palette (`rebelot/kanagawa.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const SUMI_INK0: Rgba = rgb(0x16161d);
const SUMI_INK2: Rgba = rgb(0x1a1a22);
const SUMI_INK3: Rgba = rgb(0x1f1f28);
const SUMI_INK4: Rgba = rgb(0x2a2a37);
const SUMI_INK5: Rgba = rgb(0x363646);
const SUMI_INK6: Rgba = rgb(0x54546d);
const WAVE_BLUE2: Rgba = rgb(0x2d4f67);

const FUJI_WHITE: Rgba = rgb(0xdcd7ba);
const OLD_WHITE: Rgba = rgb(0xc8c093);
const FUJI_GRAY: Rgba = rgb(0x727169);

const KANAGAWA_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: SUMI_INK0,
        bg: SUMI_INK3,
        panel: SUMI_INK2,
        panel2: SUMI_INK4,
        hover: SUMI_INK5,
        // Upstream selects with its wave blues, too strong for whole rows.
        sel: mix(SUMI_INK5, 0.65, SUMI_INK6),
        border: SUMI_INK5,
        edge: mix(SUMI_INK5, 0.50, SUMI_INK6),
        edge_hover: SUMI_INK6,
    },
    text: TextRamp {
        text: FUJI_WHITE,
        strong: mix(FUJI_WHITE, 0.80, WHITE),
        text2: OLD_WHITE,
        muted: mix(OLD_WHITE, 0.55, FUJI_GRAY),
        faint: FUJI_GRAY,
    },
    accents: AccentSet {
        accent: rgb(0x7e9cd8),
        // Peach red: wave red is close to the pink of `ask`.
        red: rgb(0xff5d62),
        green: rgb(0x98bb6c),
        yellow: rgb(0xe6c384),
        orange: rgb(0xffa066),
        purple: rgb(0x957fb8),
        cyan: rgb(0x7aa89f),
        ask: rgb(0xd27e99),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x957fb8),
        operator: rgb(0xc0a36e),
        punctuation: rgb(0x9cabca),
        string: rgb(0x98bb6c),
        escape: rgb(0xc0a36e),
        regexp: rgb(0xc0a36e),
        number: rgb(0xd27e99),
        constant: rgb(0xffa066),
        ty: rgb(0x7aa89f),
        // Neovim links built-in types to `Special`.
        builtin_type: rgb(0x7fb4ca),
        function: rgb(0x7e9cd8),
        builtin_function: rgb(0x7fb4ca),
        macro_: rgb(0xe46876),
        variable: FUJI_WHITE,
        builtin_variable: rgb(0xe46876),
        parameter: rgb(0xb8b4d0),
        property: rgb(0xe6c384),
        key: rgb(0xe6c384),
        tag: rgb(0x7fb4ca),
        attribute: rgb(0xe6c384),
        annotation: rgb(0xffa066),
        comment: FUJI_GRAY,
        heading: rgb(0x7e9cd8),
        list_marker: rgb(0x7fb4ca),
        inserted: rgb(0x76946a),
        deleted: rgb(0xc34043),
        changed: rgb(0xdca561),
        diff_range: rgb(0x957fb8),
        invalid: rgb(0xe82424),
    },
    terminal: TerminalSpec {
        background: SUMI_INK3,
        foreground: FUJI_WHITE,
        cursor: OLD_WHITE,
        selection: WAVE_BLUE2,
        // Upstream's `term` table
        ansi: ansi([
            0x16161d, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
            0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba,
        ]),
    },
};

/// Kanagawa (Wave, dark).
pub static KANAGAWA: ColorScheme = build_preset(ThemeId::Kanagawa, &KANAGAWA_PALETTE);
