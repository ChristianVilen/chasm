//! The shell's styles: `chasm-ui`'s design tokens, and what the app's views
//! share on top of them.

use gpui::Styled as _;

pub use crate::chat::prose::{
    chat_markup, prompt_markup, review_markup, table_tools, thought_markup,
};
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

/// The theme's colours for highlighted code in files and diffs.
pub fn well_syntax_colors() -> chasm_markup_view::SyntaxColors {
    syntax_colors(well_syntax())
}

/// The colours of `s` for highlighted code.
pub fn syntax_colors(s: chasm_ui::scheme::SyntaxScheme) -> chasm_markup_view::SyntaxColors {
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

/// The ring and long drop shadow under a modal sheet or picker.
pub fn modal_shadow() -> Vec<gpui::BoxShadow> {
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
pub struct ColorRevision(u64);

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
pub fn observe_theme_colors<V: 'static>(cx: &mut gpui::Context<V>) -> gpui::Subscription {
    let mut rev = ColorRevision::current(cx);
    cx.observe_global::<chasm_ui::theme::Theme>(move |_, cx| {
        if rev.changed(cx) {
            cx.notify();
        }
    })
}

/// Applies the active colour scheme's find-bar highlight colours to `selection`.
pub fn refresh_found_colors(
    selection: &gpui::Entity<chasm_ui::selectable::TextSelection>,
    cx: &mut gpui::App,
) {
    let (found, current) = chasm_ui::find_bar::found_colors();
    selection.update(cx, |s, _| s.set_found_colors(found, current));
}

/// Semantic colour role for glyphs retained across frames (such as chooser
/// rows), resolved from the active colour scheme at paint time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphTone {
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
    pub fn color(self) -> gpui::Rgba {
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
