//! Oceanic Next (`voronianski/oceanic-next-color-scheme`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

// Upstream's Base16 names for its greys.
const BASE00: Rgba = rgb(0x1b2b34);
const BASE01: Rgba = rgb(0x343d46);
const BASE02: Rgba = rgb(0x4f5b66);
const BASE03: Rgba = rgb(0x65737e);
const BASE04: Rgba = rgb(0xa7adba);
const BASE05: Rgba = rgb(0xc0c5ce);
const BASE06: Rgba = rgb(0xcdd3de);
const BASE07: Rgba = rgb(0xd8dee9);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Upstream has nothing darker than `BASE00`.
        well: mix(BASE00, 0.68, BLACK),
        bg: BASE00,
        panel: mix(BASE00, 0.86, BLACK),
        panel2: mix(BASE03, 0.13, BASE00),
        hover: mix(BASE03, 0.21, BASE00),
        // `lineHighlight`, which is translucent.
        sel: mix(BASE03, 0.34, BASE00),
        // `gutterSettings.divider`
        border: BASE01,
        edge: mix(BASE02, 0.65, BASE00),
        edge_hover: BASE02,
    },
    text: TextRamp {
        text: BASE06,
        strong: BASE07,
        text2: mix(BASE05, 0.60, BASE04),
        muted: mix(BASE04, 0.75, BASE03),
        faint: BASE03,
    },
    accents: AccentSet {
        accent: rgb(0x6699cc),
        red: rgb(0xec5f67),
        green: rgb(0x99c794),
        yellow: rgb(0xfac863),
        orange: rgb(0xf99157),
        purple: rgb(0xc594c5),
        cyan: rgb(0x5fb3b3),
        ask: rgb(0x6699cc),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc594c5),
        import: rgb(0xc594c5),
        return_: rgb(0xc594c5),
        declaration: rgb(0xc594c5),
        function_keyword: rgb(0xc594c5),
        operator: rgb(0x5fb3b3),
        punctuation: rgb(0x5fb3b3),
        tag_punctuation: rgb(0x5fb3b3),
        string: rgb(0x99c794),
        escape: rgb(0x5fb3b3),
        regexp: rgb(0x5fb3b3),
        number: rgb(0xf99157),
        boolean: rgb(0xf99157),
        constant: rgb(0xf99157),
        ty: rgb(0xfac863),
        builtin_type: rgb(0xfac863),
        function: rgb(0x6699cc),
        builtin_function: rgb(0x6699cc),
        macro_: rgb(0x6699cc),
        identifier: BASE06,
        variable: BASE06,
        builtin_variable: rgb(0xec5f67),
        parameter: rgb(0xf99157),
        property: BASE06,
        key: rgb(0xfac863),
        tag: rgb(0xeb606b),
        attribute: rgb(0xbb80b3),
        annotation: rgb(0x6699cc),
        comment: BASE03,
        heading: rgb(0x99c794),
        list_marker: rgb(0x5fb3b3),
        inserted: rgb(0x99c794),
        deleted: rgb(0xec5f67),
        changed: rgb(0xbb80b3),
        diff_range: rgb(0x5fb3b3),
        invalid: rgb(0xec5f67),
    },
    terminal: TerminalSpec {
        background: BASE00,
        foreground: BASE05,
        cursor: BASE05,
        selection: BASE02,
        // From `mbadolato/iTerm2-Color-Schemes`, as upstream has none. The Vim
        // port `mhartington/oceanic-next` differs in its cyan and whites.
        // Colour 0 is the background upstream, so nothing in it would show.
        ansi: ansi([
            0x36444e, 0xec5f67, 0x99c794, 0xfac863, 0x6699cc, 0xc594c5, 0x5fb3b3, 0xffffff,
            0x65737e, 0xec5f67, 0x99c794, 0xfac863, 0x6699cc, 0xc594c5, 0x5fb3b3, 0xffffff,
        ]),
    },
};

/// Oceanic Next (dark).
pub static OCEANIC_NEXT: ColorScheme = build_preset(ThemeId::OceanicNext, &PALETTE);
