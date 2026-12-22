//! Cyberdream (`scottmckendry/cyberdream.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x16181a);
const BG_ALT: Rgba = rgb(0x1e2124);
const BG_HIGHLIGHT: Rgba = rgb(0x3c4048);
const FG: Rgba = rgb(0xffffff);
const GREY: Rgba = rgb(0x7b8496);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x111314),
        bg: BG,
        panel: BG_ALT,
        panel2: mix(BG_HIGHLIGHT, 0.35, BG_ALT),
        hover: mix(BG_HIGHLIGHT, 0.65, BG_ALT),
        // `PmenuSel`
        sel: BG_HIGHLIGHT,
        // `WinSeparator`, at half strength
        border: mix(BG_HIGHLIGHT, 0.50, BG),
        edge: BG_HIGHLIGHT,
        // `LineNr`
        edge_hover: rgb(0x4f535a),
    },
    text: TextRamp {
        text: FG,
        strong: WHITE,
        text2: mix(FG, 0.75, GREY),
        muted: mix(FG, 0.40, GREY),
        faint: GREY,
    },
    accents: AccentSet {
        accent: rgb(0x5ea1ff),
        red: rgb(0xff6e5e),
        green: rgb(0x5eff6c),
        yellow: rgb(0xf1ff5e),
        orange: rgb(0xffbd5e),
        purple: rgb(0xbd5eff),
        cyan: rgb(0x5ef1ff),
        ask: rgb(0x5ea1ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xffbd5e),
        import: rgb(0xffbd5e),
        return_: rgb(0xffbd5e),
        declaration: rgb(0xffbd5e),
        function_keyword: rgb(0xffbd5e),
        operator: rgb(0xbd5eff),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0x5eff6c),
        escape: rgb(0xff5ea0),
        regexp: rgb(0xff5ea0),
        number: rgb(0xffbd5e),
        boolean: rgb(0x5ef1ff),
        constant: rgb(0xff5ea0),
        ty: rgb(0xbd5eff),
        builtin_type: rgb(0xd45edd),
        function: rgb(0x5ea1ff),
        builtin_function: rgb(0x5ea1ff),
        macro_: rgb(0x5ef1ff),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xff5ea0),
        parameter: FG,
        property: FG,
        key: FG,
        tag: rgb(0xffbd5e),
        attribute: FG,
        annotation: rgb(0x5ef1ff),
        comment: GREY,
        heading: rgb(0xffbd5e),
        list_marker: rgb(0xff5ea0),
        inserted: rgb(0x5eff6c),
        deleted: rgb(0xff6e5e),
        changed: rgb(0x5ea1ff),
        diff_range: rgb(0x5ef1ff),
        invalid: rgb(0xff6e5e),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        selection: BG_HIGHLIGHT,
        // From `extras/ghostty`. Colour 0 is the background there, so nothing in
        // it would show: this is halfway from `bg_alt` to `bg_highlight`.
        ansi: ansi([
            0x2d3136, 0xff6e5e, 0x5eff6c, 0xf1ff5e, 0x5ea1ff, 0xbd5eff, 0x5ef1ff, 0xffffff,
            0x3c4048, 0xff6e5e, 0x5eff6c, 0xf1ff5e, 0x5ea1ff, 0xbd5eff, 0x5ef1ff, 0xffffff,
        ]),
    },
};

/// Cyberdream (dark).
pub static CYBERDREAM: ColorScheme = build_preset(ThemeId::Cyberdream, &PALETTE);
