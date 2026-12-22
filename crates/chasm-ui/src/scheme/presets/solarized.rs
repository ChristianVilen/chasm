//! Official Solarized palettes (`altercation/solarized`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BASE03: Rgba = rgb(0x002b36);
const BASE02: Rgba = rgb(0x073642);
const BASE01: Rgba = rgb(0x586e75);
const BASE00: Rgba = rgb(0x657b83);
const BASE0: Rgba = rgb(0x839496);
const BASE1: Rgba = rgb(0x93a1a1);
const BASE2: Rgba = rgb(0xeee8d5);
const BASE3: Rgba = rgb(0xfdf6e3);

/// Fills the VS Code theme gives a selected row: [`DARK_ACTIVE`] on dark, and
/// on light [`LIGHT_INACTIVE`], with [`LIGHT_LINE`] for borders and inputs.
const DARK_ACTIVE: Rgba = rgb(0x005a6f);
const LIGHT_INACTIVE: Rgba = rgb(0xd1cbb8);
const LIGHT_LINE: Rgba = rgb(0xddd6c1);

const YELLOW: Rgba = rgb(0xb58900);
const ORANGE: Rgba = rgb(0xcb4b16);
const RED: Rgba = rgb(0xdc322f);
const MAGENTA: Rgba = rgb(0xd33682);
const VIOLET: Rgba = rgb(0x6c71c4);
const BLUE: Rgba = rgb(0x268bd2);
const CYAN: Rgba = rgb(0x2aa198);
const GREEN: Rgba = rgb(0x859900);

const ACCENTS: AccentSet = AccentSet {
    accent: BLUE,
    red: RED,
    green: GREEN,
    yellow: YELLOW,
    orange: ORANGE,
    purple: VIOLET,
    cyan: CYAN,
    ask: MAGENTA,
};

// Upstream's terminal table, which both polarities share, but for the slot that
// is the background itself: bright black (`BASE03`) on dark and bright white
// (`BASE3`) on light. Each is a shade no other slot has, at about 2:1 on the
// background: near the least that can be read as text.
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
        well: mix(BASE03, 0.55, BLACK),
        bg: BASE03,
        // The side bar of the VS Code theme.
        panel: rgb(0x00212b),
        panel2: BASE02,
        hover: mix(DARK_ACTIVE, 0.22, BASE02),
        sel: mix(DARK_ACTIVE, 0.46, BASE02),
        border: mix(BASE02, 0.82, BASE01),
        edge: mix(BASE02, 0.65, BASE01),
        edge_hover: BASE01,
    },
    text: TextRamp {
        text: BASE1,
        strong: BASE2,
        text2: BASE1,
        muted: BASE0,
        faint: BASE01,
    },
    accents: ACCENTS,
    syntax: SyntaxScheme {
        keyword: GREEN,
        import: GREEN,
        return_: GREEN,
        declaration: GREEN,
        function_keyword: GREEN,
        operator: GREEN,
        punctuation: BASE1,
        tag_punctuation: rgb(0x586e75),
        string: CYAN,
        escape: RED,
        regexp: RED,
        number: MAGENTA,
        boolean: rgb(0xb58900),
        constant: ORANGE,
        ty: YELLOW,
        builtin_type: YELLOW,
        function: BLUE,
        builtin_function: ORANGE,
        macro_: ORANGE,
        identifier: BASE1,
        variable: BLUE,
        builtin_variable: BLUE,
        parameter: BASE1,
        property: BASE1,
        key: GREEN,
        tag: BLUE,
        attribute: BASE1,
        annotation: ORANGE,
        comment: BASE01,
        heading: ORANGE,
        list_marker: YELLOW,
        inserted: GREEN,
        deleted: RED,
        changed: YELLOW,
        diff_range: BLUE,
        invalid: RED,
    },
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
        // Lighter than the background, so that a diff's tint over it leaves the
        // colours of code near upstream's.
        well: mix(WHITE, 0.30, BASE3),
        bg: BASE3,
        panel: BASE2,
        panel2: mix(WHITE, 0.70, BASE3),
        hover: mix(LIGHT_LINE, 0.65, BASE2),
        sel: mix(LIGHT_INACTIVE, 0.75, LIGHT_LINE),
        border: LIGHT_LINE,
        edge: mix(BASE2, 0.68, BASE01),
        edge_hover: BASE1,
    },
    text: TextRamp {
        text: BASE01,
        strong: BASE02,
        text2: BASE01,
        muted: BASE01,
        faint: BASE00,
    },
    accents: ACCENTS,
    syntax: SyntaxScheme {
        keyword: GREEN,
        import: GREEN,
        return_: GREEN,
        declaration: GREEN,
        function_keyword: GREEN,
        operator: GREEN,
        punctuation: BASE01,
        tag_punctuation: rgb(0x93a1a1),
        string: CYAN,
        escape: RED,
        regexp: RED,
        number: MAGENTA,
        boolean: rgb(0xb58900),
        constant: ORANGE,
        ty: YELLOW,
        builtin_type: YELLOW,
        function: BLUE,
        builtin_function: ORANGE,
        macro_: ORANGE,
        identifier: BASE01,
        variable: BLUE,
        builtin_variable: BLUE,
        parameter: BASE01,
        property: BASE01,
        key: GREEN,
        tag: BLUE,
        attribute: BASE01,
        annotation: ORANGE,
        comment: BASE1,
        heading: ORANGE,
        list_marker: YELLOW,
        inserted: GREEN,
        deleted: RED,
        changed: YELLOW,
        diff_range: BLUE,
        invalid: RED,
    },
    terminal: TerminalSpec {
        background: BASE3,
        foreground: BASE00,
        cursor: BASE01,
        selection: mix(BASE2, 0.78, BASE1),
        ansi: SOLARIZED_LIGHT_ANSI,
    },
};

/// Solarized Dark.
pub static SOLARIZED_DARK: ColorScheme = build_preset(ThemeId::SolarizedDark, &DARK_PALETTE);

/// Solarized Light.
pub static SOLARIZED_LIGHT: ColorScheme = build_preset(ThemeId::SolarizedLight, &LIGHT_PALETTE);
