//! A Markdown file shown rendered, as the chat renders a reply, in place
//! of its lines.
//!
//! A `.md` or `.markdown` file shows rendered unless it was switched to
//! its source; the choice holds for that file while the app runs. Each
//! top-level block is an item of the list, which knows the line of the
//! source it starts on: switching between the two, reading the file again
//! and coming back to it keep the same part of it in view, and Edit opens
//! the editor at the block at the top.
//!
//! Links go where they would from the file: another document or text
//! file opens here, `#heading` scrolls to its heading, a web address
//! opens in the browser. Images show from the file's folder.
//!
//! The HTML a README has, such as centered images, tables and details, shows
//! as GitHub shows it. Details open and close by their summary, stay so when
//! the file is read again, and open for a match, line or heading in them.
//!
//! Front matter at the start of the file is a block of its own, its lines
//! as written in small muted code.

use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use chasm_markup_view::{Disclosure, ExplicitLink, Fold, MarkupStyle, Part, Preview, SelectBody};
use chasm_ui::inline_text::{Link, LinkAction};
use gpui::{Asset, ImageDecodeLimits, ObjectFit, RenderImage, WeakEntity, img};
use markup::{Block, Length, Picture};

use super::*;
use crate::chat::quote::{QuoteUi, is_quote_key};
use crate::hosts::HostId;
use crate::server_files::{ServerFiles, Shown};

/// The picture in a file. GPUI's own loader for a path also reads the files
/// an SVG links to, which one shown here must not: it could name any file, or
/// one on a share. Only the pictures it holds are drawn.
pub(super) struct Drawing;

impl Asset for Drawing {
    type Source = Arc<Path>;
    type Output = Option<Arc<RenderImage>>;

    fn load(
        path: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let decoder = cx.image_decoder().clone();
        let svg = cx.svg_renderer();
        async move {
            let bytes = std::fs::read(path).ok()?;
            match decoder.decode(&bytes, None, ImageDecodeLimits::default()) {
                Ok(Some(image)) => Some(Arc::new(image)),
                Ok(None) => svg.render_single_frame(&bytes, 1.).ok(),
                Err(_) => None,
            }
        }
    }
}

/// A Markdown file as read.
#[derive(Default)]
pub(super) struct Parsed {
    /// Its top-level blocks, each with the line it starts on.
    blocks: Vec<(u32, Block)>,
    /// Whether the first block is the file's front matter.
    front_matter: bool,
}

/// Each block's details, `open` being whether they are now.
type Folds = Rc<RefCell<Vec<Vec<Fold>>>>;

/// A Markdown file's rendered view.
pub(super) struct Rendered {
    folds: Folds,
    /// Its top-level blocks, each with the line it starts on.
    blocks: Vec<(u32, Block)>,
    /// Whether the first block is the file's front matter.
    front_matter: bool,
    /// The text of each block's selectable paragraphs, which find
    /// searches.
    texts: Vec<Vec<String>>,
    pub list: ListState,
    pub selection: Entity<TextSelection>,
    /// The server the file is on, if one.
    server: Option<HostId>,
    style: Rc<MarkupStyle>,
    front_style: Rc<MarkupStyle>,
}

/// Whether the file at `path` is Markdown, which shows rendered.
pub(super) fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// The blocks of `lines`, a Markdown file's, off the main thread.
pub(super) fn parse(lines: &[String]) -> Parsed {
    let Some(close) = front_matter_end(lines) else {
        return Parsed {
            blocks: markup::github::parse_file_lines(&lines.join("\n")),
            front_matter: false,
        };
    };
    let front = Block::Code {
        lang: None,
        filename: None,
        text: lines[1..close].join("\n"),
        trailing_blank_lines: String::new(),
        closed: true,
    };
    let after = close + 1;
    let body = markup::github::parse_file_lines(&lines[after..].join("\n"));
    let body = (body.into_iter()).map(|(line, block)| (line + after as u32, block));
    Parsed {
        blocks: std::iter::once((1, front)).chain(body).collect(),
        front_matter: true,
    }
}

/// The index of the line that closes the front matter `lines` start with:
/// YAML between `---` lines or TOML between `+++` lines.
///
/// `---` is also a horizontal line, so what is between two of them must
/// read as YAML keys: a key right after the first, and every line that
/// isn't indented a key, a list item, a comment or a closing bracket.
fn front_matter_end(lines: &[String]) -> Option<usize> {
    let fence = lines.first()?.trim_start_matches('\u{feff}').trim_end();
    if fence != "---" && fence != "+++" {
        return None;
    }
    let close = 1 + lines[1..].iter().position(|l| l.trim_end() == fence)?;
    let inside = &lines[1..close];
    let key = |line: &str| line.ends_with(':') || line.contains(": ");
    let yaml = |line: &String| {
        let line = line.trim_end();
        line.is_empty()
            || line.starts_with([' ', '\t', '#', ']', '}'])
            || line == "-"
            || line.starts_with("- ")
            || key(line)
    };
    let holds = match fence {
        "+++" => inside.iter().any(|line| !line.trim().is_empty()),
        _ => {
            let first = inside.iter().find(|line| !line.starts_with('#'));
            first.is_some_and(|line| !line.starts_with([' ', '\t', '-']) && key(line.trim_end()))
                && inside.iter().all(yaml)
        }
    };
    holds.then_some(close)
}

impl Rendered {
    /// A view of the file at `absolute`, on `server` if on one, its blocks
    /// yet to be read.
    pub fn new(
        server: Option<HostId>,
        absolute: &Path,
        web_links: Option<ExplicitLink>,
        cx: &mut Context<ChangesView>,
    ) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        let selection = code_selection(&list, cx);
        QuoteUi::watch(&selection, |view| &mut view.quote, cx);
        let folds = Folds::default();
        Self {
            blocks: Vec::new(),
            front_matter: false,
            texts: Vec::new(),
            list,
            selection,
            style: file_style(server.clone(), absolute, &folds, web_links, cx),
            server,
            front_style: Rc::new(front_markup()),
            folds,
        }
    }

    /// Rebuilds the cached Markdown style and find highlights for the active
    /// colour scheme without reloading file blocks or disturbing scroll state.
    pub fn restyle(
        &mut self,
        absolute: &Path,
        web_links: Option<ExplicitLink>,
        cx: &mut Context<ChangesView>,
    ) {
        self.style = file_style(self.server.clone(), absolute, &self.folds, web_links, cx);
        self.front_style = Rc::new(front_markup());
        style::refresh_found_colors(&self.selection, cx);
    }

    /// Whether each of the file's details is open.
    #[cfg(test)]
    pub(super) fn open_details(&self) -> Vec<bool> {
        let folds = self.folds.borrow();
        folds.iter().flatten().map(|fold| fold.open).collect()
    }

    /// The item of the block `line` is in.
    pub fn item_of_line(&self, line: u32) -> usize {
        self.blocks
            .partition_point(|(start, _)| *start <= line)
            .saturating_sub(1)
    }

    /// The line the block of `item` starts on.
    pub fn line_of_item(&self, item: usize) -> Option<u32> {
        self.blocks.get(item).map(|(line, _)| *line)
    }

    /// The line the block at the top of the view starts on.
    pub fn top_line(&self) -> Option<u32> {
        self.line_of_item(self.list.logical_scroll_top().item_ix)
    }

    /// Brings the block `line` is in to the top, opening details it is
    /// inside.
    pub fn scroll_to_line(&self, line: u32) {
        let item = self.item_of_line(line);
        if let Some((start, Block::Details { .. })) = self.blocks.get(item)
            && line > *start
        {
            self.fold(item, 0, true);
        }
        self.list.scroll_to(ListOffset {
            item_ix: item,
            offset_in_item: px(0.),
        });
    }

    /// Takes the file's blocks as read: `again`, it stays on the block it
    /// was scrolled to, by the line it starts on.
    pub fn set_blocks(&mut self, parsed: Parsed, again: bool) {
        let Parsed {
            blocks,
            front_matter,
        } = parsed;
        let top = self.list.logical_scroll_top();
        let line = self.top_line();
        self.texts = (blocks.iter())
            .map(|(_, block)| chasm_markup_view::part_texts(block, Part::Block))
            .collect();
        let mut folds: Vec<Vec<Fold>> = (blocks.iter())
            .map(|(_, block)| chasm_markup_view::folds(block))
            .collect();
        if again {
            // Details are the same ones by their summaries, in order.
            let mut before: HashMap<String, std::collections::VecDeque<bool>> = HashMap::new();
            for fold in self.folds.take().into_iter().flatten() {
                (before.entry(fold.summary).or_default()).push_back(fold.open);
            }
            for fold in folds.iter_mut().flatten() {
                let open = before.get_mut(&fold.summary).and_then(|b| b.pop_front());
                fold.open = open.unwrap_or(fold.open);
            }
        }
        self.folds.replace(folds);
        self.blocks = blocks;
        self.front_matter = front_matter;
        self.list.reset(self.blocks.len());
        if again && let Some(line) = line {
            let item = self.item_of_line(line);
            let same = self.line_of_item(item) == Some(line);
            self.list.scroll_to(ListOffset {
                item_ix: item,
                offset_in_item: if same { top.offset_in_item } else { px(0.) },
            });
        }
    }

    /// Opens or closes details `ix` of the block of `item`.
    fn fold(&self, item: usize, ix: usize, open: bool) {
        let mut folds = self.folds.borrow_mut();
        let fold = folds.get_mut(item).and_then(|folds| folds.get_mut(ix));
        if let Some(fold) = fold
            && fold.open != open
        {
            fold.open = open;
            self.list.remeasure_items(item..item + 1);
        }
    }

    /// Opens the details that hide paragraph `para` of `item`, counted
    /// from 1.
    pub fn reveal(&self, item: usize, para: usize) {
        let hiding: Vec<usize> = (self.folds.borrow().get(item).into_iter().flatten())
            .enumerate()
            .filter(|(_, fold)| !fold.open && fold.leaves.contains(&(para - 1)))
            .map(|(ix, _)| ix)
            .collect();
        hiding.into_iter().for_each(|ix| self.fold(item, ix, true));
    }

    /// Whether closed details hide paragraph `para` of `item`.
    fn hidden(&self, item: usize, para: usize) -> bool {
        (self.folds.borrow().get(item).into_iter().flatten())
            .any(|fold| !fold.open && fold.leaves.contains(&(para - 1)))
    }

    /// Use the same paragraphs as find, including blocks scrolled through
    /// too quickly for the virtual list to paint.
    fn selected<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl DoubleEndedIterator<Item = (selectable::Key, &'a str)> {
        let selection = self.selection.read(cx);
        let blocks = selection.range().map_or(0..0, |(start, end)| {
            start.key.0..end.key.0.saturating_add(1).min(self.texts.len())
        });
        blocks.flat_map(move |i| {
            self.texts[i]
                .iter()
                .enumerate()
                .filter_map(move |(n, text)| {
                    let key = (i, n + 1);
                    if self.hidden(i, n + 1) {
                        return None;
                    }
                    let range = selection.range_in(key, text.len())?;
                    Some((key, text.get(range)?))
                })
        })
    }

    /// Each match of `query`: its item, its paragraph counted from 1, and
    /// where it is in the paragraph.
    pub fn search(&self, query: &str) -> Vec<(usize, usize, Range<usize>)> {
        let mut hits = Vec::new();
        for (item, texts) in self.texts.iter().enumerate() {
            for (n, text) in texts.iter().enumerate() {
                (crate::chat::find::matches(text, query).into_iter())
                    .for_each(|range| hits.push((item, n + 1, range)));
            }
        }
        hits
    }

    /// The item with the heading whose anchor is `anchor`, as GitHub names
    /// them, and the details in it that hold the heading.
    fn heading(&self, anchor: &str) -> Option<(usize, Vec<usize>)> {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (item, (_, block)) in self.blocks.iter().enumerate() {
            let mut headings = Vec::new();
            each_heading(block, &mut 0, &mut Vec::new(), &mut headings);
            for (text, inside) in headings {
                let slug = slug(&text);
                let n = seen.entry(slug.clone()).or_default();
                let named = match *n {
                    0 => slug,
                    n => format!("{slug}-{n}"),
                };
                *n += 1;
                if named == anchor {
                    return Some((item, inside));
                }
            }
        }
        None
    }
}

/// Adds the text of each heading in `block` to `out`, with the details it
/// is inside, which `seen` counts and `inside` holds.
fn each_heading(
    block: &Block,
    seen: &mut usize,
    inside: &mut Vec<usize>,
    out: &mut Vec<(String, Vec<usize>)>,
) {
    let mut each = |blocks: &[Block], inside: &mut Vec<usize>| {
        (blocks.iter()).for_each(|block| each_heading(block, seen, inside, out));
    };
    match block {
        Block::Heading { spans, .. } => {
            // An image's text is no part of the anchor.
            let words = spans.iter().filter(|s| s.image.is_none());
            out.push((words.map(|s| s.text.as_str()).collect(), inside.clone()));
        }
        Block::Aligned { block, .. } => each(std::slice::from_ref(block), inside),
        Block::Quote { blocks, .. } | Block::Alert { blocks, .. } => each(blocks, inside),
        Block::List(list) => (list.items.iter()).for_each(|item| each(&item.blocks, inside)),
        Block::Grid(grid) => {
            (grid.rows.iter().flatten()).for_each(|cell| each(&cell.blocks, inside))
        }
        Block::Details { blocks, .. } => {
            inside.push(*seen);
            *seen += 1;
            (blocks.iter()).for_each(|block| each_heading(block, seen, inside, out));
            inside.pop();
        }
        _ => {}
    }
}

/// A heading's anchor, as GitHub makes it: lowercase, its spaces dashes,
/// without punctuation.
fn slug(text: &str) -> String {
    (text.trim().chars())
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn file_style(
    server: Option<HostId>,
    absolute: &Path,
    folds: &Folds,
    web_links: Option<ExplicitLink>,
    cx: &Context<ChangesView>,
) -> Rc<MarkupStyle> {
    let dir = absolute.parent().map(Path::to_path_buf).unwrap_or_default();
    Rc::new(MarkupStyle {
        web_link: web_links,
        ..file_markup(server, dir, folds.clone(), cx.weak_entity())
    })
}

/// The chat's Markdown, with links and images resolved from `dir`, the
/// file's folder, on `server` if on one, what they open shown by `panel`, and its details open
/// as `folds` says.
fn file_markup(
    server: Option<HostId>,
    dir: PathBuf,
    folds: Folds,
    panel: WeakEntity<ChangesView>,
) -> MarkupStyle {
    let mut s = style::chat_markup(true, 1.);
    let images = dir.clone();
    let view = panel.clone();
    let (from, opener) = (server.clone(), panel.clone());
    s.explicit_link = Some(Rc::new(move |target| {
        link(target, server.as_ref(), &dir, &panel)
    }));
    s.image = Some(Rc::new(move |src, _, picture| {
        image(src, picture, from.as_ref(), &images, &opener)
    }));
    s.image_rows = true;
    s.disclosure = Some(Disclosure {
        is_open: Rc::new(move |item, ix| {
            let folds = folds.borrow();
            (folds.get(item).and_then(|folds| folds.get(ix))).is_none_or(|fold| fold.open)
        }),
        toggle: Rc::new(move |item, ix, _, cx| {
            view.update(cx, |view, cx| view.toggle_details(item, ix, cx))
                .ok();
        }),
    });
    s
}

/// The style of a file's front matter: small muted code, wrapped, without
/// a code block's box and buttons.
fn front_markup() -> MarkupStyle {
    let mut s = style::chat_markup(false, 1.);
    let text = style::ty::CAPTION;
    s.text_color = s.muted_color;
    s.code_text_size = style::design_px(text.size);
    s.code_line_height = text.line.0 / text.size.0;
    s.code_background = gpui::transparent_black();
    s.code_border = None;
    s.code_inset = Some((px(0.), px(0.), px(0.)));
    s.code_copy = None;
    s.code_wraps = true;
    s
}

/// `path` with its `.` and `..` parts taken out.
pub(super) fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The file `target` names from `dir`, with its fragment: a relative or
/// absolute path, or a `file://` URL. One on a `server` may be in its home
/// directory, `~`.
fn locate<'t>(target: &'t str, dir: &Path, server: bool) -> Option<(PathBuf, Option<&'t str>)> {
    let (path, fragment) = match target.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment).filter(|f| !f.is_empty())),
        None => (target, None),
    };
    let path = match path.strip_prefix("file://") {
        Some(rest) => rest.strip_prefix("localhost").unwrap_or(rest),
        None => path,
    };
    if path.is_empty() || path.starts_with("//") || path.contains(['?', '\\']) {
        return None;
    }
    let path = markup::file_links::percent_decode(path).unwrap_or_else(|| path.to_owned());
    #[cfg(windows)]
    if let Some(drive) = markup::file_links::local_drive_path(&path) {
        return Some((normal(Path::new(drive)), fragment));
    }
    #[cfg(windows)]
    if path.contains([':', '\\']) || path.starts_with("//") {
        return None;
    }
    if path.contains(char::is_control) || path.split('/').next()?.contains(':') {
        return None;
    }
    let path = Path::new(&path);
    let whole =
        |path: &Path| path.is_absolute() || (server && path.starts_with(crate::paths::SERVER_HOME));
    let path = match whole(path) {
        true => normal(path),
        false if whole(dir) => normal(&dir.join(path)),
        false => return None,
    };
    Some((path, fragment))
}

/// The line a fragment such as `L42` names.
fn fragment_line(fragment: Option<&str>) -> Option<u32> {
    let digits = fragment?.strip_prefix('L')?;
    let digits = digits.split_once('-').map_or(digits, |(start, _)| start);
    digits.parse().ok().filter(|n| *n > 0)
}

/// What a link to `target` in a file in `dir` does: `#heading` scrolls
/// to it, another file opens in `panel`, at the line a `#L42` fragment
/// names, an HTML document in the browser, and a folder or an executable
/// is revealed. Any file on a `server` opens in `panel`, which says so if
/// it can't. Web and mail links don't come here.
fn link(
    target: &str,
    server: Option<&HostId>,
    dir: &Path,
    panel: &WeakEntity<ChangesView>,
) -> Option<Link> {
    let shown: SharedString = target.to_owned().into();
    let tip = shown.clone();
    let tooltip =
        Box::new(move |_: &mut Window, cx: &mut App| crate::tooltip::text(tip.clone(), cx));
    let panel = panel.clone();
    if let Some(anchor) = target.strip_prefix('#') {
        let anchor = anchor.to_owned();
        return Some(Link::Action(Rc::new(LinkAction {
            shift: false,
            target: shown,
            open: Box::new(move |_, cx| {
                panel
                    .update(cx, |panel, cx| panel.go_to_anchor(&anchor, cx))
                    .ok();
            }),
            tooltip,
            menu: None,
        })));
    }
    let (path, fragment) = locate(target, dir, server.is_some())?;
    let line = fragment_line(fragment);
    if server.is_some() {
        return Some(Link::Action(Rc::new(LinkAction {
            shift: false,
            target: shown,
            open: view_in(panel, path, line),
            tooltip,
            menu: None,
        })));
    }
    if !path.exists() {
        return None;
    }
    Some(Link::Action(Rc::new(LinkAction {
        shift: false,
        target: shown,
        open: Box::new(move |_, cx| {
            let Ok(meta) = std::fs::metadata(&path) else {
                return;
            };
            let html = (path.extension())
                .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
            if html && line.is_none() && crate::open_in::plain_file(&path, &meta) {
                return crate::chat::open_externally(&path, cx);
            }
            if !crate::open_in::viewable_file(&path, &meta) {
                return crate::desktop::reveal(&path, cx);
            }
            let path = path.clone();
            panel
                .update(cx, |panel, cx| panel.view_local(path, line, cx))
                .ok();
        }),
        tooltip,
        menu: None,
    })))
}

/// Shows the file at `path` in `panel`, at `line`.
fn view_in(
    panel: WeakEntity<ChangesView>,
    path: PathBuf,
    line: Option<u32>,
) -> chasm_ui::inline_text::OpenLink {
    Box::new(move |_, cx| {
        let path = path.clone();
        (panel.update(cx, |panel, cx| panel.view_local(path, line, cx))).ok();
    })
}

/// An image that a file in `dir`, on `server` if there, shows: at the size
/// `picture` gives it or its own, up to the width.
fn image(
    src: &str,
    picture: Option<&Picture>,
    server: Option<&HostId>,
    dir: &Path,
    panel: &WeakEntity<ChangesView>,
) -> Option<(chasm_markup_view::RenderPreview, Link)> {
    let (path, None) = locate(src, dir, server.is_some())? else {
        return None;
    };
    let ext = path.extension()?.to_ascii_lowercase();
    if !["png", "jpg", "jpeg", "gif", "webp", "svg"]
        .iter()
        .any(|e| ext == *e)
    {
        return None;
    }
    let target: SharedString = src.to_owned().into();
    let revealed = path.clone();
    // Revealing an image that can't show must never launch it.
    let link = Link::Action(Rc::new(LinkAction {
        shift: false,
        target: target.clone(),
        open: match server {
            Some(_) => view_in(panel.clone(), revealed, None),
            None => Box::new(move |_, cx| crate::desktop::reveal(&revealed, cx)),
        },
        tooltip: Box::new(move |_, cx| crate::tooltip::text(target.clone(), cx)),
        menu: None,
    }));
    let (width, height) = picture.map_or((None, None), |p| (p.width, p.height));
    let svg = ext == "svg";
    let server = server.cloned();
    let render: chasm_markup_view::RenderPreview = Box::new(move |window, cx| {
        let shown = |element: gpui::Div| {
            Some(Preview {
                element: element.mt(style::space::S4),
                zoom: None,
            })
        };
        let path = match &server {
            Some(server) => {
                let there = path.to_string_lossy();
                let files = ServerFiles::global(cx);
                match files.update(cx, |files, cx| files.preview(server, &there, cx)) {
                    Shown::Ready(copy) => copy,
                    Shown::Reading => return shown(div()),
                    Shown::Failed => return None,
                }
            }
            None if !path.is_file() => return None,
            None => path,
        };
        let read = match window.use_asset::<Drawing>(&path.into(), cx) {
            None => return shown(div()),
            Some(read) => read?,
        };
        // GPUI draws an SVG at twice its size.
        let scale = if svg {
            gpui::SMOOTH_SVG_SCALE_FACTOR
        } else {
            1.
        };
        let drawn = read.size(0);
        let own = (
            (drawn.width.0 as f32 / scale).max(1.),
            (drawn.height.0 as f32 / scale).max(1.),
        );
        let shape = own.0 / own.1;
        let picture = img(read).size_full().object_fit(ObjectFit::Contain);
        let across = match (width, height) {
            (Some(Length::Percent(n)), _) => {
                let part = relative(f32::from(n) / 100.);
                return shown(div().w(part).aspect_ratio(shape).child(picture));
            }
            (Some(Length::Pixels(n)), _) => n as f32,
            (None, Some(Length::Pixels(n))) => n as f32 * shape,
            _ => own.0,
        };
        // Taffy takes the height from the width before capping the width,
        // so the height has a cap of the same shape.
        shown(
            div()
                .w_full()
                .max_w(style::r(across))
                .max_h(style::r(across / shape))
                .aspect_ratio(shape)
                .debug_selector(move || match (width, height) {
                    (Some(Length::Pixels(n)), _) => format!("file-image-{n}"),
                    (_, Some(Length::Pixels(n))) => format!("file-image-h{n}"),
                    _ => "file-image".to_owned(),
                })
                .child(picture),
        )
    });
    Some((render, link))
}

impl ChangesView {
    /// The rendered view, if the file shown is Markdown, was read and
    /// shows so.
    pub(super) fn rendered(&self) -> Option<&Rendered> {
        let viewing = self.whole()?;
        let read = matches!(viewing.patch, Some(Patch::Ready { .. }));
        (viewing.rendered.as_ref()).filter(|_| read && !viewing.source)
    }

    /// Shows the Markdown file shown as its source, or rendered, at the
    /// same place; the file shows so again while the app runs.
    pub(super) fn show_source(&mut self, source: bool, cx: &mut Context<Self>) {
        let Some(viewing) = self.viewing.as_mut() else {
            return;
        };
        let Some(rendered) = &viewing.rendered else {
            return;
        };
        let was_diff = viewing.tab == Tab::Diff;
        if viewing.source == source && !was_diff {
            return;
        }
        // The line at the top of what shows, to show at the top of the
        // other.
        let line = match (was_diff, viewing.source) {
            (true, _) => None,
            (false, true) => {
                let row = viewing.list.logical_scroll_top().item_ix;
                Some(row as u32 + 1)
            }
            (false, false) => rendered.top_line(),
        };
        viewing.source = source;
        match source {
            true => self.sources.insert(viewing.absolute.clone()),
            false => self.sources.remove(&viewing.absolute),
        };
        if was_diff {
            return self.show_tab(Tab::File, cx);
        }
        if let Some(line) = line {
            match source {
                true => viewing.list.scroll_to(ListOffset {
                    item_ix: line.saturating_sub(1) as usize,
                    offset_in_item: px(0.),
                }),
                false => rendered.scroll_to_line(line),
            }
        }
        self.refind(cx);
        cx.notify();
    }

    /// Opens or closes details `ix` of the block of `item`.
    pub(super) fn toggle_details(&mut self, item: usize, ix: usize, cx: &mut Context<Self>) {
        let Some(rendered) = self.rendered() else {
            return;
        };
        let open = (rendered.folds.borrow().get(item))
            .and_then(|folds| folds.get(ix))
            .is_some_and(|fold| fold.open);
        rendered.fold(item, ix, !open);
        rendered.selection.update(cx, |s, cx| {
            s.clear(cx);
            // Text now hidden is not to be selected with what is around it.
            s.forget_body(item..item + 1);
        });
        cx.notify();
    }

    /// Scrolls the rendered file to the heading `anchor` names.
    pub(super) fn go_to_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        let Some(rendered) = self.rendered() else {
            return;
        };
        let anchor = markup::file_links::percent_decode(anchor).unwrap_or_else(|| anchor.into());
        if let Some((item, inside)) = rendered.heading(&anchor.to_lowercase()) {
            inside
                .into_iter()
                .for_each(|ix| rendered.fold(item, ix, true));
            rendered.list.scroll_to(ListOffset {
                item_ix: item,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn rendered_selection(&self) -> Entity<TextSelection> {
        self.rendered().unwrap().selection.clone()
    }

    pub fn set_quote_target(&mut self, target: Option<SessionId>, cx: &mut Context<Self>) {
        if self.quote_target != target {
            self.quote_target = target;
            if let Some(rendered) = self.viewing.as_ref().and_then(|v| v.rendered.as_ref()) {
                rendered.selection.update(cx, |s, cx| s.clear(cx));
            }
            cx.notify();
        }
    }

    fn quote_rendered(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let (Some(target), Some(rendered)) = (self.quote_target, self.rendered()) else {
            return false;
        };
        let text = rendered
            .selected(cx)
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join("\n");
        if text.trim().is_empty() {
            return false;
        }
        rendered.selection.update(cx, |s, cx| s.clear(cx));
        cx.emit(ChangesEvent::Quote(
            target,
            markup::quote::blockquote(&text),
        ));
        true
    }

    /// The rendered file, as wide as the chat's column at most.
    pub(super) fn rendered_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(rendered) = self.rendered() else {
            return div().into_any_element();
        };
        let ends = if self.quote.ready() && self.quote_target.is_some() {
            let mut keys = rendered.selected(cx).map(|(key, _)| key);
            keys.next()
                .map(|first| (first, keys.next_back().unwrap_or(first)))
        } else {
            None
        };
        let (canvas, button) = self.quote.overlay(
            &rendered.selection,
            &rendered.list,
            ends,
            Self::quote_rendered,
            cx,
        );
        div()
            .id("changes-rendered")
            .capture_key_down(cx.listener(|this, event, window, cx| {
                if is_quote_key(event) && this.quote_rendered(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                selectable::area(&rendered.selection, cx).size_full().child(
                    list(
                        rendered.list.clone(),
                        cx.processor(|this, ix: usize, _, _| this.rendered_block(ix)),
                    )
                    .size_full(),
                ),
            )
            .child(canvas)
            .child(chasm_ui::scroll_edges::scroll_edges(
                "changes-rendered-edges",
                &rendered.list,
            ))
            .children(button)
            .into_any_element()
    }

    /// The block of item `ix`, in the column.
    fn rendered_block(&self, ix: usize) -> AnyElement {
        let Some(rendered) = self.rendered() else {
            return div().into_any_element();
        };
        let Some((_, block)) = rendered.blocks.get(ix) else {
            return div().into_any_element();
        };
        let prev = ix.checked_sub(1).and_then(|p| rendered.blocks.get(p));
        let select = SelectBody {
            state: rendered.selection.clone(),
            body: ix,
            color: chasm_ui::theme::Palette::current().selection,
            registry: None,
        };
        let front = ix == 0 && rendered.front_matter;
        let style = if front {
            &rendered.front_style
        } else {
            &rendered.style
        };
        let body = chasm_markup_view::render_part(
            block,
            prev.map(|(_, b)| b),
            Part::Block,
            style,
            ("changes-md", ix),
            Some(select),
            None,
            None,
        );
        let last = ix + 1 == rendered.blocks.len();
        div()
            .w_full()
            .flex()
            .justify_center()
            .px(style::column::GUTTER)
            .when(ix == 0, |d| d.pt(style::space::S20))
            .when(last, |d| d.pb(style::r(48.)))
            .child(div().w_full().max_w(style::column::MAX_WIDTH).child(body))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `text` starts with front matter, and the line each of its
    /// blocks starts on.
    fn read(text: &str) -> (bool, Vec<u32>) {
        let lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let parsed = parse(&lines);
        let starts = parsed.blocks.iter().map(|(line, _)| *line).collect();
        (parsed.front_matter, starts)
    }

    #[test]
    fn front_matter_is_one_block_of_its_lines() {
        let yaml = "title: Status bar\n# note\ntags:\n- a\n  - b\n\nhero:\n  image: x.png\n\
                    text: |\n  Long\n  ---\nurl: https://a.example/b";
        let text = format!("---\n{yaml}\n---\n\n# Guide\n\nText.\n\n---\n\nMore.\n");
        let lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let parsed = parse(&lines);
        assert!(parsed.front_matter);
        assert_eq!(
            chasm_markup_view::part_texts(&parsed.blocks[0].1, Part::Block),
            [yaml]
        );
        assert_eq!(read(&text), (true, vec![1, 16, 18, 20, 22]));

        // Windows line ends, a byte order mark, nothing after it, TOML.
        assert_eq!(read("---\r\na: b\r\n---\r\nText"), (true, vec![1, 4]));
        assert_eq!(read("\u{feff}---\na: b\n---\nText"), (true, vec![1, 4]));
        assert_eq!(read("---\na: b\n---"), (true, vec![1]));
        assert_eq!(
            read("+++\ntitle = \"x\"\n\n[extra]\n+++\nText"),
            (true, vec![1, 6])
        );
    }

    #[test]
    fn a_horizontal_line_starts_no_front_matter() {
        for text in [
            "---\n\nText.\n\n---\n\nMore.\n",
            "---\nText.\n\n---\n",
            "---\nNote: this is prose.\n\nIt goes on.\n\n---\n",
            "---\n- one: a\n- two\n\n---\n",
            "---\n\ntitle: x\n---\n",
            "---\ntitle: never closed\n\nText.\n",
            "---\ntitle: x\n----\n",
            "---\n---\n",
            "\n---\ntitle: x\n---\n",
            "Text\n\n---\ntitle: x\n---\n",
            "+++\ntitle = 1\n",
            "---",
            "",
        ] {
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let parsed = parse(&lines);
            assert!(!parsed.front_matter, "{text:?}");
            let plain = markup::github::parse_file_lines(&lines.join("\n"));
            assert_eq!(parsed.blocks, plain, "{text:?}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn drive_links_reject_streams_and_encoded_shares() {
        for link in ["file:///C:/repo/a.md:stream", "%5C%5Cserver%5Cshare%5Ca.md"] {
            assert_eq!(locate(link, Path::new("C:/repo"), false), None);
        }
    }

    #[test]
    fn a_servers_links_may_be_in_its_home_directory() {
        let at = |target, dir| locate(target, Path::new(dir), true).map(|(p, _)| p);
        assert_eq!(at("a.md", "~/notes"), Some("~/notes/a.md".into()));
        assert_eq!(at("../a.md", "~/notes"), Some("~/a.md".into()));
        assert_eq!(at("~/b.md", "~/notes"), Some("~/b.md".into()));
        assert_eq!(at("~/b.md", "/r/docs"), Some("~/b.md".into()));
    }

    #[test]
    fn locates_links_from_the_files_folder() {
        let dir = Path::new(if cfg!(windows) {
            "C:/r/docs"
        } else {
            "/r/docs"
        });
        let at = |t| {
            locate(t, dir, false).map(|(p, f)| {
                (
                    p.to_string_lossy()
                        .replace('\\', "/")
                        .trim_start_matches("C:")
                        .to_owned(),
                    f,
                )
            })
        };
        assert_eq!(at("other.md"), Some(("/r/docs/other.md".into(), None)));
        assert_eq!(
            at("../README.md#usage"),
            Some(("/r/README.md".into(), Some("usage")))
        );
        assert_eq!(at("./a%20b.md"), Some(("/r/docs/a b.md".into(), None)));
        assert_eq!(
            at(if cfg!(windows) {
                "file:///C:/etc/x.md"
            } else {
                "file:///etc/x.md"
            }),
            Some(("/etc/x.md".into(), None))
        );
        assert_eq!(at("mailto:x@y"), None);
        assert_eq!(at("//host/x"), None);
        assert_eq!(fragment_line(Some("L42")), Some(42));
        assert_eq!(fragment_line(Some("L3-L9")), Some(3));
        assert_eq!(fragment_line(Some("usage")), None);
    }
}
