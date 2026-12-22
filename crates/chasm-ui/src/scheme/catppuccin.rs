//! Official Catppuccin palettes and their semantic mapping to [`ColorScheme`].
//!
//! Source palette colours and ANSI tables are taken verbatim from
//! `catppuccin/palette` `palette.json` (MIT License, Copyright (c) 2021
//! Catppuccin).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::presets::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, build_preset,
};
use super::{ColorScheme, SyntaxScheme, mix, rgb, rgb_bytes};

/// Raw upstream Catppuccin flavour swatches and 16-colour ANSI table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CatppuccinPalette {
    pub rosewater: Rgba,
    pub flamingo: Rgba,
    pub pink: Rgba,
    pub mauve: Rgba,
    pub red: Rgba,
    pub maroon: Rgba,
    pub peach: Rgba,
    pub yellow: Rgba,
    pub green: Rgba,
    pub teal: Rgba,
    pub sky: Rgba,
    pub sapphire: Rgba,
    pub blue: Rgba,
    pub lavender: Rgba,
    pub text: Rgba,
    pub subtext1: Rgba,
    pub subtext0: Rgba,
    pub overlay2: Rgba,
    pub overlay1: Rgba,
    pub overlay0: Rgba,
    pub surface2: Rgba,
    pub surface1: Rgba,
    pub surface0: Rgba,
    pub base: Rgba,
    pub mantle: Rgba,
    pub crust: Rgba,
    /// ANSI normal 0..8 followed by ANSI bright 8..16 in code order.
    pub ansi: [[u8; 3]; 16],
}

pub(crate) const LATTE_PALETTE: CatppuccinPalette = CatppuccinPalette {
    rosewater: rgb(0xdc8a78),
    flamingo: rgb(0xdd7878),
    pink: rgb(0xea76cb),
    mauve: rgb(0x8839ef),
    red: rgb(0xd20f39),
    maroon: rgb(0xe64553),
    peach: rgb(0xfe640b),
    yellow: rgb(0xdf8e1d),
    green: rgb(0x40a02b),
    teal: rgb(0x179299),
    sky: rgb(0x04a5e5),
    sapphire: rgb(0x209fb5),
    blue: rgb(0x1e66f5),
    lavender: rgb(0x7287fd),
    text: rgb(0x4c4f69),
    subtext1: rgb(0x5c5f77),
    subtext0: rgb(0x6c6f85),
    overlay2: rgb(0x7c7f93),
    overlay1: rgb(0x8c8fa1),
    overlay0: rgb(0x9ca0b0),
    surface2: rgb(0xacb0be),
    surface1: rgb(0xbcc0cc),
    surface0: rgb(0xccd0da),
    base: rgb(0xeff1f5),
    mantle: rgb(0xe6e9ef),
    crust: rgb(0xdce0e8),
    ansi: [
        rgb_bytes(0x5c5f77),
        rgb_bytes(0xd20f39),
        rgb_bytes(0x40a02b),
        rgb_bytes(0xdf8e1d),
        rgb_bytes(0x1e66f5),
        rgb_bytes(0xea76cb),
        rgb_bytes(0x179299),
        rgb_bytes(0xacb0be),
        rgb_bytes(0x6c6f85),
        rgb_bytes(0xde293e),
        rgb_bytes(0x49af3d),
        rgb_bytes(0xeea02d),
        rgb_bytes(0x456eff),
        rgb_bytes(0xfe85d8),
        rgb_bytes(0x2d9fa8),
        rgb_bytes(0xbcc0cc),
    ],
};

pub(crate) const FRAPPE_PALETTE: CatppuccinPalette = CatppuccinPalette {
    rosewater: rgb(0xf2d5cf),
    flamingo: rgb(0xeebebe),
    pink: rgb(0xf4b8e4),
    mauve: rgb(0xca9ee6),
    red: rgb(0xe78284),
    maroon: rgb(0xea999c),
    peach: rgb(0xef9f76),
    yellow: rgb(0xe5c890),
    green: rgb(0xa6d189),
    teal: rgb(0x81c8be),
    sky: rgb(0x99d1db),
    sapphire: rgb(0x85c1dc),
    blue: rgb(0x8caaee),
    lavender: rgb(0xbabbf1),
    text: rgb(0xc6d0f5),
    subtext1: rgb(0xb5bfe2),
    subtext0: rgb(0xa5adce),
    overlay2: rgb(0x949cbb),
    overlay1: rgb(0x838ba7),
    overlay0: rgb(0x737994),
    surface2: rgb(0x626880),
    surface1: rgb(0x51576d),
    surface0: rgb(0x414559),
    base: rgb(0x303446),
    mantle: rgb(0x292c3c),
    crust: rgb(0x232634),
    ansi: [
        rgb_bytes(0x51576d),
        rgb_bytes(0xe78284),
        rgb_bytes(0xa6d189),
        rgb_bytes(0xe5c890),
        rgb_bytes(0x8caaee),
        rgb_bytes(0xf4b8e4),
        rgb_bytes(0x81c8be),
        rgb_bytes(0xa5adce),
        rgb_bytes(0x626880),
        rgb_bytes(0xe67172),
        rgb_bytes(0x8ec772),
        rgb_bytes(0xd9ba73),
        rgb_bytes(0x7b9ef0),
        rgb_bytes(0xf2a4db),
        rgb_bytes(0x5abfb5),
        rgb_bytes(0xb5bfe2),
    ],
};

pub(crate) const MACCHIATO_PALETTE: CatppuccinPalette = CatppuccinPalette {
    rosewater: rgb(0xf4dbd6),
    flamingo: rgb(0xf0c6c6),
    pink: rgb(0xf5bde6),
    mauve: rgb(0xc6a0f6),
    red: rgb(0xed8796),
    maroon: rgb(0xee99a0),
    peach: rgb(0xf5a97f),
    yellow: rgb(0xeed49f),
    green: rgb(0xa6da95),
    teal: rgb(0x8bd5ca),
    sky: rgb(0x91d7e3),
    sapphire: rgb(0x7dc4e4),
    blue: rgb(0x8aadf4),
    lavender: rgb(0xb7bdf8),
    text: rgb(0xcad3f5),
    subtext1: rgb(0xb8c0e0),
    subtext0: rgb(0xa5adcb),
    overlay2: rgb(0x939ab7),
    overlay1: rgb(0x8087a2),
    overlay0: rgb(0x6e738d),
    surface2: rgb(0x5b6078),
    surface1: rgb(0x494d64),
    surface0: rgb(0x363a4f),
    base: rgb(0x24273a),
    mantle: rgb(0x1e2030),
    crust: rgb(0x181926),
    ansi: [
        rgb_bytes(0x494d64),
        rgb_bytes(0xed8796),
        rgb_bytes(0xa6da95),
        rgb_bytes(0xeed49f),
        rgb_bytes(0x8aadf4),
        rgb_bytes(0xf5bde6),
        rgb_bytes(0x8bd5ca),
        rgb_bytes(0xa5adcb),
        rgb_bytes(0x5b6078),
        rgb_bytes(0xec7486),
        rgb_bytes(0x8ccf7f),
        rgb_bytes(0xe1c682),
        rgb_bytes(0x78a1f6),
        rgb_bytes(0xf2a9dd),
        rgb_bytes(0x63cbc0),
        rgb_bytes(0xb8c0e0),
    ],
};

pub(crate) const MOCHA_PALETTE: CatppuccinPalette = CatppuccinPalette {
    rosewater: rgb(0xf5e0dc),
    flamingo: rgb(0xf2cdcd),
    pink: rgb(0xf5c2e7),
    mauve: rgb(0xcba6f7),
    red: rgb(0xf38ba8),
    maroon: rgb(0xeba0ac),
    peach: rgb(0xfab387),
    yellow: rgb(0xf9e2af),
    green: rgb(0xa6e3a1),
    teal: rgb(0x94e2d5),
    sky: rgb(0x89dceb),
    sapphire: rgb(0x74c7ec),
    blue: rgb(0x89b4fa),
    lavender: rgb(0xb4befe),
    text: rgb(0xcdd6f4),
    subtext1: rgb(0xbac2de),
    subtext0: rgb(0xa6adc8),
    overlay2: rgb(0x9399b2),
    overlay1: rgb(0x7f849c),
    overlay0: rgb(0x6c7086),
    surface2: rgb(0x585b70),
    surface1: rgb(0x45475a),
    surface0: rgb(0x313244),
    base: rgb(0x1e1e2e),
    mantle: rgb(0x181825),
    crust: rgb(0x11111b),
    ansi: [
        rgb_bytes(0x45475a),
        rgb_bytes(0xf38ba8),
        rgb_bytes(0xa6e3a1),
        rgb_bytes(0xf9e2af),
        rgb_bytes(0x89b4fa),
        rgb_bytes(0xf5c2e7),
        rgb_bytes(0x94e2d5),
        rgb_bytes(0xa6adc8),
        rgb_bytes(0x585b70),
        rgb_bytes(0xf37799),
        rgb_bytes(0x89d88b),
        rgb_bytes(0xebd391),
        rgb_bytes(0x74a8fc),
        rgb_bytes(0xf2aede),
        rgb_bytes(0x6bd7ca),
        rgb_bytes(0xbac2de),
    ],
};

const fn build(id: ThemeId, p: &CatppuccinPalette) -> ColorScheme {
    let is_dark = id.is_dark();
    // Frappé's surfaces are the closest to its text, which would lose contrast
    // on a full `surface1`.
    let (hover, sel) = match id {
        ThemeId::CatppuccinFrappe => (0.72, 0.36),
        _ => (0.50, 0.),
    };
    let surfaces = if is_dark {
        SurfaceRamp {
            well: p.crust,
            bg: p.base,
            panel: p.mantle,
            panel2: p.surface0,
            hover: mix(p.surface0, hover, p.surface1),
            sel: mix(p.surface0, sel, p.surface1),
            border: mix(p.surface0, 0.80, p.surface1),
            edge: p.surface1,
            edge_hover: p.surface2,
        }
    } else {
        SurfaceRamp {
            // Code and diffs sit on the wells. Latte's hues are made for
            // `base`, and on `crust` would need darkening until they lose
            // their character, so the wells are lighter than `base`.
            well: mix(WHITE, 0.60, p.base),
            bg: p.base,
            panel: p.mantle,
            panel2: WHITE,
            // `surface0` itself, upstream's selection, is too dark for
            // `subtext1` to be read on.
            hover: mix(p.mantle, 0.60, p.surface0),
            sel: mix(p.mantle, 0.25, p.surface0),
            border: mix(p.surface0, 0.60, p.surface1),
            edge: p.surface2,
            edge_hover: p.overlay0,
        }
    };
    build_preset(
        id,
        &PresetPalette {
            surfaces,
            text: TextRamp {
                text: p.text,
                strong: mix(p.text, 0.80, if is_dark { WHITE } else { BLACK }),
                text2: p.subtext1,
                // Latte's `overlay2` is darkened almost to `subtext0` to be
                // readable, so its muted text starts darker.
                muted: if is_dark {
                    p.subtext0
                } else {
                    mix(p.subtext1, 0.40, p.subtext0)
                },
                faint: p.overlay2,
            },
            accents: AccentSet {
                accent: p.blue,
                red: p.red,
                green: p.green,
                yellow: p.yellow,
                orange: p.peach,
                purple: p.mauve,
                cyan: p.teal,
                ask: p.lavender,
            },
            syntax: SyntaxScheme {
                keyword: p.mauve,
                import: p.mauve,
                return_: p.mauve,
                declaration: p.mauve,
                function_keyword: p.mauve,
                operator: p.teal,
                punctuation: p.overlay2,
                tag_punctuation: p.teal,
                string: p.green,
                escape: p.pink,
                regexp: p.pink,
                number: p.peach,
                boolean: p.peach,
                constant: p.peach,
                ty: p.yellow,
                builtin_type: p.mauve,
                function: p.blue,
                builtin_function: p.peach,
                macro_: p.blue,
                identifier: p.text,
                variable: p.text,
                builtin_variable: p.red,
                parameter: p.maroon,
                property: p.lavender,
                key: p.blue,
                tag: p.blue,
                attribute: p.yellow,
                annotation: p.peach,
                comment: p.overlay2,
                heading: p.red,
                list_marker: p.teal,
                inserted: p.green,
                deleted: p.red,
                changed: p.peach,
                diff_range: p.mauve,
                invalid: p.red,
            },
            terminal: TerminalSpec {
                // The background of the official terminal ports.
                background: p.base,
                foreground: p.text,
                cursor: p.rosewater,
                selection: if is_dark {
                    p.surface1
                } else {
                    mix(p.blue, 0.22, p.base)
                },
                ansi: p.ansi,
            },
        },
    )
}

/// Catppuccin Latte (light).
pub static LATTE: ColorScheme = build(ThemeId::CatppuccinLatte, &LATTE_PALETTE);

/// Catppuccin Frappé (dark).
pub static FRAPPE: ColorScheme = build(ThemeId::CatppuccinFrappe, &FRAPPE_PALETTE);

/// Catppuccin Macchiato (dark).
pub static MACCHIATO: ColorScheme = build(ThemeId::CatppuccinMacchiato, &MACCHIATO_PALETTE);

/// Catppuccin Mocha (dark).
pub static MOCHA: ColorScheme = build(ThemeId::CatppuccinMocha, &MOCHA_PALETTE);
