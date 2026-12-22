//! Zenbones (`zenbones-theme/zenbones.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x1c1917);
const DARK_FG: Rgba = rgb(0xb4bdc3);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // The background with `darkness` set to `stark`
        well: rgb(0x171210),
        bg: DARK_BG,
        // `NvimTreeNormal`
        panel: rgb(0x231f1d),
        // `StatusLineNC`
        panel2: rgb(0x272321),
        // `Pmenu`
        hover: rgb(0x302b29),
        // `Visual`
        sel: rgb(0x3d4042),
        // `NormalFloat`
        border: rgb(0x302b29),
        // ANSI bright black
        edge: rgb(0x403833),
        // `NonText`
        edge_hover: rgb(0x5c534f),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        // `Identifier`
        text2: rgb(0x979fa4),
        // `Constant`
        muted: rgb(0x868c91),
        // `Comment`
        faint: rgb(0x6e6763),
    },
    accents: AccentSet {
        accent: rgb(0x6099c0),
        red: rgb(0xde6e7c),
        green: rgb(0x819b69),
        yellow: rgb(0xb77e64),
        orange: rgb(0xd68c67),
        purple: rgb(0xb279a7),
        // ANSI bright cyan, as cyan is close to blue
        cyan: rgb(0x65b8c1),
        ask: rgb(0x6099c0),
    },
    syntax: SyntaxScheme {
        keyword: DARK_FG,
        import: DARK_FG,
        return_: DARK_FG,
        declaration: DARK_FG,
        function_keyword: DARK_FG,
        operator: DARK_FG,
        punctuation: rgb(0x867a74),
        tag_punctuation: rgb(0x867a74),
        string: rgb(0x868c91),
        escape: rgb(0x8d9499),
        regexp: rgb(0x868c91),
        number: rgb(0x868c91),
        boolean: rgb(0xb4bdc3),
        constant: rgb(0x979fa4),
        ty: rgb(0xa1938c),
        builtin_type: rgb(0xa1938c),
        function: DARK_FG,
        builtin_function: rgb(0x8d9499),
        macro_: DARK_FG,
        identifier: rgb(0x979fa4),
        variable: rgb(0x979fa4),
        builtin_variable: rgb(0x868c91),
        parameter: rgb(0x979fa4),
        property: rgb(0x979fa4),
        key: rgb(0x979fa4),
        tag: rgb(0x8d9499),
        attribute: rgb(0x979fa4),
        annotation: DARK_FG,
        comment: rgb(0x6e6763),
        heading: DARK_FG,
        list_marker: rgb(0x8d9499),
        inserted: rgb(0x819b69),
        deleted: rgb(0xde6e7c),
        changed: rgb(0x6099c0),
        diff_range: rgb(0xb279a7),
        invalid: rgb(0xde6e7c),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: rgb(0xc4cacf),
        selection: rgb(0x3d4042),
        // Upstream's, but for colour 0: that is the background there, so nothing
        // in it would show, and is `Pmenu` here.
        ansi: ansi([
            0x302b29, 0xde6e7c, 0x819b69, 0xb77e64, 0x6099c0, 0xb279a7, 0x66a5ad, 0xb4bdc3,
            0x403833, 0xe8838f, 0x8bae68, 0xd68c67, 0x61abda, 0xcf86c1, 0x65b8c1, 0x888f94,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xf0edec);
const LIGHT_FG: Rgba = rgb(0x2c363c);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // The background with `lightness` set to `bright`
        well: rgb(0xf8f6f5),
        bg: LIGHT_BG,
        // `NvimTreeNormal`
        panel: rgb(0xe9e4e2),
        panel2: mix(LIGHT_BG, 0.20, WHITE),
        // `NormalFloat`
        hover: rgb(0xddd6d3),
        // `Visual`
        sel: rgb(0xcbd9e3),
        // `Pmenu`
        border: rgb(0xdad3cf),
        // `Folded`
        edge: rgb(0xcdc2bc),
        // `NonText`
        edge_hover: rgb(0xbbaba3),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        // `Identifier`
        text2: rgb(0x44525b),
        // `Conceal`
        muted: rgb(0x5e6f7b),
        // `Comment`
        faint: rgb(0x948985),
    },
    accents: AccentSet {
        accent: rgb(0x286486),
        red: rgb(0xa8334c),
        green: rgb(0x4f6c31),
        yellow: rgb(0x944927),
        orange: rgb(0x803d1c),
        purple: rgb(0x88507d),
        // ANSI bright cyan, as cyan is close to blue
        cyan: rgb(0x2b747c),
        // ANSI bright blue
        ask: rgb(0x1d5573),
    },
    syntax: SyntaxScheme {
        keyword: LIGHT_FG,
        import: LIGHT_FG,
        return_: LIGHT_FG,
        declaration: LIGHT_FG,
        function_keyword: LIGHT_FG,
        operator: LIGHT_FG,
        punctuation: rgb(0x8e817b),
        tag_punctuation: rgb(0x8e817b),
        string: rgb(0x556570),
        escape: rgb(0x4f5e68),
        regexp: rgb(0x556570),
        number: rgb(0x556570),
        boolean: rgb(0x2c363c),
        constant: rgb(0x44525b),
        ty: rgb(0x6a5549),
        builtin_type: rgb(0x6a5549),
        function: LIGHT_FG,
        builtin_function: rgb(0x4f5e68),
        macro_: LIGHT_FG,
        identifier: rgb(0x44525b),
        variable: rgb(0x44525b),
        builtin_variable: rgb(0x556570),
        parameter: rgb(0x44525b),
        property: rgb(0x44525b),
        key: rgb(0x44525b),
        tag: rgb(0x4f5e68),
        attribute: rgb(0x44525b),
        annotation: LIGHT_FG,
        comment: rgb(0x948985),
        heading: LIGHT_FG,
        list_marker: rgb(0x4f5e68),
        inserted: rgb(0x4f6c31),
        deleted: rgb(0xa8334c),
        changed: rgb(0x286486),
        diff_range: rgb(0x88507d),
        invalid: rgb(0xa8334c),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: rgb(0xcbd9e3),
        // Upstream's, but for colour 0: that is the background there, so nothing
        // in it would show, and is `Pmenu` here.
        ansi: ansi([
            0xdad3cf, 0xa8334c, 0x4f6c31, 0x944927, 0x286486, 0x88507d, 0x3b8992, 0x2c363c,
            0xcfc1ba, 0x94253e, 0x3f5a22, 0x803d1c, 0x1d5573, 0x7b3b70, 0x2b747c, 0x4f5e68,
        ]),
    },
};

/// Zenbones Dark (dark).
pub static ZENBONES_DARK: ColorScheme = build_preset(ThemeId::ZenbonesDark, &DARK_PALETTE);

/// Zenbones Light (light).
pub static ZENBONES_LIGHT: ColorScheme = build_preset(ThemeId::ZenbonesLight, &LIGHT_PALETTE);
