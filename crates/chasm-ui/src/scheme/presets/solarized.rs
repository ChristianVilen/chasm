//! Official Solarized palettes (`altercation/solarized`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

const BASE03: Rgba = rgb(0x002b36);
const BASE02: Rgba = rgb(0x073642);
const BASE01: Rgba = rgb(0x586e75);
const BASE00: Rgba = rgb(0x657b83);
const BASE0: Rgba = rgb(0x839496);
const BASE1: Rgba = rgb(0x93a1a1);
const BASE2: Rgba = rgb(0xeee8d5);
const BASE3: Rgba = rgb(0xfdf6e3);

const ACCENTS: AccentSet = AccentSet {
    accent: rgb(0x268bd2),
    red: rgb(0xdc322f),
    green: rgb(0x859900),
    yellow: rgb(0xb58900),
    orange: rgb(0xcb4b16),
    purple: rgb(0x6c71c4),
    cyan: rgb(0x2aa198),
    ask: rgb(0xd33682),
    variable: rgb(0x2aa198),
};

// Derived from canonical 16-colour Solarized ANSI entries, keeping the bright
// black/white slot that matches each polarity's background (`base03` on Dark,
// `base3` on Light) legible and distinct from all other ANSI entries.
const SOLARIZED_DARK_ANSI: [[u8; 3]; 16] = ansi([
    0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5, 0x465b62,
    0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
]);

const SOLARIZED_LIGHT_ANSI: [[u8; 3]; 16] = ansi([
    0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5, 0x002b36,
    0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xb7b9b0,
]);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(BASE03, 0.72, BLACK),
        bg: BASE03,
        panel: mix(BASE03, 0.86, BLACK),
        panel2: BASE02,
        hover: mix(BASE03, 0.45, BASE02),
        sel: mix(BASE02, 0.86, BASE01),
        border: mix(BASE02, 0.82, BASE01),
        edge: mix(BASE02, 0.65, BASE01),
        edge_hover: BASE01,
    },
    text: TextRamp {
        text: BASE1,
        strong: BASE2,
        text2: mix(BASE1, 0.45, BASE0),
        muted: BASE0,
        faint: BASE01,
    },
    accents: ACCENTS,
    terminal: TerminalSpec {
        background: BASE03,
        foreground: BASE0,
        cursor: BASE1,
        selection: mix(BASE02, 0.70, BASE01),
        ansi: SOLARIZED_DARK_ANSI,
    },
};

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(BASE2, 0.86, BASE01),
        bg: BASE3,
        panel: BASE2,
        panel2: mix(WHITE, 0.70, BASE3),
        hover: mix(BASE3, 0.45, BASE2),
        sel: mix(BASE2, 0.88, BASE01),
        border: mix(BASE2, 0.82, BASE01),
        edge: mix(BASE2, 0.68, BASE01),
        edge_hover: BASE1,
    },
    text: TextRamp {
        text: BASE01,
        strong: BASE02,
        text2: mix(BASE01, 0.45, BASE00),
        muted: BASE00,
        faint: BASE0,
    },
    accents: ACCENTS,
    terminal: TerminalSpec {
        background: BASE3,
        foreground: BASE01,
        cursor: BASE01,
        selection: mix(BASE2, 0.78, BASE1),
        ansi: SOLARIZED_LIGHT_ANSI,
    },
};

/// Solarized Dark.
pub static SOLARIZED_DARK: ColorScheme = build_preset(ThemeId::SolarizedDark, &DARK_PALETTE);

/// Solarized Light.
pub static SOLARIZED_LIGHT: ColorScheme = build_preset(ThemeId::SolarizedLight, &LIGHT_PALETTE);
