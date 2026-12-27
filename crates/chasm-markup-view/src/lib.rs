//! Renders a [`markup::Document`] as GPUI elements.
//!
//! Callers parse when the text changes and keep the document; they own
//! scrolling, padding and backgrounds around the body.

mod highlight;
pub mod table;

use std::cell::LazyCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub use highlight::{Lookup, lookup as highlight_lookup, stats as highlight_stats};
pub use table::{Room as TableRoom, Tables};

use gpui::{
    AnyElement, App, ClipboardItem, Div, ElementId, Entity, FontFeatures, FontWeight, Global, Hsla,
    MouseButton, Pixels, Point, SharedString, Window, div, prelude::*, px, relative, rgba, svg,
};
pub use markup::highlight::Token;
use markup::quote::leaves;
pub use markup::quote::{Fold, Part, folds, parts};
use markup::{AlertKind, Alignment, Block, Document, Grid, Length, List, Picture, Span, Table};

use chasm_ui::assets::{
    ALERT_CAUTION_ICON, ALERT_IMPORTANT_ICON, ALERT_NOTE_ICON, ALERT_TIP_ICON, ALERT_WARNING_ICON,
    CHECK_ICON, CHEVRON_DOWN_ICON, CHEVRON_RIGHT_ICON,
};
use chasm_ui::fade::Hover;
use chasm_ui::inline_text::{Chip, Fade, InlineText, Link, Segment, Trailing, is_emoji};
use chasm_ui::selectable::{Select, TextRegistry, TextSelection};
use chasm_ui::tip::Beside as _;

/// Visual parameters of a markdown body.
pub struct MarkupStyle {
    /// Whether the page is dark, which picks among an image's sources.
    pub dark: bool,
    /// The page background behind the body.
    pub background: Hsla,
    pub font_family: SharedString,
    pub mono_family: SharedString,
    /// OpenType features of code blocks' mono text.
    pub mono_features: FontFeatures,
    /// OpenType features of the body text.
    pub text_features: FontFeatures,
    pub text_size: Pixels,
    /// Relative to `text_size`.
    pub line_height: f32,
    /// Heading font sizes for levels 1 to 6, relative to `text_size`.
    pub heading_scale: [f32; 6],
    /// Levels up to this one get a rule underneath.
    pub heading_rule_max_level: u8,
    pub heading_weight: FontWeight,
    /// Relative to the heading's size.
    pub heading_line_height: f32,
    /// Level 6 headings take `muted_color`.
    pub muted_h6: bool,
    /// `None` keeps the text color.
    pub heading_color: Option<Hsla>,
    pub block_gap: Pixels,
    pub heading_gap: Pixels,
    pub strong_weight: FontWeight,
    /// `None` keeps the surrounding color.
    pub strong_color: Option<Hsla>,
    /// Gap between items of a tight list.
    pub tight_item_gap: Pixels,
    /// Gap between two blocks of running text (paragraphs, headings and
    /// lists); other blocks are `block_gap` apart.
    pub text_gap: Pixels,
    /// Offset of an item's text from the list's left edge.
    pub list_indent: Pixels,
    pub bullet: Bullet,
    /// Bullets' and item numbers' color; `None` is the text color.
    pub marker_color: Option<Hsla>,
    /// Space between an ordered item's number and its text.
    pub ordered_marker_gap: Pixels,
    pub text_color: Hsla,
    pub muted_color: Hsla,
    pub link_color: Hsla,
    pub link_underline: bool,
    pub border_color: Hsla,
    pub heading_rule_color: Hsla,
    pub inline_code: InlineBox,
    /// Emoji size relative to the text.
    pub emoji_scale: f32,
    pub code_background: Hsla,
    pub code_text_size: Pixels,
    pub code_line_height: f32,
    pub code_padding: Pixels,
    /// The code's top, horizontal and bottom padding, in place of
    /// `code_padding` on every side.
    pub code_inset: Option<(Pixels, Pixels, Pixels)>,
    /// A strip above a fenced block naming its language and optional file.
    pub code_header: Option<CodeHeader>,
    /// Wrap and Copy controls in the header or, for a headerless block,
    /// revealed on hover in a reserved column at the right edge.
    pub code_copy: Option<CodeCopy>,
    /// A button beside those, in `code_copy`'s look, on each block of
    /// commands that [`markup::commands::to_run`] finds can run.
    pub code_run: Option<CodeRun>,
    /// A Copy button, in `code_copy`'s look, on each quote not inside
    /// another, that copies its markdown without the `>` markers. It sits
    /// at the quote's top right, in a column of its own, shown while the
    /// pointer is on the quote.
    pub quote_copy: bool,
    pub code_border: Option<Hsla>,
    /// Wrap long code lines instead of scrolling them sideways.
    pub code_wraps: bool,
    /// Colors of code in a language with a grammar; `None` leaves code
    /// uncolored.
    pub syntax: Option<SyntaxColors>,
    pub radius: Pixels,
    pub quote_bar_width: Pixels,
    pub quote_bar_color: Hsla,
    pub quote_bar_radius: Pixels,
    pub quote_padding: Pixels,
    pub quote_text_color: Hsla,
    /// How ordered lists number their items at list depths 0, 1 and 2,
    /// repeating deeper down.
    pub numbering: [Numbering; 3],
    pub table_stripe: Hsla,
    /// Horizontal and vertical padding of a table cell.
    pub table_cell_padding: (Pixels, Pixels),
    /// Fits a table too wide for the body to the room its surface has,
    /// with the controls that widen it and show it as cards. `None`
    /// leaves every table a grid sharing the body's width.
    pub tables: Option<TableTools>,
    /// Space above and below a thematic break.
    pub rule_padding: Pixels,
    /// The scale [`MarkupStyle::zoomed`] applied, which alerts' padding
    /// and icons and task list checkboxes follow.
    pub zoom: f32,
    pub rule_height: Pixels,
    pub rule_color: Hsla,
    pub checkbox_checked: Hsla,
    pub checkbox_check: Hsla,
    pub checkbox_unchecked_background: Hsla,
    pub checkbox_unchecked_border: Hsla,
    pub alert_colors: AlertColors,
    /// Makes what cites a file or a commit a link to it: words of plain
    /// text, inline code and link targets (see [`markup::file_links`]).
    /// Called with the text and whether it is a word of plain text; `None`
    /// links none.
    pub file_links: Option<FileLinks>,
    /// Resolves web and mail links the app opens itself. `None`, for all
    /// or for one, leaves them to the system.
    pub web_link: Option<ExplicitLink>,
    /// Resolves explicit link destinations left over after web, mail and
    /// source-file links.
    pub explicit_link: Option<ExplicitLink>,
    /// The link a web or mail address becomes, if any, in place of one that
    /// opens it as it stands.
    pub url_link: Option<UrlLink>,
    /// A preview and fallback link for an image in a text leaf.
    pub image: Option<ImagePreview>,
    /// Sets images next to each other in their text side by side, where
    /// there is room, rather than one under another.
    pub image_rows: bool,
    /// Which details show what they hold. `None` shows it in all.
    pub disclosure: Option<Disclosure>,
    /// A card under its paragraph for what an explicit link or an image
    /// names, such as a local video, tried before [`Self::image`] and the
    /// other resolvers.
    pub link_card: Option<LinkCard>,
}

/// The link to the file `text` cites, if it cites one that exists.
pub type FileLinks = Rc<dyn Fn(&str, bool) -> Option<Link>>;
/// The link to a web or mail address, if it may be one.
pub type UrlLink = Rc<dyn Fn(&str) -> Option<Link>>;
/// Its arguments are the image's source, the body it is in and how the
/// document says it shows.
pub type ImagePreview =
    Rc<dyn Fn(&str, Option<usize>, Option<&Picture>) -> Option<(RenderPreview, Link)>>;
pub type ToggleDetails = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;
/// Which details of a surface show what they hold. Both are called with
/// the body the details are in and their place among its [`folds`].
#[derive(Clone)]
pub struct Disclosure {
    pub is_open: Rc<dyn Fn(usize, usize) -> bool>,
    pub toggle: ToggleDetails,
}

/// The card for a link or image to `target`, given its text and the
/// body it is in, and the link that opens `target` from its text and its
/// card.
pub type LinkCard = Rc<dyn Fn(&str, &str, Option<usize>) -> Option<(RenderPreview, Link)>>;
/// Returns the preview only when its pixels are available for this frame.
pub type RenderPreview = Box<dyn FnOnce(&mut Window, &mut App) -> Option<Preview>>;

/// An image drawn in place of its alt text.
pub struct Preview {
    pub element: Div,
    /// Shows the image larger. A click on an image that links only to its
    /// own source does this instead of following the link; one inside
    /// another link still goes where that link says.
    pub zoom: Option<Zoom>,
}

/// Opens an image at a size its detail can be read at.
pub type Zoom = Rc<dyn Fn(&mut Window, &mut App)>;

/// A fallback for explicit destinations in the context of the rendered document.
pub type ExplicitLink = Rc<dyn Fn(&str) -> Option<Link>>;

/// The strip above a code block that names its language, with a rule
/// under it in `code_border`'s color.
#[derive(Clone)]
pub struct CodeHeader {
    pub height: Pixels,
    pub padding_x: Pixels,
    pub text_size: Pixels,
    pub color: Hsla,
}

/// How [`MarkupStyle::tables`] lays out a table that doesn't fit the body
/// with no cell wrapped. Its columns take widths that make it as short
/// as it can be at the body's width. Where the surface has more room
/// than the body, a button widens the table into it, and where cells
/// hold prose, another shows a card per row in place of the table, which
/// is also how a table starts out whose columns are too narrow to read
/// prose in. The buttons are square icon buttons at the table's top right corner,
/// shown while the pointer is on the table.
#[derive(Clone)]
pub struct TableTools {
    /// The surface's room and what the user chose for its tables. A body
    /// is known by its id, so bodies that keep their choices have ids of
    /// their own.
    pub tables: Tables,
    pub cards_icon: SharedString,
    pub table_icon: SharedString,
    pub widen_icon: SharedString,
    pub narrow_icon: SharedString,
    pub icon_size: Pixels,
    /// A button's side.
    pub height: Pixels,
    pub radius: Pixels,
    /// Until the pointer is on the button.
    pub color: Hsla,
    pub hover_color: Hsla,
    pub hover_background: Hsla,
}

/// Runs the commands it is given.
pub type RunCode = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// The "Run in terminal" button on commands.
#[derive(Clone)]
pub struct CodeRun {
    pub icon: SharedString,
    /// Runs the command it is given, as the user clicked for.
    pub run: RunCode,
}

/// The look of [`MarkupStyle::code_copy`]'s button: a square icon button
/// with a "Copy code" tooltip, then a check and "Copied" for
/// [`CodeCopy::copied_for`].
#[derive(Clone)]
pub struct CodeCopy {
    pub wrap_icon: SharedString,
    pub icon: SharedString,
    pub copied_icon: SharedString,
    pub icon_size: Pixels,
    /// The button's side.
    pub height: Pixels,
    pub radius: Pixels,
    /// The corner button's distance from the block's top and right edges.
    pub inset: Pixels,
    /// Until the pointer is on the button.
    pub color: Hsla,
    pub hover_color: Hsla,
    pub hover_background: Hsla,
    pub copied_color: Hsla,
    pub copied_for: Duration,
}

#[derive(Clone, Copy)]
pub enum Numbering {
    Decimal,
    /// a, b, … z, aa.
    Alpha,
    /// Lowercase roman numerals.
    Roman,
}

/// Bullets are a disc, a ring and a square by depth, like CSS list markers.
pub struct Bullet {
    pub size: Pixels,
    /// Offset of the bullet's left edge from the list's left edge.
    pub left: Pixels,
    /// Offset of the bullet's top edge from the top of the item's first
    /// line.
    pub top: Pixels,
    pub ring_width: Pixels,
}

/// Colors of highlighted code by [`Token`] class.
#[derive(Clone, Debug, PartialEq)]
pub struct SyntaxColors {
    /// By the class's number. `None` keeps the text's color.
    colors: [Option<Hsla>; Token::ALL.len() + 1],
    pub italic_comments: bool,
}

impl SyntaxColors {
    pub fn new(color: impl Fn(Token) -> Option<Hsla>) -> Self {
        let mut colors = [None; Token::ALL.len() + 1];
        for token in Token::ALL {
            colors[token as usize] = color(token);
        }
        Self {
            colors,
            italic_comments: false,
        }
    }

    /// Primer's `prettylights` syntax colors, as GitHub highlights code.
    fn github(dark: bool) -> Self {
        Self::new(|token| {
            let (light, dark_hex) = match token {
                Token::Comment => (0x59636eff, 0x9198a1ff),
                Token::Keyword
                | Token::Import
                | Token::Return
                | Token::Declaration
                | Token::FunctionKeyword
                | Token::Operator
                | Token::Escape => (0xcf222eff, 0xff7b72ff),
                Token::String | Token::Regexp => (0x0a3069ff, 0xa5d6ffff),
                Token::RegexpEscape | Token::Key => (0x116329ff, 0x7ee787ff),
                Token::Tag => (0x0550aeff, 0x7ee787ff),
                Token::Number
                | Token::Boolean
                | Token::Constant
                | Token::BuiltinType
                | Token::BuiltinVariable
                | Token::Attribute
                | Token::Heading => (0x0550aeff, 0x79c0ffff),
                Token::Type | Token::Variable => (0x953800ff, 0xffa657ff),
                Token::Function | Token::BuiltinFunction | Token::Macro | Token::Annotation => {
                    (0x6639baff, 0xd2a8ffff)
                }
                Token::ListMarker => (0x3b2300ff, 0xf2cc60ff),
                Token::Inserted => (0x116329ff, 0xaff5b4ff),
                Token::Deleted => (0x82071eff, 0xffdcd7ff),
                Token::Changed => (0x953800ff, 0xffdfb6ff),
                Token::DiffRange => (0x8250dfff, 0xd2a8ffff),
                Token::Invalid => (0x82071eff, 0xf85149ff),
                Token::Punctuation
                | Token::TagPunctuation
                | Token::Identifier
                | Token::Parameter
                | Token::Property
                | Token::Bold
                | Token::Italic => return None,
            };
            Some(rgba(if dark { dark_hex } else { light }).into())
        })
    }

    /// The color of `token`, or `None` for that of the text around it.
    pub fn color(&self, token: Token) -> Option<Hsla> {
        self.colors[token as usize]
    }

    /// `segment` drawn as `token`.
    pub fn style(&self, segment: &mut Segment, token: Token) {
        let bold = matches!(
            token,
            Token::RegexpEscape | Token::Heading | Token::Bold | Token::DiffRange
        );
        segment.color = self.color(token);
        segment.weight = bold.then_some(FontWeight::BOLD);
        segment.italic =
            token == Token::Italic || (token == Token::Comment && self.italic_comments);
    }
}

/// A run drawn in a box of its own, such as inline code.
pub struct InlineBox {
    /// Font size relative to the surrounding text.
    pub scale: f32,
    /// `None` keeps the surrounding color.
    pub color: Option<Hsla>,
    pub chip: Chip,
}

#[derive(Debug, PartialEq)]
pub struct AlertColors {
    pub note: Hsla,
    pub tip: Hsla,
    pub important: Hsla,
    pub warning: Hsla,
    pub caution: Hsla,
}

impl AlertColors {
    fn get(&self, kind: AlertKind) -> Hsla {
        match kind {
            AlertKind::Note => self.note,
            AlertKind::Tip => self.tip,
            AlertKind::Important => self.important,
            AlertKind::Warning => self.warning,
            AlertKind::Caution => self.caution,
        }
    }
}

impl InlineBox {
    fn zoomed(self, zoom: f32) -> Self {
        Self {
            chip: self.chip.zoomed(zoom),
            ..self
        }
    }
}

impl MarkupStyle {
    /// The space above `block` after `prev` among siblings `gap` apart: none
    /// at the start, wider above headings, and closer between text blocks.
    pub fn gap_before(&self, block: &Block, prev: Option<&Block>, gap: Pixels) -> Pixels {
        let (block, prev) = (unaligned(block), prev.map(unaligned));
        match block {
            _ if prev.is_none() => px(0.),
            Block::Heading { .. } => self.heading_gap,
            _ if prev.is_some_and(is_text) && is_text(block) => self.text_gap.min(gap),
            _ => gap,
        }
    }

    /// The style with its text and the space between and around blocks
    /// scaled by `zoom`. Rules, borders and corners keep their size.
    pub fn zoomed(self, zoom: f32) -> Self {
        let (pad_x, pad_y) = self.table_cell_padding;
        Self {
            text_size: self.text_size * zoom,
            block_gap: self.block_gap * zoom,
            heading_gap: self.heading_gap * zoom,
            tight_item_gap: self.tight_item_gap * zoom,
            text_gap: self.text_gap * zoom,
            list_indent: self.list_indent * zoom,
            bullet: Bullet {
                size: self.bullet.size * zoom,
                left: self.bullet.left * zoom,
                top: self.bullet.top * zoom,
                ring_width: self.bullet.ring_width,
            },
            ordered_marker_gap: self.ordered_marker_gap * zoom,
            inline_code: self.inline_code.zoomed(zoom),
            code_text_size: self.code_text_size * zoom,
            code_padding: self.code_padding * zoom,
            code_inset: self
                .code_inset
                .map(|(top, x, bottom)| (top * zoom, x * zoom, bottom * zoom)),
            code_header: self.code_header.map(|h| CodeHeader {
                height: h.height * zoom,
                padding_x: h.padding_x * zoom,
                text_size: h.text_size * zoom,
                color: h.color,
            }),
            code_run: self.code_run,
            code_copy: self.code_copy.map(|c| CodeCopy {
                icon_size: c.icon_size * zoom,
                height: c.height * zoom,
                inset: c.inset * zoom,
                ..c
            }),
            tables: self.tables.map(|t| TableTools {
                icon_size: t.icon_size * zoom,
                height: t.height * zoom,
                ..t
            }),
            quote_padding: self.quote_padding * zoom,
            table_cell_padding: (pad_x * zoom, pad_y * zoom),
            rule_padding: self.rule_padding * zoom,
            zoom: self.zoom * zoom,
            ..self
        }
    }

    /// GitHub's markdown body in Primer's light or dark colors.
    pub fn github(dark: bool) -> Self {
        let c = |light: u32, dark_hex: u32| -> Hsla {
            rgba(if dark { dark_hex } else { light }).into()
        };
        Self {
            dark,
            background: c(0xffffffff, 0x0d1117ff),
            font_family: chasm_ui::tokens::font::ui_font(),
            mono_family: chasm_ui::tokens::font::code_mono(),
            mono_features: FontFeatures::default(),
            text_features: FontFeatures::default(),
            text_size: px(14.),
            line_height: 1.5,
            heading_scale: [2., 1.5, 1.25, 1., 0.875, 0.85],
            heading_rule_max_level: 2,
            heading_weight: FontWeight::SEMIBOLD,
            heading_line_height: 1.25,
            muted_h6: true,
            heading_color: None,
            block_gap: px(16.),
            heading_gap: px(24.),
            strong_weight: FontWeight::SEMIBOLD,
            strong_color: None,
            tight_item_gap: px(3.5),
            text_gap: px(16.),
            list_indent: px(28.),
            bullet: Bullet {
                size: px(5.),
                left: px(14.),
                top: px(9.),
                ring_width: px(1.),
            },
            marker_color: None,
            ordered_marker_gap: px(6.),
            text_color: c(0x1f2328ff, 0xe6edf3ff),
            muted_color: c(0x59636eff, 0x9198a1ff),
            link_color: c(0x0969daff, 0x4493f8ff),
            link_underline: false,
            border_color: c(0xd1d9e0ff, 0x3d444dff),
            heading_rule_color: c(0xd1d9e0b3, 0x3d444db3),
            // `code` is 85% with .2em .4em padding in its own size.
            inline_code: InlineBox {
                scale: 0.85,
                color: None,
                chip: Chip {
                    background: c(0x818b981f, 0x656c7633),
                    border: None,
                    radius: px(6.),
                    pad_x: px(14. * 0.85 * 0.4),
                    pad_top: px(14. * 0.85 * 0.2),
                    pad_bottom: px(14. * 0.85 * 0.2),
                    icon: None,
                    joins_next: false,
                },
            },
            emoji_scale: 1.,
            code_background: c(0xf6f8faff, 0x151b23ff),
            code_text_size: px(11.9),
            code_line_height: 1.45,
            code_padding: px(16.),
            code_inset: None,
            code_header: None,
            code_copy: None,
            code_run: None,
            quote_copy: false,
            code_border: None,
            code_wraps: false,
            syntax: Some(SyntaxColors::github(dark)),
            radius: px(6.),
            quote_bar_width: px(3.5),
            quote_bar_color: c(0xd1d9e0ff, 0x3d444dff),
            quote_bar_radius: px(0.),
            quote_padding: px(14.),
            quote_text_color: c(0x59636eff, 0x9198a1ff),
            numbering: [Numbering::Decimal, Numbering::Roman, Numbering::Alpha],
            table_stripe: c(0xf6f8faff, 0x151b23ff),
            tables: None,
            table_cell_padding: (px(13.), px(6.)),
            rule_padding: px(8.),
            zoom: 1.,
            rule_height: px(1.),
            rule_color: c(0xd1d9e0ff, 0x3d444dff),
            checkbox_checked: c(0x0969daff, 0x4493f8ff),
            checkbox_check: gpui::white(),
            // The browser's own checkbox.
            checkbox_unchecked_background: c(0xffffffff, 0x3b3b3bff),
            checkbox_unchecked_border: c(0x767676ff, 0x858585ff),
            alert_colors: AlertColors {
                note: c(0x0969daff, 0x4493f8ff),
                tip: c(0x1a7f37ff, 0x3fb950ff),
                important: c(0x8250dfff, 0xab7df8ff),
                warning: c(0x9a6700ff, 0xd29922ff),
                caution: c(0xd1242fff, 0xf85149ff),
            },
            file_links: None,
            web_link: None,
            explicit_link: None,
            url_link: None,
            image: None,
            image_rows: false,
            disclosure: None,
            link_card: None,
        }
    }
}

/// Starts loading the highlighting grammars in the background, so the first
/// code block doesn't wait for them. Call once at startup.
pub fn init(cx: &mut App) {
    cx.background_executor()
        .spawn(async { markup::highlight::load() })
        .detach();
}

/// Makes a body's text selectable as body `body` of a surface's selection,
/// highlighted in `color`.
#[derive(Clone)]
pub struct SelectBody {
    pub state: Entity<TextSelection>,
    pub body: usize,
    pub color: Hsla,
    pub registry: Option<TextRegistry>,
}

/// Renders `doc` at the width its parent gives it. `id` must be unique among
/// bodies shown together, such as chat messages in one list.
pub fn render(
    doc: &Document,
    style: &MarkupStyle,
    id: impl Into<ElementId>,
    select: Option<SelectBody>,
) -> AnyElement {
    let mut renderer = Renderer::new(style, select);
    let id = id.into();
    renderer.body_key = body_key(&id);
    let blocks = renderer.body(doc);
    root(style).id(id).children(blocks).into_any_element()
}

/// What shows a run of plain text in place of its words, such as chips
/// for the files it mentions; `None` shows it as it reads. The segments'
/// text may differ from the run's.
pub type Decorate<'a> = &'a dyn Fn(&str) -> Option<Vec<Segment>>;

/// [`render`] with runs of plain text shown as `decorate` says, and the
/// text in its parent's color, for a body on a surface whose text color
/// changes, such as a highlighted row. Bullets, links and other marks keep
/// the style's colors.
pub fn render_decorated(
    doc: &Document,
    style: &MarkupStyle,
    id: impl Into<ElementId>,
    select: Option<SelectBody>,
    decorate: Decorate,
) -> AnyElement {
    let mut renderer = Renderer::new(style, select);
    let id = id.into();
    renderer.body_key = body_key(&id);
    renderer.decorate = Some(decorate);
    let blocks = renderer.body(doc);
    uncolored_root(style)
        .id(id)
        .children(blocks)
        .into_any_element()
}

/// Part `part` of `block`, which follows `prev`, as [`render`] would show
/// it there, with `trailing` after its last text if [`ends_in_text`] says
/// it ends in text, and its texts fading in as `fade` says.
#[allow(clippy::too_many_arguments)]
pub fn render_part(
    block: &Block,
    prev: Option<&Block>,
    part: Part,
    style: &MarkupStyle,
    id: impl Into<ElementId>,
    select: Option<SelectBody>,
    trailing: Option<Trailing>,
    fade: Option<Fade>,
) -> AnyElement {
    let mut renderer = Renderer::new(style, select);
    let id = id.into();
    renderer.body_key = body_key(&id);
    let texts = LazyCell::new(|| part_texts(block, part));
    if trailing.is_some() && ends_in_text(block, part) {
        renderer.trail_at = Some(texts.len());
        renderer.trailing = trailing;
    }
    if let Some(fade) = fade {
        // Each text fades by the characters after it.
        let mut after = 0;
        let mut fades: Vec<Option<Fade>> = (texts.iter().rev())
            .map(|text| {
                let fade = fade.before(after);
                after += text.chars().count();
                fade
            })
            .collect();
        fades.reverse();
        renderer.fades = fades;
    }
    let (gap, body) = match (part, block) {
        (Part::Item(ix), Block::List(list)) => {
            let gap = if ix == 0 {
                renderer.gap_before(block, prev, style.block_gap)
            } else {
                px(0.)
            };
            let item = renderer.list_item(list, ix);
            (gap, item)
        }
        _ => (
            renderer.gap_before(block, prev, style.block_gap),
            renderer.block(block),
        ),
    };
    root(style)
        .id(id)
        .child(div().w_full().pt(gap).child(body))
        .into_any_element()
}

/// The text of each selectable paragraph of part `part` of `block`, in the
/// order and as joined as [`render_part`] numbers and draws them: headings,
/// paragraphs and table cells as their spans read, code and HTML as their
/// source.
pub fn part_texts(block: &Block, part: Part) -> Vec<String> {
    leaves(block, part)
        .into_iter()
        .map(|leaf| leaf.text)
        .collect()
}

/// [`part_texts`] of every block of `doc`, as [`render`] numbers them.
pub fn doc_texts(doc: &Document) -> Vec<String> {
    (doc.blocks.iter())
        .flat_map(|block| part_texts(block, Part::Block))
        .collect()
}

/// Whether part `part` of `block` ends in text, which a trailing box can
/// follow, rather than in a rule or nothing.
pub fn ends_in_text(block: &Block, part: Part) -> bool {
    fn last(blocks: &[Block]) -> bool {
        blocks.last().is_some_and(|b| ends_in_text(b, Part::Block))
    }
    match (part, block) {
        (Part::Item(ix), Block::List(list)) => list.items.get(ix).is_some_and(|i| last(&i.blocks)),
        (_, Block::Paragraph(_) | Block::Heading { .. } | Block::Code { .. } | Block::Html(_)) => {
            true
        }
        (_, Block::Quote { blocks, .. } | Block::Alert { blocks, .. }) => last(blocks),
        (_, Block::List(list)) => list.items.last().is_some_and(|i| last(&i.blocks)),
        (_, Block::Table(table)) => !table.header.is_empty(),
        (_, Block::Aligned { block, .. }) => ends_in_text(block, Part::Block),
        (_, Block::Rule | Block::Details { .. } | Block::Grid(_)) => false,
    }
}

/// A body's id as [`table::Key`] holds it.
fn body_key(id: &ElementId) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// The body's container, in the style's text settings.
fn root(style: &MarkupStyle) -> Div {
    uncolored_root(style).text_color(style.text_color)
}

fn uncolored_root(style: &MarkupStyle) -> Div {
    div()
        .w_full()
        .min_w_0()
        .font_family(style.font_family.clone())
        .font_features(style.text_features.clone())
        .text_size(style.text_size)
        .line_height(relative(style.line_height))
}

struct Renderer<'a> {
    style: &'a MarkupStyle,
    /// Element ids are scoped by the body's root id, so a counter suffices.
    next_id: u64,
    list_depth: usize,
    /// Quotes the block being rendered is inside.
    quote_depth: usize,
    /// Alerts the block being rendered is inside.
    alert_depth: usize,
    /// The body's id, hashed, which names its tables to
    /// [`MarkupStyle::tables`].
    body_key: u64,
    /// Details rendered so far, which numbers the next.
    details: usize,
    /// How the text being rendered is aligned.
    align: Alignment,
    /// Font size of the heading whose text is being rendered.
    heading_size: Option<Pixels>,
    select: Option<SelectBody>,
    /// Selectable paragraphs rendered so far, which numbers the next.
    paragraphs: usize,
    /// Text leaves rendered so far, selectable or not, in the order
    /// [`part_texts`] lists them.
    leaves: usize,
    /// The leaf, counting from 1, that `trailing` follows.
    trail_at: Option<usize>,
    trailing: Option<Trailing>,
    /// How each text leaf fades in, by leaf.
    fades: Vec<Option<Fade>>,
    decorate: Option<Decorate<'a>>,
}

impl<'a> Renderer<'a> {
    fn new(style: &'a MarkupStyle, select: Option<SelectBody>) -> Self {
        Self {
            style,
            next_id: 0,
            list_depth: 0,
            quote_depth: 0,
            alert_depth: 0,
            body_key: 0,
            details: 0,
            align: Alignment::None,
            heading_size: None,
            select,
            paragraphs: 0,
            leaves: 0,
            trail_at: None,
            trailing: None,
            fades: Vec::new(),
            decorate: None,
        }
    }

    fn body(&mut self, doc: &Document) -> Vec<AnyElement> {
        self.blocks(&doc.blocks, self.style.block_gap)
    }

    /// Counts a text leaf, giving it the trailing box if it is the one
    /// the box follows.
    fn leaf(&mut self) -> Option<Trailing> {
        self.leaves += 1;
        (self.trail_at == Some(self.leaves))
            .then(|| self.trailing.take())
            .flatten()
    }

    /// How the leaf last counted fades in.
    fn fade(&self) -> Option<Fade> {
        self.fades
            .get(self.leaves.checked_sub(1)?)
            .cloned()
            .flatten()
    }

    /// What makes the next paragraph selectable, in reading order.
    fn select(&mut self) -> Option<Select> {
        let body = self.select.as_ref()?;
        self.paragraphs += 1;
        Some(Select {
            state: body.state.clone(),
            key: (body.body, self.paragraphs),
            color: body.color,
            registry: body.registry.clone(),
        })
    }

    /// `text` in the surrounding style, selectable like other paragraphs.
    fn plain(&mut self, text: &str) -> InlineText {
        let segment = Segment {
            text: SharedString::from(text.to_owned()),
            ..Segment::default()
        };
        let trailing = self.leaf();
        InlineText::new(vec![segment])
            .selectable(self.select())
            .trailing(trailing)
            .fade(self.fade())
    }

    /// `text`, code in `lang`, in the surrounding style, highlighted when the
    /// style has [`MarkupStyle::syntax`] colors and `lang` a grammar, once
    /// its tokens are known (see [`highlight`]).
    fn code(&mut self, lang: Option<&str>, text: &str) -> AnyElement {
        let colors = (self.style.syntax.as_ref())
            .zip(lang.filter(|l| !l.is_empty()))
            .filter(|_| text.len() <= markup::highlight::MAX_LEN);
        let Some((colors, lang)) = colors else {
            return self.plain(text).into_any_element();
        };
        let trailing = self.leaf();
        highlight::Code {
            at: self.leaves,
            lang: SharedString::from(lang.to_owned()),
            text: SharedString::from(text.to_owned()),
            colors: colors.clone(),
            trailing,
            select: self.select(),
            fade: self.fade(),
        }
        .into_any_element()
    }

    fn id(&mut self) -> ElementId {
        self.next_id += 1;
        ElementId::Integer(self.next_id)
    }

    fn gap_before(&self, block: &Block, prev: Option<&Block>, gap: Pixels) -> Pixels {
        self.style.gap_before(block, prev, gap)
    }

    /// Renders sibling blocks, separated by `gap` (wider above headings).
    fn blocks(&mut self, blocks: &[Block], gap: Pixels) -> Vec<AnyElement> {
        let mut prev: Option<&Block> = None;
        blocks
            .iter()
            .map(|block| {
                let gap = self.gap_before(block, prev, gap);
                prev = Some(block);
                let block = self.block(block);
                div().w_full().pt(gap).child(block).into_any_element()
            })
            .collect()
    }

    fn block(&mut self, block: &Block) -> AnyElement {
        let style = self.style;
        match block {
            Block::Paragraph(spans) => self.text(spans),
            Block::Heading { level, spans } => {
                let scale = style.heading_scale[(*level as usize).clamp(1, 6) - 1];
                self.heading_size = Some(style.text_size * scale);
                let text = self.text(spans);
                self.heading_size = None;
                div()
                    .text_size(style.text_size * scale)
                    .line_height(relative(style.heading_line_height))
                    .font_weight(style.heading_weight)
                    .when_some(style.heading_color, |this, color| this.text_color(color))
                    .when(*level == 6 && style.muted_h6, |this| {
                        this.text_color(style.muted_color)
                    })
                    .when(*level <= style.heading_rule_max_level, |this| {
                        this.pb(style.text_size * scale * 0.3)
                            .border_b_1()
                            .border_color(style.heading_rule_color)
                    })
                    .child(text)
                    .into_any_element()
            }
            Block::List(list) => self.list(list),
            Block::Quote { blocks, source } => {
                self.quote_depth += 1;
                let body = self.blocks(blocks, style.block_gap);
                self.quote_depth -= 1;
                let frame = div()
                    .relative()
                    .pl(style.quote_bar_width + style.quote_padding)
                    .pr(style.quote_padding)
                    .text_color(style.quote_text_color)
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(style.quote_bar_width)
                            .rounded(style.quote_bar_radius)
                            .bg(style.quote_bar_color),
                    );
                match &style.code_copy {
                    Some(look) if style.quote_copy && self.quote_depth == 0 => QuoteBlock {
                        id: self.id(),
                        source: SharedString::from(source.clone()),
                        look: look.clone(),
                        frame,
                        body,
                    }
                    .into_any_element(),
                    _ => frame.children(body).into_any_element(),
                }
            }
            Block::Alert { kind, blocks } => {
                let color = style.alert_colors.get(*kind);
                div()
                    .border_l(style.quote_bar_width)
                    .border_color(color)
                    .py(px(8.) * style.zoom)
                    .px(px(16.) * style.zoom)
                    .child(
                        // A one-line-high title with its octicon, a
                        // paragraph's margin above the body.
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.) * style.zoom)
                            .mb(px(16.) * style.zoom)
                            .line_height(relative(1.))
                            .text_color(color)
                            .font_weight(FontWeight::MEDIUM)
                            .child(
                                svg()
                                    .path(alert_icon(*kind))
                                    .size(px(16.) * style.zoom)
                                    .flex_none()
                                    .text_color(color),
                            )
                            .child(kind.label()),
                    )
                    .children({
                        self.alert_depth += 1;
                        let body = self.blocks(blocks, style.block_gap);
                        self.alert_depth -= 1;
                        body
                    })
                    .into_any_element()
            }
            Block::Code {
                lang,
                filename,
                text,
                trailing_blank_lines,
                closed,
            } => {
                let run = (style.code_run.as_ref().filter(|_| *closed)).and_then(|run| {
                    let command = markup::commands::to_run(lang.as_deref()?, text)?;
                    Some((run.clone(), SharedString::from(command)))
                });
                let code = self.code(lang.as_deref(), text);
                let content = div()
                    .font_family(style.mono_family.clone())
                    .font_features(style.mono_features.clone())
                    .text_size(style.code_text_size)
                    .line_height(relative(style.code_line_height))
                    .child(code);
                let header = style
                    .code_header
                    .as_ref()
                    .zip(lang.as_deref().filter(|l| !l.is_empty()))
                    .map(|(h, lang)| {
                        div()
                            .flex_none()
                            .h(h.height)
                            .px(h.padding_x)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(h.padding_x)
                            .when_some(style.code_border, |this, color| {
                                this.border_b_1().border_color(color)
                            })
                            .text_size(h.text_size)
                            .text_color(h.color)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(SharedString::from(lang.to_owned())),
                            )
                            .when_some(filename.as_ref(), |header, name| {
                                // Keep the basename visible as the pane narrows.
                                header.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis_start()
                                        .child(SharedString::from(name.clone())),
                                )
                            })
                    });
                CodeBlock {
                    id: self.id(),
                    text: SharedString::from(format!("{text}{trailing_blank_lines}")),
                    copy: style.code_copy.clone(),
                    run,
                    frame: self.code_box().flex().flex_col().overflow_hidden(),
                    header,
                    content,
                    inset: self.code_inset(div()),
                    background: style.code_background,
                    default_wrap: style.code_wraps,
                }
                .into_any_element()
            }
            Block::Table(table) => self.table(table),
            Block::Rule => div()
                .py(style.rule_padding)
                .child(div().h(style.rule_height).bg(style.rule_color))
                .into_any_element(),
            Block::Aligned { align, block } => {
                let around = std::mem::replace(&mut self.align, *align);
                let block = self.block(block);
                self.align = around;
                aligned(div(), *align).child(block).into_any_element()
            }
            Block::Details {
                summary, blocks, ..
            } => self.details(summary, blocks),
            Block::Grid(grid) => self.grid(grid),
            Block::Html(html) => div()
                .text_color(style.muted_color)
                .font_family(style.mono_family.clone())
                .font_features(style.mono_features.clone())
                .text_size(style.code_text_size)
                .child(self.plain(html))
                .into_any_element(),
        }
    }

    /// A summary with a chevron that a click opens, and what it holds
    /// while open.
    fn details(&mut self, summary: &[Span], blocks: &[Block]) -> AnyElement {
        let style = self.style;
        let ix = self.details;
        self.details += 1;
        let body = self.select.as_ref().map_or(0, |s| s.body);
        let open = (style.disclosure.as_ref()).is_none_or(|d| (d.is_open)(body, ix));
        let line = style.text_size * style.line_height;
        let size = px(11.) * style.zoom;
        let chevron = if open {
            CHEVRON_DOWN_ICON
        } else {
            CHEVRON_RIGHT_ICON
        };
        let text = self.text(summary);
        let selection = self.select.as_ref().map(|s| s.state.clone());
        let head = div()
            .id(self.id())
            .debug_selector(move || format!("details-{body}-{ix}"))
            .flex()
            .gap(px(5.) * style.zoom)
            .child(
                div()
                    .flex_none()
                    .h(line)
                    .flex()
                    .items_center()
                    .child(svg().path(chevron).size(size).text_color(style.muted_color)),
            )
            // Centered, the summary starts at its chevron all the same.
            .child(aligned(div().min_w_0(), Alignment::Left).child(text))
            .when(self.align == Alignment::Center, |d| d.justify_center())
            .when(self.align == Alignment::Right, |d| d.justify_end())
            .when_some(style.disclosure.clone(), |head, disclosure| {
                head.role(gpui::Role::Button)
                    .aria_expanded(open)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        // A click that ends a drag selected text.
                        if !selection.as_ref().is_some_and(|s| s.read(cx).moved()) {
                            (disclosure.toggle)(body, ix, window, cx);
                        }
                    })
            });
        let held = if open {
            self.blocks(blocks, style.block_gap)
        } else {
            self.pass(blocks);
            Vec::new()
        };
        div()
            .child(head)
            .when(!held.is_empty(), |d| {
                d.child(div().pt(style.block_gap).children(held))
            })
            .into_any_element()
    }

    /// Counts what is in `blocks`, which aren't rendered, so that what
    /// follows is numbered as if they were.
    fn pass(&mut self, blocks: &[Block]) {
        for block in blocks {
            let leaves = leaves(block, Part::Block).len();
            self.leaves += leaves;
            if self.select.is_some() {
                self.paragraphs += leaves;
            }
            self.details += folds(block).len();
        }
    }

    /// A table of blocks. Its columns take the widths they ask for and
    /// share the rest evenly, or without any widths or images, are as wide
    /// as their content.
    fn grid(&mut self, grid: &Grid) -> AnyElement {
        let style = self.style;
        let (pad_x, pad_y) = style.table_cell_padding;
        let sized = grid.widths.iter().any(Option::is_some)
            || grid
                .rows
                .iter()
                .flatten()
                .any(|cell| holds_image(&cell.blocks));
        // A nested table is as plain as one in a quote.
        self.quote_depth += 1;
        let mut rows = Vec::new();
        for (r, row) in grid.rows.iter().enumerate() {
            let mut column = 0;
            let mut cells = Vec::new();
            for (c, cell) in row.iter().enumerate() {
                let around = std::mem::replace(&mut self.align, cell.align);
                let blocks = self.blocks(&cell.blocks, style.text_gap);
                self.align = around;
                let span = cell.span as usize;
                let widths = grid.widths.get(column..column + span).unwrap_or_default();
                column += span;
                let held = aligned(div(), cell.align)
                    .debug_selector(|| format!("grid-cell-{r}-{c}"))
                    .min_w_0()
                    .px(pad_x)
                    .py(pad_y)
                    .border_r_1()
                    .border_b_1()
                    .border_color(style.border_color)
                    .when(r == 0, |d| d.border_t_1())
                    .when(c == 0, |d| d.border_l_1())
                    .when(r % 2 == 1, |d| d.bg(style.table_stripe))
                    .when(cell.header, |d| d.font_weight(style.strong_weight))
                    .children(blocks);
                cells.push(match sized {
                    true => cell_width(held, widths, style.zoom),
                    false => held.col_span(cell.span),
                });
            }
            rows.push(cells);
        }
        self.quote_depth -= 1;
        let table = div().w_full().min_w_0();
        if sized {
            table.children(rows.into_iter().map(|cells| div().flex().children(cells)))
        } else {
            table
                .grid()
                .grid_cols_max_content(grid.widths.len() as u16)
                .children(rows.into_iter().flatten())
        }
        .into_any_element()
    }

    fn code_box(&self) -> gpui::Div {
        let style = self.style;
        div()
            .rounded(style.radius)
            .bg(style.code_background)
            .when_some(style.code_border, |this, color| {
                this.border_1().border_color(color)
            })
    }

    /// `body` padded as code in a block is.
    fn code_inset(&self, body: gpui::Div) -> gpui::Div {
        let style = self.style;
        match style.code_inset {
            Some((top, x, bottom)) => body.pt(top).px(x).pb(bottom),
            None => body.p(style.code_padding),
        }
    }

    fn list(&mut self, list: &List) -> AnyElement {
        // Stack items and their full-width blocks in normal flow. Nested
        // flex columns also measure the text at intrinsic widths.
        let items = (0..list.items.len())
            .map(|ix| self.list_item(list, ix))
            .collect::<Vec<_>>();
        div().children(items).into_any_element()
    }

    /// Item `ix` of `list`, with its marker, spaced from the one before.
    fn list_item(&mut self, list: &List, ix: usize) -> AnyElement {
        let style = self.style;
        let item = &list.items[ix];
        let (item_gap, inner_gap) = if list.tight {
            (style.tight_item_gap, px(0.))
        } else {
            (style.block_gap, style.block_gap)
        };
        let bullet_kind = self.list_depth % 3;
        let numbering = style.numbering[self.list_depth % 3];
        self.list_depth += 1;
        let marker = match (item.task, list.start) {
            // GitHub pulls the checkbox 1.4em left of the text.
            (Some(checked), _) => div()
                .pl(style.list_indent - style.text_size * 1.4)
                .child(self.checkbox(checked))
                .into_any_element(),
            (None, Some(start)) => div()
                .flex()
                .justify_end()
                .pr(style.ordered_marker_gap)
                .when_some(style.marker_color, |this, color| this.text_color(color))
                .child(format!("{}.", ordered_marker(start + ix as u64, numbering)))
                .into_any_element(),
            (None, None) => bullet(
                &style.bullet,
                bullet_kind,
                style.marker_color.unwrap_or(style.text_color),
            ),
        };
        let blocks = self.blocks(&item.blocks, inner_gap);
        self.list_depth -= 1;
        div()
            .when(ix > 0, |this| this.pt(item_gap))
            .flex()
            .child(div().w(style.list_indent).flex_none().child(marker))
            .child(div().flex_1().min_w_0().children(blocks))
            .into_any_element()
    }

    /// A task list item's checkbox.
    fn checkbox(&mut self, checked: bool) -> AnyElement {
        let style = self.style;
        let size = px(13.) * style.zoom;
        // Centered on the text rather than the line box, whose center sits
        // above the text's because of the space reserved for descenders.
        let top = (style.text_size * style.line_height - size) / 2. + px(1.);
        let parts = checkbox_parts(style, checked);
        let check = div()
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .border_1()
            .bg(parts.background)
            .border_color(parts.border)
            .children(parts.icon);
        div()
            .h(style.text_size * style.line_height)
            .pt(top)
            .child(check)
            .into_any_element()
    }

    fn table(&mut self, table: &Table) -> AnyElement {
        match self.fitted_table(table) {
            Some(table) => table,
            None => self.grid_table(table),
        }
    }

    /// The table with each column as wide as its content, sharing the
    /// body's width where that isn't enough.
    fn grid_table(&mut self, table: &Table) -> AnyElement {
        let look = TableLook::of(self.style, table);
        let rows = std::iter::once(&table.header).chain(&table.rows);
        let cells = rows
            .map(|row| row.iter().map(|spans| self.text(spans)).collect())
            .collect();
        table_grid(&look, cells).into_any_element()
    }

    /// The table laid out for the room [`MarkupStyle::tables`] says it
    /// has, where the surface says and the table is the body's own: one
    /// in a list, quote or alert has less room than the body.
    fn fitted_table(&mut self, table: &Table) -> Option<AnyElement> {
        let tools = self.style.tables.clone()?;
        let room = tools.tables.room()?;
        let nested = self.list_depth + self.quote_depth + self.alert_depth > 0;
        if nested || table.alignments.len() < 2 || table.rows.is_empty() {
            return None;
        }
        let key = (self.body_key, self.leaves);
        let rows = || std::iter::once(&table.header).chain(&table.rows);
        let pieces = rows()
            .enumerate()
            .map(|(row_ix, row)| {
                row.iter()
                    .map(|spans| table_pieces(spans, row_ix == 0))
                    .collect()
            })
            .collect();
        let labels = (table.header.iter())
            .map(|spans| self.segments(spans).0)
            .collect();
        let cells = rows()
            .map(|row| row.iter().map(|spans| self.text(spans)).collect())
            .collect();
        Some(
            TableBlock {
                id: self.id(),
                scroll_id: self.id(),
                key,
                tools,
                room,
                look: TableLook::of(self.style, table),
                pieces,
                labels,
                cells,
            }
            .into_any_element(),
        )
    }

    /// Inline content as one wrapped paragraph; web and mail links, and
    /// what cites a file, open on click.
    fn text(&mut self, spans: &[Span]) -> AnyElement {
        let (segments, images) = self.segments(spans);
        let trailing = self.leaf();
        let select = self.select();
        let fade = self.fade();
        if images.is_empty() {
            return InlineText::new(segments)
                .selectable(select)
                .trailing(trailing)
                .fade(fade)
                .into_any_element();
        }
        ImageParagraph {
            id: self.id(),
            segments,
            images,
            select,
            trailing,
            fade,
            align: self.align,
            row: self.style.image_rows,
        }
        .into_any_element()
    }

    /// How `spans` show.
    fn segments(&self, spans: &[Span]) -> (Vec<Segment>, Vec<Image>) {
        let style = self.style;
        let files = style.file_links.as_ref();
        let explicit = style.explicit_link.as_ref();
        let body = self.select.as_ref().map(|s| s.body);
        let card = |target: &str, text: &str| style.link_card.as_ref()?(target, text, body);
        let mut segments = Vec::new();
        let mut images = Vec::new();
        // The card a run of spans with the same link shows, under its first.
        let mut run: Option<(&str, Link)> = None;
        for (i, span) in spans.iter().enumerate() {
            let first = segments.len();
            let fallback = span.image.as_deref().and_then(|src| {
                let own = span.link.as_deref() == Some(src);
                let picture = span.picture.as_deref();
                let themed =
                    picture.and_then(|p| if style.dark { &p.dark } else { &p.light }.as_deref());
                let src = themed.unwrap_or(src);
                let (preview, link) = match card(src, &span.text) {
                    Some(card) => card,
                    None => style.image.as_ref()?(src, body, picture)?,
                };
                images.push(Image {
                    segment: segments.len(),
                    render: preview,
                    own,
                    keep: false,
                });
                own.then_some(link)
            });
            let carded = match span.link.as_deref() {
                Some(url) if span.image.is_none() && !is_openable(url) => match &run {
                    Some((at, link)) if *at == url => Some(link.clone()),
                    _ => {
                        let same = |s: &&Span| s.link == span.link && s.image.is_none();
                        let text: String = spans[i..]
                            .iter()
                            .take_while(same)
                            .map(|s| &*s.text)
                            .collect();
                        card(url, &text).map(|(render, link)| {
                            // Alone in its paragraph, the link's text gives
                            // way to its card, as an image's alt text does.
                            let alone = spans
                                .iter()
                                .enumerate()
                                .all(|(j, s)| j == i || s.text.trim().is_empty());
                            images.push(Image {
                                segment: segments.len(),
                                render,
                                own: true,
                                keep: !alone,
                            });
                            link
                        })
                    }
                },
                _ => None,
            };
            run = span.link.as_deref().zip(carded.clone());
            let link = match span.link.as_deref() {
                Some(url) if is_openable(url) => match &style.url_link {
                    Some(link) => link(url),
                    None => (style.web_link.as_ref())
                        .and_then(|resolve| resolve(url))
                        .or_else(|| Some(Link::Url(url.to_owned().into()))),
                },
                Some(_) if fallback.is_some() => fallback,
                Some(_) if carded.is_some() => carded,
                Some(url) => files
                    .and_then(|files| files(url, false))
                    .or_else(|| explicit.and_then(|resolve| resolve(url))),
                None if span.style.code => files.and_then(|files| files(&span.text, false)),
                None => None,
            };
            let base = Segment {
                weight: span.style.strong.then_some(style.strong_weight),
                color: style.strong_color.filter(|_| span.style.strong),
                italic: span.style.emph,
                strike: span.style.strike,
                ..Segment::default()
            };
            if span.style.code || span.style.kbd {
                // Code in a heading keeps the heading's size, with less
                // padding.
                let heading_code = self.heading_size.map(|size| InlineBox {
                    scale: 1.,
                    color: style.inline_code.color,
                    chip: Chip {
                        pad_x: size * 0.2,
                        pad_top: px(0.),
                        pad_bottom: px(0.),
                        ..style.inline_code.chip.clone()
                    },
                });
                let inline = heading_code.as_ref().unwrap_or(&style.inline_code);
                segments.push(Segment {
                    text: span.text.clone().into(),
                    scale: Some(inline.scale),
                    color: match link {
                        Some(_) => Some(style.link_color),
                        None => inline.color,
                    },
                    chip: Some(Chip {
                        border: match span.style.kbd {
                            true => Some(style.border_color),
                            false => inline.chip.border,
                        },
                        ..inline.chip.clone()
                    }),
                    family: Some(style.mono_family.clone()),
                    features: Some(style.mono_features.clone()),
                    link,
                    ..base
                });
            } else if span.link.is_some() {
                segments.push(Segment {
                    text: span.text.clone().into(),
                    color: link.as_ref().map(|_| style.link_color).or(base.color),
                    underline: link.is_some() && style.link_underline,
                    link,
                    ..base
                });
            } else {
                let plain = |segments: &mut Vec<Segment>, text: &str| {
                    for (run, kind) in runs(text) {
                        segments.push(Segment {
                            text: run.to_owned().into(),
                            scale: (kind == Run::Emoji).then_some(style.emoji_scale),
                            ..base.clone()
                        });
                    }
                };
                if let Some(decorated) = self.decorate.and_then(|d| d(&span.text)) {
                    for segment in decorated {
                        match segment.chip.is_none() && segment.color.is_none() {
                            true => plain(&mut segments, &segment.text),
                            false => segments.push(Segment {
                                weight: base.weight,
                                italic: base.italic,
                                ..segment
                            }),
                        }
                    }
                    continue;
                }
                let mut at = 0;
                let cited = files.into_iter().flat_map(|files| {
                    markup::file_links::candidates(&span.text)
                        .into_iter()
                        .filter_map(|range| Some((files(&span.text[range.clone()], true)?, range)))
                });
                for (link, range) in cited.collect::<Vec<_>>() {
                    plain(&mut segments, &span.text[at..range.start]);
                    segments.push(Segment {
                        text: span.text[range.clone()].to_owned().into(),
                        color: Some(style.link_color),
                        underline: style.link_underline,
                        link: Some(link),
                        ..base.clone()
                    });
                    at = range.end;
                }
                plain(&mut segments, &span.text[at..]);
            }
            if span.style.sub || span.style.sup {
                for segment in &mut segments[first..] {
                    segment.scale = Some(segment.scale.unwrap_or(1.) * SCRIPT);
                    segment.rise = if span.style.sub { -0.15 } else { 0.35 };
                }
            }
        }
        (segments, images)
    }
}

#[derive(Debug, PartialEq)]
enum Run {
    Text,
    Emoji,
}

/// Splits plain text into emoji and other text.
fn runs(text: &str) -> Vec<(&str, Run)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((ix, c)) = chars.next() {
        if !is_emoji(c) {
            continue;
        }
        let mut end = ix + c.len_utf8();
        // Variation selectors, joiners and the pictographs they join.
        while let Some(&(at, n)) = chars.peek() {
            if !(is_emoji(n) || matches!(n, '\u{fe0f}' | '\u{200d}' | '\u{20e3}')) {
                break;
            }
            end = at + n.len_utf8();
            chars.next();
        }
        if start < ix {
            out.push((&text[start..ix], Run::Text));
        }
        out.push((&text[ix..end], Run::Emoji));
        start = end;
    }
    if start < text.len() {
        out.push((&text[start..], Run::Text));
    }
    out
}

struct CheckboxParts {
    background: Hsla,
    border: Hsla,
    icon: Option<gpui::Svg>,
}

/// The visual parts of a task list checkbox for `checked`.
fn checkbox_parts(style: &MarkupStyle, checked: bool) -> CheckboxParts {
    if checked {
        CheckboxParts {
            background: style.checkbox_checked,
            border: style.checkbox_checked,
            icon: Some(
                svg()
                    .path(CHECK_ICON)
                    .size(px(11.) * style.zoom)
                    .text_color(style.checkbox_check),
            ),
        }
    } else {
        CheckboxParts {
            background: style.checkbox_unchecked_background,
            border: style.checkbox_unchecked_border,
            icon: None,
        }
    }
}

fn alert_icon(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::Note => ALERT_NOTE_ICON,
        AlertKind::Tip => ALERT_TIP_ICON,
        AlertKind::Important => ALERT_IMPORTANT_ICON,
        AlertKind::Warning => ALERT_WARNING_ICON,
        AlertKind::Caution => ALERT_CAUTION_ICON,
    }
}

/// The size of a sub- or superscript relative to the text around it.
const SCRIPT: f32 = 0.8;

/// `element` with its text aligned as `align` says.
fn aligned(element: Div, align: Alignment) -> Div {
    match align {
        Alignment::None => element,
        Alignment::Left => element.text_left(),
        Alignment::Center => element.text_center(),
        Alignment::Right => element.text_right(),
    }
}

/// The block `block` aligns, or itself.
fn unaligned(block: &Block) -> &Block {
    match block {
        Block::Aligned { block, .. } => unaligned(block),
        block => block,
    }
}

fn holds_image(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match unaligned(block) {
        Block::Paragraph(spans) | Block::Heading { spans, .. } => {
            spans.iter().any(|s| s.image.is_some())
        }
        Block::Quote { blocks, .. } | Block::Details { blocks, .. } => holds_image(blocks),
        Block::List(list) => list.items.iter().any(|item| holds_image(&item.blocks)),
        Block::Grid(_) => true,
        _ => false,
    })
}

/// `cell` as wide as the columns it is across ask for.
fn cell_width(cell: Div, widths: &[Option<Length>], zoom: f32) -> Div {
    let percent = |w: &Option<Length>| match w {
        Some(Length::Percent(n)) => Some(f32::from(*n) / 100.),
        _ => None,
    };
    let pixels = |w: &Option<Length>| match w {
        Some(Length::Pixels(n)) => Some(*n as f32),
        _ => None,
    };
    if let Some(part) = widths.iter().map(percent).sum::<Option<f32>>() {
        cell.w(relative(part))
    } else if let Some(width) = widths.iter().map(pixels).sum::<Option<f32>>() {
        cell.w(px(width) * zoom)
    } else {
        // A share of what is left for each column.
        let mut cell = cell.flex_1();
        cell.style().flex_grow = Some(widths.len().max(1) as f32);
        cell
    }
}

fn is_text(block: &Block) -> bool {
    matches!(
        block,
        Block::Paragraph(_) | Block::Heading { .. } | Block::List(_)
    )
}

/// A disc, ring or square (`kind` 0, 1, 2) in CSS list marker style.
fn bullet(bullet: &Bullet, kind: usize, color: Hsla) -> AnyElement {
    let shape = div().size(bullet.size).ml(bullet.left).mt(bullet.top);
    match kind {
        1 => shape
            .rounded_full()
            .border(bullet.ring_width)
            .border_color(color),
        0 => shape.rounded_full().bg(color),
        _ => shape.bg(color),
    }
    .into_any_element()
}

/// The marker for item `number` of an ordered list; numbers out of the
/// numbering's range fall back to decimal.
fn ordered_marker(number: u64, numbering: Numbering) -> String {
    match numbering {
        Numbering::Alpha if number > 0 => {
            let mut n = number;
            let mut letters = Vec::new();
            while n > 0 {
                n -= 1;
                letters.push(b'a' + (n % 26) as u8);
                n /= 26;
            }
            letters.iter().rev().map(|&b| b as char).collect()
        }
        Numbering::Roman if (1..4000).contains(&number) => {
            let mut n = number;
            let mut out = String::new();
            for (value, numeral) in [
                (1000, "m"),
                (900, "cm"),
                (500, "d"),
                (400, "cd"),
                (100, "c"),
                (90, "xc"),
                (50, "l"),
                (40, "xl"),
                (10, "x"),
                (9, "ix"),
                (5, "v"),
                (4, "iv"),
                (1, "i"),
            ] {
                while n >= value {
                    out.push_str(numeral);
                    n -= value;
                }
            }
            out
        }
        _ => number.to_string(),
    }
}

/// An image among a paragraph's segments.
struct Image {
    /// The segment that holds its alt text.
    segment: usize,
    render: RenderPreview,
    /// Whether its link goes to its own source rather than to a destination
    /// the document wrapped it in.
    own: bool,
    /// Whether its text stays in the paragraph, linked, with the card
    /// under it.
    keep: bool,
}

/// Resolve the image and its fallback together so remeasurement sees
/// exactly the content that will be painted.
#[derive(IntoElement)]
struct ImageParagraph {
    id: ElementId,
    segments: Vec<Segment>,
    images: Vec<Image>,
    select: Option<Select>,
    trailing: Option<Trailing>,
    fade: Option<Fade>,
    align: Alignment,
    /// Whether its images go side by side.
    row: bool,
}

impl RenderOnce for ImageParagraph {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut previews = Vec::new();
        let mut images = self.images.into_iter().peekable();
        let mut end = 0;
        for (ix, alt) in self.segments.iter_mut().enumerate() {
            let start = end;
            end += alt.text.len();
            let Some(image) = images.next_if(|image| image.segment == ix) else {
                continue;
            };
            let Some(Preview { element, zoom }) = (image.render)(window, cx) else {
                continue;
            };
            let mut preview = element.id(ix).aria_label(alt.text.clone());
            let link = match image.keep {
                true => alt.link.clone(),
                false => {
                    alt.hidden = true;
                    if let Some(select) = &self.select {
                        preview = preview.child(select.clone().replacement(start..end));
                    }
                    alt.link.take()
                }
            };
            // A click that ends a drag over the image selected its text.
            let selection = self.select.as_ref().map(|s| s.state.clone());
            if let Some(zoom) = zoom.filter(|_| image.own || link.is_none()) {
                preview = preview.role(gpui::Role::Button).cursor_pointer().on_click(
                    move |_, window, cx| {
                        if !selection.as_ref().is_some_and(|s| {
                            let s = s.read(cx);
                            s.moved() || s.range().is_some()
                        }) {
                            zoom(window, cx);
                        }
                    },
                );
            } else if let Some(link) = link {
                if let Link::Action(action) = &link {
                    let action = action.clone();
                    preview = preview.tooltip(move |window, cx| (action.tooltip)(window, cx));
                }
                preview = preview.role(gpui::Role::Link).cursor_pointer().on_click(
                    move |_, window, cx| {
                        if !selection.as_ref().is_some_and(|s| {
                            let s = s.read(cx);
                            s.moved() || s.range().is_some()
                        }) {
                            link.open(window, cx);
                        }
                    },
                );
            } else {
                preview = preview.role(gpui::Role::Image);
            }
            previews.push(preview);
        }
        // The spaces between images in a row take no line of their own.
        if self.row
            && !previews.is_empty()
            && (self.segments.iter()).all(|s| s.hidden || s.text.trim().is_empty())
        {
            self.segments.iter_mut().for_each(|s| s.hidden = true);
        }
        let replaced = self.segments.last().is_some_and(|s| s.hidden);
        let text = InlineText::new(self.segments)
            .blank_line(replaced.then_some(px(0.)))
            .selectable(self.select)
            .trailing(self.trailing)
            .fade(self.fade);
        div()
            .id(self.id)
            .flex()
            .flex_col()
            .w_full()
            .child(text)
            .map(|d| match self.row {
                true => d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_x(px(4.))
                        .when(self.align == Alignment::Center, |d| d.justify_center())
                        .when(self.align == Alignment::Right, |d| d.justify_end())
                        .children(previews),
                ),
                false => d.children(previews),
            })
    }
}

/// Web and mail links can go straight to the system opener. Other targets
/// go through the renderer's optional link resolvers.
fn is_openable(url: &str) -> bool {
    ["https://", "http://", "mailto:"].iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    })
}

/// A code block defers layout until it can read its wrap override.
#[derive(IntoElement)]
struct CodeBlock {
    id: ElementId,
    text: SharedString,
    copy: Option<CodeCopy>,
    /// What runs its commands, and those.
    run: Option<(CodeRun, SharedString)>,
    frame: Div,
    header: Option<Div>,
    content: Div,
    inset: Div,
    background: Hsla,
    default_wrap: bool,
}

impl RenderOnce for CodeBlock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The body scopes this id to the message part. Neither its text nor
        // the presence of highlighting participates in the key.
        let choice = self
            .copy
            .as_ref()
            .map(|_| window.use_keyed_state(self.id.clone(), cx, |_, _| None::<bool>));
        let wrapped = choice
            .as_ref()
            .and_then(|state| *state.read(cx))
            .unwrap_or(self.default_wrap);
        let body = if wrapped {
            self.inset
                .debug_selector(|| "wrapped-code".into())
                .child(self.content)
                .into_any_element()
        } else {
            chasm_ui::scroll_edges::shaded(
                self.inset
                    .debug_selector(|| "scrollable-code".into())
                    .id(self.id.clone())
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .flex()
                    .child(self.content.flex_none().whitespace_nowrap()),
            )
            .fading_into(self.background)
            .into_any_element()
        };
        let (Some(look), Some(choice)) = (self.copy, choice) else {
            return self.frame.children(self.header).child(body);
        };
        let copied = window.use_keyed_state(self.id, cx, |_, _| CopyState::default());
        // Unique on screen, as hover groups must be.
        let group = SharedString::from(format!("code-copy-{}", copied.entity_id()));
        let (shown, since) = {
            let state = copied.read(cx);
            (state.at.is_some(), state.edge)
        };
        let one_line = !self.text.trim_end().contains('\n');
        let count = if self.run.is_some() { 3. } else { 2. };
        // The first, so the others are where they are on every block.
        let run = (self.run).map(|(run, command)| run_button(&look, run, command));
        let buttons = div()
            .id(group.clone())
            .flex()
            .flex_none()
            .children(run)
            .child(wrap_button(&look, wrapped, choice))
            .child(copy_button(
                &look, "code", shown, since, copied, self.text, &group,
            ));
        match self.header {
            Some(header) => self.frame.child(header.child(buttons)).child(body),
            None => {
                let block = SharedString::from(format!("{group}-block"));
                let buttons = if shown {
                    buttons
                } else {
                    Hover::revealed(buttons, &block)
                };
                let column = div()
                    .flex_none()
                    .w(look.height * count + look.inset)
                    .flex()
                    .justify_start()
                    .when(one_line, |d| d.items_center())
                    .when(!one_line, |d| d.items_start().pt(look.inset))
                    .child(buttons);
                self.frame
                    .group(block.clone())
                    .child(Hover::probe(block))
                    .child(
                        div()
                            .flex()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .debug_selector(|| "code-body".to_owned())
                                    .child(body),
                            )
                            .child(column),
                    )
            }
        }
    }
}

fn run_button(look: &CodeCopy, run: CodeRun, command: SharedString) -> gpui::Stateful<Div> {
    let (hover, hover_color) = (look.hover_background, look.hover_color);
    div()
        .id("run-code")
        .debug_selector(|| "run-code".to_owned())
        .group("run-code")
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(look.height)
        .rounded(look.radius)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(
            svg()
                .path(run.icon)
                .size(look.icon_size)
                .text_color(look.color)
                .group_hover("run-code", move |s| s.text_color(hover_color)),
        )
        .tooltip_beside(|_, cx| {
            chasm_ui::tip::labelled("Run in terminal", None::<SharedString>, cx)
        })
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            // A double click runs it once.
            if event.click_count() < 2 {
                (run.run)(&command, window, cx);
            }
        })
}

fn wrap_button(
    look: &CodeCopy,
    wrapped: bool,
    choice: Entity<Option<bool>>,
) -> gpui::Stateful<Div> {
    let label = if wrapped {
        "Disable line wrap"
    } else {
        "Wrap lines"
    };
    let hover = look.hover_background;
    div()
        .id("wrap-code")
        .debug_selector(move || if wrapped { "unwrap-code" } else { "wrap-code" }.to_owned())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(look.height)
        .rounded(look.radius)
        .cursor_pointer()
        .when(wrapped, |d| d.bg(hover))
        .hover(move |s| s.bg(hover))
        .child(
            svg()
                .path(look.wrap_icon.clone())
                .size(look.icon_size)
                .text_color(if wrapped {
                    look.hover_color
                } else {
                    look.color
                }),
        )
        .tooltip_beside(move |_, cx| chasm_ui::tip::labelled(label, None::<SharedString>, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            choice.update(cx, |choice, cx| {
                *choice = Some(!wrapped);
                cx.notify();
            });
        })
}

/// A quote not inside another, with [`MarkupStyle::quote_copy`]'s
/// button, which copies `source`, and a note of it for a right-click
/// menu (see [`pressed_quote`]).
#[derive(IntoElement)]
struct QuoteBlock {
    id: ElementId,
    source: SharedString,
    look: CodeCopy,
    /// The quote's box and bar.
    frame: Div,
    body: Vec<AnyElement>,
}

impl RenderOnce for QuoteBlock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let look = self.look;
        let copied = window.use_keyed_state(self.id, cx, |_, _| CopyState::default());
        // Unique on screen, as hover groups must be.
        let group = SharedString::from(format!("quote-copy-{}", copied.entity_id()));
        let (shown, since) = {
            let state = copied.read(cx);
            (state.at.is_some(), state.edge)
        };
        let source = self.source.clone();
        let button = copy_button(&look, "quote", shown, since, copied, self.source, &group);
        let block = SharedString::from(format!("{group}-block"));
        let button = if shown {
            button
        } else {
            Hover::revealed(button, &block)
        };
        self.frame
            .group(block.clone())
            .debug_selector(|| "quote".to_owned())
            .child(Hover::probe(block))
            .child(
                div()
                    .flex()
                    .gap(look.inset)
                    .child(div().flex_1().min_w_0().children(self.body))
                    .child(div().flex_none().w(look.height).child(button)),
            )
            .on_mouse_down(MouseButton::Right, move |event, _, cx| {
                cx.set_global(PressedQuote {
                    at: event.position,
                    source: source.clone(),
                });
            })
    }
}

/// A card's label's size relative to the body's text.
const CARD_LABEL: f32 = 0.82;

/// What a table's cells and cards take from the body's style.
struct TableLook {
    alignments: Vec<Alignment>,
    background: Hsla,
    border: Hsla,
    stripe: Hsla,
    muted: Hsla,
    /// A cell's horizontal and vertical padding.
    pad: (Pixels, Pixels),
    radius: Pixels,
    strong: FontWeight,
    text_size: Pixels,
    /// The gap between cards.
    gap: Pixels,
    font_family: SharedString,
    text_features: FontFeatures,
    mono_family: SharedString,
    mono_features: FontFeatures,
    code_scale: f32,
    chip_pad: Pixels,
}

impl TableLook {
    fn of(style: &MarkupStyle, table: &Table) -> Self {
        Self {
            alignments: table.alignments.clone(),
            background: style.background,
            border: style.border_color,
            stripe: style.table_stripe,
            muted: style.muted_color,
            pad: style.table_cell_padding,
            radius: style.radius,
            strong: style.strong_weight,
            text_size: style.text_size,
            gap: style.text_gap,
            font_family: style.font_family.clone(),
            text_features: style.text_features.clone(),
            mono_family: style.mono_family.clone(),
            mono_features: style.mono_features.clone(),
            code_scale: style.inline_code.scale,
            chip_pad: style.inline_code.chip.pad_x,
        }
    }
}

/// The box of the cell at `row_ix` and `col_ix`, the header being row 0.
fn table_cell(look: &TableLook, row_ix: usize, col_ix: usize) -> Div {
    let (pad_x, pad_y) = look.pad;
    let cell = div()
        .debug_selector(|| format!("table-cell-{row_ix}-{col_ix}"))
        .px(pad_x)
        .py(pad_y)
        .border_r_1()
        .border_b_1()
        .border_color(look.border)
        .when(row_ix == 0, |this| {
            this.border_t_1().font_weight(look.strong)
        })
        .when(col_ix == 0, |this| this.border_l_1())
        // Body rows alternate, starting unshaded.
        .when(row_ix > 0 && row_ix.is_multiple_of(2), |this| {
            this.bg(look.stripe)
        });
    match look.alignments.get(col_ix) {
        // Header cells default to centered, as in browsers.
        Some(Alignment::None) if row_ix == 0 => cell.text_center(),
        Some(Alignment::Center) => cell.text_center(),
        Some(Alignment::Right) => cell.text_right(),
        _ => cell,
    }
}

/// `cells`, the header's first, as a table with each column as wide as
/// its content, sharing the body's width where that isn't enough.
fn table_grid(look: &TableLook, cells: Vec<Vec<AnyElement>>) -> Div {
    let cells = cells.into_iter().enumerate().flat_map(|(row_ix, row)| {
        (row.into_iter().enumerate())
            .map(move |(col_ix, text)| table_cell(look, row_ix, col_ix).child(text))
    });
    // Give the tracks a definite width budget. Each track grows up to
    // its natural width, leaving more room for columns with longer cells.
    div()
        .w_full()
        .min_w_0()
        .grid()
        .grid_cols_max_content(look.alignments.len() as u16)
        .children(cells.collect::<Vec<_>>())
}

/// `cells` as a table `outer` wide whose columns' text is `widths` wide,
/// in proportion if its parent makes it narrower.
fn table_fitted(
    look: &TableLook,
    cells: Vec<Vec<AnyElement>>,
    metrics: &table::Metrics,
    widths: &[f32],
    outer: f32,
) -> Div {
    let rows = cells.into_iter().enumerate().map(|(row_ix, row)| {
        let cells = row.into_iter().enumerate().map(|(col_ix, text)| {
            let width = widths.get(col_ix).copied().unwrap_or(0.);
            // The first column has the table's left border too.
            let edge = if col_ix == 0 { 1. } else { 0. };
            table_cell(look, row_ix, col_ix)
                .w(px(metrics.cell(width) + edge))
                .min_w_0()
                .child(text)
        });
        div().flex().children(cells)
    });
    div().w(px(outer)).max_w_full().children(rows)
}

/// A card for each body row of `cells`: its first cell as the heading,
/// the others under their columns' headers, which `labels` holds.
fn table_cards(look: &TableLook, cells: Vec<Vec<AnyElement>>, labels: &[Vec<Segment>]) -> Div {
    let (pad_x, pad_y) = look.pad;
    let label = |col_ix: usize| {
        labels.get(col_ix).map(|segments| {
            div()
                .text_size(look.text_size * CARD_LABEL)
                .font_weight(look.strong)
                .text_color(look.muted)
                .child(InlineText::new(segments.clone()))
        })
    };
    // The header's cells show as the labels.
    let cards = cells.into_iter().enumerate().skip(1).map(|(row_ix, row)| {
        let mut card = div()
            .debug_selector(|| format!("table-card-{row_ix}"))
            .border_1()
            .border_color(look.border)
            .rounded(look.radius)
            .overflow_hidden()
            .pb(pad_y);
        for (col_ix, text) in row.into_iter().enumerate() {
            card = card.child(if col_ix == 0 {
                div()
                    .px(pad_x)
                    .py(pad_y)
                    .bg(look.stripe)
                    .border_b_1()
                    .border_color(look.border)
                    .children(label(col_ix))
                    .child(div().font_weight(look.strong).child(text))
            } else {
                div()
                    .px(pad_x)
                    .pt(pad_y * 1.5)
                    .children(label(col_ix))
                    .child(text)
            });
        }
        card
    });
    div().flex().flex_col().gap(look.gap).children(cards)
}

/// A cell's text as the runs [`table::Metrics`] measures.
fn table_pieces(spans: &[Span], header: bool) -> Vec<table::Piece> {
    (spans.iter())
        .map(|span| table::Piece {
            text: span.text.clone(),
            face: match span.style {
                style if style.code => table::Face::Code,
                style if header || style.strong => table::Face::Strong,
                _ => table::Face::Plain,
            },
        })
        .collect()
}

/// A table of a body with [`MarkupStyle::tables`], laid out when it
/// renders: only then can its text be measured.
#[derive(IntoElement)]
struct TableBlock {
    id: ElementId,
    scroll_id: ElementId,
    key: table::Key,
    tools: TableTools,
    room: TableRoom,
    look: TableLook,
    /// Each cell's text, the header's first.
    pieces: Vec<Vec<Vec<table::Piece>>>,
    /// The header's cells, for the cards' labels.
    labels: Vec<Vec<Segment>>,
    cells: Vec<Vec<AnyElement>>,
}

/// A table's measure, and what it was taken of.
#[derive(Default)]
struct TableMeasure(Option<(u64, Rc<table::Metrics>)>);

impl TableBlock {
    /// What the table's measure depends on, hashed.
    fn stamp(&self) -> u64 {
        let look = &self.look;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.pieces.hash(&mut hasher);
        (&look.font_family, &look.mono_family).hash(&mut hasher);
        for size in [
            f32::from(look.text_size),
            look.code_scale,
            f32::from(look.pad.0),
            f32::from(look.chip_pad),
        ] {
            size.to_bits().hash(&mut hasher);
        }
        hasher.finish()
    }

    fn measure(&self, window: &Window) -> table::Metrics {
        let look = &self.look;
        let text_system = window.text_system();
        let mut seen = HashMap::<(String, table::Face), f32>::new();
        let mut width = |text: &str, face: table::Face| {
            *seen.entry((text.to_owned(), face)).or_insert_with(|| {
                let (family, features, weight, size) = match face {
                    table::Face::Code => (
                        &look.mono_family,
                        &look.mono_features,
                        FontWeight::NORMAL,
                        look.text_size * look.code_scale,
                    ),
                    table::Face::Strong => (
                        &look.font_family,
                        &look.text_features,
                        look.strong,
                        look.text_size,
                    ),
                    table::Face::Plain => (
                        &look.font_family,
                        &look.text_features,
                        FontWeight::NORMAL,
                        look.text_size,
                    ),
                };
                let run = gpui::TextRun {
                    len: text.len(),
                    font: gpui::Font {
                        family: family.clone(),
                        features: features.clone(),
                        fallbacks: None,
                        weight,
                        style: gpui::FontStyle::Normal,
                    },
                    color: Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = text_system.shape_line(text.to_owned().into(), size, &[run], None);
                f32::from(line.width)
            })
        };
        let size = f32::from(look.text_size);
        let sizes = table::Sizes {
            pad: f32::from(look.pad.0),
            ch: size * 0.52,
            chip: f32::from(look.chip_pad),
        };
        table::Metrics::of(&self.pieces, look.alignments.len(), sizes, &mut width)
    }
}

impl RenderOnce for TableBlock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let measure = window.use_keyed_state(self.id.clone(), cx, |_, _| TableMeasure::default());
        let stamp = self.stamp();
        let known = (measure.read(cx).0.as_ref())
            .filter(|(of, _)| *of == stamp)
            .map(|(_, metrics)| metrics.clone());
        let metrics = known.unwrap_or_else(|| {
            let metrics = Rc::new(self.measure(window));
            measure.update(cx, |m, _| m.0 = Some((stamp, metrics.clone())));
            metrics
        });
        let look = &self.look;
        let Some(plan) = metrics.plan(self.room) else {
            return table_grid(look, self.cells).into_any_element();
        };
        let (tables, key, tools) = (self.tools.tables.clone(), self.key, &self.tools);
        let choice = tables.choice(key);
        let cards = plan.stackable && choice.cards.unwrap_or(plan.cards);
        let wide = plan.wide.as_ref().filter(|_| choice.wide && !cards);
        let column = f32::from(self.room.column);

        // Unique on screen, as hover groups must be.
        let group = SharedString::from(format!("table-tools-{}-{}", key.0, key.1));
        let tool = |id: &'static str, icon: &SharedString, label: &'static str| {
            let glyph = SharedString::from(format!("{group}-{id}"));
            let (color, hover_color, hover_background) =
                (tools.color, tools.hover_color, tools.hover_background);
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .group(glyph.clone())
                .flex()
                .items_center()
                .justify_center()
                .size(tools.height)
                .rounded(tools.radius)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_background))
                .child(
                    svg()
                        .path(icon.clone())
                        .size(tools.icon_size)
                        .flex_none()
                        .text_color(color)
                        .group_hover(glyph, move |s| s.text_color(hover_color)),
                )
                .tooltip_beside(move |_, cx| {
                    chasm_ui::tip::labelled(label, None::<SharedString>, cx)
                })
        };
        let choose = |choice: table::Choice| {
            let tables = tables.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                tables.choose(key, choice);
                window.refresh();
            }
        };
        let mut buttons = Vec::new();
        if plan.stackable {
            let (icon, label) = if cards {
                (&tools.table_icon, "Show as Table")
            } else {
                (&tools.cards_icon, "Show as Cards")
            };
            buttons.push(
                tool("table-cards", icon, label).on_click(choose(table::Choice {
                    cards: Some(!cards),
                    ..choice
                })),
            );
        }
        if plan.wide.is_some() && !cards {
            let (icon, label) = if wide.is_some() {
                (&tools.narrow_icon, "Fit to Text Width")
            } else {
                (&tools.widen_icon, "Widen Table")
            };
            buttons.push(
                tool("table-widen", icon, label).on_click(choose(table::Choice {
                    wide: wide.is_none(),
                    ..choice
                })),
            );
        }

        let (body, breakout) = if cards {
            (table_cards(look, self.cells, &self.labels), 0.)
        } else {
            let (widths, outer) = match wide {
                Some((widths, outer)) => (widths, *outer),
                None => (&plan.widths, plan.outer),
            };
            let table = table_fitted(look, self.cells, &metrics, widths, outer);
            let table = if wide.is_none() && outer > column + 0.5 {
                // Even a few characters a column don't fit: it scrolls
                // sideways.
                div().child(
                    div()
                        .id(self.scroll_id)
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .flex()
                        .child(table.max_w(px(outer)).flex_none()),
                )
            } else {
                table
            };
            (
                table,
                ((outer - column) / 2.).max(0.) * f32::from(wide.is_some() as u8),
            )
        };
        if buttons.is_empty() {
            return body.into_any_element();
        }
        // A pill across the table's top edge, at its right corner. The
        // group reaches as far above the table as the pill does, so the
        // pointer stays on it while on the pill.
        let rise = (tools.height + px(4.)) / 2.;
        let pill = div()
            .absolute()
            .top_0()
            .right(look.pad.0 * 0.5)
            .flex()
            .gap(px(1.))
            .p(px(1.))
            .rounded(tools.radius + px(2.))
            .bg(look.background)
            .border_1()
            .border_color(look.border)
            .children(buttons);
        div()
            .relative()
            .group(group.clone())
            .mx(px(-breakout))
            .mt(-rise)
            .pt(rise)
            .child(Hover::probe(group.clone()))
            .child(body)
            .child(Hover::revealed(pill, &group))
            .into_any_element()
    }
}

/// The quote the latest right-click pressed on, if it has a Copy button.
struct PressedQuote {
    at: Point<Pixels>,
    source: SharedString,
}

impl Global for PressedQuote {}

/// The markdown [`MarkupStyle::quote_copy`] copies of the quote a
/// right-click at `at` pressed on, for a menu that the click opens: quotes
/// note it before the elements around them hear of the click.
pub fn pressed_quote(at: Point<Pixels>, cx: &App) -> Option<SharedString> {
    let pressed = cx.try_global::<PressedQuote>()?;
    (pressed.at == at).then(|| pressed.source.clone())
}

/// Whether a code block or quote just copied, and when that last changed.
#[derive(Default)]
struct CopyState {
    /// When the latest copy was made, while the button says so.
    at: Option<Instant>,
    /// When the button began or stopped saying so, for its crossfade.
    edge: Option<Instant>,
}

/// The Copy button of a code block or quote, `kind`, of `text`, saying
/// "Copied" while `shown`: `copied` holds when it last copied, for
/// [`CodeCopy::copied_for`].
fn copy_button(
    look: &CodeCopy,
    kind: &'static str,
    shown: bool,
    since: Option<Instant>,
    copied: Entity<CopyState>,
    text: SharedString,
    group: &SharedString,
) -> gpui::Stateful<Div> {
    let label = SharedString::from(if shown {
        "Copied".to_owned()
    } else {
        format!("Copy {kind}")
    });
    let (hover_color, copied_for) = (look.hover_color, look.copied_for);
    div()
        .id(SharedString::from(format!("copy-{kind}")))
        .debug_selector(move || {
            if shown {
                format!("{kind}-copied")
            } else {
                format!("copy-{kind}")
            }
        })
        .group(group.clone())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(look.height)
        .rounded(look.radius)
        .cursor_pointer()
        .when(!shown, |d| d.hover(|s| s.bg(look.hover_background)))
        .child(chasm_ui::fade::crossfade(
            format!("{group}-glyph"),
            look.icon_size,
            svg()
                .path(look.icon.clone())
                .size(look.icon_size)
                .flex_none()
                .text_color(look.color)
                .group_hover(group.clone(), |s| s.text_color(hover_color)),
            svg()
                .path(look.copied_icon.clone())
                .size(look.icon_size)
                .flex_none()
                .text_color(look.copied_color),
            shown,
            since,
        ))
        .tooltip_beside(move |_, cx| {
            chasm_ui::tip::labelled(label.clone(), None::<SharedString>, cx)
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            let at = Instant::now();
            copied.update(cx, |c, cx| {
                if c.at.is_none() {
                    c.edge = Some(at);
                }
                c.at = Some(at);
                cx.notify();
            });
            let copied = copied.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(copied_for).await;
                copied.update(cx, |c, cx| {
                    // A later copy keeps it for its own time.
                    if c.at == Some(at) {
                        c.at = None;
                        c.edge = Some(Instant::now());
                        cx.notify();
                    }
                });
            })
            .detach();
        })
}

#[cfg(test)]
mod tests {
    use super::Numbering::{Alpha, Decimal, Roman};
    use super::{Run, is_openable, ordered_marker, runs};

    use gpui::{ParentElement as _, Styled as _};

    /// The chat's look, with the buttons on code but Run.
    fn look() -> super::MarkupStyle {
        let mut style = super::MarkupStyle::github(true);
        style.code_header = Some(super::CodeHeader {
            height: gpui::px(26.),
            padding_x: gpui::px(14.),
            text_size: gpui::px(11.),
            color: gpui::black(),
        });
        style.code_copy = Some(super::CodeCopy {
            icon: "copy.svg".into(),
            wrap_icon: "wrap.svg".into(),
            copied_icon: "check.svg".into(),
            icon_size: gpui::px(12.),
            height: gpui::px(20.),
            radius: gpui::px(5.),
            inset: gpui::px(5.),
            color: gpui::black(),
            hover_color: gpui::black(),
            hover_background: gpui::white(),
            copied_color: gpui::black(),
            copied_for: std::time::Duration::from_millis(1500),
        });
        style.quote_copy = true;
        style
    }

    /// A body of `markdown` in the chat's look, with a Copy button.
    struct Body(markup::Document, gpui::Pixels);

    impl gpui::Render for Body {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let style = look();
            gpui::div()
                .w(self.1)
                .child(super::render(&self.0, &style, "body", None))
        }
    }

    #[gpui::test]
    fn wrapping_is_local_and_survives_more_code(cx: &mut gpui::TestAppContext) {
        let line = "let value = compute(first, second, third, fourth, fifth);";
        let doc = |suffix: &str| {
            markup::github::parse(&format!(
                "```ts src/index.ts\n{line}\n```\n\n```ts filename=\"src/components/very-long-name/index.ts\"\n{line}{suffix}"
            ))
        };
        let (body, cx) = cx.add_window_view(|_, _| Body(doc(""), gpui::px(200.)));
        cx.run_until_parked();
        let button = cx.debug_bounds("wrap-code").unwrap();
        let copy = cx.debug_bounds("copy-code").unwrap();
        assert!(button.right() <= copy.left() && copy.right() <= gpui::px(200.));
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let wrapped = cx.debug_bounds("wrapped-code").unwrap();
        let scrolling = cx.debug_bounds("scrollable-code").unwrap();
        assert!(wrapped.size.height > scrolling.size.height);
        assert_eq!(cx.debug_bounds("unwrap-code").unwrap().top(), button.top());
        cx.update(|_, cx| {
            body.update(cx, |body, cx| {
                body.0 = doc(" // done\n```");
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("unwrap-code").unwrap().top(), button.top());
        assert!(cx.debug_bounds("wrap-code").is_some());
        cx.simulate_click(copy.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert_eq!(
            text,
            if wrapped.top() < scrolling.top() {
                line.to_string()
            } else {
                format!("{line} // done")
            }
        );
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("wrapped-code").is_none());
    }

    #[gpui::test]
    fn a_code_blocks_copy_button_copies_its_code_and_says_so(cx: &mut gpui::TestAppContext) {
        let doc = markup::github::parse_prompt(
            "Run:\n\n```sh\nssh -t cachy 'sudo poweroff'\n\n \t\n```\n",
        );
        let (_, cx) = cx.add_window_view(|_, _| Body(doc, gpui::px(600.)));
        cx.run_until_parked();
        let button = cx.debug_bounds("copy-code").expect("a Copy button");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("ssh -t cachy 'sudo poweroff'\n\n \t")
        );
        assert!(cx.debug_bounds("code-copied").is_some());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1600));
        cx.run_until_parked();
        assert!(cx.debug_bounds("copy-code").is_some());
        assert!(cx.debug_bounds("code-copied").is_none());
    }

    /// Its buttons fit in a narrow body, Copy and Wrap where they are on
    /// other blocks, and a click runs the commands alone.
    #[gpui::test]
    fn a_block_of_commands_runs_at_a_click(cx: &mut gpui::TestAppContext) {
        struct Commands(std::rc::Rc<std::cell::RefCell<Vec<String>>>);
        impl gpui::Render for Commands {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let ran = self.0.clone();
                let mut style = look();
                style.code_run = Some(super::CodeRun {
                    icon: "play.svg".into(),
                    run: std::rc::Rc::new(move |command, _, _| {
                        ran.borrow_mut().push(command.to_owned())
                    }),
                });
                let doc = markup::github::parse_reply("```shell-session\n$ ls  # all\na b\n```");
                gpui::div()
                    .w(gpui::px(130.))
                    .child(super::render(&doc, &style, "body", None))
            }
        }
        let ran = std::rc::Rc::default();
        let (_, cx) = cx.add_window_view(|_, _| Commands(std::rc::Rc::clone(&ran)));
        cx.run_until_parked();
        let run = cx.debug_bounds("run-code").unwrap();
        let wrap = cx.debug_bounds("wrap-code").unwrap();
        let copy = cx.debug_bounds("copy-code").unwrap();
        assert!(run.right() <= wrap.left() && wrap.right() <= copy.left());
        assert!(run.left() >= gpui::px(0.) && copy.right() <= gpui::px(130.));
        cx.simulate_click(run.center(), gpui::Modifiers::none());
        assert_eq!(*ran.borrow(), ["ls"]);
    }

    #[gpui::test]
    fn a_quotes_copy_button_copies_its_markdown_and_says_so(cx: &mut gpui::TestAppContext) {
        let doc = markup::github::parse(
            "> Ship it, see [the PR](https://example.com/1) and `just check`.\n\
             >\n\
             > > inner\n\
             >\n\
             > | a | b |\n\
             > |---|---|\n\
             > | 1 | 2 |\n",
        );
        let (_, cx) = cx.add_window_view(|_, _| Body(doc, gpui::px(600.)));
        cx.run_until_parked();
        // The inner quote copies with the outer one, so has no button.
        assert!(cx.debug_bounds("copy-quote").is_some());
        let quote = cx.debug_bounds("quote").expect("a quote");
        cx.simulate_mouse_move(quote.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        let button = cx.debug_bounds("copy-quote").expect("a Copy button");
        assert!(button.right() <= quote.right() && button.top() >= quote.top());
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some(
                "Ship it, see [the PR](https://example.com/1) and `just check`.\n\
                 \n\
                 > inner\n\
                 \n\
                 | a | b |\n\
                 |---|---|\n\
                 | 1 | 2 |"
            )
        );
        assert!(cx.debug_bounds("quote-copied").is_some());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1600));
        cx.run_until_parked();
        assert!(cx.debug_bounds("quote-copied").is_none());
    }

    #[gpui::test]
    fn a_right_click_in_a_quote_notes_its_markdown(cx: &mut gpui::TestAppContext) {
        let doc = markup::github::parse("before\n\n> - one\n> - two\n");
        let (_, cx) = cx.add_window_view(|_, _| Body(doc, gpui::px(600.)));
        cx.run_until_parked();
        let quote = cx.debug_bounds("quote").expect("a quote");
        let at = quote.center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.run_until_parked();
        let noted = cx.update(|_, cx| super::pressed_quote(at, cx));
        assert_eq!(noted.as_deref(), Some("- one\n- two"));
        let elsewhere = cx.update(|_, cx| super::pressed_quote(quote.origin, cx));
        assert_eq!(elsewhere, None);
    }

    #[gpui::test]
    fn a_headerless_blocks_button_stays_clear_of_its_code(cx: &mut gpui::TestAppContext) {
        let long = "x".repeat(400);
        for md in [
            format!("```\n{long}\n```\n"),
            format!("```\n{long}\nshort\nthird\n```\n"),
        ] {
            let (_, cx) =
                cx.add_window_view(|_, _| Body(markup::github::parse(&md), gpui::px(600.)));
            cx.run_until_parked();
            let button = cx.debug_bounds("copy-code").expect("a Copy button");
            let body = cx.debug_bounds("code-body").expect("a code body");
            assert!(
                button.left() >= body.right(),
                "{button:?} overlaps {body:?}"
            );
        }
    }

    #[gpui::test]
    fn prose_table_fits_and_wraps_when_resized(cx: &mut gpui::TestAppContext) {
        use gpui::px;

        let doc = markup::github::parse(
            "| Key | Design | Tradeoff |\n\
             |---|---|---|\n\
             | **1** | **Cards** show the current step for each operation. Expand a card for hook output. | Easiest to scan, but concurrent operations take up more space. |\n\
             | **2** | **Pill** shows running and failed counts. Click it to open the activity tray. | Smallest footprint, with details one click away. |\n\
             | **3** | **Console** shows live hook output with a tab for each operation. | Best for diagnosing failures, but occupies the most space. |",
        );
        let (body, cx) = cx.add_window_view(|_, _| Body(doc, px(738.)));
        let mut previous_height = px(0.);
        for width in [px(738.), px(420.)] {
            cx.update(|_, cx| {
                body.update(cx, |body, cx| {
                    body.1 = width;
                    cx.notify();
                })
            });
            cx.run_until_parked();

            let [header, first, second, third] = [
                ["table-cell-0-0", "table-cell-0-1", "table-cell-0-2"],
                ["table-cell-1-0", "table-cell-1-1", "table-cell-1-2"],
                ["table-cell-2-0", "table-cell-2-1", "table-cell-2-2"],
                ["table-cell-3-0", "table-cell-3-1", "table-cell-3-2"],
            ]
            .map(|row| row.map(|id| cx.debug_bounds(id).unwrap()));
            let key = header[0];
            assert!(key.size.width < header[1].size.width);
            assert!(key.size.width < header[2].size.width);
            for row in [header, first, second, third] {
                assert!(row[2].right() <= key.left() + width);
                for (cell, heading) in row.into_iter().zip(header) {
                    assert_eq!(cell.size.width, heading.size.width);
                }
            }
            let height = first[1].size.height;
            assert!(height > key.size.height);
            assert!(height > previous_height);
            previous_height = height;
        }
    }

    #[gpui::test]
    fn compact_table_keeps_its_natural_width(cx: &mut gpui::TestAppContext) {
        let doc = markup::github::parse("| Key | Value |\n|---|---:|\n| A | 1 |");
        let (_, cx) = cx.add_window_view(|_, _| Body(doc, gpui::px(600.)));
        cx.run_until_parked();
        let key = cx.debug_bounds("table-cell-0-0").unwrap();
        let value = cx.debug_bounds("table-cell-0-1").unwrap();
        assert_eq!(key.right(), value.left());
        assert!(value.right() - key.left() < gpui::px(200.));
        assert_eq!(
            cx.debug_bounds("table-cell-1-1").unwrap().size.height,
            value.size.height - gpui::px(1.)
        );
    }

    /// A body whose tables fit a column in a pane, as a chat's replies do.
    struct Fitted {
        doc: markup::Document,
        tables: super::Tables,
        column: gpui::Pixels,
        pane: gpui::Pixels,
    }

    impl gpui::Render for Fitted {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let mut style = super::MarkupStyle::github(true);
            self.tables.set_room(Some(super::TableRoom {
                column: self.column,
                pane: self.pane,
            }));
            style.tables = Some(super::TableTools {
                tables: self.tables.clone(),
                cards_icon: "cards.svg".into(),
                table_icon: "table.svg".into(),
                widen_icon: "widen.svg".into(),
                narrow_icon: "narrow.svg".into(),
                icon_size: gpui::px(12.),
                height: gpui::px(20.),
                radius: gpui::px(5.),
                color: gpui::black(),
                hover_color: gpui::black(),
                hover_background: gpui::white(),
            });
            gpui::div().w(self.pane).flex().justify_center().child(
                gpui::div()
                    .w(self.column)
                    .child(super::render(&self.doc, &style, "body", None)),
            )
        }
    }

    /// A table of two rows of prose under four headers, in a body `column`
    /// wide in a pane `pane` wide.
    fn fitted(
        column: f32,
        pane: f32,
        cx: &mut gpui::TestAppContext,
    ) -> (super::Tables, &mut gpui::VisualTestContext) {
        let long = "The sidebar keeps showing worktrees that were pruned. ".repeat(4);
        let short = "Watch the directory for removals and reconcile.";
        let doc = markup::github::parse(&format!(
            "| Issue | Problem | Workflow | Decisions |\n|---|---|---|---|\n\
             | #412 | {long} | {short} | {long} |\n\
             | #418 | {long} | {short} | {long} |"
        ));
        let tables = super::Tables::default();
        let (_, cx) = cx.add_window_view(|_, _| Fitted {
            doc,
            tables: tables.clone(),
            column: gpui::px(column),
            pane: gpui::px(pane),
        });
        cx.simulate_resize(gpui::size(gpui::px(pane), gpui::px(900.)));
        cx.run_until_parked();
        (tables, cx)
    }

    /// Clicks the table's button `id`, which shows while the pointer is on
    /// the table.
    fn click_table_tool(id: &'static str, on: &'static str, cx: &mut gpui::VisualTestContext) {
        let on = cx.debug_bounds(on).unwrap();
        cx.simulate_mouse_move(on.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        let button = cx.debug_bounds(id).unwrap();
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_table_of_prose_fits_the_body_with_columns_sized_by_their_text(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, cx) = fitted(740., 740., cx);
        let cells: Vec<Vec<_>> = (0..3)
            .map(|row| {
                (0..4)
                    .map(|col| {
                        let id = format!("table-cell-{row}-{col}");
                        cx.debug_bounds(Box::leak(id.into_boxed_str())).unwrap()
                    })
                    .collect()
            })
            .collect();
        let header = &cells[0];
        assert!(header[3].right() - header[0].left() <= gpui::px(740.));
        // The id's column is as wide as its text; the prose takes the rest.
        assert!(header[0].size.width < gpui::px(90.), "{header:?}");
        assert!(header[1].size.width > header[2].size.width * 1.4);
        assert!((header[1].size.width - header[3].size.width).abs() < gpui::px(30.));
        for row in &cells[1..] {
            for (cell, heading) in row.iter().zip(header) {
                assert_eq!(cell.size.width, heading.size.width);
                assert_eq!(cell.size.height, row[0].size.height);
            }
        }
        // No wider than the body, there is nothing to widen it into.
        cx.simulate_mouse_move(header[1].center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("table-cards").is_some());
        assert!(cx.debug_bounds("table-widen").is_none());
    }

    #[gpui::test]
    fn a_table_widens_into_its_pane_and_back(cx: &mut gpui::TestAppContext) {
        let (tables, cx) = fitted(600., 1100., cx);
        let width = |cx: &mut gpui::VisualTestContext| {
            let (first, last) = ("table-cell-0-0", "table-cell-0-3");
            cx.debug_bounds(last).unwrap().right() - cx.debug_bounds(first).unwrap().left()
        };
        assert!(width(cx) <= gpui::px(600.));
        click_table_tool("table-widen", "table-cell-1-1", cx);
        let wide = width(cx);
        assert!(wide > gpui::px(800.) && wide <= gpui::px(1100.), "{wide:?}");
        // Centred on the body, which is centred in the pane.
        let left = cx.debug_bounds("table-cell-0-0").unwrap().left();
        assert!((left - (gpui::px(1100.) - wide) / 2.).abs() < gpui::px(1.));
        assert_eq!(tables.room().unwrap().column, gpui::px(600.));
        click_table_tool("table-widen", "table-cell-1-1", cx);
        assert!(width(cx) <= gpui::px(600.));
    }

    #[gpui::test]
    fn a_table_too_narrow_to_read_shows_as_cards_until_switched(cx: &mut gpui::TestAppContext) {
        let (_, cx) = fitted(300., 300., cx);
        assert!(cx.debug_bounds("table-cell-1-0").is_none());
        let (first, second) = (
            cx.debug_bounds("table-card-1").unwrap(),
            cx.debug_bounds("table-card-2").unwrap(),
        );
        assert_eq!(first.size.width, gpui::px(300.));
        assert!(second.top() > first.bottom());
        click_table_tool("table-cards", "table-card-1", cx);
        assert!(cx.debug_bounds("table-card-1").is_none());
        let table = cx.debug_bounds("table-cell-1-0").unwrap();
        assert!(table.size.height > first.size.height);
        click_table_tool("table-cards", "table-cell-1-1", cx);
        assert!(cx.debug_bounds("table-card-1").is_some());
    }

    #[gpui::test]
    fn a_table_in_a_list_keeps_the_plain_grid(cx: &mut gpui::TestAppContext) {
        let long = "word ".repeat(80);
        let doc = markup::github::parse(&format!(
            "- item\n\n  | A | B |\n  |---|---|\n  | {long} | {long} |"
        ));
        let (_, cx) = cx.add_window_view(|_, _| Fitted {
            doc,
            tables: super::Tables::default(),
            column: gpui::px(300.),
            pane: gpui::px(300.),
        });
        cx.run_until_parked();
        let cell = cx.debug_bounds("table-cell-1-0").unwrap();
        cx.simulate_mouse_move(cell.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("table-cards").is_none());
    }

    #[test]
    fn numbers_ordered_items() {
        assert_eq!(ordered_marker(3, Decimal), "3");
        assert_eq!(ordered_marker(1, Alpha), "a");
        assert_eq!(ordered_marker(27, Alpha), "aa");
        assert_eq!(ordered_marker(4, Roman), "iv");
        assert_eq!(ordered_marker(14, Roman), "xiv");
        assert_eq!(ordered_marker(0, Alpha), "0");
        assert_eq!(ordered_marker(4000, Roman), "4000");
    }

    #[test]
    fn gaps_follow_the_kind_of_the_blocks_around_them() {
        use super::MarkupStyle;
        use gpui::px;
        let mut style = MarkupStyle::github(false);
        style.block_gap = px(16.);
        style.text_gap = px(10.);
        style.heading_gap = px(24.);
        let para = markup::Block::Paragraph(Vec::new());
        let heading = markup::Block::Heading {
            level: 2,
            spans: Vec::new(),
        };
        let code = markup::Block::Code {
            filename: None,
            lang: None,
            text: String::new(),
            trailing_blank_lines: String::new(),
            closed: true,
        };
        let gap = |block, prev| style.gap_before(block, prev, px(16.));
        assert_eq!(gap(&para, None), px(0.));
        assert_eq!(gap(&heading, None), px(0.));
        assert_eq!(gap(&heading, Some(&code)), px(24.));
        assert_eq!(gap(&para, Some(&heading)), px(10.));
        assert_eq!(gap(&para, Some(&code)), px(16.));
        assert_eq!(gap(&code, Some(&para)), px(16.));
        assert_eq!(style.gap_before(&para, Some(&para), px(8.)), px(8.));
    }

    #[test]
    fn splits_emoji() {
        assert_eq!(
            runs("Hi @raine. 🎉👍🏽 a@b.c"),
            [
                ("Hi @raine. ", Run::Text),
                ("🎉👍🏽", Run::Emoji),
                (" a@b.c", Run::Text),
            ]
        );
    }

    #[test]
    fn lists_paragraph_texts_as_they_read() {
        use super::{Part, doc_texts, ends_in_text, part_texts};
        let doc = markup::github::parse(
            "# Some **bold** title\n\n- one `code`\n- [two](https://x.y)\n\n  > quoted\n\n\
             ```rust\nfn a() {}\n```\n\n| a | b |\n|---|---|\n| c | d |\n\n---\n",
        );
        assert_eq!(
            doc_texts(&doc),
            [
                "Some bold title",
                "one code",
                "two",
                "quoted",
                "fn a() {}",
                "a",
                "b",
                "c",
                "d"
            ]
        );
        assert_eq!(part_texts(&doc.blocks[1], Part::Item(1)), ["two", "quoted"]);
        assert!(ends_in_text(&doc.blocks[1], Part::Item(0)));
        assert!(ends_in_text(&doc.blocks[3], Part::Block));
        assert!(!ends_in_text(doc.blocks.last().unwrap(), Part::Block));
    }

    #[test]
    fn links_what_cites_a_file_and_keeps_the_text() {
        use chasm_ui::inline_text::{Link, LinkAction};
        let mut style = super::MarkupStyle::github(true);
        style.file_links = Some(std::rc::Rc::new(|text: &str, plain: bool| {
            let cite = markup::file_links::parse(text, plain)?;
            ["src/a.rs", "justfile"]
                .contains(&cite.path.as_str())
                .then(|| {
                    Link::Action(std::rc::Rc::new(LinkAction {
                        shift: false,
                        target: cite.path.into(),
                        open: Box::new(|_, _| {}),
                        tooltip: Box::new(|_, _| unreachable!()),
                        menu: None,
                    }))
                })
        }));
        style.explicit_link = Some(std::rc::Rc::new(|target| match target {
            "docs/plan.md" => Some(Link::Url("file:///docs/plan.md".into())),
            "src/missing.rs" => None,
            _ => panic!("unexpected fallback for {target}"),
        }));
        style.link_underline = true;
        let text = "See src/a.rs:4, src/b.rs and `justfile` or [it](src/a.rs#L2), \
                    [missing](src/missing.rs), [web](https://x.y) 🎉. \
                    docs/plan.md and `docs/plan.md` or [Plan](docs/plan.md)";
        let doc = markup::github::parse(text);
        let markup::Block::Paragraph(spans) = &doc.blocks[0] else {
            panic!("a paragraph");
        };
        let (segments, _) = super::Renderer::new(&style, None).segments(spans);
        let missing = segments.iter().find(|s| s.text == "missing").unwrap();
        assert!(missing.color.is_none() && !missing.underline);
        let plan = segments.iter().find(|s| s.text == "Plan").unwrap();
        assert_eq!(plan.color, Some(style.link_color));
        assert!(plan.underline);
        let linked: Vec<(&str, Option<&str>)> = segments
            .iter()
            .filter_map(|s| {
                let target = match s.link.as_ref()? {
                    Link::Url(_) => None,
                    Link::Action(action) => Some(action.target.as_ref()),
                };
                Some((s.text.as_ref(), target))
            })
            .collect();
        assert_eq!(
            linked,
            [
                ("src/a.rs:4", Some("src/a.rs")),
                ("justfile", Some("justfile")),
                ("it", Some("src/a.rs")),
                ("web", None),
                ("Plan", None),
            ]
        );
        let joined: String = segments.iter().map(|s| s.text.as_ref()).collect();
        let (plain, _) =
            super::Renderer::new(&super::MarkupStyle::github(true), None).segments(spans);
        assert_eq!(
            joined,
            plain.iter().map(|s| s.text.as_ref()).collect::<String>()
        );
    }

    /// A link with a card keeps its text, linked, unless it is alone in
    /// its paragraph; a run of spans under one link has one card, labelled
    /// with the whole run; an image with a card shows it for its alt text.
    #[test]
    fn cards_go_under_their_links() {
        use chasm_ui::inline_text::{Link, LinkAction};
        let mut style = super::MarkupStyle::github(true);
        let labels = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        style.link_card = Some({
            let labels = labels.clone();
            std::rc::Rc::new(move |target: &str, text: &str, _| {
                target.ends_with(".mp4").then(|| {
                    labels.borrow_mut().push(text.to_owned());
                    let render: super::RenderPreview = Box::new(|_, _| None);
                    let link = Link::Action(std::rc::Rc::new(LinkAction {
                        shift: false,
                        target: target.to_owned().into(),
                        open: Box::new(|_, _| {}),
                        tooltip: Box::new(|_, _| unreachable!()),
                        menu: None,
                    }));
                    (render, link)
                })
            })
        });
        let cards = |markdown: &str| {
            let doc = markup::github::parse(markdown);
            let markup::Block::Paragraph(spans) = &doc.blocks[0] else {
                panic!("a paragraph");
            };
            let (segments, images) = super::Renderer::new(&style, None).segments(spans);
            let linked: Vec<String> = segments
                .iter()
                .filter(|s| matches!(&s.link, Some(Link::Action(a)) if a.target.ends_with(".mp4")))
                .map(|s| s.text.to_string())
                .collect();
            let kept: Vec<(usize, bool)> = images.iter().map(|i| (i.segment, i.keep)).collect();
            (linked, kept, labels.take())
        };
        assert_eq!(
            cards("[Watch **the** run](/a.mp4) — 33 seconds, [notes](/a.md)."),
            (
                vec!["Watch ".into(), "the".into(), " run".into()],
                vec![(0, true)],
                vec!["Watch the run".into()]
            )
        );
        assert_eq!(
            cards("[Watch the run](/a.mp4)"),
            (
                vec!["Watch the run".into()],
                vec![(0, false)],
                vec!["Watch the run".into()]
            )
        );
        assert_eq!(
            cards("See ![The run](/a.mp4)"),
            (
                vec!["The run".into()],
                vec![(1, false)],
                vec!["The run".into()]
            )
        );
        assert_eq!(cards("[Plan](/a.md)"), (vec![], vec![], vec![]));
    }

    #[test]
    fn opens_only_web_and_mail_links() {
        assert!(is_openable("https://example.com"));
        assert!(is_openable("HTTP://example.com"));
        assert!(is_openable("mailto:a@example.com"));
        assert!(!is_openable("file:///etc/hosts"));
        assert!(!is_openable("javascript:alert(1)"));
        assert!(!is_openable("docs/design.md"));
        assert!(!is_openable("#section"));
        assert!(!is_openable("ht"));
    }

    #[gpui::test]
    fn task_list_checkboxes_paint_configured_box_colors(cx: &mut gpui::TestAppContext) {
        struct TaskBody {
            doc: markup::Document,
            checked_bg: gpui::Hsla,
            unchecked_bg: gpui::Hsla,
            unchecked_border: gpui::Hsla,
        }

        impl gpui::Render for TaskBody {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let mut style = super::MarkupStyle::github(false);
                style.checkbox_checked = self.checked_bg;
                style.checkbox_unchecked_background = self.unchecked_bg;
                style.checkbox_unchecked_border = self.unchecked_border;
                gpui::div()
                    .w(gpui::px(400.))
                    .child(super::render(&self.doc, &style, "tasks", None))
            }
        }

        let checked_bg = gpui::hsla(0.6, 0.8, 0.5, 1.);
        let unchecked_bg = gpui::hsla(0.0, 0.0, 0.95, 1.);
        let unchecked_border = gpui::hsla(0.55, 0.2, 0.45, 1.);

        let doc = markup::github::parse("- [x] done\n- [ ] todo\n");
        let (_, cx) = cx.add_window_view(|_, _| TaskBody {
            doc,
            checked_bg,
            unchecked_bg,
            unchecked_border,
        });
        cx.run_until_parked();

        let quads = cx.update(|window, _| window.painted_quads());
        let has_bg = |color: gpui::Hsla| quads.iter().any(|q| q.background == color.into());
        let has_border = |color: gpui::Hsla| {
            quads
                .iter()
                .any(|q| q.border_color == color && q.border_widths != gpui::Edges::default())
        };
        assert!(
            has_bg(checked_bg) && has_border(checked_bg),
            "checked checkbox should paint background and border in style.checkbox_checked"
        );
        assert!(
            has_bg(unchecked_bg) && has_border(unchecked_border),
            "unchecked checkbox should paint background and border in style.checkbox_unchecked_*"
        );
    }
}
