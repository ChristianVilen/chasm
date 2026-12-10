//! Files the transcript cites, such as `src/foo.rs:42`, as links that open
//! them in the changes panel.
//!
//! A path is a link only if it names a file of the session's worktree as
//! the file index lists it: tracked, or untracked and not ignored. Paths
//! outside the worktree never are. The index is read off the main thread
//! and kept, so checking a path is a lookup; links show once it is read.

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
