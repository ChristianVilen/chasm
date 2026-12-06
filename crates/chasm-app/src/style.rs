//! The shell's styles: `chasm-ui`'s design tokens, and the chat's markdown
//! style built from them.

pub use chasm_ui::tokens::color::*;
pub use chasm_ui::tokens::font::{mono, tabular};
pub use chasm_ui::tokens::{
    border, column, design_px, height, icon, motion, r, radius, space, text as size,
};

/// Markdown in the chat: the prototype's 13.5 px body on its dark
/// palette, scaled by the text `zoom`. Without `syntax`, code stays
/// uncolored, as a block that is still streaming does.
pub fn chat_markup(syntax: bool, zoom: f32) -> chasm_markup_view::MarkupStyle {
    let mut s = chasm_markup_view::MarkupStyle::github(true).zoomed(13.5 / 14.);
    s.background = bg().into();
    s.line_height = size::BODY_LINE_HEIGHT;
    s.heading_scale = [1.2, 1.15, 1., 1., 0.93, 0.9];
    s.heading_rule_max_level = 0;
    s.heading_line_height = 1.35;
    s.block_gap = design_px(space::S12);
    s.text_gap = design_px(space::S9);
    s.heading_gap = gpui::px(18.);
    s.heading_color = Some(strong().into());
    s.strong_color = Some(strong().into());
    s.tight_item_gap = design_px(space::S4);
    // `padding-left: 21px` on the list and 2px on each item; the marker
    // sits in the space before, in the faint 12.5 px marker's size.
    s.list_indent = gpui::px(23.);
    s.bullet.size = gpui::px(4.5);
    s.bullet.left = gpui::px(9.);
    s.bullet.top = gpui::px(9.);
    s.marker_color = Some(faint().into());
    s.text_color = text().into();
    s.muted_color = muted().into();
    s.link_color = accent().into();
    s.border_color = border().into();
    s.heading_rule_color = border().into();
    s.inline_code.chip.background = panel2().into();
    s.inline_code.chip.radius = radius::R4;
    s.inline_code.color = Some(strong().into());
    s.code_background = panel().into();
    s.code_border = Some(border().into());
    s.code_inset = Some((design_px(space::S10), design_px(space::S14), gpui::px(11.)));
    s.code_header = Some(chasm_markup_view::CodeHeader {
        height: design_px(height::H26),
        padding_x: design_px(space::S14),
        text_size: design_px(size::S10_5),
        color: faint().into(),
    });
    s.code_text_size = design_px(size::S12);
    s.code_line_height = 1.55;
    s.radius = radius::R8;
    s.quote_bar_width = border::RULE;
    s.quote_bar_color = edge().into();
    s.quote_text_color = muted().into();
    s.quote_padding = gpui::px(13.);
    s.table_stripe = panel().into();
    s.rule_color = border().into();
    match &mut s.syntax {
        Some(colors) if syntax => {
            colors.keyword = syntax::keyword().into();
            colors.string = syntax::string().into();
            colors.constant = syntax::number().into();
            colors.variable = syntax::ty().into();
            colors.ty = syntax::ty().into();
            colors.tag = syntax::ty().into();
            colors.entity = syntax::function().into();
            colors.comment = faint().into();
            colors.italic_comments = true;
        }
        _ => s.syntax = None,
    }
    s.zoomed(zoom)
}
