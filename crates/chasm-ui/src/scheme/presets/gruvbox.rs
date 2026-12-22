//! Official Gruvbox palettes (`morhetz/gruvbox`, MIT).
//!
//! Vim's Gruvbox draws functions in the green of strings and tells them apart
//! by bold. Code here has colour alone, so roles follow the VS Code port
//! (`jdinhify/vscode-theme-gruvbox`) where the two differ: functions are aqua,
//! the language's own functions orange, and fields blue.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK0_HARD: Rgba = rgb(0x1d2021);
const DARK0: Rgba = rgb(0x282828);
const DARK0_SOFT: Rgba = rgb(0x32302f);
const DARK1: Rgba = rgb(0x3c3836);
const DARK2: Rgba = rgb(0x504945);
const DARK3: Rgba = rgb(0x665c54);
const DARK4: Rgba = rgb(0x7c6f64);

const LIGHT0_HARD: Rgba = rgb(0xf9f5d7);
const LIGHT0: Rgba = rgb(0xfbf1c7);
const LIGHT0_SOFT: Rgba = rgb(0xf2e5bc);
const LIGHT1: Rgba = rgb(0xebdbb2);
const LIGHT2: Rgba = rgb(0xd5c4a1);
const LIGHT3: Rgba = rgb(0xbdae93);
const LIGHT4: Rgba = rgb(0xa89984);

const GRAY: Rgba = rgb(0x928374);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker than any Gruvbox background: the red of keywords is hard to
        // read on a diff's tint over `DARK0_HARD` and would be drawn pink.
        well: mix(DARK0_HARD, 0.68, BLACK),
        bg: DARK0,
        panel: DARK0_HARD,
        panel2: DARK0_SOFT,
        hover: DARK1,
        sel: DARK2,
        border: DARK1,
        edge: DARK2,
        edge_hover: DARK3,
    },
    text: TextRamp {
        text: LIGHT1,
        strong: LIGHT0,
        text2: LIGHT2,
        muted: LIGHT4,
        faint: GRAY,
    },
    accents: AccentSet {
        accent: rgb(0x83a598),
        red: rgb(0xfb4934),
        green: rgb(0xb8bb26),
        yellow: rgb(0xfabd2f),
        orange: rgb(0xfe8019),
        purple: rgb(0xd3869b),
        cyan: rgb(0x8ec07c),
        ask: rgb(0x83a598),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xfb4934),
        import: rgb(0x8ec07c),
        return_: rgb(0xfb4934),
        declaration: rgb(0xfb4934),
        function_keyword: rgb(0xfb4934),
        operator: LIGHT1,
        punctuation: LIGHT3,
        tag_punctuation: rgb(0x83a598),
        string: rgb(0xb8bb26),
        escape: rgb(0xfe8019),
        regexp: rgb(0xfe8019),
        number: rgb(0xd3869b),
        boolean: rgb(0xd3869b),
        constant: rgb(0xd3869b),
        ty: rgb(0xfabd2f),
        builtin_type: rgb(0xfabd2f),
        function: rgb(0x8ec07c),
        builtin_function: rgb(0xfe8019),
        macro_: rgb(0x8ec07c),
        identifier: LIGHT1,
        variable: LIGHT1,
        builtin_variable: rgb(0xfe8019),
        parameter: rgb(0x83a598),
        property: rgb(0x83a598),
        key: rgb(0x83a598),
        tag: rgb(0x8ec07c),
        attribute: rgb(0xfabd2f),
        annotation: rgb(0x8ec07c),
        comment: GRAY,
        heading: rgb(0xb8bb26),
        list_marker: GRAY,
        inserted: rgb(0xb8bb26),
        deleted: rgb(0xfb4934),
        changed: rgb(0x8ec07c),
        diff_range: rgb(0x83a598),
        invalid: rgb(0xfb4934),
    },
    terminal: TerminalSpec {
        background: DARK0,
        foreground: LIGHT1,
        cursor: LIGHT1,
        selection: DARK2,
        // Upstream's table, but for ANSI 0: upstream has it the same as the
        // background, so this is the next shade, as in the VS Code port.
        ansi: ansi([
            0x3c3836, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
            0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
        ]),
    },
};

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Lighter than the background, so that a diff's tint over it leaves the
        // colours of code near upstream's.
        well: LIGHT0_HARD,
        bg: LIGHT0,
        panel: LIGHT0_SOFT,
        panel2: mix(WHITE, 0.55, LIGHT0_HARD),
        // `LIGHT1` alone is hard to see on the panel.
        hover: mix(LIGHT1, 0.75, LIGHT2),
        sel: LIGHT2,
        border: LIGHT2,
        edge: LIGHT3,
        edge_hover: LIGHT4,
    },
    text: TextRamp {
        text: DARK1,
        strong: DARK0,
        text2: DARK2,
        muted: DARK3,
        faint: DARK4,
    },
    accents: AccentSet {
        accent: rgb(0x076678),
        red: rgb(0x9d0006),
        green: rgb(0x79740e),
        yellow: rgb(0xb57614),
        orange: rgb(0xaf3a03),
        purple: rgb(0x8f3f71),
        cyan: rgb(0x427b58),
        ask: rgb(0x076678),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x9d0006),
        import: rgb(0x427b58),
        return_: rgb(0x9d0006),
        declaration: rgb(0x9d0006),
        function_keyword: rgb(0x9d0006),
        operator: DARK1,
        punctuation: DARK3,
        tag_punctuation: rgb(0x076678),
        string: rgb(0x79740e),
        escape: rgb(0xaf3a03),
        regexp: rgb(0xaf3a03),
        number: rgb(0x8f3f71),
        boolean: rgb(0x8f3f71),
        constant: rgb(0x8f3f71),
        ty: rgb(0xb57614),
        builtin_type: rgb(0xb57614),
        function: rgb(0x427b58),
        builtin_function: rgb(0xaf3a03),
        macro_: rgb(0x427b58),
        identifier: DARK1,
        variable: DARK1,
        builtin_variable: rgb(0xaf3a03),
        parameter: rgb(0x076678),
        property: rgb(0x076678),
        key: rgb(0x076678),
        tag: rgb(0x427b58),
        attribute: rgb(0xb57614),
        annotation: rgb(0x427b58),
        comment: GRAY,
        heading: rgb(0x79740e),
        list_marker: GRAY,
        inserted: rgb(0x79740e),
        deleted: rgb(0x9d0006),
        changed: rgb(0x427b58),
        diff_range: rgb(0x076678),
        invalid: rgb(0x9d0006),
    },
    terminal: TerminalSpec {
        background: LIGHT0,
        foreground: DARK1,
        cursor: DARK1,
        selection: LIGHT2,
        // Upstream's table, but for ANSI 0: upstream has it all but the same as
        // the background, so this is the next shade, as in the VS Code port.
        ansi: ansi([
            0xebdbb2, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
            0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x3c3836,
        ]),
    },
};

/// Gruvbox Dark.
pub static GRUVBOX_DARK: ColorScheme = build_preset(ThemeId::GruvboxDark, &DARK_PALETTE);

/// Gruvbox Light.
pub static GRUVBOX_LIGHT: ColorScheme = build_preset(ThemeId::GruvboxLight, &LIGHT_PALETTE);
