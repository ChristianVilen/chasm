//! Gruvbox Material, medium contrast (`sainnhe/gruvbox-material`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x282828);
const DARK_FG: Rgba = rgb(0xd4be98);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `bg_dim` of the hard contrast: this one's is the panel.
        well: rgb(0x141617),
        bg: DARK_BG,
        // `bg_dim`, as `NvimTreeNormal`
        panel: rgb(0x1b1b1b),
        // `bg1`
        panel2: rgb(0x32302f),
        // `bg_current_word`
        hover: rgb(0x3c3836),
        // `bg3`, as `Visual`
        sel: rgb(0x45403d),
        // `WinSeparator`, `bg5`, is too bright around blocks of code.
        border: rgb(0x3c3836),
        // `bg5`
        edge: rgb(0x5a524c),
        // `grey0`
        edge_hover: rgb(0x7c6f64),
    },
    text: TextRamp {
        text: DARK_FG,
        // `fg1`
        strong: rgb(0xddc7a1),
        text2: mix(DARK_FG, 0.50, rgb(0xa89984)),
        // `grey2`
        muted: rgb(0xa89984),
        // `grey1`
        faint: rgb(0x928374),
    },
    accents: AccentSet {
        accent: rgb(0x7daea3),
        red: rgb(0xea6962),
        green: rgb(0xa9b665),
        yellow: rgb(0xd8a657),
        orange: rgb(0xe78a4e),
        purple: rgb(0xd3869b),
        cyan: rgb(0x89b482),
        ask: rgb(0x7daea3),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xea6962),
        import: rgb(0xea6962),
        return_: rgb(0xea6962),
        declaration: rgb(0xea6962),
        function_keyword: rgb(0xea6962),
        operator: rgb(0xe78a4e),
        punctuation: DARK_FG,
        tag_punctuation: rgb(0xa9b665),
        string: rgb(0x89b482),
        escape: rgb(0xa9b665),
        regexp: rgb(0xa9b665),
        number: rgb(0xd3869b),
        boolean: rgb(0xd3869b),
        constant: DARK_FG,
        ty: rgb(0xd8a657),
        builtin_type: rgb(0xd8a657),
        function: rgb(0xa9b665),
        builtin_function: rgb(0xa9b665),
        macro_: rgb(0xa9b665),
        identifier: DARK_FG,
        variable: DARK_FG,
        builtin_variable: rgb(0xd3869b),
        parameter: DARK_FG,
        property: rgb(0x7daea3),
        key: rgb(0x7daea3),
        tag: rgb(0xe78a4e),
        attribute: rgb(0xa9b665),
        annotation: rgb(0xd3869b),
        comment: rgb(0x928374),
        heading: rgb(0xe78a4e),
        list_marker: rgb(0x7daea3),
        inserted: rgb(0xa9b665),
        deleted: rgb(0xea6962),
        changed: rgb(0x7daea3),
        diff_range: rgb(0xd3869b),
        invalid: rgb(0xea6962),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        selection: rgb(0x45403d),
        // Upstream's `g:terminal_color_*`
        ansi: ansi([
            0x5a524c, 0xea6962, 0xa9b665, 0xd8a657, 0x7daea3, 0xd3869b, 0x89b482, 0xd4be98,
            0x5a524c, 0xea6962, 0xa9b665, 0xd8a657, 0x7daea3, 0xd3869b, 0x89b482, 0xd4be98,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xfbf1c7);
const LIGHT_FG: Rgba = rgb(0x654735);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `bg0` of the hard contrast
        well: rgb(0xf9f5d7),
        bg: LIGHT_BG,
        // `bg_dim`, as `NvimTreeNormal`
        panel: rgb(0xf2e5bc),
        panel2: mix(WHITE, 0.55, rgb(0xf9f5d7)),
        // `bg4`
        hover: rgb(0xe5d5ad),
        // `bg5`
        sel: rgb(0xddccab),
        // `WinSeparator`
        border: rgb(0xddccab),
        edge: mix(rgb(0xa89984), 0.50, rgb(0xddccab)),
        // `grey0`
        edge_hover: rgb(0xa89984),
    },
    text: TextRamp {
        text: LIGHT_FG,
        // `fg1`
        strong: rgb(0x4f3829),
        text2: mix(LIGHT_FG, 0.50, rgb(0x7c6f64)),
        muted: mix(LIGHT_FG, 0.25, rgb(0x7c6f64)),
        // `grey1`
        faint: rgb(0x928374),
    },
    accents: AccentSet {
        accent: rgb(0x45707a),
        red: rgb(0xc14a4a),
        green: rgb(0x6c782e),
        yellow: rgb(0xb47109),
        orange: rgb(0xc35e0a),
        purple: rgb(0x945e80),
        cyan: rgb(0x4c7a5d),
        ask: rgb(0x45707a),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc14a4a),
        import: rgb(0xc14a4a),
        return_: rgb(0xc14a4a),
        declaration: rgb(0xc14a4a),
        function_keyword: rgb(0xc14a4a),
        operator: rgb(0xc35e0a),
        punctuation: LIGHT_FG,
        tag_punctuation: rgb(0x6c782e),
        string: rgb(0x4c7a5d),
        escape: rgb(0x6c782e),
        regexp: rgb(0x6c782e),
        number: rgb(0x945e80),
        boolean: rgb(0x945e80),
        constant: LIGHT_FG,
        ty: rgb(0xb47109),
        builtin_type: rgb(0xb47109),
        function: rgb(0x6c782e),
        builtin_function: rgb(0x6c782e),
        macro_: rgb(0x6c782e),
        identifier: LIGHT_FG,
        variable: LIGHT_FG,
        builtin_variable: rgb(0x945e80),
        parameter: LIGHT_FG,
        property: rgb(0x45707a),
        key: rgb(0x45707a),
        tag: rgb(0xc35e0a),
        attribute: rgb(0x6c782e),
        annotation: rgb(0x945e80),
        comment: rgb(0x928374),
        heading: rgb(0xc35e0a),
        list_marker: rgb(0x45707a),
        inserted: rgb(0x6c782e),
        deleted: rgb(0xc14a4a),
        changed: rgb(0x45707a),
        diff_range: rgb(0x945e80),
        invalid: rgb(0xc14a4a),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: rgb(0xeee0b7),
        // Upstream's `g:terminal_color_*`
        ansi: ansi([
            0x654735, 0xc14a4a, 0x6c782e, 0xb47109, 0x45707a, 0x945e80, 0x4c7a5d, 0xddccab,
            0x654735, 0xc14a4a, 0x6c782e, 0xb47109, 0x45707a, 0x945e80, 0x4c7a5d, 0xddccab,
        ]),
    },
};

/// Gruvbox Material Dark (dark).
pub static GRUVBOX_MATERIAL_DARK: ColorScheme =
    build_preset(ThemeId::GruvboxMaterialDark, &DARK_PALETTE);

/// Gruvbox Material Light (light).
pub static GRUVBOX_MATERIAL_LIGHT: ColorScheme =
    build_preset(ThemeId::GruvboxMaterialLight, &LIGHT_PALETTE);
