//! Official Kanagawa Wave palette (`rebelot/kanagawa.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

const SUMI_INK0: Rgba = rgb(0x16161d);
const SUMI_INK2: Rgba = rgb(0x1a1a22);
const SUMI_INK3: Rgba = rgb(0x1f1f28);
const SUMI_INK4: Rgba = rgb(0x2a2a37);
const SUMI_INK5: Rgba = rgb(0x363646);
const SUMI_INK6: Rgba = rgb(0x54546d);
const WAVE_BLUE1: Rgba = rgb(0x223249);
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
        hover: WAVE_BLUE1,
        sel: WAVE_BLUE2,
        border: mix(SUMI_INK4, 0.55, SUMI_INK5),
        edge: SUMI_INK5,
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
        red: rgb(0xe46876),
        green: rgb(0x98bb6c),
        yellow: rgb(0xe6c384),
        orange: rgb(0xffa066),
        purple: rgb(0x957fb8),
        cyan: rgb(0x7aa89f),
        ask: rgb(0xd27e99),
        variable: rgb(0x7fb4ca),
    },
    terminal: TerminalSpec {
        background: SUMI_INK3,
        foreground: FUJI_WHITE,
        cursor: OLD_WHITE,
        selection: WAVE_BLUE2,
        // Mapped from upstream Kanagawa Wave swatches
        ansi: ansi([
            0x16161d, 0xe46876, 0x98bb6c, 0xe6c384, 0x7e9cd8, 0x957fb8, 0x7aa89f, 0xc8c093,
            0x727169, 0xff5d62, 0x98bb6c, 0xff9e3b, 0x7fb4ca, 0xd27e99, 0x7aa89f, 0xdcd7ba,
        ]),
    },
};

/// Kanagawa (Wave, dark).
pub static KANAGAWA: ColorScheme = build_preset(ThemeId::Kanagawa, &KANAGAWA_PALETTE);
