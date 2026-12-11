//! Files the transcript cites, such as `src/foo.rs:42`, as links that open
//! them in the changes panel.
//!
//! Source citations resolve against the session worktree's file index:
//! tracked files and untracked files that aren't ignored. The index is
//! read off the main thread and kept, so checking a citation is a lookup.
//! Explicit absolute links to HTML and Markdown can open local documents directly.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use chasm_markup_view::FileLinks;
use chasm_protocol::WorktreeRef;
use chasm_ui::inline_text::{Link, LinkAction};
use gpui::{Context, SharedString};
use markup::file_links;

use super::ChatView;
use crate::files::{FileIndex, Paths};
use crate::style;

/// The chat asks its host to show the file at `path` in `worktree`, at
/// `line`.
pub struct OpenFile {
    pub worktree: WorktreeRef,
    /// Relative to the worktree, `/`-separated.
    pub path: String,
    /// Counted from 1.
    pub line: Option<u32>,
}

impl gpui::EventEmitter<OpenFile> for ChatView {}

pub(crate) fn local_document_link(target: &str) -> Option<Link> {
    let path = Path::new(target);
    let ext = path.extension()?;
    let document = ["html", "htm", "md", "markdown"]
        .iter()
        .any(|suffix| ext.eq_ignore_ascii_case(suffix));
    if !path.is_absolute() || target.starts_with("//") || !document {
        return None;
    }
    let url = url::Url::from_file_path(path).ok()?;
    let path = path.to_owned();
    let target: SharedString = target.to_owned().into();
    Some(Link::Action(Rc::new(LinkAction {
        target: target.clone(),
        open: Box::new(move |_, cx| {
            if path.is_file() {
                crate::dev_control::open_url(url.as_str(), cx);
            }
        }),
        tooltip: Box::new(move |_, cx| crate::tooltip::text(target.clone(), cx)),
    })))
}

impl ChatView {
    /// Makes the markup styles link the files cited, as the worktree's
    /// files are listed now, if that changed since they last did, or
    /// `restyle` asks for new styles anyway.
    pub(super) fn style_links(&mut self, restyle: bool, cx: &mut Context<Self>) -> bool {
        let found = self.cited_files(cx);
        let key = (found.as_ref()).map(|(w, inside, paths)| {
            (w.path.clone(), inside.clone(), Arc::as_ptr(paths) as usize)
        });
        if !restyle && key == self.links_for {
            return false;
        }
        self.links_for = key;
        let links =
            found.map(|(worktree, inside, paths)| self.file_links(worktree, inside, paths, cx));
        let styled = |streaming_tail: bool| {
            let mut markup = style::chat_markup(!streaming_tail, self.zoom);
            markup.file_links = links.clone();
            Rc::new(markup)
        };
        let thought = |streaming_tail: bool| {
            let mut markup = style::thought_markup(!streaming_tail, self.zoom);
            markup.file_links = links.clone();
            Rc::new(markup)
        };
        self.markup = styled(false);
        self.markup_plain = styled(true);
        self.markup_thought = thought(false);
        self.markup_thought_plain = thought(true);
        self.markup_prompt = Rc::new(style::prompt_markup(self.zoom));
        true
    }

    /// The worktree the session is in, the directory under it the agent
    /// works in, and the worktree's files, once read.
    fn cited_files(&self, cx: &mut Context<Self>) -> Option<(WorktreeRef, String, Paths)> {
        let worktree = self.facts.as_ref()?.worktree.as_ref()?.0.clone();
        let (_, inside) = self.files_root()?;
        let index = FileIndex::global(cx);
        let paths = index.update(cx, |index, cx| index.paths(Path::new(&worktree.path), cx))?;
        Some((worktree, inside, paths))
    }

    fn file_links(
        &self,
        worktree: WorktreeRef,
        inside: String,
        paths: Paths,
        cx: &mut Context<Self>,
    ) -> FileLinks {
        let me = cx.weak_entity();
        Rc::new(move |text: &str, plain: bool| {
            let cite = file_links::parse(text, plain)?;
            let path =
                file_links::resolve(&cite.path, &worktree.path, &inside, |p| paths.contains(p))?;
            let line = cite.line;
            let shown: SharedString = match line {
                Some(line) => format!("{path}:{line}").into(),
                None => path.clone().into(),
            };
            let (me, worktree) = (me.clone(), worktree.clone());
            Some(Link::Action(Rc::new(LinkAction {
                target: shown.clone(),
                open: Box::new(move |_, cx| {
                    let open = OpenFile {
                        worktree: worktree.clone(),
                        path: path.clone(),
                        line,
                    };
                    me.update(cx, |_, cx| cx.emit(open)).ok();
                }),
                tooltip: Box::new(move |_, cx| crate::tooltip::text(shown.clone(), cx)),
            })))
        })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Modifiers, Render, TestAppContext, Window, point, px};

    struct Reply(markup::Document);

    impl Render for Reply {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            chasm_markup_view::render(&self.0, &crate::style::chat_markup(true, 1.), "reply", None)
        }
    }

    fn click_document_link(filename: &str, cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(filename);
        std::fs::File::create(&path).unwrap();
        let markdown = format!("[Live test runbook]({})", path.display());
        let (_, window) = cx.add_window_view(|_, _| Reply(markup::github::parse(&markdown)));
        let at = point(px(16.), px(8.));
        window.simulate_mouse_move(at, None, Modifiers::none());
        window.simulate_click(at, Modifiers::none());
        assert_eq!(cx.opened_url(), Some(format!("file://{}", path.display())));
    }

    #[gpui::test]
    fn opens_an_absolute_html_link_without_a_source_index(cx: &mut TestAppContext) {
        click_document_link("prototype.html", cx);
    }

    #[gpui::test]
    fn opens_an_absolute_markdown_link_without_a_source_index(cx: &mut TestAppContext) {
        click_document_link("README.md", cx);
    }
}
