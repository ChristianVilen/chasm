//! Official Catppuccin palettes and their semantic mapping to [`ColorScheme`].
//!
//! Source palette colours and ANSI tables are taken verbatim from
//! `catppuccin/palette` `palette.json` (MIT License, Copyright (c) 2021
//! Catppuccin).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::contrast::{composite_over, ensure_contrast_on_all};
use super::{
    ColorScheme, HighlightScheme, MarkupScheme, SyntaxScheme, TerminalScheme, alpha, mix, rgb,
    rgb_bytes, rgba, rgba_to_bytes,
};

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

const BLACK: Rgba = rgb(0x000000);
const WHITE: Rgba = rgb(0xffffff);

const fn build_dark(id: ThemeId, p: &CatppuccinPalette) -> ColorScheme {
    let strong = mix(p.text, 0.80, WHITE);
    let hover = mix(p.surface0, 0.78, p.surface1);
    let sel = mix(p.surface0, 0.55, p.surface1);
    let border = mix(p.surface0, 0.55, p.surface1);

    ColorScheme {
        id,
        is_dark: true,

        bg: p.base,
        panel: p.mantle,
        panel_low: mix(p.base, 0.45, p.mantle),
        panel2: p.surface0,
        hover,
        sel,
        border,
        edge: p.surface1,
        edge_hover: p.surface2,
        ring: alpha(p.blue, 0.22),
        stripe: p.surface1,
        well: p.crust,

        text: p.text,
        text2: p.subtext1,
        image_canvas: WHITE,
        strong,
        soft: p.subtext1,
        muted: p.subtext0,
        faint: p.overlay2,

        run: p.green,
        wait: p.yellow,
        fail: p.red,
        hot: p.peach,
        merged: p.mauve,
        draft: p.subtext0,
        done: p.teal,
        accent: p.blue,
        on_accent: p.crust,
        ask: p.lavender,
        claude: p.peach,

        diff_added: mix(p.green, 0.72, p.text),
        diff_removed: mix(p.red, 0.72, p.text),

        wash: rgba(0xffffff12),
        wash_dark: rgba(0x00000024),
        popup_scrim: alpha(p.crust, 0.42),
        modal_scrim: alpha(p.crust, 0.62),
        lightbox_scrim: alpha(p.crust, 0.86),
        shadow: alpha(BLACK, 0.45),
        scroll_edge: alpha(BLACK, 0.38),
        modal_ring: alpha(BLACK, 0.50),
        modal_shadow: alpha(BLACK, 0.55),
        popup_ring: alpha(BLACK, 0.45),
        popup_shadow: alpha(BLACK, 0.50),
        float_shadow: alpha(BLACK, 0.45),
        quote_shadow: alpha(BLACK, 0.40),
        annotate_veil: p.crust,

        highlights: HighlightScheme {
            // Deepen pastel accents toward `crust` before applying highlight
            // alpha so selections and active find matches stay distinct without
            // washing out light `text` on `bg` or `panel2`.
            selection: alpha(mix(p.blue, 0.55, p.crust), 0.42),
            inactive_selection: sel,
            found: alpha(mix(p.yellow, 0.46, p.crust), 0.34),
            found_current: alpha(mix(p.peach, 0.48, p.crust), 0.44),
            find_bar_found: alpha(mix(p.yellow, 0.48, p.crust), 0.38),
            find_bar_current: alpha(mix(p.peach, 0.50, p.crust), 0.48),
        },

        syntax: SyntaxScheme {
            keyword: p.mauve,
            string: p.green,
            number: p.peach,
            ty: p.yellow,
            function: p.blue,
            comment: p.overlay2,
            variable: p.flamingo,
            tag: p.blue,
            heading: p.blue,
            list_marker: p.teal,
            inserted: p.green,
            deleted: p.red,
            changed: p.yellow,
            diff_range: p.mauve,
            invalid: p.red,
        },

        markup: MarkupScheme {
            checkbox_checked: p.blue,
            checkbox_check: p.crust,
            checkbox_unchecked_bg: p.surface0,
            checkbox_unchecked_border: p.overlay2,
            alert_note: p.blue,
            alert_tip: p.green,
            alert_important: p.mauve,
            alert_warning: p.yellow,
            alert_caution: p.red,
        },

        terminal: TerminalScheme {
            foreground: rgba_to_bytes(p.text),
            // Dark flavours use `crust` to match recessed `well` surfaces
            // seamlessly; Latte uses `base` below for official ANSI calibration.
            background: rgba_to_bytes(p.crust),
            bright_foreground: rgba_to_bytes(strong),
            cursor: rgba_to_bytes(p.rosewater),
            cursor_text: rgba_to_bytes(p.crust),
            hollow_cursor: rgba_to_bytes(p.overlay2),
            selection: rgba_to_bytes(p.surface1),
            ansi: p.ansi,
            dim_toward_bg: true,
        },
    }
}

const fn build_latte(p: &CatppuccinPalette) -> ColorScheme {
    // Elevated floating surfaces (menus, popovers, prompt bubbles) step
    // lighter than `base` so light-mode cards stay crisp and text contrast
    // stays high.
    let panel2 = mix(WHITE, 0.72, p.base);
    let hover = mix(p.mantle, 0.78, p.surface0);
    let sel = mix(p.mantle, 0.46, p.surface0);
    let strong = mix(p.text, 0.78, BLACK);

    // Light-mode status and syntax hues darkened toward black (preserving
    // Catppuccin hue/saturation) where the raw Latte pastel swatch falls below
    // readable contrast on `base`, `mantle`, `crust` (`well`), or diff washes.
    let blue_fg = mix(p.blue, 0.88, BLACK);
    let run = ensure_contrast_on_all(
        mix(p.green, 0.70, BLACK),
        &[p.base, p.mantle, p.crust],
        BLACK,
        4.5,
    );
    let fail = ensure_contrast_on_all(p.red, &[p.base, p.mantle, p.crust], BLACK, 4.5);
    let wait = mix(p.yellow, 0.65, BLACK);
    let hot = mix(p.peach, 0.70, BLACK);
    let done = mix(p.teal, 0.75, BLACK);
    let ask = mix(p.lavender, 0.66, BLACK);
    let claude = mix(p.peach, 0.72, BLACK);
    let diff_add_bg = composite_over(alpha(run, 0.13), p.crust);
    let diff_rem_bg = composite_over(alpha(fail, 0.12), p.crust);
    let diff_added = ensure_contrast_on_all(
        mix(p.green, 0.68, BLACK),
        &[p.base, p.crust, diff_add_bg],
        BLACK,
        4.5,
    );
    let diff_removed = ensure_contrast_on_all(fail, &[p.base, p.crust, diff_rem_bg], BLACK, 4.5);

    let syntax_surfaces = [p.mantle, p.crust, diff_add_bg, diff_rem_bg];
    let syn_keyword =
        ensure_contrast_on_all(mix(p.mauve, 0.95, BLACK), &syntax_surfaces, BLACK, 4.5);
    let syn_string = ensure_contrast_on_all(run, &syntax_surfaces, BLACK, 4.5);
    let syn_number = ensure_contrast_on_all(hot, &syntax_surfaces, BLACK, 4.5);
    let syn_ty = ensure_contrast_on_all(wait, &syntax_surfaces, BLACK, 4.5);
    let syn_blue = ensure_contrast_on_all(blue_fg, &syntax_surfaces, BLACK, 4.5);
    let syn_variable =
        ensure_contrast_on_all(mix(p.maroon, 0.76, BLACK), &syntax_surfaces, BLACK, 4.5);
    let syn_list_marker = ensure_contrast_on_all(done, &syntax_surfaces, BLACK, 4.5);
    let syn_red = ensure_contrast_on_all(mix(p.red, 0.95, BLACK), &syntax_surfaces, BLACK, 4.5);

    let text2 = ensure_contrast_on_all(
        p.subtext1,
        &[
            p.base,
            p.mantle,
            hover,
            sel,
            p.crust,
            diff_add_bg,
            diff_rem_bg,
        ],
        p.text,
        4.5,
    );
    let muted = ensure_contrast_on_all(
        mix(p.subtext1, 0.40, p.subtext0),
        &[p.base, p.crust],
        p.text,
        4.35,
    );
    let faint = ensure_contrast_on_all(p.subtext0, &[p.base, p.crust], p.text, 4.0);
    let comment = ensure_contrast_on_all(p.subtext0, &syntax_surfaces, p.text, 4.0);

    // Dark warm cursor so block cursor and `cursor_text` (`base`) both stay
    // legible on Latte's light terminal background.
    let cursor = mix(p.rosewater, 0.30, p.text);

    ColorScheme {
        id: ThemeId::CatppuccinLatte,
        is_dark: false,

        bg: p.base,
        panel: p.mantle,
        panel_low: mix(p.base, 0.45, p.mantle),
        panel2,
        hover,
        sel,
        border: p.surface1,
        edge: p.surface2,
        edge_hover: p.overlay0,
        ring: alpha(p.blue, 0.28),
        stripe: p.surface1,
        well: p.crust,

        text: p.text,
        text2,
        image_canvas: WHITE,
        strong,
        soft: text2,
        muted,
        faint,

        run,
        wait,
        fail,
        hot,
        merged: p.mauve,
        draft: muted,
        done,
        accent: p.blue,
        on_accent: WHITE,
        ask,
        claude,

        diff_added,
        diff_removed,

        wash: alpha(p.text, 0.08),
        wash_dark: rgba(0x00000024),
        popup_scrim: alpha(p.text, 0.16),
        modal_scrim: alpha(p.text, 0.28),
        lightbox_scrim: rgba(0x11111bd4),
        shadow: alpha(p.text, 0.16),
        scroll_edge: alpha(p.text, 0.14),
        modal_ring: alpha(p.text, 0.14),
        modal_shadow: alpha(p.text, 0.20),
        popup_ring: alpha(p.text, 0.12),
        popup_shadow: alpha(p.text, 0.16),
        float_shadow: alpha(p.text, 0.14),
        quote_shadow: alpha(p.text, 0.12),
        annotate_veil: rgb(0x11111b),

        highlights: HighlightScheme {
            selection: alpha(p.blue, 0.22),
            inactive_selection: sel,
            found: alpha(p.yellow, 0.22),
            found_current: alpha(p.yellow, 0.44),
            find_bar_found: alpha(p.yellow, 0.24),
            find_bar_current: alpha(p.yellow, 0.48),
        },

        syntax: SyntaxScheme {
            keyword: syn_keyword,
            string: syn_string,
            number: syn_number,
            ty: syn_ty,
            function: syn_blue,
            comment,
            variable: syn_variable,
            tag: syn_blue,
            heading: syn_blue,
            list_marker: syn_list_marker,
            inserted: syn_string,
            deleted: syn_red,
            changed: syn_ty,
            diff_range: syn_keyword,
            invalid: syn_red,
        },

        markup: MarkupScheme {
            checkbox_checked: p.blue,
            checkbox_check: WHITE,
            checkbox_unchecked_bg: WHITE,
            checkbox_unchecked_border: p.subtext0,
            alert_note: blue_fg,
            alert_tip: run,
            alert_important: p.mauve,
            alert_warning: wait,
            alert_caution: p.red,
        },

        terminal: TerminalScheme {
            foreground: rgba_to_bytes(p.text),
            // Latte uses `base` (matching official Catppuccin Latte terminals)
            // so the verbatim upstream ANSI palette keeps maximum legibility.
            background: rgba_to_bytes(p.base),
            bright_foreground: rgba_to_bytes(strong),
            cursor: rgba_to_bytes(cursor),
            cursor_text: rgba_to_bytes(p.base),
            hollow_cursor: rgba_to_bytes(p.subtext0),
            selection: rgba_to_bytes(mix(p.blue, 0.22, p.base)),
            ansi: p.ansi,
            dim_toward_bg: true,
        },
    }
}

/// Catppuccin Latte (light).
pub static LATTE: ColorScheme = build_latte(&LATTE_PALETTE);

/// Catppuccin Frappé (dark).
pub static FRAPPE: ColorScheme = build_dark(ThemeId::CatppuccinFrappe, &FRAPPE_PALETTE);

/// Catppuccin Macchiato (dark).
pub static MACCHIATO: ColorScheme = build_dark(ThemeId::CatppuccinMacchiato, &MACCHIATO_PALETTE);

/// Catppuccin Mocha (dark).
pub static MOCHA: ColorScheme = build_dark(ThemeId::CatppuccinMocha, &MOCHA_PALETTE);
