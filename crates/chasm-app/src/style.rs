//! The shell's styles: `chasm-ui`'s design tokens, and the chat's markdown
//! style built from them.

use gpui::Styled as _;

pub use chasm_ui::tokens::color::*;
pub use chasm_ui::tokens::font::{code_mono, mono};
pub use chasm_ui::tokens::ty::{self, Typed};
pub use chasm_ui::tokens::{border, column, design_px, height, icon, motion, r, radius, space};

/// A button's hover and pressed tints, applied together so a control
/// can't answer one without the other. Pressing moves the tint one step
/// past hover, with no motion.
pub trait Pressable: gpui::StatefulInteractiveElement + Sized {
    /// The `hover()` background while hovered, `press()` while held.
    fn tinted(self) -> Self {
        self.tinted_with(hover(), press())
    }

    /// [`tinted`](Self::tinted), with the text taking `color` on both.
    fn tinted_to(self, color: gpui::Rgba) -> Self {
        self.hover(move |s| s.bg(hover()).text_color(color))
            .active(move |s| s.bg(press()).text_color(color))
    }

    /// Explicit backgrounds for a control whose tint isn't the neutral
    /// one, such as an accent or danger wash.
    fn tinted_with(self, hovered: gpui::Rgba, pressed: gpui::Rgba) -> Self {
        self.hover(move |s| s.bg(hovered))
            .active(move |s| s.bg(pressed))
    }
}

impl<T: gpui::StatefulInteractiveElement + Sized> Pressable for T {}

/// Markdown in the chat: the body role's prose on the active colour
/// scheme, scaled by the text `zoom`. Without `syntax`, code stays
/// uncolored, as a block that is still streaming does.
pub fn chat_markup(syntax: bool, zoom: f32) -> chasm_markup_view::MarkupStyle {
    let body = ty::BODY;
    let mut s = chasm_markup_view::MarkupStyle::github(current().is_dark);
    s.explicit_link = Some(crate::chat::local_document_links(None, None));
    s.text_size = design_px(body.size);
    s.background = bg().into();
    s.line_height = body.line.0 / body.size.0;
    s.text_features = body.features();
    // h1 16 px and h2 15 px, no larger than the chat header's title; the
    // rest at the body's size, set apart from it by weight and colour, so
    // no heading reads smaller than its text.
    s.heading_scale = [16. / 14., 15. / 14., 1., 1., 1., 1.];
    s.heading_rule_max_level = 0;
    s.heading_line_height = 1.3;
    s.block_gap = design_px(space::S12);
    s.text_gap = design_px(space::S9);
    s.heading_gap = gpui::px(22.);
    s.heading_color = Some(strong().into());
    s.strong_color = Some(strong().into());
    s.tight_item_gap = design_px(space::S4);
    // `padding-left: 21px` on the list and 2px on each item; the faint
    // marker sits in the space before, centred on the first line.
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
        text_size: design_px(ty::MICRO.size),
        color: faint().into(),
    });
    s.code_copy = Some(chasm_markup_view::CodeCopy {
        icon: crate::icons::Icon::Copy.path().into(),
        wrap_icon: crate::icons::Icon::Wrap.path().into(),
        copied_icon: crate::icons::Icon::Check.path().into(),
        icon_size: design_px(icon::I12),
        height: design_px(height::H20),
        radius: radius::R5,
        inset: design_px(space::S8),
        color: faint().into(),
        hover_color: text().into(),
        hover_background: hover().into(),
        copied_color: run().into(),
        copied_for: std::time::Duration::from_millis(1000),
    });
    s.quote_copy = true;
    s.mono_features = chasm_ui::tokens::font::code();
    s.inline_code.scale = 0.9;
    s.code_text_size = design_px(ty::CODE.size);
    s.code_line_height = ty::CODE.line.0 / ty::CODE.size.0;
    s.radius = radius::R8;
    s.quote_bar_width = border::RULE;
    s.quote_bar_color = edge().into();
    s.quote_text_color = muted().into();
    s.quote_padding = gpui::px(13.);
    s.table_stripe = panel().into();
    s.rule_color = border().into();
    s.checkbox_checked = markup::checkbox_checked().into();
    s.checkbox_check = markup::checkbox_check().into();
    s.checkbox_unchecked_background = markup::checkbox_unchecked_bg().into();
    s.checkbox_unchecked_border = markup::checkbox_unchecked_border().into();
    s.alert_colors = chasm_markup_view::AlertColors {
        note: markup::alert_note().into(),
        tip: markup::alert_tip().into(),
        important: markup::alert_important().into(),
        warning: markup::alert_warning().into(),
        caution: markup::alert_caution().into(),
    };
    s.syntax = syntax.then(|| chasm_markup_view::SyntaxColors {
        keyword: syntax::keyword().into(),
        string: syntax::string().into(),
        constant: syntax::number().into(),
        variable: syntax::variable().into(),
        ty: syntax::ty().into(),
        tag: syntax::tag().into(),
        entity: syntax::function().into(),
        comment: syntax::comment().into(),
        heading: syntax::heading().into(),
        list_marker: syntax::list_marker().into(),
        inserted: syntax::inserted().into(),
        deleted: syntax::deleted().into(),
        changed: syntax::changed().into(),
        diff_range: syntax::diff_range().into(),
        invalid: syntax::invalid().into(),
        italic_comments: true,
    });
    s.zoomed(zoom)
}

/// Markdown in a thought: [`chat_markup`] at the label role's size in
/// the muted tone, with tight gaps. Bold, which Codex's summaries are
/// made of, and headings keep the full text colour, so a thought's
/// titles stand out of its prose.
pub fn thought_markup(syntax: bool, zoom: f32) -> chasm_markup_view::MarkupStyle {
    let label = ty::LABEL;
    let mut s = chat_markup(syntax, 1.);
    s.text_size = design_px(label.size);
    s.line_height = label.line.0 / label.size.0;
    s.text_features = label.features();
    s.text_color = muted().into();
    s.strong_color = Some(text().into());
    s.heading_color = Some(text().into());
    s.marker_color = Some(faint().into());
    s.block_gap = design_px(space::S8);
    s.text_gap = design_px(space::S6);
    s.heading_gap = design_px(space::S8);
    s.code_header = None;
    s.code_copy = None;
    s.code_inset = Some((
        design_px(space::S6),
        design_px(space::S10),
        design_px(space::S6),
    ));
    s.code_text_size = design_px(ty::CAPTION.size);
    s.code_line_height = ty::CAPTION.line.0 / ty::CAPTION.size.0;
    s.zoomed(zoom)
}

/// The layout and controls of the tables of a chat's replies, which
/// `tables` keeps the room and the user's choices of, at `zoom`.
pub fn table_tools(tables: chasm_markup_view::Tables, zoom: f32) -> chasm_markup_view::TableTools {
    use crate::icons::Icon;
    chasm_markup_view::TableTools {
        tables,
        cards_icon: Icon::Cards.path().into(),
        table_icon: Icon::Table.path().into(),
        widen_icon: Icon::Widen.path().into(),
        narrow_icon: Icon::Narrow.path().into(),
        icon_size: design_px(icon::I12) * zoom,
        height: design_px(height::H20) * zoom,
        radius: radius::R5,
        color: faint().into(),
        hover_color: text().into(),
        hover_background: hover().into(),
    }
}

/// Markdown in a prompt's bubble: [`chat_markup`] on the bubble's fill,
/// with code set off from it, tighter gaps, and no language strip over
/// code, as the text was typed rather than written as a document.
pub fn prompt_markup(zoom: f32) -> chasm_markup_view::MarkupStyle {
    let mut s = chat_markup(true, 1.);
    s.explicit_link = None;
    s.background = panel2().into();
    s.block_gap = design_px(space::S8);
    s.text_gap = design_px(space::S8);
    s.inline_code.chip.background = bg().into();
    s.code_background = bg().into();
    s.code_header = None;
    s.code_inset = Some((
        design_px(space::S8),
        design_px(space::S10),
        design_px(space::S8),
    ));
    s.radius = radius::R6;
    s.quote_padding = design_px(space::S10);
    s.zoomed(zoom)
}

/// The ring and long drop shadow under a modal sheet or picker.
pub(crate) fn modal_shadow() -> Vec<gpui::BoxShadow> {
    vec![
        chasm_ui::shadow(shadows::modal_ring().into(), 0., 0., 1.),
        chasm_ui::shadow(shadows::modal_shadow().into(), 28., 70., 0.),
    ]
}

/// Terminal colours chasmd read from elsewhere (`terminal.theme: ghostty`)
/// as the theme draws them: bold in the bold colour, a hollow cursor in
/// the cursor's, dim text toward the background.
pub fn terminal_scheme(c: &chasm_config::TerminalColors) -> chasm_ui::scheme::TerminalScheme {
    chasm_ui::scheme::TerminalScheme {
        foreground: c.foreground,
        background: c.background,
        bright_foreground: c.bold,
        cursor: c.cursor,
        cursor_text: c.cursor_text,
        hollow_cursor: c.cursor,
        selection: c.selection,
        ansi: c.ansi,
        dim_toward_bg: true,
    }
}

/// `ui.inactive_pane_opacity`: how opaque a split's panes other than the
/// selected one are drawn, terminals and chats alike.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InactivePaneOpacity(pub f32);

impl gpui::Global for InactivePaneOpacity {}

impl InactivePaneOpacity {
    /// The one in force: the config's, or its default before chasmd's
    /// config arrives.
    pub fn get(cx: &gpui::App) -> f32 {
        cx.try_global::<Self>()
            .map_or(chasm_config::Ui::DEFAULT_INACTIVE_PANE_OPACITY, |o| o.0)
    }

    /// The opacity of a pane: [`Self::get`] while `dim`, else 1.
    pub fn of(dim: bool, cx: &gpui::App) -> f32 {
        if dim { Self::get(cx) } else { 1. }
    }
}

/// Tracks [`chasm_ui::theme::color_revision`] for a view's cached colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColorRevision(u64);

impl ColorRevision {
    pub fn current(cx: &gpui::App) -> Self {
        Self(chasm_ui::theme::color_revision(cx))
    }

    pub fn changed(&mut self, cx: &gpui::App) -> bool {
        let next = Self::current(cx);
        let changed = *self != next;
        *self = next;
        changed
    }
}

/// Notifies a view whenever the active colour scheme changes, ignoring
/// non-colour [`chasm_ui::theme::Theme`] updates such as zoom or terminal font.
pub(crate) fn observe_theme_colors<V: 'static>(cx: &mut gpui::Context<V>) -> gpui::Subscription {
    let mut rev = ColorRevision::current(cx);
    cx.observe_global::<chasm_ui::theme::Theme>(move |_, cx| {
        if rev.changed(cx) {
            cx.notify();
        }
    })
}

/// Applies the active colour scheme's find-bar highlight colours to `selection`.
pub(crate) fn refresh_found_colors(
    selection: &gpui::Entity<chasm_ui::selectable::TextSelection>,
    cx: &mut gpui::App,
) {
    let (found, current) = chasm_ui::find_bar::found_colors();
    selection.update(cx, |s, _| s.set_found_colors(found, current));
}

/// Semantic colour role for glyphs retained across frames (such as chooser
/// rows), resolved from the active colour scheme at paint time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlyphTone {
    Faint,
    Muted,
    Soft,
    Accent,
    Run,
    Wait,
    Ask,
    Fail,
    Done,
}

impl GlyphTone {
    pub(crate) fn color(self) -> gpui::Rgba {
        match self {
            Self::Faint => faint(),
            Self::Muted => muted(),
            Self::Soft => soft(),
            Self::Accent => accent(),
            Self::Run => working(),
            Self::Wait => wait(),
            Self::Ask => ask(),
            Self::Fail => fail(),
            Self::Done => done(),
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_config::ThemeId;
    use chasm_ui::scheme;
    use gpui::{Hsla, Rgba};

    use super::*;

    fn rgb_hsla(hex: u32) -> Hsla {
        gpui::rgb(hex).into()
    }

    fn srgb_channel(c: f32) -> f64 {
        let c = f64::from(c.clamp(0., 1.));
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(r: Rgba) -> f64 {
        0.2126 * srgb_channel(r.r) + 0.7152 * srgb_channel(r.g) + 0.0722 * srgb_channel(r.b)
    }

    fn composite_over(fg: Rgba, bg: Rgba) -> Rgba {
        let a = fg.a.clamp(0., 1.);
        Rgba {
            r: fg.r * a + bg.r * (1. - a),
            g: fg.g * a + bg.g * (1. - a),
            b: fg.b * a + bg.b * (1. - a),
            a: 1.,
        }
    }

    fn contrast(fg: Hsla, bg: Hsla) -> f64 {
        let fg: Rgba = fg.into();
        let bg: Rgba = bg.into();
        let fg = if fg.a < 1. {
            composite_over(fg, bg)
        } else {
            fg
        };
        let l1 = luminance(fg);
        let l2 = luminance(bg);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn assert_style_matches_scheme(id: ThemeId) {
        let s = scheme::get(id);
        with_scheme(id, || {
            let chat = chat_markup(true, 1.);
            assert_eq!(chat.background, s.bg.into(), "{id}: chat.background");
            assert_eq!(
                chat.heading_color,
                Some(s.strong.into()),
                "{id}: chat.heading_color"
            );
            assert_eq!(
                chat.strong_color,
                Some(s.strong.into()),
                "{id}: chat.strong_color"
            );
            assert_eq!(
                chat.marker_color,
                Some(s.faint.into()),
                "{id}: chat.marker_color"
            );
            assert_eq!(chat.text_color, s.text.into(), "{id}: chat.text_color");
            assert_eq!(chat.muted_color, s.muted.into(), "{id}: chat.muted_color");
            assert_eq!(chat.link_color, s.accent.into(), "{id}: chat.link_color");
            assert_eq!(
                chat.border_color,
                s.border.into(),
                "{id}: chat.border_color"
            );
            assert_eq!(
                chat.heading_rule_color,
                s.border.into(),
                "{id}: chat.heading_rule_color"
            );
            assert_eq!(
                chat.inline_code.chip.background,
                s.panel2.into(),
                "{id}: chat.inline_code.chip.background"
            );
            assert_eq!(
                chat.inline_code.color,
                Some(s.strong.into()),
                "{id}: chat.inline_code.color"
            );
            assert_eq!(
                chat.code_background,
                s.panel.into(),
                "{id}: chat.code_background"
            );
            assert_eq!(
                chat.code_border,
                Some(s.border.into()),
                "{id}: chat.code_border"
            );
            assert_eq!(
                chat.code_header.as_ref().unwrap().color,
                s.faint.into(),
                "{id}: chat.code_header.color"
            );
            let copy = chat.code_copy.as_ref().unwrap();
            assert_eq!(copy.color, s.faint.into(), "{id}: chat.code_copy.color");
            assert_eq!(
                copy.hover_color,
                s.text.into(),
                "{id}: chat.code_copy.hover_color"
            );
            assert_eq!(
                copy.hover_background,
                s.hover.into(),
                "{id}: chat.code_copy.hover_background"
            );
            assert_eq!(
                copy.copied_color,
                s.run.into(),
                "{id}: chat.code_copy.copied_color"
            );
            assert_eq!(
                chat.quote_bar_color,
                s.edge.into(),
                "{id}: chat.quote_bar_color"
            );
            assert_eq!(
                chat.quote_text_color,
                s.muted.into(),
                "{id}: chat.quote_text_color"
            );
            assert_eq!(chat.table_stripe, s.panel.into(), "{id}: chat.table_stripe");
            assert_eq!(chat.rule_color, s.border.into(), "{id}: chat.rule_color");
            assert_eq!(
                chat.checkbox_checked,
                s.markup.checkbox_checked.into(),
                "{id}: chat.checkbox_checked"
            );
            assert_eq!(
                chat.checkbox_check,
                s.markup.checkbox_check.into(),
                "{id}: chat.checkbox_check"
            );
            assert_eq!(
                chat.checkbox_unchecked_background,
                s.markup.checkbox_unchecked_bg.into(),
                "{id}: chat.checkbox_unchecked_background"
            );
            assert_eq!(
                chat.checkbox_unchecked_border,
                s.markup.checkbox_unchecked_border.into(),
                "{id}: chat.checkbox_unchecked_border"
            );
            assert_eq!(
                chat.alert_colors,
                chasm_markup_view::AlertColors {
                    note: s.markup.alert_note.into(),
                    tip: s.markup.alert_tip.into(),
                    important: s.markup.alert_important.into(),
                    warning: s.markup.alert_warning.into(),
                    caution: s.markup.alert_caution.into(),
                },
                "{id}: chat.alert_colors"
            );
            assert_eq!(
                chat.syntax,
                Some(chasm_markup_view::SyntaxColors {
                    keyword: s.syntax.keyword.into(),
                    string: s.syntax.string.into(),
                    constant: s.syntax.number.into(),
                    variable: s.syntax.variable.into(),
                    ty: s.syntax.ty.into(),
                    tag: s.syntax.tag.into(),
                    entity: s.syntax.function.into(),
                    comment: s.syntax.comment.into(),
                    heading: s.syntax.heading.into(),
                    list_marker: s.syntax.list_marker.into(),
                    inserted: s.syntax.inserted.into(),
                    deleted: s.syntax.deleted.into(),
                    changed: s.syntax.changed.into(),
                    diff_range: s.syntax.diff_range.into(),
                    invalid: s.syntax.invalid.into(),
                    italic_comments: true,
                }),
                "{id}: chat.syntax"
            );
            assert!(chat_markup(false, 1.).syntax.is_none());

            let thought = thought_markup(true, 1.);
            assert_eq!(thought.background, s.bg.into(), "{id}: thought.background");
            assert_eq!(
                thought.text_color,
                s.muted.into(),
                "{id}: thought.text_color"
            );
            assert_eq!(
                thought.strong_color,
                Some(s.text.into()),
                "{id}: thought.strong_color"
            );
            assert_eq!(
                thought.heading_color,
                Some(s.text.into()),
                "{id}: thought.heading_color"
            );
            assert_eq!(
                thought.marker_color,
                Some(s.faint.into()),
                "{id}: thought.marker_color"
            );
            assert_eq!(thought.syntax, chat.syntax);
            assert_eq!(thought.alert_colors, chat.alert_colors);
            assert_eq!(thought.checkbox_check, chat.checkbox_check);
            assert!(thought_markup(false, 1.).syntax.is_none());

            let prompt = prompt_markup(1.);
            assert_eq!(
                prompt.background,
                s.panel2.into(),
                "{id}: prompt.background"
            );
            assert_eq!(
                prompt.inline_code.chip.background,
                s.bg.into(),
                "{id}: prompt.inline_code.chip.background"
            );
            assert_eq!(
                prompt.code_background,
                s.bg.into(),
                "{id}: prompt.code_background"
            );
            assert_eq!(prompt.syntax, chat.syntax);
            assert_eq!(prompt.alert_colors, chat.alert_colors);
            assert_eq!(prompt.checkbox_check, chat.checkbox_check);

            assert_eq!(
                modal_shadow(),
                vec![
                    chasm_ui::shadow(s.modal_ring.into(), 0., 0., 1.),
                    chasm_ui::shadow(s.modal_shadow.into(), 28., 70., 0.),
                ],
                "{id}: modal_shadow"
            );
        });
    }

    #[test]
    fn default_theme_markup_and_modal_shadow_match_legacy_bit_for_bit() {
        with_scheme(ThemeId::Default, || {
            let chat = chat_markup(true, 1.);
            assert_eq!(chat.background, rgb_hsla(0x131417));
            assert_eq!(chat.heading_color, Some(rgb_hsla(0xeceef2)));
            assert_eq!(chat.strong_color, Some(rgb_hsla(0xeceef2)));
            assert_eq!(chat.marker_color, Some(rgb_hsla(0x767a84)));
            assert_eq!(chat.text_color, rgb_hsla(0xd9dbe0));
            assert_eq!(chat.muted_color, rgb_hsla(0x8d919b));
            assert_eq!(chat.link_color, rgb_hsla(0x7aa2f7));
            assert_eq!(chat.border_color, rgb_hsla(0x2b2d33));
            assert_eq!(chat.heading_rule_color, rgb_hsla(0x2b2d33));
            assert_eq!(chat.inline_code.chip.background, rgb_hsla(0x202227));
            assert_eq!(chat.inline_code.color, Some(rgb_hsla(0xeceef2)));
            assert_eq!(chat.code_background, rgb_hsla(0x191a1e));
            assert_eq!(chat.code_border, Some(rgb_hsla(0x2b2d33)));
            assert_eq!(chat.code_header.as_ref().unwrap().color, rgb_hsla(0x767a84));
            let copy = chat.code_copy.as_ref().unwrap();
            assert_eq!(copy.color, rgb_hsla(0x767a84));
            assert_eq!(copy.hover_color, rgb_hsla(0xd9dbe0));
            assert_eq!(copy.hover_background, rgb_hsla(0x25272d));
            assert_eq!(copy.copied_color, rgb_hsla(0x6fcf97));
            assert_eq!(chat.quote_bar_color, rgb_hsla(0x3a3d46));
            assert_eq!(chat.quote_text_color, rgb_hsla(0x8d919b));
            assert_eq!(chat.table_stripe, rgb_hsla(0x191a1e));
            assert_eq!(chat.rule_color, rgb_hsla(0x2b2d33));
            assert_eq!(chat.checkbox_checked, rgb_hsla(0x4493f8));
            assert_eq!(chat.checkbox_check, gpui::white());
            assert_eq!(chat.checkbox_unchecked_background, rgb_hsla(0x3b3b3b));
            assert_eq!(chat.checkbox_unchecked_border, rgb_hsla(0x858585));
            assert_eq!(
                chat.alert_colors,
                chasm_markup_view::AlertColors {
                    note: rgb_hsla(0x4493f8),
                    tip: rgb_hsla(0x3fb950),
                    important: rgb_hsla(0xab7df8),
                    warning: rgb_hsla(0xd29922),
                    caution: rgb_hsla(0xf85149),
                }
            );
            assert_eq!(
                chat.syntax,
                Some(chasm_markup_view::SyntaxColors {
                    keyword: rgb_hsla(0xc3a1f2),
                    string: rgb_hsla(0xa8d48e),
                    constant: rgb_hsla(0xf0a774),
                    variable: rgb_hsla(0x7fcdd8),
                    ty: rgb_hsla(0x7fcdd8),
                    tag: rgb_hsla(0x7fcdd8),
                    entity: rgb_hsla(0x8fb1f9),
                    comment: rgb_hsla(0x767a84),
                    heading: rgb_hsla(0x1f6feb),
                    list_marker: rgb_hsla(0xf2cc60),
                    inserted: rgb_hsla(0xaff5b4),
                    deleted: rgb_hsla(0xffdcd7),
                    changed: rgb_hsla(0xffdfb6),
                    diff_range: rgb_hsla(0xd2a8ff),
                    invalid: rgb_hsla(0xf85149),
                    italic_comments: true,
                })
            );
            assert!(chat_markup(false, 1.).syntax.is_none());

            let thought = thought_markup(true, 1.);
            assert_eq!(thought.background, rgb_hsla(0x131417));
            assert_eq!(thought.text_color, rgb_hsla(0x8d919b));
            assert_eq!(thought.strong_color, Some(rgb_hsla(0xd9dbe0)));
            assert_eq!(thought.heading_color, Some(rgb_hsla(0xd9dbe0)));
            assert_eq!(thought.marker_color, Some(rgb_hsla(0x767a84)));

            let prompt = prompt_markup(1.);
            assert_eq!(prompt.background, rgb_hsla(0x202227));
            assert_eq!(prompt.inline_code.chip.background, rgb_hsla(0x131417));
            assert_eq!(prompt.code_background, rgb_hsla(0x131417));

            assert_eq!(
                modal_shadow(),
                vec![
                    chasm_ui::shadow(gpui::black().opacity(0.55), 0., 0., 1.),
                    chasm_ui::shadow(gpui::black().opacity(0.6), 28., 70., 0.),
                ]
            );
        });
    }

    #[test]
    fn all_themes_drive_every_markup_syntax_alert_checkbox_and_shadow_color() {
        for &id in ThemeId::ALL {
            assert_style_matches_scheme(id);
        }

        // Dark Catppuccin flavors draw the checkmark in dark crust on pastel blue.
        for id in [
            ThemeId::CatppuccinFrappe,
            ThemeId::CatppuccinMacchiato,
            ThemeId::CatppuccinMocha,
        ] {
            with_scheme(id, || {
                assert_ne!(chat_markup(true, 1.).checkbox_check, gpui::white());
            });
        }
    }

    #[test]
    fn latte_theme_produces_light_markup_syntax_and_soft_shadows() {
        let dark = with_scheme(ThemeId::Default, || (chat_markup(true, 1.), modal_shadow()));
        let (chat, thought, prompt, shadows) = with_scheme(ThemeId::CatppuccinLatte, || {
            (
                chat_markup(true, 1.),
                thought_markup(true, 1.),
                prompt_markup(1.),
                modal_shadow(),
            )
        });

        assert_ne!(chat.background, dark.0.background);
        assert_ne!(chat.text_color, dark.0.text_color);
        assert_ne!(chat.heading_color, dark.0.heading_color);
        assert_ne!(
            chat.inline_code.chip.background,
            dark.0.inline_code.chip.background
        );
        assert_ne!(chat.code_background, dark.0.code_background);
        assert_ne!(chat.checkbox_checked, dark.0.checkbox_checked);
        assert_ne!(
            chat.checkbox_unchecked_background,
            dark.0.checkbox_unchecked_background
        );
        assert_ne!(
            chat.checkbox_unchecked_border,
            dark.0.checkbox_unchecked_border
        );
        assert_ne!(chat.alert_colors, dark.0.alert_colors);
        assert_ne!(chat.syntax, dark.0.syntax);

        // Light surfaces, dark prose, and readable contrast across chat, thought,
        // prompt, checkboxes, alerts, and syntax tokens.
        assert!(luminance(chat.background.into()) > 0.75);
        assert!(luminance(chat.text_color.into()) < 0.15);
        assert!(luminance(chat.code_background.into()) > 0.70);
        assert!(luminance(prompt.background.into()) > 0.80);
        assert!(contrast(chat.text_color, chat.background) >= 4.5);
        assert!(contrast(chat.heading_color.unwrap(), chat.background) >= 4.5);
        assert!(contrast(thought.text_color, thought.background) >= 4.0);
        assert!(contrast(thought.strong_color.unwrap(), thought.background) >= 4.5);
        assert!(contrast(prompt.text_color, prompt.background) >= 4.5);
        assert!(
            contrast(
                prompt.inline_code.color.unwrap(),
                prompt.inline_code.chip.background
            ) >= 4.5
        );
        assert!(contrast(chat.checkbox_check, chat.checkbox_checked) >= 4.5);

        let syn = chat.syntax.as_ref().unwrap();
        for (label, color) in [
            ("keyword", syn.keyword),
            ("string", syn.string),
            ("constant", syn.constant),
            ("variable", syn.variable),
            ("ty", syn.ty),
            ("tag", syn.tag),
            ("entity", syn.entity),
            ("heading", syn.heading),
            ("list_marker", syn.list_marker),
            ("inserted", syn.inserted),
            ("deleted", syn.deleted),
            ("changed", syn.changed),
            ("diff_range", syn.diff_range),
            ("invalid", syn.invalid),
        ] {
            assert!(
                contrast(color, chat.code_background) >= 4.5,
                "Latte syntax.{label} contrast too low on code_background"
            );
        }
        assert!(contrast(syn.comment, chat.code_background) >= 4.0);

        // Soft Latte shadows vs dark Default shadows.
        assert!(shadows[0].color.a < dark.1[0].color.a);
        assert!(shadows[1].color.a < dark.1[1].color.a);
    }
}
