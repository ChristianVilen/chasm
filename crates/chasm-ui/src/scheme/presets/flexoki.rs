//! Flexoki (`kepano/flexoki`, MIT).
//!
//! Shades have the roles the guide at <https://stephango.com/flexoki> gives
//! them (`bg-2`, `ui`, `tx-2`...); what it leaves open is as in the VS Code port.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x100f0f);
const DARK_FG: Rgba = rgb(0xcecdc3);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0c0c0c),
        bg: DARK_BG,
        // `bg-2`
        panel: rgb(0x1c1b1a),
        // `ui`
        panel2: rgb(0x282726),
        // `ui-2`
        hover: rgb(0x343331),
        // `ui-3`
        sel: rgb(0x403e3c),
        // Short of `ui-2`, which outlines code blocks too brightly.
        border: mix(rgb(0x343331), 0.50, rgb(0x282726)),
        // `ui-3`
        edge: rgb(0x403e3c),
        // `tx-3`
        edge_hover: rgb(0x575653),
    },
    text: TextRamp {
        text: DARK_FG,
        // `base-100`
        strong: rgb(0xe6e4d9),
        // `base-300`
        text2: rgb(0xb7b5ac),
        // `tx-2`
        muted: rgb(0x878580),
        // `tx-3`
        faint: rgb(0x575653),
    },
    accents: AccentSet {
        // Links and buttons
        accent: rgb(0x3aa99f),
        red: rgb(0xd14d41),
        green: rgb(0x879a39),
        yellow: rgb(0xd0a215),
        // `orange-300`: `orange-400` is close to red.
        orange: rgb(0xec8b49),
        purple: rgb(0x8b7ec8),
        cyan: rgb(0x3aa99f),
        ask: rgb(0xce5d97),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x879a39),
        import: rgb(0xd14d41),
        return_: rgb(0x879a39),
        declaration: rgb(0x4385be),
        function_keyword: rgb(0x4385be),
        operator: rgb(0x878580),
        punctuation: rgb(0x878580),
        tag_punctuation: rgb(0x878580),
        string: rgb(0x3aa99f),
        escape: DARK_FG,
        regexp: rgb(0x3aa99f),
        number: rgb(0x8b7ec8),
        boolean: rgb(0xd0a215),
        constant: rgb(0xd0a215),
        ty: rgb(0xd0a215),
        builtin_type: rgb(0xd0a215),
        function: rgb(0xda702c),
        builtin_function: rgb(0xda702c),
        macro_: rgb(0xda702c),
        identifier: DARK_FG,
        variable: rgb(0x4385be),
        builtin_variable: rgb(0xce5d97),
        parameter: rgb(0x4385be),
        property: rgb(0x4385be),
        key: rgb(0xda702c),
        tag: rgb(0x4385be),
        attribute: rgb(0x4385be),
        annotation: rgb(0xd0a215),
        comment: rgb(0x575653),
        heading: rgb(0xd0a215),
        list_marker: rgb(0xd0a215),
        inserted: rgb(0x879a39),
        deleted: rgb(0xd14d41),
        changed: rgb(0xd0a215),
        diff_range: rgb(0x3aa99f),
        invalid: rgb(0xd14d41),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        // As in upstream's `kitty/`, with the colours below.
        selection: rgb(0x403e3c),
        // Colour 0 is the background upstream, so nothing in it would show.
        ansi: ansi([
            0x403e3c, 0xaf3029, 0x66800b, 0xad8301, 0x205ea6, 0xa02f6f, 0x24837b, 0x878580,
            0x6f6e69, 0xd14d41, 0x879a39, 0xd0a215, 0x4385be, 0xce5d97, 0x3aa99f, 0xcecdc3,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xfffcf0);
const LIGHT_FG: Rgba = rgb(0x100f0f);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Lighter than paper: `bg-2` would have more of the code darkened.
        well: mix(WHITE, 0.50, LIGHT_BG),
        bg: LIGHT_BG,
        // `bg-2`
        panel: rgb(0xf2f0e5),
        // `ui`
        panel2: rgb(0xe6e4d9),
        // `ui-2`
        hover: rgb(0xdad8ce),
        // `ui-3`
        sel: rgb(0xcecdc3),
        // Between `ui` and `ui-2`
        border: mix(rgb(0xdad8ce), 0.50, rgb(0xe6e4d9)),
        // `ui-3`
        edge: rgb(0xcecdc3),
        // `tx-3`
        edge_hover: rgb(0xb7b5ac),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        // `base-800`
        text2: rgb(0x403e3c),
        // `tx-2`
        muted: rgb(0x6f6e69),
        // `tx-3`
        faint: rgb(0xb7b5ac),
    },
    accents: AccentSet {
        // Links and buttons
        accent: rgb(0x24837b),
        red: rgb(0xaf3029),
        green: rgb(0x66800b),
        yellow: rgb(0xad8301),
        orange: rgb(0xbc5215),
        purple: rgb(0x5e409d),
        cyan: rgb(0x24837b),
        ask: rgb(0xa02f6f),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x66800b),
        import: rgb(0xaf3029),
        return_: rgb(0x66800b),
        declaration: rgb(0x205ea6),
        function_keyword: rgb(0x205ea6),
        operator: rgb(0x6f6e69),
        punctuation: rgb(0x6f6e69),
        tag_punctuation: rgb(0x6f6e69),
        string: rgb(0x24837b),
        escape: LIGHT_FG,
        regexp: rgb(0x24837b),
        number: rgb(0x5e409d),
        boolean: rgb(0xad8301),
        constant: rgb(0xad8301),
        ty: rgb(0xad8301),
        builtin_type: rgb(0xad8301),
        function: rgb(0xbc5215),
        builtin_function: rgb(0xbc5215),
        macro_: rgb(0xbc5215),
        identifier: LIGHT_FG,
        variable: rgb(0x205ea6),
        builtin_variable: rgb(0xa02f6f),
        parameter: rgb(0x205ea6),
        property: rgb(0x205ea6),
        key: rgb(0xbc5215),
        tag: rgb(0x205ea6),
        attribute: rgb(0x205ea6),
        annotation: rgb(0xad8301),
        comment: rgb(0xb7b5ac),
        heading: rgb(0xad8301),
        list_marker: rgb(0xad8301),
        inserted: rgb(0x66800b),
        deleted: rgb(0xaf3029),
        changed: rgb(0xad8301),
        diff_range: rgb(0x24837b),
        invalid: rgb(0xaf3029),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        // As in upstream's `kitty/`, with the colours below.
        selection: rgb(0xcecdc3),
        // Colour 7 is the background upstream, so nothing in it would show.
        ansi: ansi([
            0x100f0f, 0xd14d41, 0x879a39, 0xd0a215, 0x4385be, 0xce5d97, 0x3aa99f, 0xdad8ce,
            0x6f6e69, 0xaf3029, 0x66800b, 0xad8301, 0x205ea6, 0xa02f6f, 0x24837b, 0xf2f0e5,
        ]),
    },
};

/// Flexoki Dark (dark).
pub static FLEXOKI_DARK: ColorScheme = build_preset(ThemeId::FlexokiDark, &DARK_PALETTE);

/// Flexoki Light (light).
pub static FLEXOKI_LIGHT: ColorScheme = build_preset(ThemeId::FlexokiLight, &LIGHT_PALETTE);
