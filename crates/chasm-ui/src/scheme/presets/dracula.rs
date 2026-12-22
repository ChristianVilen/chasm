//! Official Dracula palette (`dracula/dracula-theme`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

/// Upstream's `BGDarker`.
const WELL: Rgba = rgb(0x191a21);
/// Upstream's `BGDark`, its sidebar.
const PANEL: Rgba = rgb(0x21222c);
const BG: Rgba = rgb(0x282a36);
/// Upstream's `BGLight`, its menus.
const LIGHT: Rgba = rgb(0x343746);
const CURRENT: Rgba = rgb(0x44475a);
const FG: Rgba = rgb(0xf8f8f2);
const COMMENT: Rgba = rgb(0x6272a4);

const DRACULA_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: WELL,
        bg: BG,
        panel: PANEL,
        panel2: LIGHT,
        // Upstream hovers rows with `CURRENT` at 46% opacity.
        hover: mix(CURRENT, 0.46, LIGHT),
        sel: CURRENT,
        border: mix(BG, 0.40, CURRENT),
        edge: CURRENT,
        edge_hover: COMMENT,
    },
    text: TextRamp {
        text: FG,
        strong: WHITE,
        text2: mix(FG, 0.78, COMMENT),
        muted: mix(FG, 0.52, COMMENT),
        faint: COMMENT,
    },
    accents: AccentSet {
        accent: rgb(0xbd93f9),
        red: rgb(0xff5555),
        green: rgb(0x50fa7b),
        yellow: rgb(0xf1fa8c),
        orange: rgb(0xffb86c),
        purple: rgb(0xff79c6),
        cyan: rgb(0x8be9fd),
        ask: rgb(0xbd93f9),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff79c6),
        import: rgb(0xff79c6),
        return_: rgb(0xff79c6),
        declaration: rgb(0xff79c6),
        function_keyword: rgb(0xff79c6),
        operator: rgb(0xff79c6),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0xf1fa8c),
        escape: rgb(0xff79c6),
        regexp: rgb(0xf1fa8c),
        number: rgb(0xbd93f9),
        boolean: rgb(0xbd93f9),
        constant: rgb(0xbd93f9),
        ty: rgb(0x8be9fd),
        builtin_type: rgb(0x8be9fd),
        function: rgb(0x50fa7b),
        builtin_function: rgb(0x8be9fd),
        macro_: rgb(0x50fa7b),
        identifier: FG,
        // Purple in shell scripts upstream, where most of these are; plain in
        // other languages.
        variable: rgb(0xbd93f9),
        builtin_variable: rgb(0xbd93f9),
        parameter: rgb(0xffb86c),
        property: FG,
        key: rgb(0x8be9fd),
        tag: rgb(0xff79c6),
        attribute: rgb(0x50fa7b),
        annotation: rgb(0x50fa7b),
        comment: COMMENT,
        heading: rgb(0xbd93f9),
        list_marker: rgb(0x8be9fd),
        inserted: rgb(0x50fa7b),
        deleted: rgb(0xff5555),
        changed: rgb(0xffb86c),
        diff_range: COMMENT,
        invalid: rgb(0xff5555),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        selection: CURRENT,
        // Official Dracula terminal ANSI table
        ansi: ansi([
            0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
            0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
        ]),
    },
};

/// Dracula (dark).
pub static DRACULA: ColorScheme = build_preset(ThemeId::Dracula, &DRACULA_PALETTE);
