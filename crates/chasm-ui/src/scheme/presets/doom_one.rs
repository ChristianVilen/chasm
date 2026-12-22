//! Doom One (`doomemacs/themes`, MIT).
//!
//! Colours are those of `doom-one-theme.el`, assigned as the faces of
//! `doom-themes-base.el` have them.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x282c34);
const BASE4: Rgba = rgb(0x3f444a);
const BASE5: Rgba = rgb(0x5b6268);
const BASE7: Rgba = rgb(0x9ca0a4);
const FG: Rgba = rgb(0xbbc2cf);
/// `region`: `bg-alt`, 15% lighter.
const REGION: Rgba = rgb(0x42444a);

const RED: Rgba = rgb(0xff6c6b);
const ORANGE: Rgba = rgb(0xda8548);
const GREEN: Rgba = rgb(0x98be65);
const YELLOW: Rgba = rgb(0xecbe7b);
const BLUE: Rgba = rgb(0x51afef);
const MAGENTA: Rgba = rgb(0xc678dd);
const VIOLET: Rgba = rgb(0xa9a1e1);
const CYAN: Rgba = rgb(0x46d9ff);
/// `variables`: magenta, 40% lighter.
const VARIABLES: Rgba = rgb(0xdcaeea);
/// `font-lock-property-name-face`: keywords blended into the text.
const PROPERTIES: Rgba = mix(BLUE, 0.60, FG);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // A darker `base1`, on which comments stay closer to upstream
        well: mix(rgb(0x1c1f24), 0.75, BLACK),
        bg: BG,
        // `bg-alt`, which `solaire-mode` gives sidebars
        panel: rgb(0x21242b),
        panel2: mix(REGION, 0.30, BG),
        hover: mix(REGION, 0.55, BG),
        sel: mix(REGION, 0.85, BG),
        // `vertical-bar`
        border: rgb(0x191b20),
        edge: BASE4,
        edge_hover: BASE5,
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: mix(FG, 0.88, BG),
        muted: BASE7,
        // `doc-comments`
        faint: rgb(0x83898d),
    },
    accents: AccentSet {
        accent: BLUE,
        red: RED,
        green: GREEN,
        yellow: YELLOW,
        orange: ORANGE,
        purple: MAGENTA,
        cyan: CYAN,
        ask: VIOLET,
    },
    syntax: SyntaxScheme {
        keyword: BLUE,
        import: BLUE,
        return_: BLUE,
        declaration: BLUE,
        function_keyword: BLUE,
        operator: BLUE,
        punctuation: mix(BLUE, 0.25, FG),
        tag_punctuation: rgb(0x51afef),
        string: GREEN,
        escape: BLUE,
        regexp: GREEN,
        number: ORANGE,
        boolean: rgb(0xda8548),
        constant: VIOLET,
        ty: YELLOW,
        builtin_type: YELLOW,
        function: MAGENTA,
        builtin_function: MAGENTA,
        // `font-lock-preprocessor-face`
        macro_: BLUE,
        identifier: FG,
        variable: VARIABLES,
        builtin_variable: BLUE,
        parameter: VARIABLES,
        property: PROPERTIES,
        key: PROPERTIES,
        // `web-mode-html-tag-face` and `web-mode-html-attr-name-face`
        tag: CYAN,
        attribute: YELLOW,
        annotation: BLUE,
        comment: BASE5,
        heading: RED,
        list_marker: RED,
        inserted: GREEN,
        deleted: RED,
        // `vc-modified`
        changed: ORANGE,
        diff_range: VIOLET,
        invalid: RED,
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: BLUE,
        selection: REGION,
        // The `ansi-color` faces, with their bright colours 15% lighter. Colour 0
        // is the background there, so nothing in it would show: this is the
        // `base0` of the `vterm` faces.
        ansi: ansi([
            0x1b2229, 0xff6c6b, 0x98be65, 0xecbe7b, 0x51afef, 0xc678dd, 0x46d9ff, 0xbbc2cf,
            0x73797e, 0xff8281, 0xa7c77c, 0xeec78e, 0x6bbbf1, 0xce8ce2, 0x61deff, 0xdfdfdf,
        ]),
    },
};

/// Doom One (dark).
pub static DOOM_ONE: ColorScheme = build_preset(ThemeId::DoomOne, &PALETTE);
