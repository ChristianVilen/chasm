//! Material Theme (`material-theme/vsc-material-theme`, Apache-2.0, as archived in
//! `antfu/vsc-material-theme`).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARKER_BG: Rgba = rgb(0x212121);
const DARKER_FG: Rgba = rgb(0xeeffff);

const DARKER_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(BLACK, 0.45, DARKER_BG),
        bg: DARKER_BG,
        // `list.inactiveSelectionBackground`
        panel: rgb(0x1b1b1b),
        // `input.background`
        panel2: rgb(0x2b2b2b),
        // `editor.selectionBackground`
        hover: rgb(0x353535),
        // `editorLineNumber.foreground`
        sel: rgb(0x424242),
        // `input.border`
        border: rgb(0x2f2f2f),
        edge: mix(DARKER_FG, 0.12, DARKER_BG),
        edge_hover: mix(DARKER_FG, 0.22, DARKER_BG),
    },
    text: TextRamp {
        text: DARKER_FG,
        strong: mix(DARKER_FG, 0.20, WHITE),
        text2: mix(DARKER_FG, 0.80, DARKER_BG),
        muted: mix(DARKER_FG, 0.58, DARKER_BG),
        // `sideBar.foreground`
        faint: rgb(0x676767),
    },
    accents: AccentSet {
        accent: rgb(0x80cbc4),
        // From the theme's legacy version, Community Material Theme: today's
        // red, #f07178, is close to `orange`.
        red: rgb(0xff5370),
        green: rgb(0xc3e88d),
        yellow: rgb(0xffcb6b),
        orange: rgb(0xf78c6c),
        purple: rgb(0xc792ea),
        cyan: rgb(0x89ddff),
        ask: rgb(0x82aaff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x89ddff),
        import: rgb(0x89ddff),
        return_: rgb(0x89ddff),
        declaration: rgb(0xc792ea),
        function_keyword: rgb(0xc792ea),
        operator: rgb(0x89ddff),
        punctuation: rgb(0x89ddff),
        tag_punctuation: rgb(0x89ddff),
        string: rgb(0xc3e88d),
        // That of `${`: escapes such as `\n` have the text's colour.
        escape: rgb(0x89ddff),
        regexp: rgb(0xc3e88d),
        number: rgb(0xf78c6c),
        boolean: rgb(0xff9cac),
        constant: DARKER_FG,
        ty: rgb(0xffcb6b),
        builtin_type: rgb(0xffcb6b),
        function: rgb(0x82aaff),
        builtin_function: rgb(0x82aaff),
        macro_: rgb(0x82aaff),
        identifier: DARKER_FG,
        variable: DARKER_FG,
        builtin_variable: rgb(0x89ddff),
        parameter: DARKER_FG,
        // That of object keys and declared fields. Members have the text's
        // colour where they are used.
        property: rgb(0xf07178),
        key: rgb(0xc792ea),
        tag: rgb(0xf07178),
        attribute: rgb(0xc792ea),
        annotation: rgb(0x82aaff),
        comment: rgb(0x545454),
        heading: rgb(0xffcb6b),
        list_marker: rgb(0x89ddff),
        inserted: rgb(0xc3e88d),
        deleted: rgb(0xf07178),
        changed: rgb(0x82aaff),
        diff_range: rgb(0xc792ea),
        invalid: rgb(0xff5370),
    },
    terminal: TerminalSpec {
        background: DARKER_BG,
        foreground: DARKER_FG,
        cursor: rgb(0xffcb6b),
        selection: rgb(0x353535),
        // `terminal.ansi*`
        ansi: ansi([
            0x000000, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
            0x545454, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
        ]),
    },
};

const OCEAN_BG: Rgba = rgb(0x0f111a);
const OCEAN_FG: Rgba = rgb(0xbabed8);
/// `sideBar.foreground`
const OCEAN_UI_FG: Rgba = rgb(0x525975);

const OCEAN_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(BLACK, 0.45, OCEAN_BG),
        bg: OCEAN_BG,
        // `editor.lineHighlightBackground`
        panel: rgb(0x0a0c12),
        // `input.background`
        panel2: rgb(0x1a1c25),
        // `list.focusBackground`
        hover: rgb(0x242732),
        // `editor.selectionBackground`
        sel: rgb(0x2e334a),
        // `input.border`
        border: rgb(0x1e2028),
        edge: mix(OCEAN_FG, 0.16, OCEAN_BG),
        edge_hover: mix(OCEAN_FG, 0.28, OCEAN_BG),
    },
    text: TextRamp {
        text: OCEAN_FG,
        strong: mix(OCEAN_FG, 0.70, WHITE),
        text2: mix(OCEAN_FG, 0.78, OCEAN_UI_FG),
        muted: mix(OCEAN_FG, 0.45, OCEAN_UI_FG),
        faint: OCEAN_UI_FG,
    },
    accents: AccentSet {
        accent: rgb(0x80cbc4),
        // From the theme's legacy version, Community Material Theme: today's
        // red, #f07178, is close to `orange`.
        red: rgb(0xff5370),
        green: rgb(0xc3e88d),
        yellow: rgb(0xffcb6b),
        orange: rgb(0xf78c6c),
        purple: rgb(0xc792ea),
        cyan: rgb(0x89ddff),
        ask: rgb(0x82aaff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x89ddff),
        import: rgb(0x89ddff),
        return_: rgb(0x89ddff),
        declaration: rgb(0xc792ea),
        function_keyword: rgb(0xc792ea),
        operator: rgb(0x89ddff),
        punctuation: rgb(0x89ddff),
        tag_punctuation: rgb(0x89ddff),
        string: rgb(0xc3e88d),
        // That of `${`: escapes such as `\n` have the text's colour.
        escape: rgb(0x89ddff),
        regexp: rgb(0xc3e88d),
        number: rgb(0xf78c6c),
        boolean: rgb(0xff9cac),
        constant: OCEAN_FG,
        ty: rgb(0xffcb6b),
        builtin_type: rgb(0xffcb6b),
        function: rgb(0x82aaff),
        builtin_function: rgb(0x82aaff),
        macro_: rgb(0x82aaff),
        identifier: OCEAN_FG,
        variable: OCEAN_FG,
        builtin_variable: rgb(0x89ddff),
        parameter: OCEAN_FG,
        // That of object keys and declared fields. Members have the text's
        // colour where they are used.
        property: rgb(0xf07178),
        key: rgb(0xc792ea),
        tag: rgb(0xf07178),
        attribute: rgb(0xc792ea),
        annotation: rgb(0x82aaff),
        comment: rgb(0x464b5d),
        heading: rgb(0xffcb6b),
        list_marker: rgb(0x89ddff),
        inserted: rgb(0xc3e88d),
        deleted: rgb(0xf07178),
        changed: rgb(0x82aaff),
        diff_range: rgb(0xc792ea),
        invalid: rgb(0xff5370),
    },
    terminal: TerminalSpec {
        background: OCEAN_BG,
        foreground: OCEAN_FG,
        cursor: rgb(0xffcb6b),
        selection: rgb(0x2e334a),
        // `terminal.ansi*`
        ansi: ansi([
            0x000000, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
            0x464b5d, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
        ]),
    },
};

const PALENIGHT_BG: Rgba = rgb(0x292d3e);
const PALENIGHT_FG: Rgba = rgb(0xbabed8);
/// `sideBar.foreground`
const PALENIGHT_UI_FG: Rgba = rgb(0x676e95);

const PALENIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(BLACK, 0.45, PALENIGHT_BG),
        bg: PALENIGHT_BG,
        // `list.inactiveSelectionBackground`
        panel: rgb(0x212532),
        // `input.background`, weakened to leave steps for `hover` and `sel` that
        // the text can be read on.
        panel2: mix(rgb(0x333747), 0.70, PALENIGHT_BG),
        // `input.border`
        hover: rgb(0x363a4a),
        // `editor.selectionBackground`, weakened.
        sel: mix(rgb(0x404663), 0.80, PALENIGHT_BG),
        // `input.border`
        border: rgb(0x363a4a),
        edge: mix(PALENIGHT_FG, 0.18, PALENIGHT_BG),
        edge_hover: mix(PALENIGHT_FG, 0.32, PALENIGHT_BG),
    },
    text: TextRamp {
        text: PALENIGHT_FG,
        strong: mix(PALENIGHT_FG, 0.60, WHITE),
        text2: mix(PALENIGHT_FG, 0.80, PALENIGHT_UI_FG),
        muted: mix(PALENIGHT_FG, 0.50, PALENIGHT_UI_FG),
        faint: PALENIGHT_UI_FG,
    },
    accents: AccentSet {
        accent: rgb(0x80cbc4),
        // From the theme's legacy version, Community Material Theme: today's
        // red, #f07178, is close to `orange`.
        red: rgb(0xff5370),
        green: rgb(0xc3e88d),
        yellow: rgb(0xffcb6b),
        orange: rgb(0xf78c6c),
        purple: rgb(0xc792ea),
        cyan: rgb(0x89ddff),
        ask: rgb(0x82aaff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x89ddff),
        import: rgb(0x89ddff),
        return_: rgb(0x89ddff),
        declaration: rgb(0xc792ea),
        function_keyword: rgb(0xc792ea),
        operator: rgb(0x89ddff),
        punctuation: rgb(0x89ddff),
        tag_punctuation: rgb(0x89ddff),
        string: rgb(0xc3e88d),
        // That of `${`: escapes such as `\n` have the text's colour.
        escape: rgb(0x89ddff),
        regexp: rgb(0xc3e88d),
        number: rgb(0xf78c6c),
        boolean: rgb(0xff9cac),
        constant: PALENIGHT_FG,
        ty: rgb(0xffcb6b),
        builtin_type: rgb(0xffcb6b),
        function: rgb(0x82aaff),
        builtin_function: rgb(0x82aaff),
        macro_: rgb(0x82aaff),
        identifier: PALENIGHT_FG,
        variable: PALENIGHT_FG,
        builtin_variable: rgb(0x89ddff),
        parameter: PALENIGHT_FG,
        // That of object keys and declared fields. Members have the text's
        // colour where they are used.
        property: rgb(0xf07178),
        key: rgb(0xc792ea),
        tag: rgb(0xf07178),
        attribute: rgb(0xc792ea),
        annotation: rgb(0x82aaff),
        comment: rgb(0x676e95),
        heading: rgb(0xffcb6b),
        list_marker: rgb(0x89ddff),
        inserted: rgb(0xc3e88d),
        deleted: rgb(0xf07178),
        changed: rgb(0x82aaff),
        diff_range: rgb(0xc792ea),
        invalid: rgb(0xff5370),
    },
    terminal: TerminalSpec {
        background: PALENIGHT_BG,
        foreground: PALENIGHT_FG,
        cursor: rgb(0xffcb6b),
        selection: rgb(0x404663),
        // `terminal.ansi*`
        ansi: ansi([
            0x000000, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
            0x676e95, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
        ]),
    },
};

/// Material Darker (dark).
pub static MATERIAL_DARKER: ColorScheme = build_preset(ThemeId::MaterialDarker, &DARKER_PALETTE);

/// Material Ocean (dark).
pub static MATERIAL_OCEAN: ColorScheme = build_preset(ThemeId::MaterialOcean, &OCEAN_PALETTE);

/// Material Palenight (dark).
pub static MATERIAL_PALENIGHT: ColorScheme =
    build_preset(ThemeId::MaterialPalenight, &PALENIGHT_PALETTE);
