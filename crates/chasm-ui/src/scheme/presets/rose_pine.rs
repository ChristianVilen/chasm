//! Official Rosé Pine palettes (`rose-pine/palette`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

const MAIN_BASE: Rgba = rgb(0x191724);
const MAIN_SURFACE: Rgba = rgb(0x1f1d2e);
const MAIN_OVERLAY: Rgba = rgb(0x26233a);
const MAIN_HL_LOW: Rgba = rgb(0x21202e);
const MAIN_HL_MED: Rgba = rgb(0x403d52);
const MAIN_HL_HIGH: Rgba = rgb(0x524f67);
const DARK_TEXT: Rgba = rgb(0xe0def4);
const DARK_SUBTLE: Rgba = rgb(0x908caa);
const DARK_MUTED: Rgba = rgb(0x6e6a86);

const MAIN_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(MAIN_BASE, 0.78, BLACK),
        bg: MAIN_BASE,
        panel: MAIN_SURFACE,
        panel2: MAIN_OVERLAY,
        hover: MAIN_HL_LOW,
        sel: MAIN_HL_MED,
        border: mix(MAIN_OVERLAY, 0.62, MAIN_HL_MED),
        edge: MAIN_HL_MED,
        edge_hover: MAIN_HL_HIGH,
    },
    text: TextRamp {
        text: DARK_TEXT,
        strong: mix(DARK_TEXT, 0.80, WHITE),
        text2: mix(DARK_TEXT, 0.48, DARK_SUBTLE),
        muted: DARK_SUBTLE,
        faint: DARK_MUTED,
    },
    accents: AccentSet {
        accent: rgb(0x9ccfd8),
        red: rgb(0xeb6f92),
        green: rgb(0x31748f),
        yellow: rgb(0xf6c177),
        orange: rgb(0xebbcba),
        purple: rgb(0xc4a7e7),
        cyan: rgb(0x9ccfd8),
        ask: mix(rgb(0xc4a7e7), 0.55, rgb(0xebbcba)),
        variable: rgb(0xebbcba),
    },
    terminal: TerminalSpec {
        background: MAIN_BASE,
        foreground: DARK_TEXT,
        cursor: DARK_TEXT,
        selection: MAIN_HL_MED,
        // Official Rosé Pine terminal ANSI mapping from upstream swatches
        ansi: ansi([
            0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
            0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
        ]),
    },
};

const MOON_BASE: Rgba = rgb(0x232136);
const MOON_SURFACE: Rgba = rgb(0x2a273f);
const MOON_OVERLAY: Rgba = rgb(0x393552);
const MOON_HL_LOW: Rgba = rgb(0x2a283e);
const MOON_HL_MED: Rgba = rgb(0x44415a);
const MOON_HL_HIGH: Rgba = rgb(0x56526e);

const MOON_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(MOON_BASE, 0.78, BLACK),
        bg: MOON_BASE,
        panel: MOON_SURFACE,
        panel2: MOON_OVERLAY,
        hover: MOON_HL_LOW,
        sel: MOON_HL_MED,
        border: mix(MOON_OVERLAY, 0.50, MOON_HL_MED),
        edge: MOON_HL_MED,
        edge_hover: MOON_HL_HIGH,
    },
    text: TextRamp {
        text: DARK_TEXT,
        strong: mix(DARK_TEXT, 0.80, WHITE),
        text2: mix(DARK_TEXT, 0.48, DARK_SUBTLE),
        muted: DARK_SUBTLE,
        faint: DARK_MUTED,
    },
    accents: AccentSet {
        accent: rgb(0x9ccfd8),
        red: rgb(0xeb6f92),
        green: rgb(0x3e8fb0),
        yellow: rgb(0xf6c177),
        orange: rgb(0xea9a97),
        purple: rgb(0xc4a7e7),
        cyan: rgb(0x9ccfd8),
        ask: mix(rgb(0xc4a7e7), 0.55, rgb(0xea9a97)),
        variable: rgb(0xea9a97),
    },
    terminal: TerminalSpec {
        background: MOON_BASE,
        foreground: DARK_TEXT,
        cursor: DARK_TEXT,
        selection: MOON_HL_MED,
        // Official Rosé Pine Moon terminal ANSI mapping from upstream swatches
        ansi: ansi([
            0x393552, 0xeb6f92, 0x3e8fb0, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xea9a97, 0xe0def4,
            0x6e6a86, 0xeb6f92, 0x3e8fb0, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xea9a97, 0xe0def4,
        ]),
    },
};

const DAWN_BASE: Rgba = rgb(0xfaf4ed);
const DAWN_SURFACE: Rgba = rgb(0xfffaf3);
const DAWN_OVERLAY: Rgba = rgb(0xf2e9e1);
const DAWN_HL_LOW: Rgba = rgb(0xf4ede8);
const DAWN_HL_MED: Rgba = rgb(0xdfdad9);
const DAWN_HL_HIGH: Rgba = rgb(0xcecacd);
const DAWN_TEXT: Rgba = rgb(0x575279);
const DAWN_TEXT_V2: Rgba = rgb(0x464261);
const DAWN_SUBTLE: Rgba = rgb(0x797593);
const DAWN_MUTED: Rgba = rgb(0x9893a5);

const DAWN_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(DAWN_OVERLAY, 0.60, DAWN_HL_MED),
        bg: DAWN_BASE,
        panel: DAWN_OVERLAY,
        panel2: DAWN_SURFACE,
        hover: DAWN_HL_LOW,
        sel: DAWN_HL_MED,
        border: DAWN_HL_MED,
        edge: DAWN_HL_HIGH,
        edge_hover: DAWN_MUTED,
    },
    text: TextRamp {
        text: DAWN_TEXT,
        strong: DAWN_TEXT_V2,
        text2: mix(DAWN_TEXT, 0.45, DAWN_SUBTLE),
        muted: DAWN_SUBTLE,
        faint: DAWN_MUTED,
    },
    accents: AccentSet {
        accent: rgb(0x286983),
        red: rgb(0xb4637a),
        green: rgb(0x286983),
        yellow: rgb(0xea9d34),
        orange: rgb(0xd7827e),
        purple: rgb(0x907aa9),
        cyan: rgb(0x56949f),
        ask: mix(rgb(0x907aa9), 0.50, rgb(0x286983)),
        variable: rgb(0xd7827e),
    },
    terminal: TerminalSpec {
        background: DAWN_BASE,
        foreground: DAWN_TEXT,
        cursor: DAWN_TEXT,
        selection: DAWN_HL_MED,
        // Official Rosé Pine Dawn terminal ANSI mapping from upstream swatches
        ansi: ansi([
            0xf2e9e1, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
            0x9893a5, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
        ]),
    },
};

/// Rosé Pine (dark).
pub static ROSE_PINE: ColorScheme = build_preset(ThemeId::RosePine, &MAIN_PALETTE);

/// Rosé Pine Moon (dark).
pub static ROSE_PINE_MOON: ColorScheme = build_preset(ThemeId::RosePineMoon, &MOON_PALETTE);

/// Rosé Pine Dawn (light).
pub static ROSE_PINE_DAWN: ColorScheme = build_preset(ThemeId::RosePineDawn, &DAWN_PALETTE);
