//! Official GitHub Primer palettes (`primer/primitives`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x0d1117);
const DARK_FG: Rgba = rgb(0xf0f6fc);
const DARK_BLUE: Rgba = rgb(0x58a6ff);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x010409),
        bg: DARK_BG,
        panel: rgb(0x151b23),
        panel2: rgb(0x212830),
        hover: rgb(0x262c36),
        sel: rgb(0x2a313c),
        border: rgb(0x2f3742),
        edge: rgb(0x3d444d),
        edge_hover: rgb(0x656c76),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: WHITE,
        text2: rgb(0xd1d7e0),
        muted: rgb(0x9198a1),
        faint: rgb(0x656c76),
    },
    accents: AccentSet {
        accent: DARK_BLUE,
        red: rgb(0xff7b72),
        green: rgb(0x3fb950),
        yellow: rgb(0xd29922),
        orange: rgb(0xf0883e),
        purple: rgb(0xd2a8ff),
        // Primer dark terminal cyan
        cyan: rgb(0x39c5cf),
        ask: rgb(0xab7df8),
        variable: rgb(0xf778ba),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_BLUE,
        selection: mix(rgb(0x1f6feb), 0.45, DARK_BG),
        // GitHub Dark terminal ANSI palette (from `primer/primitives` dark
        // scale, including Primer's dark terminal cyan/bright slots).
        ansi: ansi([
            0x3d444d, 0xf85149, 0x3fb950, 0xd29922, 0x58a6ff, 0xab7df8, 0x39c5cf, 0xb7bdc8,
            0x656c76, 0xff7b72, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xf0f6fc,
        ]),
    },
};

const LIGHT_N0: Rgba = rgb(0xffffff);
const LIGHT_N1: Rgba = rgb(0xf6f8fa);
const LIGHT_N2: Rgba = rgb(0xeff2f5);
const LIGHT_FG: Rgba = rgb(0x1f2328);
const LIGHT_BLUE: Rgba = rgb(0x0969da);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0xe6eaef),
        bg: LIGHT_N1,
        panel: LIGHT_N2,
        panel2: LIGHT_N0,
        hover: mix(LIGHT_N1, 0.50, LIGHT_N2),
        sel: rgb(0xe0e6eb),
        border: rgb(0xdae0e7),
        edge: rgb(0xd1d9e0),
        edge_hover: rgb(0xc8d1da),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        text2: rgb(0x393f46),
        muted: rgb(0x59636e),
        faint: rgb(0x818b98),
    },
    accents: AccentSet {
        accent: LIGHT_BLUE,
        red: rgb(0xcf222e),
        green: rgb(0x1a7f37),
        yellow: rgb(0x9a6700),
        orange: rgb(0xbc4c00),
        purple: rgb(0x8250df),
        // Primer light terminal cyan
        cyan: rgb(0x1b7c83),
        ask: rgb(0xbf3989),
        variable: rgb(0xbf3989),
    },
    terminal: TerminalSpec {
        background: LIGHT_N0,
        foreground: LIGHT_FG,
        cursor: LIGHT_BLUE,
        selection: rgb(0xdae0e7),
        // GitHub Light terminal ANSI palette (from `primer/primitives` light
        // scale, including Primer's light terminal cyan/bright slots).
        ansi: ansi([
            0x25292e, 0xcf222e, 0x1a7f37, 0x9a6700, 0x0969da, 0x8250df, 0x1b7c83, 0x59636e,
            0x454c54, 0xa40e26, 0x116329, 0x7d4e00, 0x218bff, 0xa475f9, 0x3192aa, 0x818b98,
        ]),
    },
};

/// GitHub Dark.
pub static GITHUB_DARK: ColorScheme = build_preset(ThemeId::GitHubDark, &DARK_PALETTE);

/// GitHub Light.
pub static GITHUB_LIGHT: ColorScheme = build_preset(ThemeId::GitHubLight, &LIGHT_PALETTE);
