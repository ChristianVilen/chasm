//! Melange (`savq/melange-nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x292522);
const DARK_FG: Rgba = rgb(0xece1d7);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x201d1b),
        bg: DARK_BG,
        // `NeoTreeNormal`
        panel: rgb(0x34302c),
        panel2: mix(DARK_FG, 0.08, DARK_BG),
        // `PmenuSel`
        hover: rgb(0x403a36),
        sel: mix(DARK_FG, 0.15, DARK_BG),
        border: mix(DARK_FG, 0.115, DARK_BG),
        edge: mix(DARK_FG, 0.17, DARK_BG),
        edge_hover: mix(DARK_FG, 0.26, DARK_BG),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        text2: mix(DARK_FG, 0.87, DARK_BG),
        // `ModeMsg`
        muted: rgb(0xc1a78e),
        // `LineNr`
        faint: rgb(0x867462),
    },
    accents: AccentSet {
        // `Title`
        accent: rgb(0xe49b5d),
        // `Operator`: the paler red, #bd8183, is near the magenta.
        red: rgb(0xd47766),
        green: rgb(0x78997a),
        // `DiagnosticWarn`
        yellow: rgb(0xebc06d),
        orange: rgb(0xe49b5d),
        purple: rgb(0xb380b0),
        cyan: rgb(0x89b3b6),
        ask: rgb(0x7f91b2),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xe49b5d),
        import: rgb(0x85b695),
        return_: rgb(0xe49b5d),
        // `@keyword.modifier` and `@keyword.type`; of these only `fn` is green.
        declaration: rgb(0xe49b5d),
        function_keyword: rgb(0x85b695),
        operator: rgb(0xd47766),
        punctuation: rgb(0x8b7449),
        tag_punctuation: rgb(0x8b7449),
        string: rgb(0xa3a9ce),
        escape: rgb(0x7f91b2),
        regexp: rgb(0xa3a9ce),
        number: rgb(0xcf9bc2),
        boolean: rgb(0xcf9bc2),
        constant: DARK_FG,
        ty: rgb(0x7b9695),
        builtin_type: rgb(0x7b9695),
        function: rgb(0xebc06d),
        builtin_function: rgb(0xebc06d),
        macro_: rgb(0xebc06d),
        identifier: DARK_FG,
        variable: DARK_FG,
        builtin_variable: DARK_FG,
        parameter: DARK_FG,
        property: DARK_FG,
        key: DARK_FG,
        tag: rgb(0xebc06d),
        attribute: rgb(0x89b3b6),
        annotation: rgb(0x85b695),
        comment: rgb(0xc1a78e),
        heading: rgb(0xe49b5d),
        list_marker: rgb(0x8b7449),
        inserted: rgb(0x78997a),
        // `GitSignsDelete`
        deleted: rgb(0xbd8183),
        // `GitSignsChange`
        changed: rgb(0xb380b0),
        diff_range: rgb(0x85b695),
        invalid: rgb(0xbd8183),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        selection: rgb(0x403a36),
        ansi: ansi([
            0x34302c, 0xbd8183, 0x78997a, 0xe49b5d, 0x7f91b2, 0xb380b0, 0x7b9695, 0xc1a78e,
            0x867462, 0xd47766, 0x85b695, 0xebc06d, 0xa3a9ce, 0xcf9bc2, 0x89b3b6, 0xece1d7,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xf1f1f1);
const LIGHT_FG: Rgba = rgb(0x54433a);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0xfbfbfb),
        bg: LIGHT_BG,
        // `NeoTreeNormal`, halfway to the background so that code keeps its
        // colours.
        panel: mix(rgb(0xe9e1db), 0.50, LIGHT_BG),
        // `Pmenu`
        panel2: rgb(0xe9e1db),
        // `PmenuSel`
        hover: rgb(0xd9d3ce),
        sel: mix(LIGHT_FG, 0.08, rgb(0xd9d3ce)),
        border: mix(LIGHT_FG, 0.15, LIGHT_BG),
        edge: mix(LIGHT_FG, 0.22, LIGHT_BG),
        edge_hover: mix(LIGHT_FG, 0.35, LIGHT_BG),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        text2: mix(LIGHT_FG, 0.50, rgb(0x7d6658)),
        // `ModeMsg`, darkened to stand apart from `faint`.
        muted: mix(LIGHT_FG, 0.25, rgb(0x7d6658)),
        // `LineNr`
        faint: rgb(0xa98a78),
    },
    accents: AccentSet {
        // `Title`
        accent: rgb(0xbc5c00),
        // `Operator`: the paler red, #c77b8b, is near the magenta.
        red: rgb(0xbf0021),
        green: rgb(0x6e9b72),
        // `DiagnosticWarn`
        yellow: rgb(0xa06d00),
        orange: rgb(0xbc5c00),
        purple: rgb(0xbe79bb),
        cyan: rgb(0x739797),
        ask: rgb(0x7892bd),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xbc5c00),
        import: rgb(0x3a684a),
        return_: rgb(0xbc5c00),
        // `@keyword.modifier` and `@keyword.type`; of these only `fn` is green.
        declaration: rgb(0xbc5c00),
        function_keyword: rgb(0x3a684a),
        operator: rgb(0xbf0021),
        punctuation: rgb(0xcca478),
        tag_punctuation: rgb(0xcca478),
        string: rgb(0x465aa4),
        escape: rgb(0x7892bd),
        regexp: rgb(0x465aa4),
        number: rgb(0x904180),
        boolean: rgb(0x904180),
        constant: LIGHT_FG,
        ty: rgb(0x739797),
        builtin_type: rgb(0x739797),
        function: rgb(0xa06d00),
        builtin_function: rgb(0xa06d00),
        macro_: rgb(0xa06d00),
        identifier: LIGHT_FG,
        variable: LIGHT_FG,
        builtin_variable: LIGHT_FG,
        parameter: LIGHT_FG,
        property: LIGHT_FG,
        key: LIGHT_FG,
        tag: rgb(0xa06d00),
        attribute: rgb(0x3d6568),
        annotation: rgb(0x3a684a),
        comment: rgb(0x7d6658),
        heading: rgb(0xbc5c00),
        list_marker: rgb(0xcca478),
        inserted: rgb(0x6e9b72),
        deleted: rgb(0xc77b8b),
        // `GitSignsChange`
        changed: rgb(0xbe79bb),
        diff_range: rgb(0x3a684a),
        invalid: rgb(0xc77b8b),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: rgb(0xd9d3ce),
        ansi: ansi([
            0xe9e1db, 0xc77b8b, 0x6e9b72, 0xbc5c00, 0x7892bd, 0xbe79bb, 0x739797, 0x7d6658,
            0xa98a78, 0xbf0021, 0x3a684a, 0xa06d00, 0x465aa4, 0x904180, 0x3d6568, 0x54433a,
        ]),
    },
};

/// Melange Dark (dark).
pub static MELANGE_DARK: ColorScheme = build_preset(ThemeId::MelangeDark, &DARK_PALETTE);

/// Melange Light (light).
pub static MELANGE_LIGHT: ColorScheme = build_preset(ThemeId::MelangeLight, &LIGHT_PALETTE);
