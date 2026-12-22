//! Official Nord palette (`nordtheme/nord`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const NORD0: Rgba = rgb(0x2e3440);
const NORD1: Rgba = rgb(0x3b4252);
const NORD2: Rgba = rgb(0x434c5e);
const NORD3: Rgba = rgb(0x4c566a);
const NORD4: Rgba = rgb(0xd8dee9);
const NORD6: Rgba = rgb(0xeceff4);
/// Upstream's comments, a brighter [`NORD3`].
const NORD3_BRIGHT: Rgba = rgb(0x616e88);

const NORD_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Nord has nothing darker than `NORD0`. The well is dark enough that
        // `nord9` needs next to no lift to read on changed lines.
        well: mix(NORD0, 0.64, BLACK),
        bg: NORD0,
        panel: mix(NORD0, 0.85, BLACK),
        panel2: NORD1,
        hover: NORD2,
        sel: NORD3,
        border: mix(NORD1, 0.50, NORD2),
        edge: NORD3,
        edge_hover: NORD3_BRIGHT,
    },
    text: TextRamp {
        text: NORD4,
        strong: NORD6,
        text2: mix(NORD4, 0.78, NORD3),
        muted: mix(NORD4, 0.60, NORD3),
        faint: NORD3_BRIGHT,
    },
    accents: AccentSet {
        accent: rgb(0x88c0d0),
        red: rgb(0xbf616a),
        green: rgb(0xa3be8c),
        yellow: rgb(0xebcb8b),
        orange: rgb(0xd08770),
        purple: rgb(0xb48ead),
        cyan: rgb(0x8fbcbb),
        ask: rgb(0x81a1c1),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x81a1c1),
        import: rgb(0x81a1c1),
        return_: rgb(0x81a1c1),
        declaration: rgb(0x81a1c1),
        function_keyword: rgb(0x81a1c1),
        operator: rgb(0x81a1c1),
        punctuation: NORD6,
        tag_punctuation: NORD6,
        string: rgb(0xa3be8c),
        escape: rgb(0xebcb8b),
        regexp: rgb(0xebcb8b),
        number: rgb(0xb48ead),
        boolean: rgb(0x81a1c1),
        constant: NORD4,
        ty: rgb(0x8fbcbb),
        // Upstream documents `nord7` for "classes, types and primitives".
        builtin_type: rgb(0x8fbcbb),
        function: rgb(0x88c0d0),
        builtin_function: rgb(0x88c0d0),
        macro_: rgb(0x88c0d0),
        identifier: NORD4,
        variable: NORD4,
        builtin_variable: rgb(0x81a1c1),
        parameter: NORD4,
        property: NORD4,
        key: rgb(0x8fbcbb),
        tag: rgb(0x81a1c1),
        attribute: rgb(0x8fbcbb),
        annotation: rgb(0xd08770),
        comment: NORD3_BRIGHT,
        heading: rgb(0x88c0d0),
        list_marker: rgb(0x81a1c1),
        inserted: rgb(0xa3be8c),
        deleted: rgb(0xbf616a),
        changed: rgb(0xebcb8b),
        diff_range: rgb(0x8fbcbb),
        invalid: rgb(0xbf616a),
    },
    terminal: TerminalSpec {
        background: NORD0,
        foreground: NORD4,
        cursor: NORD4,
        selection: NORD2,
        // Official Nord terminal ANSI slots mapped from nord0..nord15
        ansi: ansi([
            0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
            0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
        ]),
    },
};

/// Nord (dark).
pub static NORD: ColorScheme = build_preset(ThemeId::Nord, &NORD_PALETTE);
