//! Official Nord palette (`nordtheme/nord`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

const NORD0: Rgba = rgb(0x2e3440);
const NORD1: Rgba = rgb(0x3b4252);
const NORD2: Rgba = rgb(0x434c5e);
const NORD3: Rgba = rgb(0x4c566a);
const NORD4: Rgba = rgb(0xd8dee9);
const NORD6: Rgba = rgb(0xeceff4);

const NORD_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(NORD0, 0.74, BLACK),
        bg: NORD0,
        panel: mix(NORD0, 0.85, BLACK),
        panel2: NORD1,
        hover: mix(NORD1, 0.55, NORD2),
        sel: NORD2,
        border: mix(NORD1, 0.50, NORD2),
        edge: NORD2,
        edge_hover: NORD3,
    },
    text: TextRamp {
        text: NORD4,
        strong: NORD6,
        text2: mix(NORD4, 0.78, NORD3),
        muted: mix(NORD4, 0.54, NORD3),
        faint: NORD3,
    },
    accents: AccentSet {
        accent: rgb(0x88c0d0),
        red: rgb(0xbf616a),
        green: rgb(0xa3be8c),
        yellow: rgb(0xebcb8b),
        orange: rgb(0xd08770),
        purple: rgb(0xb48ead),
        cyan: rgb(0x8fbcbb),
        ask: rgb(0x81a1c1),
        variable: rgb(0x8fbcbb),
    },
    terminal: TerminalSpec {
        background: NORD0,
        foreground: NORD4,
        cursor: NORD4,
        selection: NORD2,
        // Official Nord terminal ANSI slots mapped from nord0..nord15
        ansi: ansi([
            0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
            0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
        ]),
    },
};

/// Nord (dark).
pub static NORD: ColorScheme = build_preset(ThemeId::Nord, &NORD_PALETTE);
