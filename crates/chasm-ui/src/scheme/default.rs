//! chasm's built-in dark colour scheme (`default`).

use chasm_config::ThemeId;

use super::presets::ansi;
use super::{
    ChartScheme, ColorScheme, DIFF_ADDED_TINT, DIFF_REMOVED_TINT, HighlightScheme, MarkupScheme,
    SyntaxScheme, TerminalScheme, alpha, diff_mark, rgb, rgb_bytes, rgba,
};

const BLACK: gpui::Rgba = rgb(0x000000);
const ACCENT: gpui::Rgba = rgb(0x7aa2f7);
const WAIT: gpui::Rgba = rgb(0xf2b155);
const SEL: gpui::Rgba = rgb(0x2b2e36);
const MUTED: gpui::Rgba = rgb(0x8d919b);
const FAINT: gpui::Rgba = rgb(0x767a84);
const WELL: gpui::Rgba = rgb(0x0f1013);
const RUN: gpui::Rgba = rgb(0x6fcf97);
const FAIL: gpui::Rgba = rgb(0xef6b73);
const TEXT2: gpui::Rgba = rgb(0xb4b7bf);
const TY: gpui::Rgba = rgb(0x7fcdd8);

/// Bright enough for a diff's tinted rows as it is.
const SYNTAX: SyntaxScheme = SyntaxScheme {
    keyword: rgb(0xc3a1f2),
    import: rgb(0xc3a1f2),
    return_: rgb(0xc3a1f2),
    declaration: rgb(0xc3a1f2),
    function_keyword: rgb(0xc3a1f2),
    operator: rgb(0xa9b4d0),
    punctuation: MUTED,
    tag_punctuation: MUTED,
    string: rgb(0xa8d48e),
    escape: TY,
    regexp: TY,
    number: rgb(0xf0a774),
    boolean: rgb(0xf0a774),
    constant: rgb(0xf0a774),
    ty: TY,
    builtin_type: TY,
    function: rgb(0x8fb1f9),
    builtin_function: rgb(0x8fb1f9),
    macro_: rgb(0x8fb1f9),
    identifier: rgb(0xd9dbe0),
    variable: rgb(0xd9dbe0),
    builtin_variable: rgb(0xf08d9b),
    parameter: rgb(0xe6c99a),
    property: rgb(0xb9c7e8),
    key: rgb(0x8fb1f9),
    tag: rgb(0xf08d9b),
    attribute: rgb(0xe6c99a),
    annotation: rgb(0xe6c99a),
    comment: rgb(0x8a8e99),
    heading: rgb(0x8fb1f9),
    list_marker: rgb(0xf0a774),
    inserted: rgb(0xa8e0bf),
    deleted: rgb(0xf0a3a8),
    changed: rgb(0xe6c99a),
    diff_range: rgb(0xc3a1f2),
    invalid: rgb(0xef6b73),
};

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
    text2: TEXT2,
    image_canvas: rgb(0xffffff),
    strong: rgb(0xeceef2),
    soft: rgb(0xb6bac3),
    muted: MUTED,
    faint: FAINT,

    run: RUN,
    wait: WAIT,
    fail: FAIL,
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
    diff_added_mark: diff_mark(RUN, DIFF_ADDED_TINT, WELL, &SYNTAX, TEXT2, true),
    diff_removed_mark: diff_mark(FAIL, DIFF_REMOVED_TINT, WELL, &SYNTAX, TEXT2, true),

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

    chart: ChartScheme::DARK,

    highlights: HighlightScheme {
        selection: alpha(ACCENT, 0.35),
        inactive_selection: SEL,
        found: alpha(WAIT, 0.18),
        found_current: alpha(WAIT, 0.34),
        find_bar_found: alpha(WAIT, 0.18),
        find_bar_current: alpha(WAIT, 0.34),
    },

    syntax: SYNTAX,
    well_syntax: SYNTAX,

    markup: MarkupScheme {
        checkbox_checked: ACCENT,
        checkbox_check: rgb(0x0e1014),
        checkbox_unchecked_bg: rgb(0x3b3b3b),
        checkbox_unchecked_border: rgb(0x858585),
        alert_note: ACCENT,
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
        selection: rgb_bytes(0x2c3f66),
        ansi: ansi([
            0x3a3d46, 0xef6b73, 0x7fcf8f, 0xe9c06c, 0x7aa2f7, 0xc3a1f2, 0x7fcdd8, 0xb4b7bf,
            0x767a84, 0xff8f95, 0xa3e3ae, 0xf7d58f, 0x9dbbff, 0xd8bfff, 0xa5e4ec, 0xeceef2,
        ]),
        dim_toward_bg: false,
    },
};
