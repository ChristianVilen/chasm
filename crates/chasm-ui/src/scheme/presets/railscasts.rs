//! Railscasts (`ryanb/textmate-themes`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

/// The `source` scope's background, which all code is on upstream.
const BG: Rgba = rgb(0x282828);
const FG: Rgba = rgb(0xe6e1dc);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(BG, 0.55, BLACK),
        bg: BG,
        panel: mix(BG, 0.84, BLACK),
        // `background`, seen upstream only around code.
        panel2: rgb(0x323232),
        hover: mix(FG, 0.10, BG),
        sel: mix(FG, 0.16, BG),
        border: mix(FG, 0.09, BG),
        edge: mix(FG, 0.17, BG),
        edge_hover: mix(FG, 0.28, BG),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: mix(FG, 0.87, BG),
        muted: mix(FG, 0.70, BG),
        // `todo.task.dormant`
        faint: rgb(0x807c79),
    },
    accents: AccentSet {
        accent: rgb(0xcc7833),
        red: rgb(0xda4939),
        green: rgb(0xa5c261),
        yellow: rgb(0xffc66d),
        orange: rgb(0xcc7833),
        purple: rgb(0xb6b3eb),
        // String interpolation: upstream has no cyan.
        cyan: rgb(0x519f50),
        // `todo.task.question`
        ask: rgb(0x82a7e2),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xcc7833),
        import: rgb(0xcc7833),
        return_: rgb(0xcc7833),
        declaration: rgb(0xcc7833),
        function_keyword: rgb(0xcc7833),
        operator: rgb(0xcc7833),
        punctuation: FG,
        tag_punctuation: rgb(0xe8bf6a),
        string: rgb(0xa5c261),
        escape: rgb(0x519f50),
        regexp: rgb(0xa5c261),
        number: rgb(0xa5c261),
        boolean: rgb(0x6e9cbe),
        constant: rgb(0xda4939),
        ty: rgb(0xffffff),
        builtin_type: rgb(0x6e9cbe),
        function: rgb(0xffc66d),
        builtin_function: rgb(0xda4939),
        macro_: rgb(0xffc66d),
        identifier: FG,
        variable: rgb(0xd0d0ff),
        builtin_variable: rgb(0xd0d0ff),
        parameter: FG,
        property: rgb(0xd0d0ff),
        key: rgb(0x6e9cbe),
        tag: rgb(0xe8bf6a),
        attribute: rgb(0xe8bf6a),
        annotation: rgb(0xffc66d),
        comment: rgb(0xbc9458),
        heading: rgb(0xffffff),
        list_marker: FG,
        inserted: rgb(0xa5c261),
        deleted: rgb(0xda4939),
        changed: rgb(0xffc66d),
        diff_range: rgb(0x6e9cbe),
        invalid: rgb(0xda4939),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0xffffff),
        selection: rgb(0x545d73),
        // From `Gogh-Co/Gogh`, as upstream has none. Colour 0 is all but `BG`
        // there, so it is `invisibles`.
        ansi: ansi([
            0x404040, 0xda4939, 0xa5c261, 0xffc66d, 0x6d9cbe, 0xb6b3eb, 0x519f50, 0xe6e1dc,
            0x5a647e, 0xda4939, 0xa5c261, 0xffc66d, 0x6d9cbe, 0xb6b3eb, 0x519f50, 0xf9f7f3,
        ]),
    },
};

/// Railscasts (dark).
pub static RAILSCASTS: ColorScheme = build_preset(ThemeId::Railscasts, &PALETTE);
