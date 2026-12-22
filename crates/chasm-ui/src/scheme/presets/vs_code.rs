//! The themes VS Code comes with (`microsoft/vscode`, MIT): Dark and Light
//! Modern, Monokai, Quiet Light, Kimbie Dark and Abyss.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x1f1f1f);
const DARK_FG: Rgba = rgb(0xcccccc);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x131313),
        bg: DARK_BG,
        // `sideBar.background`
        panel: rgb(0x181818),
        // `input.background`
        panel2: rgb(0x313131),
        // `list.inactiveSelectionBackground`: `list.hoverBackground`, #2a2d2e,
        // is darker than `panel2`.
        hover: rgb(0x37373d),
        // `list.activeSelectionBackground`
        sel: rgb(0x04395e),
        // `sideBar.border`, #2b2b2b, a hair lighter so that it shows on `bg`.
        border: rgb(0x2c2c2c),
        // `input.border`
        edge: rgb(0x3c3c3c),
        edge_hover: mix(DARK_FG, 0.28, DARK_BG),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.50, WHITE),
        text2: mix(DARK_FG, 0.87, DARK_BG),
        // `descriptionForeground`
        muted: rgb(0x9d9d9d),
        // `activityBar.inactiveForeground`
        faint: rgb(0x868686),
    },
    accents: AccentSet {
        // `button.background`
        accent: rgb(0x0078d4),
        // `errorForeground`
        red: rgb(0xf85149),
        // `editorGutter.addedBackground`
        green: rgb(0x2ea043),
        // `editorWarning.foreground`
        yellow: rgb(0xcca700),
        // `charts.orange`
        orange: rgb(0xd18616),
        // `charts.purple`
        purple: rgb(0xb180d7),
        // Types in code.
        cyan: rgb(0x4ec9b0),
        // `editorInfo.foreground`
        ask: rgb(0x59a4f9),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc586c0),
        import: rgb(0xc586c0),
        return_: rgb(0xc586c0),
        declaration: rgb(0x569cd6),
        function_keyword: rgb(0x569cd6),
        operator: rgb(0xd4d4d4),
        punctuation: DARK_FG,
        tag_punctuation: rgb(0x808080),
        string: rgb(0xce9178),
        escape: rgb(0xd7ba7d),
        regexp: rgb(0xd16969),
        number: rgb(0xb5cea8),
        boolean: rgb(0x569cd6),
        constant: rgb(0x4fc1ff),
        ty: rgb(0x4ec9b0),
        builtin_type: rgb(0x4ec9b0),
        function: rgb(0xdcdcaa),
        builtin_function: rgb(0xdcdcaa),
        macro_: rgb(0xdcdcaa),
        identifier: rgb(0x9cdcfe),
        variable: rgb(0x9cdcfe),
        builtin_variable: rgb(0x569cd6),
        parameter: rgb(0x9cdcfe),
        property: rgb(0x9cdcfe),
        key: rgb(0x9cdcfe),
        tag: rgb(0x569cd6),
        attribute: rgb(0x9cdcfe),
        annotation: rgb(0xdcdcaa),
        comment: rgb(0x6a9955),
        heading: rgb(0x569cd6),
        list_marker: rgb(0x6796e6),
        inserted: rgb(0xb5cea8),
        deleted: rgb(0xce9178),
        changed: rgb(0x569cd6),
        diff_range: rgb(0x4ec9b0),
        invalid: rgb(0xf44747),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        // `editor.selectionBackground`
        selection: rgb(0x264f78),
        // From VS Code's defaults.
        ansi: ansi([
            0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5,
            0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xffffff);
const LIGHT_FG: Rgba = rgb(0x3b3b3b);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // The editor is white already; anything darker would darken code.
        well: rgb(0xfdfdfd),
        bg: LIGHT_BG,
        // `sideBar.background`
        panel: rgb(0xf8f8f8),
        // `welcomePage.tileBackground`
        panel2: rgb(0xf3f3f3),
        // `list.hoverBackground` and `list.activeSelectionBackground`, #f2f2f2
        // and #e8e8e8, a little stronger: rows also lie on `panel2`.
        hover: mix(LIGHT_FG, 0.09, LIGHT_BG),
        sel: mix(LIGHT_FG, 0.14, LIGHT_BG),
        // `sideBar.border`
        border: rgb(0xe5e5e5),
        // `input.border`
        edge: rgb(0xcecece),
        edge_hover: mix(LIGHT_FG, 0.35, LIGHT_BG),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.50, BLACK),
        text2: mix(LIGHT_FG, 0.90, LIGHT_BG),
        // `tab.inactiveForeground`
        muted: rgb(0x616161),
        // `editorLineNumber.foreground`
        faint: rgb(0x6e7681),
    },
    accents: AccentSet {
        // `button.background`
        accent: rgb(0x005fb8),
        // `errorForeground`
        red: rgb(0xf85149),
        // `charts.green`
        green: rgb(0x388a34),
        // `editorWarning.foreground`
        yellow: rgb(0xbf8803),
        // VS Code's own `statusBar.debuggingBackground`. `charts.orange`,
        // #d18616, is the yellow's brown once dark enough to read.
        orange: rgb(0xcc6633),
        // `charts.purple`
        purple: rgb(0x652d90),
        // Types in code.
        cyan: rgb(0x267f99),
        // `editorInfo.foreground`
        ask: rgb(0x0063d3),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xaf00db),
        import: rgb(0xaf00db),
        return_: rgb(0xaf00db),
        declaration: rgb(0x0000ff),
        function_keyword: rgb(0x0000ff),
        operator: rgb(0x000000),
        punctuation: LIGHT_FG,
        tag_punctuation: rgb(0x800000),
        string: rgb(0xa31515),
        escape: rgb(0xee0000),
        regexp: rgb(0x811f3f),
        number: rgb(0x098658),
        boolean: rgb(0x0000ff),
        constant: rgb(0x0070c1),
        ty: rgb(0x267f99),
        builtin_type: rgb(0x267f99),
        function: rgb(0x795e26),
        builtin_function: rgb(0x795e26),
        macro_: rgb(0x795e26),
        identifier: rgb(0x001080),
        variable: rgb(0x001080),
        builtin_variable: rgb(0x0000ff),
        parameter: rgb(0x001080),
        property: rgb(0x001080),
        key: rgb(0x0451a5),
        tag: rgb(0x800000),
        attribute: rgb(0xe50000),
        annotation: rgb(0x795e26),
        comment: rgb(0x008000),
        heading: rgb(0x800000),
        list_marker: rgb(0x0451a5),
        inserted: rgb(0x098658),
        deleted: rgb(0xa31515),
        changed: rgb(0x0451a5),
        diff_range: rgb(0x267f99),
        invalid: rgb(0xcd3131),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: rgb(0x005fb8),
        // `editor.selectionBackground`
        selection: rgb(0xadd6ff),
        // From VS Code's defaults.
        ansi: ansi([
            0x000000, 0xcd3131, 0x107c10, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555,
            0x666666, 0xf14c4c, 0x14ce14, 0xb5ba00, 0x3b8eea, 0xd670d6, 0x29b8db, 0xa5a5a5,
        ]),
    },
};

const MONOKAI_BG: Rgba = rgb(0x272822);
const MONOKAI_FG: Rgba = rgb(0xf8f8f2);

const MONOKAI_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0f100e),
        bg: MONOKAI_BG,
        // `sideBar.background`
        panel: rgb(0x1e1f1c),
        // `tab.inactiveBackground`
        panel2: rgb(0x34352f),
        // `list.hoverBackground`
        hover: rgb(0x3e3d32),
        // `editorIndentGuide.background`: `list.inactiveSelectionBackground`,
        // #414339, can't be told from `hover`.
        sel: rgb(0x464741),
        // `panel.border`, quieter.
        border: mix(rgb(0x414339), 0.70, MONOKAI_BG),
        edge: mix(MONOKAI_FG, 0.18, MONOKAI_BG),
        edge_hover: mix(MONOKAI_FG, 0.28, MONOKAI_BG),
    },
    text: TextRamp {
        text: MONOKAI_FG,
        strong: mix(MONOKAI_FG, 0.40, WHITE),
        // `tab.inactiveForeground`
        text2: rgb(0xccccc7),
        muted: mix(MONOKAI_FG, 0.63, MONOKAI_BG),
        // Comments in code.
        faint: rgb(0x88846f),
    },
    accents: AccentSet {
        // The theme's own buttons are the grey #75715e; this is the blue of
        // its code, as the pink also means failure.
        accent: rgb(0x66d9ef),
        red: rgb(0xf92672),
        green: rgb(0xa6e22e),
        yellow: rgb(0xe6db74),
        orange: rgb(0xfd971f),
        purple: rgb(0xae81ff),
        cyan: rgb(0x66d9ef),
        // `inputValidation.infoBorder`
        ask: rgb(0x819aff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xf92672),
        import: rgb(0xf92672),
        return_: rgb(0xf92672),
        declaration: rgb(0x66d9ef),
        function_keyword: rgb(0x66d9ef),
        operator: rgb(0xf92672),
        punctuation: MONOKAI_FG,
        tag_punctuation: MONOKAI_FG,
        string: rgb(0xe6db74),
        escape: rgb(0xae81ff),
        regexp: rgb(0xe6db74),
        number: rgb(0xae81ff),
        boolean: rgb(0xae81ff),
        constant: rgb(0xae81ff),
        ty: rgb(0xa6e22e),
        builtin_type: rgb(0x66d9ef),
        function: rgb(0xa6e22e),
        builtin_function: rgb(0x66d9ef),
        macro_: rgb(0xa6e22e),
        identifier: MONOKAI_FG,
        variable: MONOKAI_FG,
        builtin_variable: rgb(0xfd971f),
        parameter: rgb(0xfd971f),
        property: MONOKAI_FG,
        key: rgb(0x66d9ef),
        tag: rgb(0xf92672),
        attribute: rgb(0xa6e22e),
        annotation: rgb(0xa6e22e),
        comment: rgb(0x88846f),
        heading: rgb(0xa6e22e),
        list_marker: rgb(0xa6e22e),
        inserted: rgb(0xa6e22e),
        deleted: rgb(0xf92672),
        changed: rgb(0xe6db74),
        diff_range: rgb(0x75715e),
        invalid: rgb(0xf44747),
    },
    terminal: TerminalSpec {
        background: MONOKAI_BG,
        foreground: MONOKAI_FG,
        cursor: rgb(0xf8f8f0),
        selection: rgb(0x575a5a),
        ansi: ansi([
            0x333333, 0xc4265e, 0x86b42b, 0xb3b42b, 0x6a7ec8, 0x8c6bc8, 0x56adbc, 0xe3e3dd,
            0x666666, 0xf92672, 0xa6e22e, 0xe2e22e, 0x819aff, 0xae81ff, 0x66d9ef, 0xf8f8f2,
        ]),
    },
};

const QUIET_LIGHT_BG: Rgba = rgb(0xf5f5f5);
const QUIET_LIGHT_FG: Rgba = rgb(0x333333);

const QUIET_LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: WHITE,
        bg: QUIET_LIGHT_BG,
        // `activityBar.background` and `agents.background`:
        // `sideBar.background`, #f2f2f2, can't be told from `bg`.
        panel: rgb(0xededf5),
        // VS Code's own `input.background`.
        panel2: WHITE,
        // `list.hoverBackground`
        hover: rgb(0xe0e0e0),
        // `list.activeSelectionBackground`
        sel: rgb(0xc4d9b1),
        // `panelSection.border`, quieter.
        border: mix(rgb(0xc9d0d9), 0.60, QUIET_LIGHT_BG),
        // `panelSection.border`
        edge: rgb(0xc9d0d9),
        // `inputOption.activeBorder`
        edge_hover: rgb(0xadafb7),
    },
    text: TextRamp {
        text: QUIET_LIGHT_FG,
        strong: mix(QUIET_LIGHT_FG, 0.50, BLACK),
        // `tab.inactiveForeground`
        text2: rgb(0x54494b),
        muted: mix(QUIET_LIGHT_FG, 0.75, QUIET_LIGHT_BG),
        // Punctuation in code.
        faint: rgb(0x777777),
    },
    accents: AccentSet {
        // `button.background`
        accent: rgb(0x705697),
        red: rgb(0xcd3131),
        green: rgb(0x448c27),
        // `inputValidation.warningBorder`
        yellow: rgb(0xffe055),
        orange: rgb(0x9c5d27),
        purple: rgb(0x7a3e9d),
        // VS Code's own `terminal.ansiCyan`.
        cyan: rgb(0x0598bc),
        ask: rgb(0x4b69c6),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x4b69c6),
        import: rgb(0x4b69c6),
        return_: rgb(0x4b69c6),
        declaration: rgb(0x7a3e9d),
        function_keyword: rgb(0x7a3e9d),
        operator: rgb(0x777777),
        punctuation: rgb(0x777777),
        tag_punctuation: rgb(0x91b3e0),
        string: rgb(0x448c27),
        escape: rgb(0x777777),
        regexp: rgb(0x4b69c6),
        number: rgb(0x9c5d27),
        boolean: rgb(0x9c5d27),
        constant: rgb(0x9c5d27),
        ty: rgb(0x7a3e9d),
        builtin_type: rgb(0x7a3e9d),
        function: rgb(0xaa3731),
        builtin_function: rgb(0xaa3731),
        macro_: rgb(0xaa3731),
        identifier: rgb(0x7a3e9d),
        variable: rgb(0x7a3e9d),
        builtin_variable: rgb(0x9c5d27),
        parameter: rgb(0x7a3e9d),
        property: rgb(0x7a3e9d),
        key: rgb(0x9c5d27),
        tag: rgb(0x4b69c6),
        attribute: rgb(0x8190a0),
        annotation: rgb(0xaa3731),
        comment: rgb(0xaaaaaa),
        heading: rgb(0xaa3731),
        list_marker: rgb(0x777777),
        inserted: rgb(0x448c27),
        deleted: rgb(0xc73d20),
        changed: rgb(0x9c5d27),
        diff_range: rgb(0x434343),
        invalid: rgb(0x660000),
    },
    terminal: TerminalSpec {
        background: QUIET_LIGHT_BG,
        foreground: QUIET_LIGHT_FG,
        cursor: rgb(0x54494b),
        selection: rgb(0xc9d0d9),
        // From VS Code's defaults, as the theme has none.
        ansi: ansi([
            0x000000, 0xcd3131, 0x107c10, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555,
            0x666666, 0xf14c4c, 0x14ce14, 0xb5ba00, 0x3b8eea, 0xd670d6, 0x29b8db, 0xa5a5a5,
        ]),
    },
};

const KIMBIE_DARK_BG: Rgba = rgb(0x221a0f);
const KIMBIE_DARK_FG: Rgba = rgb(0xd3af86);

const KIMBIE_DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `editorGroupHeader.tabsBackground`
        well: rgb(0x131510),
        bg: KIMBIE_DARK_BG,
        // `sideBar.background`, #362712, half as strong: code lies on this too.
        panel: mix(rgb(0x362712), 0.50, KIMBIE_DARK_BG),
        // `menu.background`
        panel2: rgb(0x362712),
        // `list.hoverBackground`
        hover: rgb(0x463016),
        // `list.activeSelectionBackground`, weaker: text is hard to read on it.
        sel: mix(rgb(0x7c5021), 0.50, KIMBIE_DARK_BG),
        // `sideBarSectionHeader.border`, quieter.
        border: mix(rgb(0x5e452b), 0.50, KIMBIE_DARK_BG),
        // `input.background`
        edge: rgb(0x51412c),
        // `button.background`
        edge_hover: rgb(0x6e583b),
    },
    text: TextRamp {
        text: KIMBIE_DARK_FG,
        strong: mix(KIMBIE_DARK_FG, 0.80, WHITE),
        text2: mix(KIMBIE_DARK_FG, 0.87, KIMBIE_DARK_BG),
        muted: mix(KIMBIE_DARK_FG, 0.76, KIMBIE_DARK_BG),
        faint: mix(KIMBIE_DARK_FG, 0.50, KIMBIE_DARK_BG),
    },
    accents: AccentSet {
        accent: rgb(0xf79a32),
        red: rgb(0xdc3958),
        green: rgb(0x889b4a),
        // The theme's one yellow, #e3b583, can't be told from its text.
        yellow: rgb(0xf79a32),
        orange: rgb(0xf06431),
        // From the terminal's colours: the theme's own mauve, #98676a, is close
        // to its greys.
        purple: rgb(0xc792ea),
        cyan: rgb(0x8ab1b0),
        // `inputValidation.infoBorder`
        ask: rgb(0x1b60a5),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x98676a),
        import: rgb(0x98676a),
        return_: rgb(0x98676a),
        declaration: rgb(0x98676a),
        function_keyword: rgb(0x98676a),
        operator: KIMBIE_DARK_FG,
        punctuation: KIMBIE_DARK_FG,
        tag_punctuation: KIMBIE_DARK_FG,
        string: rgb(0x889b4a),
        escape: rgb(0x7e602c),
        regexp: rgb(0x7e602c),
        number: rgb(0xf79a32),
        boolean: rgb(0xf79a32),
        constant: rgb(0xf79a32),
        ty: rgb(0xf06431),
        builtin_type: rgb(0xf06431),
        function: rgb(0x8ab1b0),
        builtin_function: rgb(0x7e602c),
        macro_: rgb(0x8ab1b0),
        identifier: rgb(0xdc3958),
        variable: rgb(0xdc3958),
        builtin_variable: rgb(0xdc3958),
        parameter: rgb(0xdc3958),
        property: rgb(0xdc3958),
        key: KIMBIE_DARK_FG,
        tag: rgb(0xdc3958),
        attribute: rgb(0xf79a32),
        annotation: rgb(0x8ab1b0),
        comment: rgb(0xa57a4c),
        heading: rgb(0x8ab1b0),
        list_marker: rgb(0xdc3958),
        inserted: rgb(0x889b4a),
        deleted: rgb(0xdc3958),
        changed: rgb(0x98676a),
        diff_range: rgb(0x8ab1b0),
        invalid: rgb(0xdc3958),
    },
    terminal: TerminalSpec {
        background: KIMBIE_DARK_BG,
        foreground: KIMBIE_DARK_FG,
        cursor: KIMBIE_DARK_FG,
        selection: rgb(0x63492e),
        // From `Gogh-Co/Gogh`, as upstream has none.
        // Colour 0 is the background upstream, so nothing in it would show.
        ansi: ansi([
            0x473928, 0xc87e5a, 0x879a6b, 0xe4b581, 0x5d90cd, 0xc792ea, 0x6bbab2, 0xd3af86,
            0x7d6f48, 0xc87e5a, 0x879a6b, 0xe4b581, 0x5d90cd, 0xc792ea, 0x6bbab2, 0xf2cca8,
        ]),
    },
};

const ABYSS_BG: Rgba = rgb(0x000c18);
const ABYSS_FG: Rgba = rgb(0x6688cc);

const ABYSS_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x00060f),
        bg: ABYSS_BG,
        // `sideBar.background`
        panel: rgb(0x060621),
        // `editorHoverWidget.background`
        panel2: rgb(0x000c38),
        // `list.hoverBackground`
        hover: rgb(0x061940),
        // `list.dropBackground`: text is hard to read on
        // `list.activeSelectionBackground`, #08286b.
        sel: rgb(0x041d52),
        // `editorGroup.border`, quieter.
        border: mix(rgb(0x2b2b4a), 0.60, ABYSS_BG),
        // `editorGroup.border`
        edge: rgb(0x2b2b4a),
        // `button.background`
        edge_hover: rgb(0x2b3c5d),
    },
    text: TextRamp {
        text: ABYSS_FG,
        strong: mix(ABYSS_FG, 0.60, WHITE),
        text2: mix(ABYSS_FG, 0.87, ABYSS_BG),
        muted: mix(ABYSS_FG, 0.80, ABYSS_BG),
        // `editorLineNumber.foreground`
        faint: rgb(0x406385),
    },
    accents: AccentSet {
        // Parameters in code: `badge.background`, #0063a5, is close to the text
        // once light enough to read.
        accent: rgb(0x2277ff),
        red: rgb(0xdc322f),
        green: rgb(0x22aa44),
        yellow: rgb(0xddbb88),
        orange: rgb(0xdd6622),
        purple: rgb(0x9966b8),
        // Inserted lines in code: `terminal.ansiCyan` is all but white.
        cyan: rgb(0x219186),
        ask: rgb(0xf280d0),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x225588),
        import: rgb(0x225588),
        return_: rgb(0x225588),
        declaration: rgb(0x9966b8),
        function_keyword: rgb(0x9966b8),
        operator: rgb(0x225588),
        punctuation: ABYSS_FG,
        tag_punctuation: ABYSS_FG,
        string: rgb(0x22aa44),
        escape: rgb(0xf280d0),
        regexp: rgb(0x22aa44),
        number: rgb(0xf280d0),
        boolean: rgb(0xf280d0),
        constant: rgb(0xf280d0),
        ty: rgb(0xffeebb),
        builtin_type: rgb(0x9966b8),
        function: rgb(0xddbb88),
        builtin_function: rgb(0x9966b8),
        macro_: rgb(0xddbb88),
        identifier: ABYSS_FG,
        variable: ABYSS_FG,
        builtin_variable: ABYSS_FG,
        parameter: rgb(0x2277ff),
        property: ABYSS_FG,
        key: rgb(0x9966b8),
        tag: rgb(0x225588),
        attribute: rgb(0xddbb88),
        annotation: rgb(0xddbb88),
        comment: rgb(0x384887),
        heading: ABYSS_FG,
        list_marker: ABYSS_FG,
        inserted: rgb(0x219186),
        deleted: rgb(0xdc322f),
        changed: rgb(0xcb4b16),
        diff_range: rgb(0xe0eddd),
        invalid: rgb(0xa22d44),
    },
    terminal: TerminalSpec {
        background: ABYSS_BG,
        foreground: ABYSS_FG,
        cursor: rgb(0xddbb88),
        selection: rgb(0x770811),
        ansi: ansi([
            0x111111, 0xff9da4, 0xd1f1a9, 0xffeead, 0xbbdaff, 0xebbbff, 0x99ffff, 0xcccccc,
            0x333333, 0xff7882, 0xb8f171, 0xffe580, 0x80baff, 0xd778ff, 0x78ffff, 0xffffff,
        ]),
    },
};

/// VS Code Dark (dark).
pub static VS_CODE_DARK: ColorScheme = build_preset(ThemeId::VsCodeDark, &DARK_PALETTE);

/// VS Code Light (light).
pub static VS_CODE_LIGHT: ColorScheme = build_preset(ThemeId::VsCodeLight, &LIGHT_PALETTE);

/// Monokai (dark).
pub static MONOKAI: ColorScheme = build_preset(ThemeId::Monokai, &MONOKAI_PALETTE);

/// Quiet Light (light).
pub static QUIET_LIGHT: ColorScheme = build_preset(ThemeId::QuietLight, &QUIET_LIGHT_PALETTE);

/// Kimbie Dark (dark).
pub static KIMBIE_DARK: ColorScheme = build_preset(ThemeId::KimbieDark, &KIMBIE_DARK_PALETTE);

/// Abyss (dark).
pub static ABYSS: ColorScheme = build_preset(ThemeId::Abyss, &ABYSS_PALETTE);
