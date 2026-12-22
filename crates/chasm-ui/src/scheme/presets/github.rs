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
        operator: rgb(0xff7b72),
        punctuation: DARK_FG,
        string: rgb(0xa5d6ff),
        escape: rgb(0xff7b72),
        regexp: rgb(0x7ee787),
        number: rgb(0x79c0ff),
        constant: rgb(0x79c0ff),
        ty: rgb(0xffa657),
        builtin_type: rgb(0x79c0ff),
        function: rgb(0xd2a8ff),
        builtin_function: rgb(0xd2a8ff),
        macro_: rgb(0xd2a8ff),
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
        operator: rgb(0xcf222e),
        punctuation: LIGHT_FG,
        string: rgb(0x0a3069),
        escape: rgb(0xcf222e),
        regexp: rgb(0x116329),
        number: rgb(0x0550ae),
        constant: rgb(0x0550ae),
        ty: rgb(0x953800),
        builtin_type: rgb(0x0550ae),
        function: rgb(0x6639ba),
        builtin_function: rgb(0x6639ba),
        macro_: rgb(0x6639ba),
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
