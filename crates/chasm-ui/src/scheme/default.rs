//! chasm's built-in dark colour scheme (`default`).

use chasm_config::ThemeId;

use super::{
    ColorScheme, HighlightScheme, MarkupScheme, SyntaxScheme, TerminalScheme, alpha, rgb,
    rgb_bytes, rgba,
};

const BLACK: gpui::Rgba = rgb(0x000000);
const ACCENT: gpui::Rgba = rgb(0x7aa2f7);
const WAIT: gpui::Rgba = rgb(0xf2b155);
const SEL: gpui::Rgba = rgb(0x2b2e36);
const MUTED: gpui::Rgba = rgb(0x8d919b);
const FAINT: gpui::Rgba = rgb(0x767a84);
const WELL: gpui::Rgba = rgb(0x0f1013);
const TY: gpui::Rgba = rgb(0x7fcdd8);

/// chasm's built-in dark theme.
pub static DEFAULT: ColorScheme = ColorScheme {
    id: ThemeId::Default,
    is_dark: true,

    bg: rgb(0x131417),
    panel: rgb(0x191a1e),
    panel_low: rgb(0x16171b),
    panel2: rgb(0x202227),
    hover: rgb(0x25272d),
    sel: SEL,
    border: rgb(0x2b2d33),
    edge: rgb(0x3a3d46),
    edge_hover: rgb(0x484c57),
    ring: alpha(ACCENT, 0.22),
    stripe: rgb(0x3a3d45),
    well: WELL,

    text: rgb(0xd9dbe0),
    text2: rgb(0xb4b7bf),
    image_canvas: rgb(0xffffff),
    strong: rgb(0xeceef2),
    soft: rgb(0xb6bac3),
    muted: MUTED,
    faint: FAINT,

    run: rgb(0x6fcf97),
    wait: WAIT,
    fail: rgb(0xef6b73),
    hot: rgb(0xff8a5c),
    merged: rgb(0xb48ef0),
    draft: MUTED,
    done: rgb(0xb5d86b),
    accent: ACCENT,
    on_accent: rgb(0x0e1014),
    ask: rgb(0xa3adff),
    claude: rgb(0xd97757),

    diff_added: rgb(0xa8e0bf),
    diff_removed: rgb(0xf0a3a8),

    wash: rgba(0xffffff12),
    wash_dark: rgba(0x00000021),
    popup_scrim: rgba(0x00000052),
    modal_scrim: rgba(0x05060894),
    lightbox_scrim: rgba(0x050608d9),
    shadow: rgba(0x00000080),
    scroll_edge: rgba(0x00000066),
    modal_ring: alpha(BLACK, 0.55),
    modal_shadow: alpha(BLACK, 0.60),
    popup_ring: alpha(BLACK, 0.50),
    popup_shadow: alpha(BLACK, 0.55),
    float_shadow: alpha(BLACK, 0.50),
    quote_shadow: alpha(BLACK, 0.45),
    annotate_veil: WELL,

    highlights: HighlightScheme {
        selection: alpha(ACCENT, 0.35),
        inactive_selection: SEL,
        found: alpha(WAIT, 0.25),
        found_current: alpha(WAIT, 0.6),
        find_bar_found: alpha(WAIT, 0.3),
        find_bar_current: alpha(WAIT, 0.75),
    },

    syntax: SyntaxScheme {
        keyword: rgb(0xc3a1f2),
        string: rgb(0xa8d48e),
        number: rgb(0xf0a774),
        ty: TY,
        function: rgb(0x8fb1f9),
        comment: FAINT,
        variable: TY,
        tag: TY,
        heading: rgb(0x1f6feb),
        list_marker: rgb(0xf2cc60),
        inserted: rgb(0xaff5b4),
        deleted: rgb(0xffdcd7),
        changed: rgb(0xffdfb6),
        diff_range: rgb(0xd2a8ff),
        invalid: rgb(0xf85149),
    },

    markup: MarkupScheme {
        checkbox_checked: rgb(0x4493f8),
        checkbox_check: rgb(0xffffff),
        checkbox_unchecked_bg: rgb(0x3b3b3b),
        checkbox_unchecked_border: rgb(0x858585),
        alert_note: rgb(0x4493f8),
        alert_tip: rgb(0x3fb950),
        alert_important: rgb(0xab7df8),
        alert_warning: rgb(0xd29922),
        alert_caution: rgb(0xf85149),
    },

    terminal: TerminalScheme {
        foreground: rgb_bytes(0xb4b7bf),
        background: rgb_bytes(0x0f1013),
        bright_foreground: rgb_bytes(0xeceef2),
        cursor: rgb_bytes(0xd9dbe0),
        cursor_text: rgb_bytes(0x0f1013),
        hollow_cursor: rgb_bytes(0x8d919b),
        selection: rgb_bytes(0x264f78),
        ansi: [
            rgb_bytes(0x000000),
            rgb_bytes(0xcd3131),
            rgb_bytes(0x0dbc79),
            rgb_bytes(0xe5e510),
            rgb_bytes(0x2472c8),
            rgb_bytes(0xbc3fbc),
            rgb_bytes(0x11a8cd),
            rgb_bytes(0xe5e5e5),
            rgb_bytes(0x666666),
            rgb_bytes(0xf14c4c),
            rgb_bytes(0x23d18b),
            rgb_bytes(0xf5f543),
            rgb_bytes(0x3b8eea),
            rgb_bytes(0xd670d6),
            rgb_bytes(0x29b8db),
            rgb_bytes(0xffffff),
        ],
        dim_toward_bg: false,
    },
};
