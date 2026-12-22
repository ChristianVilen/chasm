//! Ayu (`ayu-theme/vscode-ayu`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x10141c);
const DARK_FG: Rgba = rgb(0xbfbdb6);
/// `foreground`, the text of side bars and menus.
const DARK_UI_FG: Rgba = rgb(0x5c657b);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0a0c12),
        bg: DARK_BG,
        // `sideBar.background`
        panel: rgb(0x0d1017),
        // `editor.lineHighlightBackground`: widgets, #141821, are too close to the
        // background for a prompt that has no border.
        panel2: rgb(0x161a24),
        // `list.hoverBackground`
        hover: rgb(0x1e242f),
        // `list.activeSelectionBackground`, which is that of hovered rows, at twice
        // its strength.
        sel: mix(rgb(0x475266), 0.50, DARK_BG),
        // `input.border`
        border: rgb(0x1f242f),
        edge: mix(DARK_FG, 0.15, DARK_BG),
        edge_hover: mix(DARK_FG, 0.26, DARK_BG),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        text2: mix(DARK_FG, 0.80, DARK_UI_FG),
        muted: mix(DARK_FG, 0.45, DARK_UI_FG),
        faint: DARK_UI_FG,
    },
    accents: AccentSet {
        accent: rgb(0xe6b450),
        red: rgb(0xf06b73),
        green: rgb(0x70bf56),
        // `editorWarning.foreground`: the terminal's yellow is close to `orange`.
        yellow: rgb(0xe6b450),
        orange: rgb(0xff8f40),
        purple: rgb(0xd0a1ff),
        cyan: rgb(0x93e2c8),
        ask: rgb(0x59c2ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff8f40),
        import: rgb(0xff8f40),
        return_: rgb(0xff8f40),
        declaration: rgb(0xff8f40),
        function_keyword: rgb(0xff8f40),
        operator: rgb(0xf29668),
        punctuation: rgb(0x8a8a88),
        tag_punctuation: rgb(0x256781),
        string: rgb(0xaad94c),
        escape: rgb(0x95e6cb),
        regexp: rgb(0x95e6cb),
        number: rgb(0xd2a6ff),
        boolean: rgb(0xd2a6ff),
        constant: rgb(0x95e6cb),
        ty: rgb(0x59c2ff),
        builtin_type: rgb(0x39bae6),
        function: rgb(0xffb454),
        builtin_function: rgb(0xf07178),
        // The semantic token `macro`.
        macro_: rgb(0xe6c08a),
        identifier: DARK_FG,
        variable: DARK_FG,
        builtin_variable: rgb(0x39bae6),
        parameter: rgb(0xd2a6ff),
        property: DARK_FG,
        key: rgb(0x39bae6),
        tag: rgb(0x39bae6),
        attribute: rgb(0xffb454),
        annotation: rgb(0xe6c08a),
        comment: rgb(0x5a6673),
        heading: rgb(0xaad94c),
        list_marker: rgb(0xffb454),
        inserted: rgb(0x70bf56),
        deleted: rgb(0xf26d78),
        changed: rgb(0x73b8ff),
        diff_range: rgb(0xd2a6ff),
        invalid: rgb(0xd95757),
    },
    terminal: TerminalSpec {
        background: rgb(0x0d1017),
        foreground: DARK_FG,
        cursor: rgb(0xe6b450),
        selection: rgb(0x193155),
        // `terminal.ansi*`
        ansi: ansi([
            0x1b1f29, 0xf06b73, 0x70bf56, 0xfdb04c, 0x4fbfff, 0xd0a1ff, 0x93e2c8, 0xc7c7c7,
            0x686868, 0xf07178, 0xaad94c, 0xffb454, 0x59c2ff, 0xd2a6ff, 0x95e6cb, 0xffffff,
        ]),
    },
};

const MIRAGE_BG: Rgba = rgb(0x242936);
const MIRAGE_FG: Rgba = rgb(0xcccac2);
const MIRAGE_UI_FG: Rgba = rgb(0x737d8f);

const MIRAGE_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `statusBar.background`
        well: rgb(0x181c26),
        bg: MIRAGE_BG,
        // `sideBar.background`
        panel: rgb(0x1f2430),
        // `editorWidget.background`
        panel2: rgb(0x282e3b),
        // `list.hoverBackground`
        hover: rgb(0x2d3445),
        // `list.activeSelectionBackground`, which is that of hovered rows, at twice
        // its strength.
        sel: mix(rgb(0x637599), 0.30, MIRAGE_BG),
        // `input.border`
        border: rgb(0x343a48),
        edge: mix(MIRAGE_FG, 0.16, MIRAGE_BG),
        edge_hover: mix(MIRAGE_FG, 0.28, MIRAGE_BG),
    },
    text: TextRamp {
        text: MIRAGE_FG,
        strong: mix(MIRAGE_FG, 0.80, WHITE),
        text2: mix(MIRAGE_FG, 0.75, MIRAGE_UI_FG),
        muted: mix(MIRAGE_FG, 0.40, MIRAGE_UI_FG),
        faint: MIRAGE_UI_FG,
    },
    accents: AccentSet {
        accent: rgb(0xffcc66),
        // `errorForeground`: the terminal's red is close to `orange`.
        red: rgb(0xff6666),
        green: rgb(0x87d96c),
        yellow: rgb(0xffcc66),
        orange: rgb(0xffa659),
        purple: rgb(0xddbbff),
        cyan: rgb(0x93e2c8),
        ask: rgb(0x73d0ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xffa659),
        import: rgb(0xffa659),
        return_: rgb(0xffa659),
        declaration: rgb(0xffa659),
        function_keyword: rgb(0xffa659),
        operator: rgb(0xf29e74),
        punctuation: rgb(0x999998),
        tag_punctuation: rgb(0x407c8e),
        string: rgb(0xd5ff80),
        escape: rgb(0x95e6cb),
        regexp: rgb(0x95e6cb),
        number: rgb(0xdfbfff),
        boolean: rgb(0xdfbfff),
        constant: rgb(0x95e6cb),
        ty: rgb(0x73d0ff),
        builtin_type: rgb(0x5ccfe6),
        function: rgb(0xffcd66),
        builtin_function: rgb(0xf28779),
        // The semantic token `macro`.
        macro_: rgb(0xd9be98),
        identifier: MIRAGE_FG,
        variable: MIRAGE_FG,
        builtin_variable: rgb(0x5ccfe6),
        parameter: rgb(0xdfbfff),
        property: MIRAGE_FG,
        key: rgb(0x5ccfe6),
        tag: rgb(0x5ccfe6),
        attribute: rgb(0xffcd66),
        annotation: rgb(0xd9be98),
        comment: rgb(0x6e7c8f),
        heading: rgb(0xd5ff80),
        list_marker: rgb(0xffcd66),
        inserted: rgb(0x87d96c),
        deleted: rgb(0xf27983),
        changed: rgb(0x80bfff),
        diff_range: rgb(0xdfbfff),
        invalid: rgb(0xff6666),
    },
    terminal: TerminalSpec {
        background: rgb(0x1f2430),
        foreground: MIRAGE_FG,
        cursor: rgb(0xffcc66),
        selection: rgb(0x2b4768),
        // `terminal.ansi*`
        ansi: ansi([
            0x171b24, 0xf28273, 0x87d96c, 0xfcca60, 0x6acdff, 0xddbbff, 0x93e2c8, 0xc7c7c7,
            0x686868, 0xf28779, 0xd5ff80, 0xffcd66, 0x73d0ff, 0xdfbfff, 0x95e6cb, 0xffffff,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xfcfcfc);
const LIGHT_FG: Rgba = rgb(0x5c6166);
const LIGHT_UI_FG: Rgba = rgb(0x8490a0);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `menu.background`
        well: WHITE,
        bg: LIGHT_BG,
        // Between `sideBar.background`, #f8f9fa, which can't be told from the
        // background, and `statusBar.background`.
        panel: mix(rgb(0xf8f9fa), 0.70, rgb(0xebeef0)),
        // `editor.lineHighlightBackground`
        panel2: rgb(0xf0f1f3),
        // `list.hoverBackground`
        hover: rgb(0xe8eaed),
        // `list.activeSelectionBackground`, which is that of hovered rows, stronger.
        sel: mix(rgb(0x6b7d8f), 0.20, LIGHT_BG),
        // `input.border`
        border: rgb(0xe4e7ea),
        edge: mix(LIGHT_FG, 0.25, LIGHT_BG),
        edge_hover: mix(LIGHT_FG, 0.45, LIGHT_BG),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        text2: mix(LIGHT_FG, 0.87, LIGHT_UI_FG),
        muted: mix(LIGHT_FG, 0.70, LIGHT_UI_FG),
        faint: LIGHT_UI_FG,
    },
    accents: AccentSet {
        accent: rgb(0xf29718),
        // `errorForeground`: the terminal's red is close to `orange`.
        red: rgb(0xe65050),
        green: rgb(0x6cbf43),
        yellow: rgb(0xe7a100),
        orange: rgb(0xfa8532),
        purple: rgb(0xa176cb),
        cyan: rgb(0x4abc96),
        ask: rgb(0x399ee6),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xfa8532),
        import: rgb(0xfa8532),
        return_: rgb(0xfa8532),
        declaration: rgb(0xfa8532),
        function_keyword: rgb(0xfa8532),
        operator: rgb(0xf2a191),
        punctuation: rgb(0x8c9093),
        tag_punctuation: rgb(0xa8d8e8),
        string: rgb(0x86b300),
        escape: rgb(0x4cbf99),
        regexp: rgb(0x4cbf99),
        number: rgb(0xa37acc),
        boolean: rgb(0xa37acc),
        constant: rgb(0x4cbf99),
        ty: rgb(0x22a4e6),
        builtin_type: rgb(0x55b4d4),
        function: rgb(0xeba400),
        builtin_function: rgb(0xf07171),
        // The semantic token `macro`.
        macro_: rgb(0xe59645),
        identifier: LIGHT_FG,
        variable: LIGHT_FG,
        builtin_variable: rgb(0x55b4d4),
        parameter: rgb(0xa37acc),
        property: LIGHT_FG,
        key: rgb(0x55b4d4),
        tag: rgb(0x55b4d4),
        attribute: rgb(0xeba400),
        annotation: rgb(0xe59645),
        comment: rgb(0xadaeb1),
        heading: rgb(0x86b300),
        list_marker: rgb(0xeba400),
        inserted: rgb(0x6cbf43),
        deleted: rgb(0xff7383),
        changed: rgb(0x478acc),
        diff_range: rgb(0xa37acc),
        invalid: rgb(0xe65050),
    },
    terminal: TerminalSpec {
        background: rgb(0xf8f9fa),
        foreground: LIGHT_FG,
        cursor: rgb(0xf29718),
        selection: rgb(0xd7e4f6),
        // `terminal.ansi*`
        ansi: ansi([
            0x000000, 0xf06b6c, 0x6cbf43, 0xe7a100, 0x21a1e2, 0xa176cb, 0x4abc96, 0xc7c7c7,
            0x686868, 0xf07171, 0x86b300, 0xeba400, 0x22a4e6, 0xa37acc, 0x4cbf99, 0xd1d1d1,
        ]),
    },
};

/// Ayu Dark (dark).
pub static AYU_DARK: ColorScheme = build_preset(ThemeId::AyuDark, &DARK_PALETTE);

/// Ayu Mirage (dark).
pub static AYU_MIRAGE: ColorScheme = build_preset(ThemeId::AyuMirage, &MIRAGE_PALETTE);

/// Ayu Light (light).
pub static AYU_LIGHT: ColorScheme = build_preset(ThemeId::AyuLight, &LIGHT_PALETTE);
