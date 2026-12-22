//! Official Rosé Pine palettes (`rose-pine/palette`, MIT), used as
//! `rose-pine/neovim` uses them.
//!
//! The accent is iris, the colour of links and selections upstream; rose, which
//! VS Code's buttons have, marks hot items here. On Dawn the accent is pine, as
//! iris dark enough to read is hardly told from muted text. Additions are foam
//! upstream, so foam is the green that means working too, and pine means done.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const MAIN_BASE: Rgba = rgb(0x191724);
const MAIN_SURFACE: Rgba = rgb(0x1f1d2e);
const MAIN_OVERLAY: Rgba = rgb(0x26233a);
const MAIN_PINE: Rgba = rgb(0x31748f);
const MAIN_HL_MED: Rgba = rgb(0x403d52);
const MAIN_HL_HIGH: Rgba = rgb(0x524f67);
const DARK_TEXT: Rgba = rgb(0xe0def4);
const DARK_SUBTLE: Rgba = rgb(0x908caa);
const DARK_MUTED: Rgba = rgb(0x6e6a86);

const MAIN_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(MAIN_BASE, 0.78, BLACK),
        bg: MAIN_BASE,
        panel: MAIN_SURFACE,
        panel2: MAIN_OVERLAY,
        hover: mix(MAIN_OVERLAY, 0.60, MAIN_HL_MED),
        sel: MAIN_HL_MED,
        border: mix(MAIN_OVERLAY, 0.62, MAIN_HL_MED),
        edge: MAIN_HL_MED,
        edge_hover: MAIN_HL_HIGH,
    },
    text: TextRamp {
        text: DARK_TEXT,
        strong: mix(DARK_TEXT, 0.80, WHITE),
        text2: mix(DARK_TEXT, 0.48, DARK_SUBTLE),
        muted: DARK_SUBTLE,
        faint: DARK_MUTED,
    },
    accents: AccentSet {
        accent: rgb(0xc4a7e7),
        red: rgb(0xeb6f92),
        green: rgb(0x9ccfd8),
        yellow: rgb(0xf6c177),
        orange: rgb(0xebbcba),
        purple: rgb(0xc4a7e7),
        cyan: MAIN_PINE,
        ask: mix(rgb(0xc4a7e7), 0.55, rgb(0xebbcba)),
    },
    syntax: SyntaxScheme {
        keyword: MAIN_PINE,
        import: MAIN_PINE,
        return_: MAIN_PINE,
        declaration: MAIN_PINE,
        function_keyword: MAIN_PINE,
        operator: DARK_SUBTLE,
        punctuation: DARK_SUBTLE,
        tag_punctuation: rgb(0x908caa),
        string: rgb(0xf6c177),
        escape: MAIN_PINE,
        regexp: rgb(0xc4a7e7),
        number: rgb(0xf6c177),
        boolean: rgb(0xebbcba),
        constant: rgb(0xf6c177),
        ty: rgb(0x9ccfd8),
        builtin_type: rgb(0x9ccfd8),
        function: rgb(0xebbcba),
        builtin_function: rgb(0xebbcba),
        macro_: rgb(0xebbcba),
        identifier: DARK_TEXT,
        variable: DARK_TEXT,
        builtin_variable: rgb(0xeb6f92),
        parameter: rgb(0xc4a7e7),
        property: rgb(0x9ccfd8),
        key: rgb(0x9ccfd8),
        tag: rgb(0x9ccfd8),
        attribute: rgb(0xc4a7e7),
        annotation: rgb(0xc4a7e7),
        comment: DARK_MUTED,
        heading: rgb(0xc4a7e7),
        list_marker: MAIN_PINE,
        inserted: rgb(0x9ccfd8),
        deleted: rgb(0xeb6f92),
        changed: rgb(0xebbcba),
        diff_range: rgb(0xc4a7e7),
        invalid: rgb(0xeb6f92),
    },
    terminal: TerminalSpec {
        background: MAIN_BASE,
        foreground: DARK_TEXT,
        cursor: DARK_TEXT,
        selection: MAIN_HL_MED,
        // As in the Neovim and VS Code ports. The kitty port's bright black
        // is muted, not subtle.
        ansi: ansi([
            0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
            0x908caa, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
        ]),
    },
};

const MOON_BASE: Rgba = rgb(0x232136);
const MOON_SURFACE: Rgba = rgb(0x2a273f);
const MOON_OVERLAY: Rgba = rgb(0x393552);
const MOON_HL_MED: Rgba = rgb(0x44415a);
const MOON_HL_HIGH: Rgba = rgb(0x56526e);

const MOON_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Dark enough that code on diff backgrounds keeps its colours.
        well: MAIN_BASE,
        bg: MOON_BASE,
        panel: MOON_SURFACE,
        panel2: MOON_OVERLAY,
        hover: MOON_HL_MED,
        sel: MOON_HL_HIGH,
        border: mix(MOON_OVERLAY, 0.50, MOON_HL_MED),
        edge: MOON_HL_MED,
        edge_hover: MOON_HL_HIGH,
    },
    text: TextRamp {
        text: DARK_TEXT,
        strong: mix(DARK_TEXT, 0.80, WHITE),
        text2: mix(DARK_TEXT, 0.48, DARK_SUBTLE),
        muted: DARK_SUBTLE,
        faint: DARK_MUTED,
    },
    accents: AccentSet {
        accent: rgb(0xc4a7e7),
        red: rgb(0xeb6f92),
        green: rgb(0x9ccfd8),
        yellow: rgb(0xf6c177),
        orange: rgb(0xea9a97),
        purple: rgb(0xc4a7e7),
        cyan: rgb(0x3e8fb0),
        ask: mix(rgb(0xc4a7e7), 0.55, rgb(0xea9a97)),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x3e8fb0),
        import: rgb(0x3e8fb0),
        return_: rgb(0x3e8fb0),
        declaration: rgb(0x3e8fb0),
        function_keyword: rgb(0x3e8fb0),
        operator: DARK_SUBTLE,
        punctuation: DARK_SUBTLE,
        tag_punctuation: rgb(0x908caa),
        string: rgb(0xf6c177),
        escape: rgb(0x3e8fb0),
        regexp: rgb(0xc4a7e7),
        number: rgb(0xf6c177),
        boolean: rgb(0xea9a97),
        constant: rgb(0xf6c177),
        ty: rgb(0x9ccfd8),
        builtin_type: rgb(0x9ccfd8),
        function: rgb(0xea9a97),
        builtin_function: rgb(0xea9a97),
        macro_: rgb(0xea9a97),
        identifier: DARK_TEXT,
        variable: DARK_TEXT,
        builtin_variable: rgb(0xeb6f92),
        parameter: rgb(0xc4a7e7),
        property: rgb(0x9ccfd8),
        key: rgb(0x9ccfd8),
        tag: rgb(0x9ccfd8),
        attribute: rgb(0xc4a7e7),
        annotation: rgb(0xc4a7e7),
        comment: DARK_MUTED,
        heading: rgb(0xc4a7e7),
        list_marker: rgb(0x3e8fb0),
        inserted: rgb(0x9ccfd8),
        deleted: rgb(0xeb6f92),
        changed: rgb(0xea9a97),
        diff_range: rgb(0xc4a7e7),
        invalid: rgb(0xeb6f92),
    },
    terminal: TerminalSpec {
        background: MOON_BASE,
        foreground: DARK_TEXT,
        cursor: DARK_TEXT,
        selection: MOON_HL_MED,
        // As in the Neovim and VS Code ports. The kitty port's bright black
        // is muted, not subtle.
        ansi: ansi([
            0x393552, 0xeb6f92, 0x3e8fb0, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xea9a97, 0xe0def4,
            0x908caa, 0xeb6f92, 0x3e8fb0, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xea9a97, 0xe0def4,
        ]),
    },
};

const DAWN_BASE: Rgba = rgb(0xfaf4ed);
const DAWN_SURFACE: Rgba = rgb(0xfffaf3);
const DAWN_OVERLAY: Rgba = rgb(0xf2e9e1);
const DAWN_HL_MED: Rgba = rgb(0xdfdad9);
const DAWN_HL_HIGH: Rgba = rgb(0xcecacd);
/// The text of the Neovim port and the website. Older ports have `#575279`.
const DAWN_TEXT: Rgba = rgb(0x464261);
const DAWN_SUBTLE: Rgba = rgb(0x797593);
const DAWN_MUTED: Rgba = rgb(0x9893a5);

const DAWN_LOVE: Rgba = rgb(0xb4637a);
const DAWN_GOLD: Rgba = rgb(0xea9d34);
const DAWN_ROSE: Rgba = rgb(0xd7827e);
const DAWN_PINE: Rgba = rgb(0x286983);
/// Foam has to be about as dark as pine to be read, and the two then look
/// alike. This is pine darkened by as much, so that it stays the darker one.
const DAWN_DEEP_PINE: Rgba = rgb(0x0d556e);
const DAWN_FOAM: Rgba = rgb(0x56949f);
const DAWN_IRIS: Rgba = rgb(0x907aa9);

const DAWN_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // The lightest surface upstream has, so that its colours need the least
        // darkening to read in a diff.
        well: DAWN_SURFACE,
        bg: DAWN_BASE,
        panel: DAWN_OVERLAY,
        panel2: DAWN_SURFACE,
        hover: DAWN_HL_MED,
        sel: DAWN_HL_HIGH,
        border: DAWN_HL_MED,
        edge: DAWN_HL_HIGH,
        edge_hover: DAWN_MUTED,
    },
    text: TextRamp {
        text: DAWN_TEXT,
        strong: mix(DAWN_TEXT, 0.80, BLACK),
        text2: mix(DAWN_TEXT, 0.45, DAWN_SUBTLE),
        muted: DAWN_SUBTLE,
        faint: DAWN_MUTED,
    },
    accents: AccentSet {
        accent: DAWN_PINE,
        red: DAWN_LOVE,
        green: DAWN_FOAM,
        yellow: DAWN_GOLD,
        // Darkened to be read, rose alone looks like love.
        orange: mix(DAWN_ROSE, 0.50, DAWN_GOLD),
        purple: DAWN_IRIS,
        cyan: DAWN_DEEP_PINE,
        ask: mix(DAWN_IRIS, 0.50, DAWN_PINE),
    },
    syntax: SyntaxScheme {
        keyword: DAWN_DEEP_PINE,
        import: DAWN_DEEP_PINE,
        return_: DAWN_DEEP_PINE,
        declaration: DAWN_DEEP_PINE,
        function_keyword: DAWN_DEEP_PINE,
        operator: DAWN_SUBTLE,
        punctuation: DAWN_SUBTLE,
        tag_punctuation: rgb(0x797593),
        string: DAWN_GOLD,
        escape: DAWN_DEEP_PINE,
        regexp: DAWN_IRIS,
        number: DAWN_GOLD,
        boolean: rgb(0xd7827e),
        constant: DAWN_GOLD,
        ty: DAWN_FOAM,
        builtin_type: DAWN_FOAM,
        function: DAWN_ROSE,
        builtin_function: DAWN_ROSE,
        macro_: DAWN_ROSE,
        identifier: DAWN_TEXT,
        variable: DAWN_TEXT,
        builtin_variable: DAWN_LOVE,
        parameter: DAWN_IRIS,
        property: DAWN_FOAM,
        key: DAWN_FOAM,
        tag: DAWN_FOAM,
        attribute: DAWN_IRIS,
        annotation: DAWN_IRIS,
        comment: DAWN_MUTED,
        heading: DAWN_IRIS,
        list_marker: DAWN_DEEP_PINE,
        inserted: DAWN_FOAM,
        deleted: DAWN_LOVE,
        changed: DAWN_ROSE,
        diff_range: DAWN_IRIS,
        invalid: DAWN_LOVE,
    },
    terminal: TerminalSpec {
        background: DAWN_BASE,
        foreground: DAWN_TEXT,
        cursor: DAWN_TEXT,
        selection: DAWN_HL_MED,
        // As in the Neovim and VS Code ports. The kitty port's bright black
        // is muted, not subtle.
        ansi: ansi([
            0xf2e9e1, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x464261,
            0x797593, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x464261,
        ]),
    },
};

/// Rosé Pine (dark).
pub static ROSE_PINE: ColorScheme = build_preset(ThemeId::RosePine, &MAIN_PALETTE);

/// Rosé Pine Moon (dark).
pub static ROSE_PINE_MOON: ColorScheme = build_preset(ThemeId::RosePineMoon, &MOON_PALETTE);

/// Rosé Pine Dawn (light).
pub static ROSE_PINE_DAWN: ColorScheme = build_preset(ThemeId::RosePineDawn, &DAWN_PALETTE);
