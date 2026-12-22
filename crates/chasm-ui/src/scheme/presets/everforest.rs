//! Everforest, medium contrast (`sainnhe/everforest`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x2d353b);
const DARK_FG: Rgba = rgb(0xd3c6aa);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `bg_dim` of the hard contrast: this one's is the panel.
        well: rgb(0x1e2326),
        bg: DARK_BG,
        // `bg_dim`, as `NvimTreeNormal`
        panel: rgb(0x232a2e),
        // `bg1`
        panel2: rgb(0x343f44),
        // `bg2`
        hover: rgb(0x3d484d),
        // `bg_green`, the selection of pickers, weakened to keep text near its colour.
        sel: mix(rgb(0x425047), 0.80, rgb(0x343f44)),
        // `bg2`: `WinSeparator`, `bg4`, is too bright around blocks of code.
        border: rgb(0x3d484d),
        // `bg4`
        edge: rgb(0x4f585e),
        // `grey0`
        edge_hover: rgb(0x7a8478),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.60, WHITE),
        text2: mix(DARK_FG, 0.50, rgb(0x9da9a0)),
        // `grey2`
        muted: rgb(0x9da9a0),
        // `grey1`
        faint: rgb(0x859289),
    },
    accents: AccentSet {
        accent: rgb(0xa7c080),
        red: rgb(0xe67e80),
        green: rgb(0xa7c080),
        yellow: rgb(0xdbbc7f),
        orange: rgb(0xe69875),
        purple: rgb(0xd699b6),
        cyan: rgb(0x83c092),
        ask: rgb(0x7fbbb3),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xe67e80),
        import: rgb(0xe67e80),
        return_: rgb(0xe67e80),
        declaration: rgb(0xe67e80),
        function_keyword: rgb(0xe67e80),
        operator: rgb(0xe69875),
        punctuation: DARK_FG,
        tag_punctuation: rgb(0xa7c080),
        string: rgb(0x83c092),
        escape: rgb(0xa7c080),
        regexp: rgb(0xa7c080),
        number: rgb(0xd699b6),
        boolean: rgb(0xd699b6),
        constant: DARK_FG,
        ty: rgb(0xdbbc7f),
        builtin_type: rgb(0xdbbc7f),
        function: rgb(0xa7c080),
        builtin_function: rgb(0xa7c080),
        macro_: rgb(0xa7c080),
        identifier: DARK_FG,
        variable: DARK_FG,
        builtin_variable: rgb(0xd699b6),
        parameter: DARK_FG,
        property: rgb(0x7fbbb3),
        key: rgb(0x7fbbb3),
        tag: rgb(0xe69875),
        attribute: rgb(0xa7c080),
        annotation: rgb(0xd699b6),
        comment: rgb(0x859289),
        heading: rgb(0xe69875),
        list_marker: rgb(0x7fbbb3),
        inserted: rgb(0xa7c080),
        deleted: rgb(0xe67e80),
        changed: rgb(0x7fbbb3),
        diff_range: rgb(0xd699b6),
        invalid: rgb(0xe67e80),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        selection: rgb(0x543a48),
        // Upstream's `g:terminal_color_*`
        ansi: ansi([
            0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
            0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xfdf6e3);
const LIGHT_FG: Rgba = rgb(0x5c6a72);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `bg0` of the hard contrast
        well: rgb(0xfffbef),
        bg: LIGHT_BG,
        // `bg1`: on `bg_dim`, upstream's sidebar, code would be drawn darker and
        // rows stand out less.
        panel: rgb(0xf4f0d9),
        panel2: mix(WHITE, 0.55, rgb(0xfffbef)),
        // `bg3`
        hover: rgb(0xe6e2cc),
        // `bg_visual` of the soft contrast: this one's is fainter than `hover`.
        sel: rgb(0xe1e4bd),
        // `WinSeparator`
        border: rgb(0xe0dcc7),
        // `bg5`
        edge: rgb(0xbdc3af),
        // `grey0`
        edge_hover: rgb(0xa6b0a0),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.60, BLACK),
        text2: mix(LIGHT_FG, 0.60, rgb(0x829181)),
        muted: mix(LIGHT_FG, 0.80, rgb(0x829181)),
        // `grey1`
        faint: rgb(0x939f91),
    },
    accents: AccentSet {
        accent: rgb(0x8da101),
        red: rgb(0xf85552),
        green: rgb(0x8da101),
        yellow: rgb(0xdfa000),
        orange: rgb(0xf57d26),
        purple: rgb(0xdf69ba),
        cyan: rgb(0x35a77c),
        ask: rgb(0x3a94c5),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xf85552),
        import: rgb(0xf85552),
        return_: rgb(0xf85552),
        declaration: rgb(0xf85552),
        function_keyword: rgb(0xf85552),
        operator: rgb(0xf57d26),
        punctuation: LIGHT_FG,
        tag_punctuation: rgb(0x8da101),
        string: rgb(0x35a77c),
        escape: rgb(0x8da101),
        regexp: rgb(0x8da101),
        number: rgb(0xdf69ba),
        boolean: rgb(0xdf69ba),
        constant: LIGHT_FG,
        ty: rgb(0xdfa000),
        builtin_type: rgb(0xdfa000),
        function: rgb(0x8da101),
        builtin_function: rgb(0x8da101),
        macro_: rgb(0x8da101),
        identifier: LIGHT_FG,
        variable: LIGHT_FG,
        builtin_variable: rgb(0xdf69ba),
        parameter: LIGHT_FG,
        property: rgb(0x3a94c5),
        key: rgb(0x3a94c5),
        tag: rgb(0xf57d26),
        attribute: rgb(0x8da101),
        annotation: rgb(0xdf69ba),
        comment: rgb(0x939f91),
        heading: rgb(0xf57d26),
        list_marker: rgb(0x3a94c5),
        inserted: rgb(0x8da101),
        deleted: rgb(0xf85552),
        changed: rgb(0x3a94c5),
        diff_range: rgb(0xdf69ba),
        invalid: rgb(0xf85552),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: rgb(0xeaedc8),
        // Upstream's `g:terminal_color_*`
        ansi: ansi([
            0x5c6a72, 0xf85552, 0x8da101, 0xdfa000, 0x3a94c5, 0xdf69ba, 0x35a77c, 0xe6e2cc,
            0x5c6a72, 0xf85552, 0x8da101, 0xdfa000, 0x3a94c5, 0xdf69ba, 0x35a77c, 0xe6e2cc,
        ]),
    },
};

/// Everforest Dark (dark).
pub static EVERFOREST_DARK: ColorScheme = build_preset(ThemeId::EverforestDark, &DARK_PALETTE);

/// Everforest Light (light).
pub static EVERFOREST_LIGHT: ColorScheme = build_preset(ThemeId::EverforestLight, &LIGHT_PALETTE);
