//! Official Gruvbox palettes (`morhetz/gruvbox`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

const DARK0_HARD: Rgba = rgb(0x1d2021);
const DARK0: Rgba = rgb(0x282828);
const DARK0_SOFT: Rgba = rgb(0x32302f);
const DARK1: Rgba = rgb(0x3c3836);
const DARK2: Rgba = rgb(0x504945);
const DARK3: Rgba = rgb(0x665c54);
const DARK4: Rgba = rgb(0x7c6f64);

const LIGHT0_HARD: Rgba = rgb(0xf9f5d7);
const LIGHT0: Rgba = rgb(0xfbf1c7);
const LIGHT0_SOFT: Rgba = rgb(0xf2e5bc);
const LIGHT1: Rgba = rgb(0xebdbb2);
const LIGHT2: Rgba = rgb(0xd5c4a1);
const LIGHT3: Rgba = rgb(0xbdae93);
const LIGHT4: Rgba = rgb(0xa89984);

const GRAY: Rgba = rgb(0x928374);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: DARK0_HARD,
        bg: DARK0,
        panel: mix(DARK0_HARD, 0.45, DARK0),
        panel2: DARK0_SOFT,
        hover: DARK1,
        sel: DARK2,
        border: DARK1,
        edge: DARK2,
        edge_hover: DARK3,
    },
    text: TextRamp {
        text: LIGHT1,
        strong: LIGHT0,
        text2: LIGHT2,
        muted: LIGHT4,
        faint: GRAY,
    },
    accents: AccentSet {
        accent: rgb(0x83a598),
        red: rgb(0xfb4934),
        green: rgb(0xb8bb26),
        yellow: rgb(0xfabd2f),
        orange: rgb(0xfe8019),
        purple: rgb(0xd3869b),
        cyan: rgb(0x8ec07c),
        ask: rgb(0x83a598),
        variable: rgb(0x8ec07c),
    },
    terminal: TerminalSpec {
        background: DARK0,
        foreground: LIGHT1,
        cursor: LIGHT1,
        selection: DARK2,
        // Official Gruvbox Dark ANSI mapping from upstream swatches, using
        // `dark0_hard` (`#1d2021`) for ANSI 0 so it stays distinct from `bg`.
        ansi: ansi([
            0x1d2021, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
            0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
        ]),
    },
};

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: LIGHT1,
        bg: LIGHT0,
        panel: LIGHT0_SOFT,
        panel2: mix(WHITE, 0.55, LIGHT0_HARD),
        hover: mix(LIGHT0_SOFT, 0.65, LIGHT1),
        sel: mix(LIGHT1, 0.65, LIGHT2),
        border: LIGHT2,
        edge: LIGHT3,
        edge_hover: LIGHT4,
    },
    text: TextRamp {
        text: DARK1,
        strong: DARK0,
        text2: DARK2,
        muted: DARK3,
        faint: DARK4,
    },
    accents: AccentSet {
        accent: rgb(0x076678),
        red: rgb(0x9d0006),
        green: rgb(0x79740e),
        yellow: rgb(0xb57614),
        orange: rgb(0xaf3a03),
        purple: rgb(0x8f3f71),
        cyan: rgb(0x427b58),
        ask: rgb(0x076678),
        variable: rgb(0x427b58),
    },
    terminal: TerminalSpec {
        background: LIGHT0,
        foreground: DARK1,
        cursor: DARK1,
        selection: LIGHT2,
        // Official Gruvbox Light ANSI mapping from upstream swatches, using
        // `dark3` (`#665c54`) for ANSI 0 so black text stays visible against `bg`
        // and distinct from `selection`.
        ansi: ansi([
            0x665c54, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
            0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x3c3836,
        ]),
    },
};

/// Gruvbox Dark.
pub static GRUVBOX_DARK: ColorScheme = build_preset(ThemeId::GruvboxDark, &DARK_PALETTE);

/// Gruvbox Light.
pub static GRUVBOX_LIGHT: ColorScheme = build_preset(ThemeId::GruvboxLight, &LIGHT_PALETTE);
