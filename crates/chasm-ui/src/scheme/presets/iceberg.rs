//! Iceberg (`cocopon/iceberg.vim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x161821);
const DARK_FG: Rgba = rgb(0xc6c8d1);
const DARK_LINE_NR: Rgba = rgb(0x444b71);
const DARK_RED: Rgba = rgb(0xe27878);
const DARK_ORANGE: Rgba = rgb(0xe2a478);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `StatusLineNC`, darker
        well: mix(rgb(0x0f1117), 0.65, BLACK),
        bg: DARK_BG,
        // `StatusLineNC`
        panel: rgb(0x0f1117),
        // `CursorLine`
        panel2: rgb(0x1e2132),
        // `Visual`
        hover: rgb(0x272c42),
        // `CursorLineNr`
        sel: rgb(0x2a3158),
        // `Whitespace`, as `LineNr` would outline every code block brightly
        border: rgb(0x242940),
        edge: mix(DARK_LINE_NR, 0.50, rgb(0x242940)),
        edge_hover: DARK_LINE_NR,
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        text2: mix(DARK_FG, 0.87, DARK_BG),
        // `TabLineSel`
        muted: rgb(0x9a9ca5),
        faint: rgb(0x6b7089),
    },
    accents: AccentSet {
        accent: rgb(0x84a0c6),
        red: DARK_RED,
        green: rgb(0xb4be82),
        // `DiagnosticWarn`. Upstream has no yellow, so `orange` is a step from it
        // to red.
        yellow: DARK_ORANGE,
        orange: mix(DARK_ORANGE, 0.50, DARK_RED),
        purple: rgb(0xa093c7),
        cyan: rgb(0x89b8c2),
        ask: rgb(0x84a0c6),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x84a0c6),
        import: rgb(0x84a0c6),
        return_: rgb(0x84a0c6),
        declaration: rgb(0x84a0c6),
        function_keyword: rgb(0x84a0c6),
        operator: DARK_FG,
        punctuation: DARK_FG,
        tag_punctuation: DARK_FG,
        string: rgb(0x89b8c2),
        escape: rgb(0xb4be82),
        regexp: rgb(0x89b8c2),
        number: rgb(0xa093c7),
        boolean: rgb(0xa093c7),
        constant: rgb(0xa093c7),
        ty: rgb(0x84a0c6),
        builtin_type: rgb(0x84a0c6),
        function: rgb(0xa3adcb),
        builtin_function: rgb(0xa3adcb),
        macro_: rgb(0xa3adcb),
        identifier: DARK_FG,
        variable: DARK_FG,
        builtin_variable: rgb(0x84a0c6),
        parameter: DARK_FG,
        property: DARK_FG,
        key: DARK_FG,
        // `htmlTag`
        tag: rgb(0x84a0c6),
        attribute: rgb(0xa093c7),
        annotation: rgb(0xb4be82),
        comment: rgb(0x6b7089),
        heading: DARK_ORANGE,
        list_marker: rgb(0xb4be82),
        inserted: rgb(0xb4be82),
        deleted: DARK_RED,
        // `GitGutterChange`
        changed: rgb(0x89b8c2),
        diff_range: rgb(0x84a0c6),
        invalid: DARK_RED,
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        selection: rgb(0x272c42),
        // Upstream's `g:terminal_ansi_colors`
        ansi: ansi([
            0x1e2132, 0xe27878, 0xb4be82, 0xe2a478, 0x84a0c6, 0xa093c7, 0x89b8c2, 0xc6c8d1,
            0x6b7089, 0xe98989, 0xc0ca8e, 0xe9b189, 0x91acd1, 0xada0d3, 0x95c4ce, 0xd2d4de,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xe8e9ec);
const LIGHT_FG: Rgba = rgb(0x33374c);
const LIGHT_LINE_NR: Rgba = rgb(0x9fa7bd);
const LIGHT_RED: Rgba = rgb(0xcc517a);
const LIGHT_ORANGE: Rgba = rgb(0xc57339);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Upstream has nothing lighter than its background.
        well: mix(LIGHT_BG, 0.50, WHITE),
        bg: LIGHT_BG,
        // `CursorLine`
        panel: rgb(0xdcdfe7),
        panel2: mix(LIGHT_BG, 0.30, WHITE),
        // `Pmenu`, towards `CursorLine`
        hover: mix(rgb(0xcad0de), 0.60, rgb(0xdcdfe7)),
        // `PmenuSel`, towards `Pmenu`
        sel: mix(rgb(0xa7b2cd), 0.30, rgb(0xcad0de)),
        // `Whitespace`, as `LineNr` would outline every code block sharply
        border: rgb(0xcbcfda),
        edge: mix(LIGHT_LINE_NR, 0.50, rgb(0xcbcfda)),
        edge_hover: LIGHT_LINE_NR,
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        text2: mix(LIGHT_FG, 0.87, LIGHT_BG),
        // `TabLineSel`
        muted: rgb(0x606374),
        faint: rgb(0x8389a3),
    },
    accents: AccentSet {
        accent: rgb(0x2d539e),
        red: LIGHT_RED,
        green: rgb(0x668e3d),
        // `DiagnosticWarn`. Upstream has no yellow, so `orange` is a step from it
        // to red.
        yellow: LIGHT_ORANGE,
        orange: mix(LIGHT_ORANGE, 0.50, LIGHT_RED),
        purple: rgb(0x7759b4),
        cyan: rgb(0x3f83a6),
        ask: rgb(0x2d539e),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x2d539e),
        import: rgb(0x2d539e),
        return_: rgb(0x2d539e),
        declaration: rgb(0x2d539e),
        function_keyword: rgb(0x2d539e),
        operator: LIGHT_FG,
        punctuation: LIGHT_FG,
        tag_punctuation: LIGHT_FG,
        string: rgb(0x3f83a6),
        escape: rgb(0x668e3d),
        regexp: rgb(0x3f83a6),
        number: rgb(0x7759b4),
        boolean: rgb(0x7759b4),
        constant: rgb(0x7759b4),
        ty: rgb(0x2d539e),
        builtin_type: rgb(0x2d539e),
        function: rgb(0x505695),
        builtin_function: rgb(0x505695),
        macro_: rgb(0x505695),
        identifier: LIGHT_FG,
        variable: LIGHT_FG,
        builtin_variable: rgb(0x2d539e),
        parameter: LIGHT_FG,
        property: LIGHT_FG,
        key: LIGHT_FG,
        // `htmlTag`
        tag: rgb(0x2d539e),
        attribute: rgb(0x7759b4),
        annotation: rgb(0x668e3d),
        comment: rgb(0x8389a3),
        heading: LIGHT_ORANGE,
        list_marker: rgb(0x668e3d),
        inserted: rgb(0x668e3d),
        deleted: LIGHT_RED,
        // `GitGutterChange`
        changed: rgb(0x3f83a6),
        diff_range: rgb(0x2d539e),
        invalid: LIGHT_RED,
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: rgb(0xc9cdd7),
        // Upstream's `g:terminal_ansi_colors`
        ansi: ansi([
            0xdcdfe7, 0xcc517a, 0x668e3d, 0xc57339, 0x2d539e, 0x7759b4, 0x3f83a6, 0x33374c,
            0x8389a3, 0xcc3768, 0x598030, 0xb6662d, 0x22478e, 0x6845ad, 0x327698, 0x262a3f,
        ]),
    },
};

/// Iceberg Dark (dark).
pub static ICEBERG_DARK: ColorScheme = build_preset(ThemeId::IcebergDark, &DARK_PALETTE);

/// Iceberg Light (light).
pub static ICEBERG_LIGHT: ColorScheme = build_preset(ThemeId::IcebergLight, &LIGHT_PALETTE);
