//! Xcode's default themes (`arzg/vim-colors-xcode`, ISC).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x292a30);
const DARK_FG: Rgba = rgb(0xdfdfe0);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x202125),
        bg: DARK_BG,
        // `CursorLine`
        panel: rgb(0x2f3037),
        // `Pmenu`
        panel2: rgb(0x393b44),
        // `Visual`
        hover: rgb(0x414453),
        sel: mix(rgb(0x53606e), 0.50, rgb(0x414453)),
        // `LineNr`, softened.
        border: mix(rgb(0x53606e), 0.50, DARK_BG),
        edge: mix(rgb(0x53606e), 0.80, DARK_BG),
        edge_hover: mix(rgb(0x7f8c98), 0.65, DARK_BG),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        text2: mix(DARK_FG, 0.87, DARK_BG),
        muted: mix(DARK_FG, 0.70, DARK_BG),
        faint: rgb(0x7f8c98),
    },
    accents: AccentSet {
        accent: rgb(0x4eb0cc),
        red: rgb(0xff8170),
        // Upstream's optional green for comments; the terminal's, #78c2b3, is a teal.
        green: rgb(0x84b360),
        yellow: rgb(0xd9c97c),
        orange: rgb(0xffa14f),
        purple: rgb(0xb281eb),
        cyan: rgb(0x6bdfff),
        ask: rgb(0xff7ab2),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff7ab2),
        import: rgb(0xff7ab2),
        return_: rgb(0xff7ab2),
        declaration: rgb(0xff7ab2),
        function_keyword: rgb(0xff7ab2),
        operator: rgb(0xa3b1bf),
        punctuation: rgb(0xa3b1bf),
        tag_punctuation: rgb(0x78c2b3),
        string: rgb(0xff8170),
        escape: rgb(0x78c2b3),
        regexp: rgb(0x78c2b3),
        number: rgb(0xd9c97c),
        boolean: rgb(0xff7ab2),
        // `Boolean`
        constant: rgb(0xb281eb),
        ty: rgb(0xdabaff),
        // `LibraryType`
        builtin_type: rgb(0xdabaff),
        function: rgb(0xb281eb),
        // `LibraryFunc`
        builtin_function: rgb(0xb281eb),
        // `Macro`
        macro_: rgb(0xffa14f),
        identifier: DARK_FG,
        variable: DARK_FG,
        // `jsThis`
        builtin_variable: rgb(0xff7ab2),
        parameter: DARK_FG,
        // `LocalIdent`
        property: rgb(0x78c2b3),
        key: rgb(0x78c2b3),
        // `htmlTagName`
        tag: rgb(0xff7ab2),
        attribute: rgb(0x78c2b3),
        annotation: rgb(0xffa14f),
        comment: rgb(0x7f8c98),
        heading: DARK_FG,
        list_marker: rgb(0x78c2b3),
        // `DiffAdd`
        inserted: rgb(0xacf2e4),
        deleted: rgb(0xff8170),
        // `DiffChange`
        changed: rgb(0xffa14f),
        diff_range: rgb(0xb281eb),
        invalid: rgb(0xff8170),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        selection: rgb(0x414453),
        ansi: ansi([
            0x414453, 0xff8170, 0x78c2b3, 0xd9c97c, 0x4eb0cc, 0xff7ab2, 0xb281eb, 0xdfdfe0,
            0x7f8c98, 0xff8170, 0xacf2e4, 0xffa14f, 0x6bdfff, 0xff7ab2, 0xdabaff, 0xdfdfe0,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xffffff);
const LIGHT_FG: Rgba = rgb(0x262626);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0xfcfcfc),
        bg: LIGHT_BG,
        // `StatusLineNC`
        panel: rgb(0xf4f4f4),
        // `CursorLine`
        panel2: rgb(0xecf5ff),
        // `Visual`, softened.
        hover: mix(rgb(0xb4d8fd), 0.50, LIGHT_BG),
        // `Visual`
        sel: rgb(0xb4d8fd),
        // `StatusLine`
        border: rgb(0xe5e5e5),
        // `LineNr`, softened.
        edge: mix(rgb(0xcdcdcd), 0.80, LIGHT_BG),
        edge_hover: mix(LIGHT_FG, 0.32, LIGHT_BG),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        text2: mix(LIGHT_FG, 0.87, LIGHT_BG),
        muted: mix(LIGHT_FG, 0.70, LIGHT_BG),
        faint: rgb(0x8a99a6),
    },
    accents: AccentSet {
        accent: rgb(0x0f68a0),
        red: rgb(0xd12f1b),
        // Upstream's optional green for comments; the terminal's, #3e8087, is a teal.
        green: rgb(0x2d8504),
        // `IncSearch`
        yellow: rgb(0xfef869),
        // No orange upstream: between the yellow and the red.
        orange: mix(rgb(0xfef869), 0.50, rgb(0xd12f1b)),
        purple: rgb(0x804fb8),
        cyan: rgb(0x3e8087),
        // `Number`
        ask: rgb(0x272ad8),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xad3da4),
        import: rgb(0xad3da4),
        return_: rgb(0xad3da4),
        declaration: rgb(0xad3da4),
        function_keyword: rgb(0xad3da4),
        operator: rgb(0x5c6873),
        punctuation: rgb(0x5c6873),
        tag_punctuation: rgb(0x23575c),
        string: rgb(0xd12f1b),
        escape: rgb(0x23575c),
        regexp: rgb(0x23575c),
        number: rgb(0x272ad8),
        boolean: rgb(0xad3da4),
        // `Boolean`
        constant: rgb(0x804fb8),
        ty: rgb(0x4b21b0),
        // `LibraryType`
        builtin_type: rgb(0x4b21b0),
        function: rgb(0x804fb8),
        // `LibraryFunc`
        builtin_function: rgb(0x804fb8),
        // `Macro`
        macro_: rgb(0x78492a),
        identifier: LIGHT_FG,
        variable: LIGHT_FG,
        // `jsThis`
        builtin_variable: rgb(0xad3da4),
        parameter: LIGHT_FG,
        // `LocalIdent`
        property: rgb(0x3e8087),
        key: rgb(0x3e8087),
        // `htmlTagName`
        tag: rgb(0xad3da4),
        attribute: rgb(0x23575c),
        annotation: rgb(0x78492a),
        comment: rgb(0x8a99a6),
        heading: LIGHT_FG,
        list_marker: rgb(0x3e8087),
        inserted: rgb(0x3e8087),
        deleted: rgb(0xd12f1b),
        changed: rgb(0x78492a),
        diff_range: rgb(0x804fb8),
        invalid: rgb(0xd12f1b),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: rgb(0xb4d8fd),
        ansi: ansi([
            0xb4d8fd, 0xd12f1b, 0x3e8087, 0x78492a, 0x0f68a0, 0xad3da4, 0x804fb8, 0x262626,
            0x8a99a6, 0xd12f1b, 0x23575c, 0x78492a, 0x0b4f79, 0xad3da4, 0x4b21b0, 0x262626,
        ]),
    },
};

/// Xcode Dark (dark).
pub static XCODE_DARK: ColorScheme = build_preset(ThemeId::XcodeDark, &DARK_PALETTE);

/// Xcode Light (light).
pub static XCODE_LIGHT: ColorScheme = build_preset(ThemeId::XcodeLight, &LIGHT_PALETTE);
