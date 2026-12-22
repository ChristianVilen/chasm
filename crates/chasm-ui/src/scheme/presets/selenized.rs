//! Selenized (`jan-warchol/selenized`, MIT).
//!
//! Colours are those of upstream's `the-values.md`, which its ports round
//! differently. Its VS Code theme says what each colours in code.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x103c48);
const DARK_BG_1: Rgba = rgb(0x184956);
const DARK_BG_2: Rgba = rgb(0x2d5b69);
const DARK_DIM: Rgba = rgb(0x72898f);
const DARK_FG: Rgba = rgb(0xadbcbc);
const DARK_FG_1: Rgba = rgb(0xcad8d9);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Upstream has nothing darker than its background.
        well: mix(DARK_BG, 0.70, BLACK),
        bg: DARK_BG,
        panel: mix(DARK_BG, 0.87, BLACK),
        panel2: mix(DARK_BG_1, 0.50, DARK_BG),
        hover: DARK_BG_1,
        // `bg_2` itself would lift the text to `fg_1`.
        sel: mix(DARK_BG_2, 0.35, DARK_BG_1),
        border: mix(DARK_BG_2, 0.20, DARK_BG_1),
        edge: DARK_BG_2,
        edge_hover: mix(DARK_DIM, 0.40, DARK_BG_2),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: DARK_FG_1,
        text2: mix(DARK_FG, 0.87, DARK_BG),
        muted: mix(DARK_FG, 0.65, DARK_DIM),
        faint: DARK_DIM,
    },
    accents: AccentSet {
        accent: rgb(0x4695f7),
        red: rgb(0xfa5750),
        green: rgb(0x75b938),
        yellow: rgb(0xdbb32d),
        orange: rgb(0xed8649),
        // `violet`
        purple: rgb(0xaf88eb),
        cyan: rgb(0x41c7b9),
        ask: rgb(0x4695f7),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x75b938),
        import: rgb(0xee8649),
        return_: rgb(0x75b938),
        declaration: rgb(0xdbb32d),
        function_keyword: rgb(0x76ba39),
        operator: rgb(0x75b938),
        punctuation: DARK_FG,
        tag_punctuation: DARK_FG,
        string: rgb(0x41c7b9),
        escape: rgb(0xfa5750),
        regexp: rgb(0x41c7b9),
        number: rgb(0x41c7b9),
        boolean: rgb(0x41c7b9),
        constant: rgb(0x41c7b9),
        ty: rgb(0x4695f7),
        builtin_type: rgb(0xdbb32d),
        function: rgb(0x4695f7),
        builtin_function: rgb(0x4695f7),
        macro_: rgb(0x4695f7),
        identifier: DARK_FG,
        // As upstream has those of shells.
        variable: rgb(0xed8649),
        builtin_variable: rgb(0xfa5750),
        parameter: DARK_FG,
        property: DARK_FG,
        key: rgb(0xdbb32d),
        tag: rgb(0xdbb32d),
        attribute: DARK_FG,
        annotation: rgb(0x4695f7),
        comment: DARK_DIM,
        heading: DARK_FG,
        list_marker: DARK_FG,
        inserted: rgb(0x75b938),
        deleted: rgb(0xfa5750),
        changed: rgb(0xdbb32d),
        diff_range: rgb(0x41c7b9),
        invalid: rgb(0xfa5750),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG_1,
        selection: DARK_BG_2,
        // As upstream's `manual-installation.md` assigns them.
        ansi: ansi([
            0x184956, 0xfa5750, 0x75b938, 0xdbb32d, 0x4695f7, 0xf275be, 0x41c7b9, 0x72898f,
            0x2d5b69, 0xff665c, 0x84c747, 0xebc13d, 0x58a3ff, 0xff84cd, 0x53d6c7, 0xcad8d9,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xfbf3db);
const LIGHT_BG_1: Rgba = rgb(0xece3cc);
const LIGHT_BG_2: Rgba = rgb(0xd5cdb6);
const LIGHT_DIM: Rgba = rgb(0x909995);
const LIGHT_FG: Rgba = rgb(0x53676d);
const LIGHT_FG_1: Rgba = rgb(0x3a4d53);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Upstream has nothing lighter than its background.
        well: mix(LIGHT_BG, 0.50, WHITE),
        bg: LIGHT_BG,
        panel: mix(LIGHT_BG_1, 0.40, LIGHT_BG),
        panel2: mix(LIGHT_BG, 0.30, WHITE),
        hover: LIGHT_BG_1,
        // `bg_2` itself would darken the text to `fg_1`.
        sel: mix(LIGHT_BG_2, 0.35, LIGHT_BG_1),
        border: mix(LIGHT_BG_2, 0.50, LIGHT_BG_1),
        edge: LIGHT_BG_2,
        edge_hover: mix(LIGHT_DIM, 0.40, LIGHT_BG_2),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: LIGHT_FG_1,
        text2: mix(LIGHT_FG, 0.87, LIGHT_BG),
        muted: mix(LIGHT_FG, 0.80, LIGHT_DIM),
        faint: LIGHT_DIM,
    },
    accents: AccentSet {
        accent: rgb(0x0072d4),
        red: rgb(0xd2212d),
        green: rgb(0x489100),
        yellow: rgb(0xad8900),
        orange: rgb(0xc25d1e),
        // `violet`
        purple: rgb(0x8762c6),
        cyan: rgb(0x009c8f),
        ask: rgb(0x0072d4),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x489100),
        import: rgb(0xc35d20),
        return_: rgb(0x489100),
        declaration: rgb(0xad8900),
        function_keyword: rgb(0x489200),
        operator: rgb(0x489100),
        punctuation: LIGHT_FG,
        tag_punctuation: LIGHT_FG,
        string: rgb(0x009c8f),
        escape: rgb(0xd2212d),
        regexp: rgb(0x009c8f),
        number: rgb(0x009c8f),
        boolean: rgb(0x009c8e),
        constant: rgb(0x009c8e),
        ty: rgb(0x0072d4),
        builtin_type: rgb(0xad8900),
        function: rgb(0x0072d4),
        builtin_function: rgb(0x0072d4),
        macro_: rgb(0x0072d4),
        identifier: LIGHT_FG,
        // As upstream has those of shells.
        variable: rgb(0xc25d1e),
        builtin_variable: rgb(0xd2212d),
        parameter: LIGHT_FG,
        property: LIGHT_FG,
        key: rgb(0xad8900),
        tag: rgb(0xad8900),
        attribute: LIGHT_FG,
        annotation: rgb(0x0072d4),
        comment: LIGHT_DIM,
        heading: LIGHT_FG,
        list_marker: LIGHT_FG,
        inserted: rgb(0x489100),
        deleted: rgb(0xd2212d),
        changed: rgb(0xad8900),
        diff_range: rgb(0x009c8f),
        invalid: rgb(0xd2212d),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG_1,
        selection: LIGHT_BG_2,
        // As upstream's `manual-installation.md` assigns them.
        ansi: ansi([
            0xece3cc, 0xd2212d, 0x489100, 0xad8900, 0x0072d4, 0xca4898, 0x009c8f, 0x909995,
            0xd5cdb6, 0xcc1729, 0x428b00, 0xa78300, 0x006dce, 0xc44392, 0x00978a, 0x3a4d53,
        ]),
    },
};

/// Selenized Dark (dark).
pub static SELENIZED_DARK: ColorScheme = build_preset(ThemeId::SelenizedDark, &DARK_PALETTE);

/// Selenized Light (light).
pub static SELENIZED_LIGHT: ColorScheme = build_preset(ThemeId::SelenizedLight, &LIGHT_PALETTE);
