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
    s.tight_block_gap = design_px(space::S8);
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
    s.syntax = syntax.then(|| syntax_colors(self::syntax()));
    s.zoomed(zoom)
}

/// The theme's colours for highlighted code in files and diffs.
pub fn well_syntax_colors() -> chasm_markup_view::SyntaxColors {
    syntax_colors(well_syntax())
}

fn syntax_colors(s: chasm_ui::scheme::SyntaxScheme) -> chasm_markup_view::SyntaxColors {
    use chasm_markup_view::Token;
    let mut colors = chasm_markup_view::SyntaxColors::new(|token| {
        let color = match token {
            Token::Comment => s.comment,
            Token::Keyword => s.keyword,
            Token::Import => s.import,
            Token::Return => s.return_,
            Token::Declaration => s.declaration,
            Token::FunctionKeyword => s.function_keyword,
            Token::Operator => s.operator,
            Token::Punctuation => s.punctuation,
            Token::TagPunctuation => s.tag_punctuation,
            Token::String => s.string,
            Token::Escape => s.escape,
            Token::Regexp => s.regexp,
            Token::RegexpEscape => s.escape,
            Token::Number => s.number,
            Token::Boolean => s.boolean,
            Token::Constant => s.constant,
            Token::Type => s.ty,
            Token::BuiltinType => s.builtin_type,
            Token::Function => s.function,
            Token::BuiltinFunction => s.builtin_function,
            Token::Macro => s.macro_,
            Token::Identifier => s.identifier,
            Token::Variable => s.variable,
            Token::BuiltinVariable => s.builtin_variable,
            Token::Parameter => s.parameter,
            Token::Property => s.property,
            Token::Key => s.key,
            Token::Tag => s.tag,
            Token::Attribute => s.attribute,
            Token::Annotation => s.annotation,
            Token::Heading => s.heading,
            Token::ListMarker => s.list_marker,
            Token::Inserted => s.inserted,
            Token::Deleted => s.deleted,
            Token::Changed => s.changed,
            Token::DiffRange => s.diff_range,
            Token::Invalid => s.invalid,
            Token::Bold | Token::Italic => return None,
        };
        Some(color.into())
    });
    colors.italic_comments = true;
    colors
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
    s.tight_block_gap = design_px(space::S6);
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
    s.tight_block_gap = design_px(space::S6);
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

/// Markdown in the card of a review comment: [`prompt_markup`] in the size
/// of the user's own comments, with the language over code.
pub fn review_markup(zoom: f32) -> chasm_markup_view::MarkupStyle {
    let (body, code) = (ty::UI, ty::CAPTION);
    let mut s = prompt_markup(1.);
    s.text_size = design_px(body.size);
    s.line_height = body.line.0 / body.size.0;
    s.text_features = body.features();
    s.text_color = text2().into();
    s.code_header = chat_markup(true, 1.).code_header;
    s.code_text_size = design_px(code.size);
    s.code_line_height = code.line.0 / code.size.0;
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
