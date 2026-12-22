//! Official Tokyo Night palettes (`folke/tokyonight.nvim`, Apache-2.0).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

// Shared Night & Storm foregrounds and accents
const FG: Rgba = rgb(0xc0caf5);
const FG_DARK: Rgba = rgb(0xa9b1d6);
const DARK5: Rgba = rgb(0x737aa2);
const COMMENT: Rgba = rgb(0x565f89);
const DARK3: Rgba = rgb(0x545c7e);
const FG_GUTTER: Rgba = rgb(0x3b4261);
const BG_HIGHLIGHT: Rgba = rgb(0x292e42);

const BLUE: Rgba = rgb(0x7aa2f7);
const RED: Rgba = rgb(0xf7768e);
const GREEN: Rgba = rgb(0x9ece6a);
const GREEN1: Rgba = rgb(0x73daca);
const YELLOW: Rgba = rgb(0xe0af68);
const ORANGE: Rgba = rgb(0xff9e64);
const MAGENTA: Rgba = rgb(0xbb9af7);
const PURPLE: Rgba = rgb(0x9d7cd8);
const BLUE1: Rgba = rgb(0x2ac3de);
const CYAN: Rgba = rgb(0x7dcfff);

const DARK_ACCENTS: AccentSet = AccentSet {
    accent: BLUE,
    red: RED,
    green: GREEN,
    yellow: YELLOW,
    orange: ORANGE,
    purple: MAGENTA,
    cyan: GREEN1,
    ask: PURPLE,
};

/// `faint` is `dark5`, as upstream's `comment` is too dim for text levels to
/// start from.
const fn dark_text(muted: Rgba) -> TextRamp {
    TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: FG_DARK,
        muted,
        faint: DARK5,
    }
}

/// Upstream's treesitter groups. `builtin_type` is blended into `bg` as there.
const fn dark_syntax(bg: Rgba) -> SyntaxScheme {
    SyntaxScheme {
        keyword: MAGENTA,
        import: rgb(0x7dcfff),
        return_: rgb(0x9d7cd8),
        declaration: rgb(0x9d7cd8),
        function_keyword: rgb(0xbb9af7),
        operator: rgb(0x89ddff),
        punctuation: FG_DARK,
        tag_punctuation: rgb(0x2ac3de),
        string: GREEN,
        escape: MAGENTA,
        regexp: rgb(0xb4f9f8),
        number: ORANGE,
        boolean: rgb(0xff9e64),
        constant: ORANGE,
        ty: BLUE1,
        builtin_type: mix(BLUE1, 0.8, bg),
        function: BLUE,
        builtin_function: BLUE1,
        macro_: CYAN,
        identifier: FG,
        variable: FG,
        builtin_variable: RED,
        parameter: YELLOW,
        property: GREEN1,
        key: GREEN1,
        tag: RED,
        attribute: GREEN1,
        annotation: CYAN,
        comment: COMMENT,
        heading: BLUE,
        list_marker: ORANGE,
        inserted: GREEN,
        deleted: RED,
        changed: BLUE,
        diff_range: MAGENTA,
        // `red1` (#db4b4b) washes out to pink once readable; this is the Invalid
        // colour of `enkia/tokyo-night-vscode-theme`.
        invalid: rgb(0xff5370),
    }
}

const NIGHT_BG: Rgba = rgb(0x1a1b26);
const NIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0c0e14),
        bg: NIGHT_BG,
        panel: rgb(0x16161e),
        panel2: mix(NIGHT_BG, 0.35, BG_HIGHLIGHT),
        hover: BG_HIGHLIGHT,
        // `PmenuSel`
        sel: mix(FG_GUTTER, 0.80, NIGHT_BG),
        border: mix(BG_HIGHLIGHT, 0.60, FG_GUTTER),
        edge: FG_GUTTER,
        edge_hover: DARK3,
    },
    text: dark_text(mix(DARK5, 0.65, FG_DARK)),
    accents: DARK_ACCENTS,
    syntax: dark_syntax(NIGHT_BG),
    terminal: TerminalSpec {
        background: NIGHT_BG,
        foreground: FG,
        cursor: FG,
        selection: rgb(0x283457),
        // Verbatim from `extras/ghostty/tokyonight_night`
        ansi: ansi([
            0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
        ]),
    },
};

const STORM_BG: Rgba = rgb(0x24283b);
const STORM_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x1b1e2d),
        bg: STORM_BG,
        panel: rgb(0x1f2335),
        panel2: BG_HIGHLIGHT,
        hover: mix(BG_HIGHLIGHT, 0.70, FG_GUTTER),
        // `PmenuSel`
        sel: mix(FG_GUTTER, 0.80, STORM_BG),
        border: mix(BG_HIGHLIGHT, 0.50, FG_GUTTER),
        edge: FG_GUTTER,
        edge_hover: DARK3,
    },
    text: dark_text(mix(DARK5, 0.40, FG_DARK)),
    accents: DARK_ACCENTS,
    syntax: dark_syntax(STORM_BG),
    terminal: TerminalSpec {
        background: STORM_BG,
        foreground: FG,
        cursor: FG,
        selection: rgb(0x2e3c64),
        // Verbatim from `extras/ghostty/tokyonight_storm`
        ansi: ansi([
            0x1d202f, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
        ]),
    },
};

const DAY_BG: Rgba = rgb(0xe1e2e7);
const DAY_BG_DARK: Rgba = rgb(0xd0d5e3);
const DAY_BG_HIGHLIGHT: Rgba = rgb(0xc4c8da);
const DAY_FG: Rgba = rgb(0x3760bf);

const DAY_FG_DARK: Rgba = rgb(0x6172b0);
const DAY_COMMENT: Rgba = rgb(0x848cb5);
const DAY_BLUE: Rgba = rgb(0x2e7de9);
const DAY_RED: Rgba = rgb(0xf52a65);
const DAY_MAGENTA: Rgba = rgb(0x9854f1);

const DAY_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Lighter than the background, where upstream has a darker `bg_dark1`:
        // colours stay closer to upstream on it.
        well: mix(WHITE, 0.30, DAY_BG),
        bg: DAY_BG,
        panel: DAY_BG_DARK,
        panel2: mix(WHITE, 0.62, DAY_BG),
        hover: DAY_BG_HIGHLIGHT,
        // `bg_visual`
        sel: rgb(0xb7c1e3),
        border: DAY_BG_HIGHLIGHT,
        edge: rgb(0xa8aecb),
        edge_hover: rgb(0x848cb5),
    },
    text: TextRamp {
        text: DAY_FG,
        strong: mix(DAY_FG, 0.45, BLACK),
        text2: DAY_FG_DARK,
        // Between `fg_dark` and the text: upstream's next shade, `dark5`, is as
        // dark as comments once both are readable.
        muted: rgb(0x4b5a96),
        faint: DAY_COMMENT,
    },
    accents: AccentSet {
        accent: DAY_BLUE,
        red: DAY_RED,
        green: rgb(0x587539),
        yellow: rgb(0x8c6c3e),
        orange: rgb(0xb15c00),
        purple: rgb(0x7847bd),
        cyan: rgb(0x118c74),
        ask: DAY_MAGENTA,
    },
    syntax: SyntaxScheme {
        keyword: DAY_MAGENTA,
        import: rgb(0x007197),
        return_: rgb(0x7847bd),
        declaration: rgb(0x7847bd),
        function_keyword: rgb(0x9854f1),
        operator: rgb(0x006a83),
        punctuation: DAY_FG_DARK,
        tag_punctuation: rgb(0x188092),
        string: rgb(0x587539),
        escape: DAY_MAGENTA,
        regexp: rgb(0x2e5857),
        number: rgb(0xb15c00),
        boolean: rgb(0xb15c00),
        constant: rgb(0xb15c00),
        ty: rgb(0x188092),
        builtin_type: mix(rgb(0x188092), 0.8, DAY_BG),
        function: DAY_BLUE,
        builtin_function: rgb(0x188092),
        macro_: rgb(0x007197),
        identifier: DAY_FG,
        variable: DAY_FG,
        builtin_variable: DAY_RED,
        parameter: rgb(0x8c6c3e),
        property: rgb(0x387068),
        key: rgb(0x387068),
        tag: DAY_RED,
        attribute: rgb(0x387068),
        annotation: rgb(0x007197),
        comment: DAY_COMMENT,
        heading: DAY_BLUE,
        list_marker: rgb(0xb15c00),
        inserted: rgb(0x587539),
        deleted: DAY_RED,
        changed: DAY_BLUE,
        diff_range: DAY_MAGENTA,
        invalid: rgb(0xc64343),
    },
    terminal: TerminalSpec {
        background: DAY_BG,
        foreground: DAY_FG,
        cursor: DAY_FG,
        selection: rgb(0xb7c1e3),
        // Verbatim from `extras/ghostty/tokyonight_day`
        ansi: ansi([
            0xb4b5b9, 0xf52a65, 0x587539, 0x8c6c3e, 0x2e7de9, 0x9854f1, 0x007197, 0x6172b0,
            0xa1a6c5, 0xff4774, 0x5c8524, 0xa27629, 0x358aff, 0xa463ff, 0x007ea8, 0x3760bf,
        ]),
    },
};

/// Tokyo Night (dark).
pub static TOKYO_NIGHT: ColorScheme = build_preset(ThemeId::TokyoNight, &NIGHT_PALETTE);

/// Tokyo Night Storm (dark).
pub static TOKYO_NIGHT_STORM: ColorScheme = build_preset(ThemeId::TokyoNightStorm, &STORM_PALETTE);

/// Tokyo Night Day (light).
pub static TOKYO_NIGHT_DAY: ColorScheme = build_preset(ThemeId::TokyoNightDay, &DAY_PALETTE);

const MOON_BG: Rgba = rgb(0x222436);
const MOON_FG: Rgba = rgb(0xc8d3f5);
const MOON_FG_DARK: Rgba = rgb(0x828bb8);
const MOON_BG_HIGHLIGHT: Rgba = rgb(0x2f334d);
const MOON_PURPLE: Rgba = rgb(0xfca7ea);

const MOON_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker than any Moon background: comments on a diff's tint over
        // `bg_dark1` would be drawn far lighter than upstream's.
        well: mix(rgb(0x191b29), 0.60, BLACK),
        bg: MOON_BG,
        // `bg_dark`
        panel: rgb(0x1e2030),
        panel2: MOON_BG_HIGHLIGHT,
        // `PmenuSel`
        hover: rgb(0x363c58),
        // The shade of `PmenuSel` before it is blended into the background.
        sel: FG_GUTTER,
        border: mix(MOON_BG_HIGHLIGHT, 0.50, FG_GUTTER),
        // `terminal_black`
        edge: rgb(0x444a73),
        // `dark3`
        edge_hover: rgb(0x545c7e),
    },
    text: TextRamp {
        text: MOON_FG,
        strong: mix(MOON_FG, 0.80, WHITE),
        text2: mix(MOON_FG, 0.55, MOON_FG_DARK),
        muted: mix(MOON_FG, 0.20, MOON_FG_DARK),
        // `dark5`, as in the other variants
        faint: DARK5,
    },
    accents: AccentSet {
        accent: rgb(0x82aaff),
        red: rgb(0xff757f),
        green: rgb(0xc3e88d),
        yellow: rgb(0xffc777),
        orange: rgb(0xff966c),
        purple: rgb(0xc099ff),
        cyan: rgb(0x86e1fc),
        ask: MOON_PURPLE,
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc099ff),
        import: rgb(0x86e1fc),
        return_: rgb(0xfca7ea),
        // `@keyword`: `if` and the like are `Statement`s.
        declaration: MOON_PURPLE,
        function_keyword: rgb(0xc099ff),
        operator: rgb(0x89ddff),
        punctuation: MOON_FG_DARK,
        tag_punctuation: rgb(0x65bcff),
        string: rgb(0xc3e88d),
        escape: rgb(0xc099ff),
        regexp: rgb(0xb4f9f8),
        number: rgb(0xff966c),
        boolean: rgb(0xff966c),
        constant: rgb(0xff966c),
        ty: rgb(0x65bcff),
        builtin_type: rgb(0x589ed7),
        function: rgb(0x82aaff),
        builtin_function: rgb(0x65bcff),
        macro_: rgb(0x86e1fc),
        identifier: MOON_FG,
        variable: MOON_FG,
        builtin_variable: rgb(0xff757f),
        parameter: rgb(0xffc777),
        property: rgb(0x4fd6be),
        key: rgb(0x4fd6be),
        tag: rgb(0xc099ff),
        attribute: rgb(0x4fd6be),
        annotation: rgb(0x86e1fc),
        comment: rgb(0x636da6),
        heading: rgb(0x82aaff),
        list_marker: rgb(0x89ddff),
        inserted: rgb(0xb8db87),
        deleted: rgb(0xe26a75),
        changed: rgb(0x7ca1f2),
        diff_range: rgb(0x86e1fc),
        invalid: rgb(0xc53b53),
    },
    terminal: TerminalSpec {
        background: MOON_BG,
        foreground: MOON_FG,
        cursor: MOON_FG,
        selection: rgb(0x2d3f76),
        // Verbatim from `extras/ghostty/tokyonight_moon`
        ansi: ansi([
            0x1b1d2b, 0xff757f, 0xc3e88d, 0xffc777, 0x82aaff, 0xc099ff, 0x86e1fc, 0x828bb8,
            0x444a73, 0xff8d94, 0xc7fb6d, 0xffd8ab, 0x9ab8ff, 0xcaabff, 0xb2ebff, 0xc8d3f5,
        ]),
    },
};

/// Tokyo Night Moon (dark).
pub static TOKYO_NIGHT_MOON: ColorScheme = build_preset(ThemeId::TokyoNightMoon, &MOON_PALETTE);
