//! GitHub's own colours: Primer's functional tokens (`primer/primitives`, MIT)
//! and, for code and the terminal, the assignments of GitHub's VS Code theme
//! (`primer/github-vscode-theme`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x0d1117);
const DARK_FG: Rgba = rgb(0xf0f6fc);
const DARK_BLUE: Rgba = rgb(0x4493f8);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x010409),
        bg: DARK_BG,
        panel: rgb(0x151b23),
        panel2: rgb(0x212830),
        // Primer's hovered control, #262c36, can't be told from `panel2`; its
        // pressed one can.
        hover: rgb(0x2a313c),
        // Primer's pressed transparent control, #656c76 at 25%, on `panel2`.
        sel: rgb(0x323942),
        border: rgb(0x2f3742),
        edge: rgb(0x3d444d),
        edge_hover: rgb(0x656c76),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: WHITE,
        text2: rgb(0xd1d7e0),
        muted: rgb(0x9198a1),
        faint: rgb(0x656c76),
    },
    accents: AccentSet {
        accent: DARK_BLUE,
        red: rgb(0xf85149),
        green: rgb(0x3fb950),
        yellow: rgb(0xd29922),
        orange: rgb(0xdb6d28),
        purple: rgb(0xab7df8),
        // Primer dark terminal cyan
        cyan: rgb(0x39c5cf),
        // `fgColor-sponsors`
        ask: rgb(0xdb61a2),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff7b72),
        import: rgb(0xff7b72),
        return_: rgb(0xff7b72),
        declaration: rgb(0xff7b72),
        function_keyword: rgb(0xff7b72),
        operator: rgb(0xff7b72),
        punctuation: DARK_FG,
        tag_punctuation: DARK_FG,
        string: rgb(0xa5d6ff),
        escape: rgb(0xff7b72),
        regexp: rgb(0x7ee787),
        number: rgb(0x79c0ff),
        boolean: rgb(0x79c0ff),
        constant: rgb(0x79c0ff),
        ty: rgb(0xffa657),
        builtin_type: rgb(0x79c0ff),
        function: rgb(0xd2a8ff),
        builtin_function: rgb(0xd2a8ff),
        macro_: rgb(0xd2a8ff),
        identifier: DARK_FG,
        // `$NAME` is `variable.other`, which has the text's colour.
        variable: DARK_FG,
        builtin_variable: rgb(0x79c0ff),
        parameter: DARK_FG,
        property: DARK_FG,
        key: rgb(0x7ee787),
        tag: rgb(0x7ee787),
        attribute: rgb(0x79c0ff),
        annotation: rgb(0xd2a8ff),
        comment: rgb(0x9198a1),
        heading: rgb(0x79c0ff),
        list_marker: rgb(0xf2cc60),
        inserted: rgb(0xaff5b4),
        deleted: rgb(0xffdcd7),
        changed: rgb(0xffdfb6),
        diff_range: rgb(0xd2a8ff),
        invalid: rgb(0xf85149),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_BLUE,
        selection: mix(rgb(0x388bfd), 0.40, DARK_BG),
        // Primer's `ansi-*` tokens, with the four greys GitHub's VS Code theme
        // puts in their place: Primer's black is all but invisible here.
        ansi: ansi([
            0x656c76, 0xff7b72, 0x3fb950, 0xd29922, 0x58a6ff, 0xbe8fff, 0x39c5cf, 0xd1d7e0,
            0x9198a1, 0xffa198, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xf0f6fc,
        ]),
    },
};

const LIGHT_N0: Rgba = rgb(0xffffff);
const LIGHT_N1: Rgba = rgb(0xf6f8fa);
const LIGHT_N2: Rgba = rgb(0xeff2f5);
const LIGHT_FG: Rgba = rgb(0x1f2328);
const LIGHT_BLUE: Rgba = rgb(0x0969da);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: LIGHT_N1,
        bg: LIGHT_N0,
        panel: LIGHT_N1,
        // Primer's overlays are as white as the page and stand out by border
        // and shadow; prompts have neither, so this is the next grey down.
        panel2: LIGHT_N2,
        hover: rgb(0xe6eaef),
        sel: rgb(0xdae0e7),
        border: rgb(0xd1d9e0),
        edge: rgb(0xc8d1da),
        edge_hover: rgb(0x818b98),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        text2: rgb(0x393f46),
        muted: rgb(0x59636e),
        faint: rgb(0x818b98),
    },
    accents: AccentSet {
        accent: LIGHT_BLUE,
        red: rgb(0xd1242f),
        green: rgb(0x1a7f37),
        yellow: rgb(0x9a6700),
        orange: rgb(0xbc4c00),
        purple: rgb(0x8250df),
        // Primer light terminal cyan
        cyan: rgb(0x1b7c83),
        // `fgColor-sponsors`
        ask: rgb(0xbf3989),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xcf222e),
        import: rgb(0xcf222e),
        return_: rgb(0xcf222e),
        declaration: rgb(0xcf222e),
        function_keyword: rgb(0xcf222e),
        operator: rgb(0xcf222e),
        punctuation: LIGHT_FG,
        tag_punctuation: LIGHT_FG,
        string: rgb(0x0a3069),
        escape: rgb(0xcf222e),
        regexp: rgb(0x116329),
        number: rgb(0x0550ae),
        boolean: rgb(0x0550ae),
        constant: rgb(0x0550ae),
        ty: rgb(0x953800),
        builtin_type: rgb(0x0550ae),
        function: rgb(0x6639ba),
        builtin_function: rgb(0x6639ba),
        macro_: rgb(0x6639ba),
        identifier: LIGHT_FG,
        // `$NAME` is `variable.other`, which has the text's colour.
        variable: LIGHT_FG,
        builtin_variable: rgb(0x0550ae),
        parameter: LIGHT_FG,
        property: LIGHT_FG,
        key: rgb(0x116329),
        tag: rgb(0x0550ae),
        attribute: rgb(0x0550ae),
        annotation: rgb(0x6639ba),
        comment: rgb(0x59636e),
        heading: rgb(0x0550ae),
        list_marker: rgb(0x3b2300),
        inserted: rgb(0x116329),
        deleted: rgb(0x82071e),
        changed: rgb(0x953800),
        diff_range: rgb(0x8250df),
        invalid: rgb(0x82071e),
    },
    terminal: TerminalSpec {
        background: LIGHT_N0,
        foreground: LIGHT_FG,
        cursor: LIGHT_BLUE,
        selection: mix(rgb(0x54aeff), 0.40, LIGHT_N0),
        // Primer's `ansi-*` tokens.
        ansi: ansi([
            0x1f2328, 0xcf222e, 0x116329, 0x4d2d00, 0x0969da, 0x8250df, 0x1b7c83, 0x59636e,
            0x393f46, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x818b98,
        ]),
    },
};

/// GitHub Dark.
pub static GITHUB_DARK: ColorScheme = build_preset(ThemeId::GitHubDark, &DARK_PALETTE);

/// GitHub Light.
pub static GITHUB_LIGHT: ColorScheme = build_preset(ThemeId::GitHubLight, &LIGHT_PALETTE);

const DIMMED_BG: Rgba = rgb(0x212830);
const DIMMED_FG: Rgba = rgb(0xd1d7e0);
const DIMMED_INSET: Rgba = rgb(0x151b23);

const DIMMED_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `bgColor-inset`
        well: DIMMED_INSET,
        bg: DIMMED_BG,
        // `sideBar.background`
        panel: DIMMED_INSET,
        // Primer's controls: at rest, hovered and pressed.
        panel2: rgb(0x2a313c),
        hover: rgb(0x2f3742),
        sel: rgb(0x3d444d),
        // `borderColor-muted`
        border: rgb(0x353c44),
        edge: rgb(0x3d444d),
        edge_hover: rgb(0x656c76),
    },
    text: TextRamp {
        text: DIMMED_FG,
        strong: mix(DIMMED_FG, 0.80, WHITE),
        // `ansi-white`
        text2: rgb(0xb7bdc8),
        muted: rgb(0x9198a1),
        faint: rgb(0x656c76),
    },
    accents: AccentSet {
        accent: rgb(0x478be6),
        red: rgb(0xe5534b),
        green: rgb(0x57ab5a),
        yellow: rgb(0xc69026),
        orange: rgb(0xcc6b2c),
        purple: rgb(0x986ee2),
        // Primer's terminal cyan
        cyan: rgb(0x39c5cf),
        // `fgColor-sponsors`
        ask: rgb(0xc96198),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xf47067),
        import: rgb(0xf47067),
        return_: rgb(0xf47067),
        declaration: rgb(0xf47067),
        function_keyword: rgb(0xf47067),
        operator: rgb(0xf47067),
        punctuation: DIMMED_FG,
        tag_punctuation: DIMMED_FG,
        string: rgb(0x96d0ff),
        escape: rgb(0xf47067),
        regexp: rgb(0x8ddb8c),
        number: rgb(0x6cb6ff),
        boolean: rgb(0x6cb6ff),
        constant: rgb(0x6cb6ff),
        ty: rgb(0xf69d50),
        builtin_type: rgb(0x6cb6ff),
        function: rgb(0xdcbdfb),
        builtin_function: rgb(0xdcbdfb),
        macro_: rgb(0xdcbdfb),
        identifier: DIMMED_FG,
        variable: DIMMED_FG,
        builtin_variable: rgb(0x6cb6ff),
        parameter: DIMMED_FG,
        property: DIMMED_FG,
        key: rgb(0x8ddb8c),
        tag: rgb(0x8ddb8c),
        attribute: rgb(0x6cb6ff),
        annotation: rgb(0xdcbdfb),
        comment: rgb(0x9198a1),
        heading: rgb(0x6cb6ff),
        list_marker: rgb(0xeac55f),
        inserted: rgb(0xb4f1b4),
        deleted: rgb(0xffd8d3),
        changed: rgb(0xffddb0),
        diff_range: rgb(0xdcbdfb),
        invalid: rgb(0xe5534b),
    },
    terminal: TerminalSpec {
        background: DIMMED_BG,
        foreground: DIMMED_FG,
        cursor: rgb(0x539bf5),
        selection: rgb(0x2e4d78),
        // `terminal.ansi*`
        ansi: ansi([
            0x656c76, 0xf47067, 0x57ab5a, 0xc69026, 0x539bf5, 0xb083f0, 0x39c5cf, 0xb7bdc8,
            0x9198a1, 0xff938a, 0x6bc46d, 0xdaaa3f, 0x6cb6ff, 0xdcbdfb, 0x56d4dd, 0xd1d7e0,
        ]),
    },
};

const HIGH_CONTRAST_BG: Rgba = rgb(0x010409);
const HIGH_CONTRAST_FG: Rgba = rgb(0xffffff);

const HIGH_CONTRAST_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Primer's inset is as dark as the page.
        well: BLACK,
        bg: HIGH_CONTRAST_BG,
        // `bgColor-muted`
        panel: rgb(0x151b23),
        // `bgColor-neutral-muted`
        panel2: rgb(0x212830),
        // `list.hoverBackground`
        hover: rgb(0x2f3742),
        // `list.activeSelectionBackground`
        sel: rgb(0x3d444d),
        // Primer draws every line in `#b7bdc8`, glaring around each block of
        // code; these are the other dark themes' next steps down.
        border: rgb(0x3d444d),
        edge: rgb(0x656c76),
        edge_hover: rgb(0xb7bdc8),
    },
    text: TextRamp {
        text: HIGH_CONTRAST_FG,
        strong: WHITE,
        // `ansi-white`
        text2: rgb(0xd1d7e0),
        muted: rgb(0xb7bdc8),
        faint: rgb(0x9198a1),
    },
    accents: AccentSet {
        accent: rgb(0x74b9ff),
        red: rgb(0xff9492),
        green: rgb(0x2bd853),
        yellow: rgb(0xf0b72f),
        orange: rgb(0xfe9a2d),
        purple: rgb(0xd3abff),
        // Primer's terminal cyan
        cyan: rgb(0x39c5cf),
        // `fgColor-sponsors`, the other dark themes', is close to the red here.
        ask: rgb(0x74b9ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff9492),
        import: rgb(0xff9492),
        return_: rgb(0xff9492),
        declaration: rgb(0xff9492),
        function_keyword: rgb(0xff9492),
        operator: rgb(0xff9492),
        punctuation: HIGH_CONTRAST_FG,
        tag_punctuation: HIGH_CONTRAST_FG,
        string: rgb(0xaddcff),
        escape: rgb(0xff9492),
        regexp: rgb(0x72f088),
        number: rgb(0x91cbff),
        boolean: rgb(0x91cbff),
        constant: rgb(0x91cbff),
        ty: rgb(0xffb757),
        builtin_type: rgb(0x91cbff),
        function: rgb(0xdbb7ff),
        builtin_function: rgb(0xdbb7ff),
        macro_: rgb(0xdbb7ff),
        identifier: HIGH_CONTRAST_FG,
        variable: HIGH_CONTRAST_FG,
        builtin_variable: rgb(0x91cbff),
        parameter: HIGH_CONTRAST_FG,
        property: HIGH_CONTRAST_FG,
        key: rgb(0x72f088),
        tag: rgb(0x72f088),
        attribute: rgb(0x91cbff),
        annotation: rgb(0xdbb7ff),
        comment: rgb(0x9198a1),
        heading: rgb(0x91cbff),
        list_marker: rgb(0xfbd669),
        inserted: rgb(0xacf7b6),
        deleted: rgb(0xffdedb),
        changed: rgb(0xffe1b4),
        diff_range: rgb(0xdbb7ff),
        invalid: rgb(0xff9492),
    },
    terminal: TerminalSpec {
        background: HIGH_CONTRAST_BG,
        foreground: HIGH_CONTRAST_FG,
        cursor: rgb(0x74b9ff),
        selection: rgb(0x3d444d),
        // `terminal.ansi*`
        ansi: ansi([
            0x9198a1, 0xff9492, 0x28d751, 0xf0b72f, 0x71b7ff, 0xcb9eff, 0x39c5cf, 0xd1d7e0,
            0xb7bdc8, 0xffb1af, 0x4ae168, 0xf7c843, 0x91cbff, 0xdbb7ff, 0x56d4dd, 0xf0f6fc,
        ]),
    },
};

/// GitHub Dark Dimmed (dark).
pub static GITHUB_DARK_DIMMED: ColorScheme =
    build_preset(ThemeId::GitHubDarkDimmed, &DIMMED_PALETTE);

/// GitHub Dark High Contrast (dark).
pub static GITHUB_DARK_HIGH_CONTRAST: ColorScheme =
    build_preset(ThemeId::GitHubDarkHighContrast, &HIGH_CONTRAST_PALETTE);
