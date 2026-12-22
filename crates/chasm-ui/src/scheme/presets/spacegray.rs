//! Spacegray, whose code colours are Base16 Ocean (`kkga/spacegray`, MIT). The
//! terminal has them in the order `chriskempson/base16-shell` does.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, ansi, build_preset};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

// `Spacegray.sublime-theme`'s names for its greys.
const BASE00_DARKER: Rgba = rgb(0x1c1f26);
const BASE00_DARK: Rgba = rgb(0x232830);
const BASE00: Rgba = rgb(0x2b303b);
const BASE01: Rgba = rgb(0x343d46);
const BASE02: Rgba = rgb(0x4f5b66);
const BASE03: Rgba = rgb(0x65737e);
const BASE04: Rgba = rgb(0xa7adba);
const BASE05: Rgba = rgb(0xc0c5ce);
const BASE07: Rgba = rgb(0xeff1f5);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // The tab bar and status bar.
        well: BASE00_DARKER,
        bg: BASE00,
        // The sidebar.
        panel: BASE00_DARK,
        // Menus are `BASE01` upstream, as rows in the sidebar are.
        panel2: mix(BASE01, 0.50, BASE00),
        hover: BASE01,
        sel: mix(BASE02, 0.27, BASE01),
        border: mix(BASE02, 0.40, BASE00),
        edge: mix(BASE02, 0.70, BASE00),
        edge_hover: BASE02,
    },
    text: TextRamp {
        text: BASE05,
        strong: BASE07,
        text2: BASE04,
        muted: mix(BASE04, 0.75, BASE03),
        faint: BASE03,
    },
    accents: AccentSet {
        accent: rgb(0x8fa1b3),
        red: rgb(0xbf616a),
        green: rgb(0xa3be8c),
        yellow: rgb(0xebcb8b),
        orange: rgb(0xd08770),
        purple: rgb(0xb48ead),
        cyan: rgb(0x96b5b4),
        // `base06`: upstream's blue is too grey to tell from a draft.
        ask: rgb(0xdfe1e8),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xb48ead),
        import: rgb(0xb48ead),
        return_: rgb(0xb48ead),
        declaration: rgb(0xb48ead),
        function_keyword: rgb(0xb48ead),
        operator: rgb(0xbf616a),
        punctuation: rgb(0x96b5b4),
        tag_punctuation: rgb(0x96b5b4),
        string: rgb(0xa3be8c),
        escape: rgb(0x96b5b4),
        regexp: rgb(0x96b5b4),
        number: rgb(0xd08770),
        boolean: rgb(0xd08770),
        constant: rgb(0xd08770),
        ty: rgb(0xebcb8b),
        builtin_type: rgb(0xb48ead),
        function: rgb(0x8fa1b3),
        builtin_function: rgb(0x8fa1b3),
        macro_: rgb(0x8fa1b3),
        identifier: BASE05,
        variable: rgb(0xdfe1e8),
        builtin_variable: rgb(0xbf616a),
        parameter: rgb(0xdfe1e8),
        property: rgb(0xdfe1e8),
        key: rgb(0xb48ead),
        tag: rgb(0xbf616a),
        attribute: rgb(0xd08770),
        annotation: rgb(0x8fa1b3),
        comment: BASE03,
        heading: rgb(0x96b5b4),
        list_marker: rgb(0x96b5b4),
        inserted: rgb(0xa3be8c),
        deleted: rgb(0xbf616a),
        changed: rgb(0xd08770),
        diff_range: rgb(0x96b5b4),
        invalid: rgb(0xbf616a),
    },
    terminal: TerminalSpec {
        background: BASE00,
        foreground: BASE05,
        cursor: BASE05,
        selection: BASE02,
        // Upstream has none, so its colours are in the slots Base16 gives them.
        // Colour 0 would be the background, so it is `BASE01`.
        ansi: ansi([
            0x343d46, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x8fa1b3, 0xb48ead, 0x96b5b4, 0xc0c5ce,
            0x65737e, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x8fa1b3, 0xb48ead, 0x96b5b4, 0xeff1f5,
        ]),
    },
};

/// Spacegray (dark).
pub static SPACEGRAY: ColorScheme = build_preset(ThemeId::Spacegray, &PALETTE);
