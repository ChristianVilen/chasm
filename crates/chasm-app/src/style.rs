//! The shell's colors and fonts, from the HTML prototype's dark palette.

use gpui::{Rgba, rgb};

pub fn bg() -> Rgba {
    rgb(0x131417)
}
pub fn panel() -> Rgba {
    rgb(0x191a1e)
}
pub fn panel2() -> Rgba {
    rgb(0x202227)
}
pub fn hover() -> Rgba {
    rgb(0x25272d)
}
pub fn sel() -> Rgba {
    rgb(0x2b2e36)
}
pub fn border() -> Rgba {
    rgb(0x2b2d33)
}
pub fn edge() -> Rgba {
    rgb(0x3a3d46)
}
pub fn text() -> Rgba {
    rgb(0xd9dbe0)
}
pub fn text2() -> Rgba {
    rgb(0xb4b7bf)
}
pub fn muted() -> Rgba {
    rgb(0x8d919b)
}
pub fn faint() -> Rgba {
    rgb(0x666a74)
}
pub fn run() -> Rgba {
    rgb(0x6fcf97)
}
pub fn wait() -> Rgba {
    rgb(0xf2b155)
}
pub fn fail() -> Rgba {
    rgb(0xef6b73)
}

pub const MONO: &str = "Menlo";

pub fn strong() -> Rgba {
    rgb(0xeceef2)
}
pub fn soft() -> Rgba {
    rgb(0xb6bac3)
}
/// Behind tool output and code inside a card.
pub fn well() -> Rgba {
    rgb(0x0f1013)
}
pub fn accent() -> Rgba {
    rgb(0x7aa2f7)
}

/// `color` at `alpha` (0 to 1).
pub fn alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// Markdown in the chat: the prototype's 13.5 px body on its dark
/// palette. Without `syntax`, code stays uncolored, as a block that is
/// still streaming does.
pub fn chat_markup(syntax: bool) -> chasm_markup_view::MarkupStyle {
    let mut s = chasm_markup_view::MarkupStyle::github(true).zoomed(13.5 / 14.);
    s.background = bg().into();
    s.line_height = 1.62;
    s.heading_scale = [1.2, 1.15, 1., 1., 0.93, 0.9];
    s.heading_rule_max_level = 0;
    s.heading_line_height = 1.35;
    s.block_gap = gpui::px(12.);
    s.text_gap = gpui::px(9.);
    s.heading_gap = gpui::px(18.);
    s.tight_item_gap = gpui::px(4.);
    s.list_indent = gpui::px(21.);
    s.text_color = text().into();
    s.muted_color = muted().into();
    s.link_color = accent().into();
    s.border_color = border().into();
    s.heading_rule_color = border().into();
    s.inline_code.chip.background = panel2().into();
    s.inline_code.chip.radius = gpui::px(4.);
    s.inline_code.color = Some(strong().into());
    s.code_background = panel().into();
    s.code_border = Some(border().into());
    s.code_padding = gpui::px(12.);
    s.code_text_size = gpui::px(12.);
    s.code_line_height = 1.55;
    s.radius = gpui::px(8.);
    s.quote_bar_width = gpui::px(2.);
    s.quote_bar_color = edge().into();
    s.quote_text_color = muted().into();
    s.quote_padding = gpui::px(13.);
    s.table_stripe = panel().into();
    s.rule_color = border().into();
    if !syntax {
        s.syntax = None;
    }
    s
}

/// What waits on the user's answer to a question.
pub fn ask() -> Rgba {
    rgb(0xa3adff)
}
/// Claude's mark.
pub fn claude() -> Rgba {
    rgb(0xd97757)
}
