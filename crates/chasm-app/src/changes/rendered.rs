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

use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use chasm_markup_view::{MarkupStyle, Part, Preview, SelectBody};
use chasm_ui::inline_text::{Link, LinkAction};
use gpui::{WeakEntity, img};
use markup::Block;

use super::*;
use crate::chat::quote::{QuoteUi, is_quote_key};

/// A Markdown file's rendered view.
pub(super) struct Rendered {
    /// Its top-level blocks, each with the line it starts on.
    blocks: Vec<(u32, Block)>,
    /// The text of each block's selectable paragraphs, which find
    /// searches.
    texts: Vec<Vec<String>>,
    pub list: ListState,
    pub selection: Entity<TextSelection>,
    style: Rc<MarkupStyle>,
}

/// Whether the file at `path` is Markdown, which shows rendered.
pub(super) fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// The blocks of `lines`, a Markdown file's, off the main thread.
pub(super) fn parse(lines: &[String]) -> Vec<(u32, Block)> {
    markup::github::parse_file_lines(&lines.join("\n"))
}

impl Rendered {
    /// A view of the file at `absolute`, its blocks yet to be read.
    pub fn new(absolute: &Path, cx: &mut Context<ChangesView>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        let selection = code_selection(&list, cx);
        QuoteUi::watch(&selection, |view| &mut view.quote, cx);
        Self {
            blocks: Vec::new(),
            texts: Vec::new(),
            list,
            selection,
            style: file_style(absolute, cx),
        }
    }

    /// Rebuilds the cached Markdown style and find highlights for the active
    /// colour scheme without reloading file blocks or disturbing scroll state.
    pub fn restyle(&mut self, absolute: &Path, cx: &mut Context<ChangesView>) {
        self.style = file_style(absolute, cx);
        style::refresh_found_colors(&self.selection, cx);
    }

    #[cfg(test)]
    pub(super) fn style(&self) -> &Rc<MarkupStyle> {
        &self.style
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

    /// Brings the block `line` is in to the top.
    pub fn scroll_to_line(&self, line: u32) {
        self.list.scroll_to(ListOffset {
            item_ix: self.item_of_line(line),
            offset_in_item: px(0.),
        });
    }

    /// Takes the file's blocks as read: `again`, it stays on the block it
    /// was scrolled to, by the line it starts on.
    pub fn set_blocks(&mut self, blocks: Vec<(u32, Block)>, again: bool) {
        let top = self.list.logical_scroll_top();
        let line = self.top_line();
        self.texts = (blocks.iter())
            .map(|(_, block)| chasm_markup_view::part_texts(block, Part::Block))
            .collect();
        self.blocks = blocks;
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

    /// The item of the heading whose anchor is `anchor`, as GitHub names
    /// them.
    fn heading(&self, anchor: &str) -> Option<usize> {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (item, (_, block)) in self.blocks.iter().enumerate() {
            if !matches!(block, Block::Heading { .. }) {
                continue;
            }
            let text = self.texts[item].concat();
            let slug = slug(&text);
            let n = seen.entry(slug.clone()).or_default();
            let named = match *n {
                0 => slug,
                n => format!("{slug}-{n}"),
            };
            *n += 1;
            if named == anchor {
                return Some(item);
            }
        }
        None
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

fn file_style(absolute: &Path, cx: &Context<ChangesView>) -> Rc<MarkupStyle> {
    let dir = absolute.parent().map(Path::to_path_buf).unwrap_or_default();
    Rc::new(file_markup(dir, cx.weak_entity()))
}

/// The chat's Markdown, with links and images resolved from `dir`, the
/// file's folder, and what they open shown by `panel`.
fn file_markup(dir: PathBuf, panel: WeakEntity<ChangesView>) -> MarkupStyle {
    let mut s = style::chat_markup(true, 1.);
    let images = dir.clone();
    s.explicit_link = Some(Rc::new(move |target| link(target, &dir, &panel)));
    s.image = Some(Rc::new(move |src, _| image(src, &images)));
    s
}

/// `path` with its `.` and `..` parts taken out.
fn normal(path: &Path) -> PathBuf {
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
/// absolute path, or a `file://` URL.
fn locate<'t>(target: &'t str, dir: &Path) -> Option<(PathBuf, Option<&'t str>)> {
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
    let path = match path.is_absolute() {
        true => normal(path),
        false if dir.is_absolute() => normal(&dir.join(path)),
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
/// is revealed. Web and mail links don't come here.
fn link(target: &str, dir: &Path, panel: &WeakEntity<ChangesView>) -> Option<Link> {
    let shown: SharedString = target.to_owned().into();
    let tip = shown.clone();
    let tooltip =
        Box::new(move |_: &mut Window, cx: &mut App| crate::tooltip::text(tip.clone(), cx));
    let panel = panel.clone();
    if let Some(anchor) = target.strip_prefix('#') {
        let anchor = anchor.to_owned();
        return Some(Link::Action(Rc::new(LinkAction {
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
    let (path, fragment) = locate(target, dir)?;
    let line = fragment_line(fragment);
    if !path.exists() {
        return None;
    }
    Some(Link::Action(Rc::new(LinkAction {
        target: shown,
        open: Box::new(move |_, cx| {
            let Ok(meta) = std::fs::metadata(&path) else {
                return;
            };
            let viewable = crate::open_in::plain_file(&path, &meta);
            let html = (path.extension())
                .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
            if html && line.is_none() && viewable {
                return crate::chat::open_externally(&path, cx);
            }
            if !viewable {
                return crate::shell::reveal(&path, cx);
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

/// An image a file in `dir` shows, at its own size up to the width.
fn image(src: &str, dir: &Path) -> Option<(chasm_markup_view::RenderPreview, Link)> {
    let (path, None) = locate(src, dir)? else {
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
        target: target.clone(),
        open: Box::new(move |_, cx| crate::shell::reveal(&revealed, cx)),
        tooltip: Box::new(move |_, cx| crate::tooltip::text(target.clone(), cx)),
        menu: None,
    }));
    let render: chasm_markup_view::RenderPreview = Box::new(move |_, _| {
        path.is_file().then(|| Preview {
            element: div()
                .mt(style::space::S4)
                .max_w_full()
                .child(img(path).max_w_full()),
            zoom: None,
        })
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

    /// Scrolls the rendered file to the heading `anchor` names.
    pub(super) fn go_to_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        let Some(rendered) = self.rendered() else {
            return;
        };
        let anchor = markup::file_links::percent_decode(anchor).unwrap_or_else(|| anchor.into());
        if let Some(item) = rendered.heading(&anchor.to_lowercase()) {
            rendered.list.scroll_to(ListOffset {
                item_ix: item,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn rendered_selection(&self) -> Entity<TextSelection> {
        self.rendered().unwrap().selection.clone()
    }

    pub(crate) fn set_quote_target(&mut self, target: Option<SessionId>, cx: &mut Context<Self>) {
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
        let body = chasm_markup_view::render_part(
            block,
            prev.map(|(_, b)| b),
            Part::Block,
            &rendered.style,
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

    #[test]
    fn slugs_headings_as_github_does() {
        assert_eq!(slug("Getting Started"), "getting-started");
        assert_eq!(slug("What's `new`?"), "whats-new");
        assert_eq!(slug("a_b - c"), "a_b---c");
    }

    #[test]
    #[cfg(windows)]
    fn drive_links_reject_streams_and_encoded_shares() {
        for link in ["file:///C:/repo/a.md:stream", "%5C%5Cserver%5Cshare%5Ca.md"] {
            assert_eq!(locate(link, Path::new("C:/repo")), None);
        }
    }

    #[test]
    fn locates_links_from_the_files_folder() {
        let dir = Path::new(if cfg!(windows) {
            "C:/r/docs"
        } else {
            "/r/docs"
        });
        let at = |t| {
            locate(t, dir).map(|(p, f)| {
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
