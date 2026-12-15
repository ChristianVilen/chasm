//! Official Tokyo Night palettes (`folke/tokyonight.nvim`, Apache-2.0).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

// Shared Night & Storm foregrounds and accents
const FG: Rgba = rgb(0xc0caf5);
const FG_DARK: Rgba = rgb(0xa9b1d6);
const DARK5: Rgba = rgb(0x737aa2);
const COMMENT: Rgba = rgb(0x565f89);
const DARK3: Rgba = rgb(0x545c7e);
const FG_GUTTER: Rgba = rgb(0x3b4261);
const BG_HIGHLIGHT: Rgba = rgb(0x292e42);

const BLUE: Rgba = rgb(0x7aa2f7);
const RED: Rgba = rgb(0xf7768e);
const GREEN: Rgba = rgb(0x9ece6a);
const GREEN1: Rgba = rgb(0x73daca);
const YELLOW: Rgba = rgb(0xe0af68);
const ORANGE: Rgba = rgb(0xff9e64);
const MAGENTA: Rgba = rgb(0xbb9af7);
const PURPLE: Rgba = rgb(0x9d7cd8);
const CYAN: Rgba = rgb(0x7dcfff);

const DARK_TEXT: TextRamp = TextRamp {
    text: FG,
    strong: mix(FG, 0.80, WHITE),
    text2: FG_DARK,
    muted: DARK5,
    faint: COMMENT,
};

const DARK_ACCENTS: AccentSet = AccentSet {
    accent: BLUE,
    red: RED,
    green: GREEN,
    yellow: YELLOW,
    orange: ORANGE,
    purple: MAGENTA,
    cyan: GREEN1,
    ask: PURPLE,
    variable: CYAN,
};

const NIGHT_BG: Rgba = rgb(0x1a1b26);
const NIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0c0e14),
        bg: NIGHT_BG,
        panel: rgb(0x16161e),
        panel2: mix(NIGHT_BG, 0.35, BG_HIGHLIGHT),
        hover: BG_HIGHLIGHT,
        sel: mix(BG_HIGHLIGHT, 0.45, FG_GUTTER),
        border: mix(BG_HIGHLIGHT, 0.60, FG_GUTTER),
        edge: FG_GUTTER,
        edge_hover: DARK3,
    },
    text: DARK_TEXT,
    accents: DARK_ACCENTS,
    terminal: TerminalSpec {
        background: NIGHT_BG,
        foreground: FG,
        cursor: FG,
        selection: rgb(0x283457),
        // Verbatim from `extras/ghostty/tokyonight_night`
        ansi: ansi([
            0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
        ]),
    },
};

const STORM_BG: Rgba = rgb(0x24283b);
const STORM_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x1b1e2d),
        bg: STORM_BG,
        panel: rgb(0x1f2335),
        panel2: BG_HIGHLIGHT,
        hover: mix(BG_HIGHLIGHT, 0.70, FG_GUTTER),
        sel: mix(BG_HIGHLIGHT, 0.35, FG_GUTTER),
        border: mix(BG_HIGHLIGHT, 0.50, FG_GUTTER),
        edge: FG_GUTTER,
        edge_hover: DARK3,
    },
    text: DARK_TEXT,
    accents: DARK_ACCENTS,
    terminal: TerminalSpec {
        background: STORM_BG,
        foreground: FG,
        cursor: FG,
        selection: rgb(0x2e3c64),
        // Verbatim from `extras/ghostty/tokyonight_storm`
        ansi: ansi([
            0x1d202f, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
        ]),
    },
};

const DAY_BG: Rgba = rgb(0xe1e2e7);
const DAY_BG_DARK: Rgba = rgb(0xd0d5e3);
const DAY_BG_HIGHLIGHT: Rgba = rgb(0xc4c8da);
const DAY_FG: Rgba = rgb(0x3760bf);
const DAY_FG_DARK: Rgba = rgb(0x6172b0);
const DAY_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(DAY_BG_DARK, 0.55, DAY_BG_HIGHLIGHT),
        bg: DAY_BG,
        panel: DAY_BG_DARK,
        panel2: mix(WHITE, 0.72, DAY_BG),
        hover: mix(DAY_BG, 0.55, DAY_BG_DARK),
        sel: mix(DAY_BG, 0.22, DAY_BG_DARK),
        border: DAY_BG_HIGHLIGHT,
        edge: rgb(0xa8aecb),
        edge_hover: rgb(0x848cb5),
    },
    text: TextRamp {
        text: DAY_FG,
        strong: mix(DAY_FG, 0.65, BLACK),
        text2: mix(DAY_FG, 0.45, DAY_FG_DARK),
        muted: DAY_FG_DARK,
        faint: rgb(0x848cb5),
    },
    accents: AccentSet {
        accent: rgb(0x2e7de9),
        red: rgb(0xf52a65),
        green: rgb(0x587539),
        yellow: rgb(0x8c6c3e),
        orange: rgb(0xb15c00),
        purple: rgb(0x7847bd),
        cyan: rgb(0x118c74),
        ask: rgb(0x9854f1),
        variable: rgb(0x007197),
    },
    terminal: TerminalSpec {
        background: DAY_BG,
        foreground: DAY_FG,
        cursor: DAY_FG,
        selection: rgb(0xb7c1e3),
        // Verbatim from `extras/ghostty/tokyonight_day`
        ansi: ansi([
            0xb4b5b9, 0xf52a65, 0x587539, 0x8c6c3e, 0x2e7de9, 0x9854f1, 0x007197, 0x6172b0,
            0xa1a6c5, 0xff4774, 0x5c8524, 0xa27629, 0x358aff, 0xa463ff, 0x007ea8, 0x3760bf,
        ]),
    },
};

/// Tokyo Night (dark).
pub static TOKYO_NIGHT: ColorScheme = build_preset(ThemeId::TokyoNight, &NIGHT_PALETTE);

/// Tokyo Night Storm (dark).
pub static TOKYO_NIGHT_STORM: ColorScheme = build_preset(ThemeId::TokyoNightStorm, &STORM_PALETTE);

/// Tokyo Night Day (light).
pub static TOKYO_NIGHT_DAY: ColorScheme = build_preset(ThemeId::TokyoNightDay, &DAY_PALETTE);
