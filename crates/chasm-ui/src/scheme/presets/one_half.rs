//! One Half (`sonph/onehalf`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x282c34);
const DARK_FG: Rgba = rgb(0xdcdfe4);
/// `editor.lineHighlightBackground`
const DARK_LINE: Rgba = rgb(0x313640);
/// `editor.selectionBackground`
const DARK_SELECTION: Rgba = rgb(0x474e5d);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(DARK_BG, 0.58, BLACK),
        bg: DARK_BG,
        // Upstream has no surface for this but the line highlight, on which its
        // red and purple are hard to read.
        panel: mix(DARK_BG, 0.85, BLACK),
        panel2: DARK_LINE,
        hover: mix(DARK_SELECTION, 0.40, DARK_LINE),
        sel: DARK_SELECTION,
        border: mix(DARK_FG, 0.11, DARK_BG),
        edge: mix(DARK_FG, 0.17, DARK_BG),
        edge_hover: mix(DARK_FG, 0.28, DARK_BG),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        text2: mix(DARK_FG, 0.87, DARK_BG),
        // Vim's line numbers
        muted: rgb(0x919baa),
        faint: rgb(0x5c6370),
    },
    accents: AccentSet {
        accent: rgb(0x61afef),
        red: rgb(0xe06c75),
        green: rgb(0x98c379),
        yellow: rgb(0xe5c07b),
        // Halfway from red to yellow: upstream has none.
        orange: mix(rgb(0xe06c75), 0.50, rgb(0xe5c07b)),
        purple: rgb(0xc678dd),
        cyan: rgb(0x56b6c2),
        ask: rgb(0x61afef),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc678dd),
        import: rgb(0xc678dd),
        return_: rgb(0xc678dd),
        declaration: rgb(0xc678dd),
        function_keyword: rgb(0xc678dd),
        operator: rgb(0xc678dd),
        punctuation: DARK_FG,
        tag_punctuation: DARK_FG,
        string: rgb(0x98c379),
        escape: rgb(0x56b6c2),
        regexp: rgb(0x98c379),
        number: rgb(0xe5c07b),
        boolean: rgb(0xe5c07b),
        constant: rgb(0xe5c07b),
        ty: rgb(0xe5c07b),
        builtin_type: rgb(0xc678dd),
        function: rgb(0x61afef),
        builtin_function: rgb(0x61afef),
        macro_: rgb(0x61afef),
        identifier: rgb(0xe06c75),
        variable: rgb(0xe06c75),
        builtin_variable: rgb(0xe06c75),
        parameter: rgb(0xe06c75),
        property: rgb(0xe06c75),
        key: rgb(0xe06c75),
        tag: rgb(0xe06c75),
        attribute: rgb(0xe5c07b),
        annotation: rgb(0x61afef),
        comment: rgb(0x5c6370),
        heading: rgb(0x61afef),
        list_marker: DARK_FG,
        inserted: rgb(0x98c379),
        deleted: rgb(0xe06c75),
        changed: rgb(0xe5c07b),
        diff_range: rgb(0x56b6c2),
        invalid: rgb(0xe06c75),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: rgb(0xa3b3cc),
        selection: DARK_SELECTION,
        // Upstream's `kitty/`, but for colour 0: there it is the background,
        // here the selection.
        ansi: ansi([
            0x474e5d, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdfe4,
            0x5d677a, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdfe4,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xfafafa);
const LIGHT_FG: Rgba = rgb(0x383a42);
const LIGHT_BLUE: Rgba = rgb(0x0184bc);
const LIGHT_PURPLE: Rgba = rgb(0xa626a4);
/// `editor.selectionBackground`
const LIGHT_SELECTION: Rgba = rgb(0xbfceff);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: WHITE,
        bg: LIGHT_BG,
        // `editor.lineHighlightBackground`
        panel: rgb(0xf0f0f0),
        panel2: mix(LIGHT_FG, 0.075, LIGHT_BG),
        // Vim's `NonText`
        hover: rgb(0xe5e5e5),
        sel: mix(LIGHT_SELECTION, 0.60, LIGHT_BG),
        border: mix(LIGHT_FG, 0.12, LIGHT_BG),
        edge: mix(LIGHT_FG, 0.18, LIGHT_BG),
        edge_hover: mix(LIGHT_FG, 0.30, LIGHT_BG),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        // iTerm's bright black
        text2: rgb(0x4f525e),
        muted: mix(LIGHT_FG, 0.75, LIGHT_BG),
        faint: rgb(0xa0a1a7),
    },
    accents: AccentSet {
        accent: LIGHT_BLUE,
        red: rgb(0xe45649),
        green: rgb(0x50a14f),
        yellow: rgb(0xc18401),
        // Halfway from red to yellow: upstream has none.
        orange: mix(rgb(0xe45649), 0.50, rgb(0xc18401)),
        purple: LIGHT_PURPLE,
        cyan: rgb(0x0997b3),
        // Upstream's blue alone is too close to its cyan.
        ask: mix(LIGHT_BLUE, 0.50, LIGHT_PURPLE),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xa626a4),
        import: rgb(0xa626a4),
        return_: rgb(0xa626a4),
        declaration: rgb(0xa626a4),
        function_keyword: rgb(0xa626a4),
        operator: rgb(0xa626a4),
        punctuation: LIGHT_FG,
        tag_punctuation: LIGHT_FG,
        string: rgb(0x50a14f),
        escape: rgb(0x0997b3),
        regexp: rgb(0x50a14f),
        number: rgb(0xc18401),
        boolean: rgb(0xc18401),
        constant: rgb(0xc18401),
        ty: rgb(0xc18401),
        builtin_type: rgb(0xa626a4),
        function: rgb(0x0184bc),
        builtin_function: rgb(0x0184bc),
        macro_: rgb(0x0184bc),
        identifier: rgb(0xe45649),
        variable: rgb(0xe45649),
        builtin_variable: rgb(0xe45649),
        parameter: rgb(0xe45649),
        property: rgb(0xe45649),
        key: rgb(0xe45649),
        tag: rgb(0xe45649),
        attribute: rgb(0xc18401),
        annotation: rgb(0x0184bc),
        comment: rgb(0xa0a1a7),
        heading: rgb(0x0184bc),
        list_marker: LIGHT_FG,
        // Vim's; the VS Code theme has the dark theme's, far too pale here.
        inserted: rgb(0x50a14f),
        deleted: rgb(0xe45649),
        changed: rgb(0xc18401),
        diff_range: rgb(0x0997b3),
        invalid: rgb(0xe45649),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: LIGHT_SELECTION,
        // Upstream's `windowsterminal/`, but for colours 7 and 15: there they
        // are the background, here Vim's line numbers.
        ansi: ansi([
            0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x0184bc, 0xa626a4, 0x0997b3, 0xd4d4d4,
            0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x0184bc, 0xa626a4, 0x0997b3, 0xd4d4d4,
        ]),
    },
};

/// One Half Dark (dark).
pub static ONE_HALF_DARK: ColorScheme = build_preset(ThemeId::OneHalfDark, &DARK_PALETTE);

/// One Half Light (light).
pub static ONE_HALF_LIGHT: ColorScheme = build_preset(ThemeId::OneHalfLight, &LIGHT_PALETTE);
