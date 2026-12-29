//! What can be done to a changed file wherever one is listed: the turn's
//! files card in a chat, and the changes panel's tree and the headers over
//! its diff. A button shown on the row's hover copies the file's path, and
//! the card has one beside it for the file's diff in the changes panel; a
//! right-click opens the file's menu (`sidebar::menu::file_menu` in the app),
//! which the shell draws. A right-click on a file a chat links to opens
//! the same menu with a jump to its latest turn when available. An image
//! in a chat has a menu copying it, with its file's items where it is one.

use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use gpui::{Div, Pixels, Point, Rgba, SharedString, Stateful, div, prelude::*};

use chasm_protocol::WorktreeRef;

use crate::hosts::HostId;
use crate::icons::{Icon, icon};
use crate::style;

/// How long a copy button says "Copied".
pub const COPIED_SHOWN: std::time::Duration = std::time::Duration::from_millis(1500);

/// A menu's Discard.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Discards {
    pub worktree: WorktreeRef,
    /// Why it can't be picked.
    pub blocked: Option<String>,
}

/// A turn snapshot file whose patch is fetched on demand when "Copy diff" is
/// clicked.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TurnFileDiff {
    pub worktree: WorktreeRef,
    pub session: chasm_model::SessionId,
    pub prompt: chasm_model::ActionId,
    pub path: String,
    pub old_path: Option<String>,
    pub status: char,
}

/// How a changed file's diff is obtained when "Copy diff" is picked.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FileDiff {
    /// Already formatted as a unified diff.
    Ready(String),
    /// Loaded on demand from a turn's git snapshot when "Copy diff" is clicked.
    Turn(Box<TurnFileDiff>),
}

/// A changed or linked file, as its menu acts on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileTarget {
    /// The host owning this path. Remote paths are never statted or opened locally.
    pub host: HostId,
    /// The root of its worktree.
    pub root: String,
    /// Relative to `root`, `/`-separated, as git and agents name it; the
    /// whole path for a file outside the worktree.
    pub path: String,
    /// Its changes as a unified diff, or how to load them when picked.
    pub diff: Option<FileDiff>,
    /// It is a changed file, whose menu offers its diff.
    pub changed: bool,
    /// The latest turn with a verified change to this linked path.
    pub turn: Option<(chasm_model::SessionId, chasm_model::ActionId)>,
    /// The line it opens in the editor at, counted from 1.
    pub line: Option<u32>,
    /// It was there when the menu opened, so it can be opened or revealed.
    /// Always `false` for remote hosts.
    pub exists: bool,
    /// Its uncommitted changes show, which can be discarded.
    pub discards: Option<Discards>,
    /// What opening it whole in the changes panel does, where that can.
    pub whole: Option<&'static str>,
}

impl FileTarget {
    /// The local file at `path`, absolute or relative to `cwd`, in the worktree
    /// at `root`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn at(root: &str, cwd: &str, path: &str, diff: Option<FileDiff>) -> Self {
        Self::at_on(HostId::Local, root, cwd, path, diff)
    }

    /// The file at `path`, absolute or relative to `cwd`, in the worktree
    /// at `root` on `host`. Only local hosts check whether the path exists.
    pub fn at_on(host: HostId, root: &str, cwd: &str, path: &str, diff: Option<FileDiff>) -> Self {
        let root = root.trim_end_matches('/');
        let absolute = match path.starts_with('/') {
            true => path.to_owned(),
            false => format!("{}/{path}", cwd.trim_end_matches('/')),
        };
        let path = (absolute.strip_prefix(root))
            .and_then(|p| p.strip_prefix('/'))
            .unwrap_or(&absolute)
            .to_owned();
        let exists = host.is_local() && std::path::Path::new(&absolute).exists();
        FileTarget {
            host,
            exists,
            root: root.to_owned(),
            path,
            diff,
            changed: true,
            turn: None,
            line: None,
            discards: None,
            whole: None,
        }
    }

    /// The local file a link names at `path`, absolute, in the worktree at
    /// `root` if it has one, to open at `line`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn linked(root: Option<&str>, path: &std::path::Path, line: Option<u32>) -> Self {
        Self::linked_on(HostId::Local, root, path, line)
    }

    /// The file a link names at `path`, absolute, in the worktree at `root`
    /// on `host` if it has one, to open at `line`. Only local hosts check
    /// whether the path exists.
    pub fn linked_on(
        host: HostId,
        root: Option<&str>,
        path: &std::path::Path,
        line: Option<u32>,
    ) -> Self {
        let inside = root.and_then(|root| path.strip_prefix(root).ok());
        let shown = match inside {
            Some(inside) => (inside.components())
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            None => path.display().to_string(),
        };
        let exists = host.is_local() && path.exists();
        FileTarget {
            host,
            root: root.unwrap_or_default().trim_end_matches('/').to_owned(),
            path: shown,
            diff: None,
            changed: false,
            turn: None,
            line,
            exists,
            discards: None,
            whole: None,
        }
    }

    /// Whether its path is the whole path, as for a file outside the
    /// worktree.
    pub fn is_absolute(&self) -> bool {
        std::path::Path::new(&self.path).is_absolute()
            || !self.host.is_local() && crate::paths::is_tilded(&self.path)
    }

    pub fn absolute(&self) -> String {
        match self.is_absolute() {
            true => self.path.clone(),
            false => format!("{}/{}", self.root, self.path),
        }
    }
}

/// A file's menu is asked for at `at`, in window coordinates.
pub struct FileMenuRequested {
    pub file: FileTarget,
    pub at: Point<Pixels>,
}

/// An image's menu is asked for at `at`, in window coordinates: `image`
/// is the file holding its pixels.
pub struct ImageMenuRequested {
    pub image: std::path::PathBuf,
    pub source: ImageSource,
    pub at: Point<Pixels>,
}

/// Where an image in a chat comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImageSource {
    /// A file the chat names.
    Named(Box<FileTarget>),
    /// The user sent it, and Chasm's store on this machine has it, or had
    /// it where not `exists`.
    Sent { exists: bool },
    /// A tool call showed it to the agent.
    Tool,
}

impl ImageSource {
    /// Of the image the user sent that the store has at `image`.
    pub fn sent(image: &std::path::Path) -> Self {
        Self::Sent {
            exists: image.is_file(),
        }
    }
}

/// The button copying a file's path, `id`, shown while the pointer is on
/// the row's hover `group`, and as a check saying "Copied" while
/// `copied`. It keeps its room while hidden, so nothing beside it moves.
/// Copied, it is another element, so the tooltip it had closes rather
/// than go on saying "Copy path".
pub fn copy_path_button(id: &str, group: &SharedString, copied: bool) -> Stateful<Div> {
    let id = SharedString::from(if copied {
        format!("{id}-copied")
    } else {
        id.to_owned()
    });
    let (glyph, tip, color) = match copied {
        true => (Icon::Check, "Copied", style::run()),
        false => (Icon::Copy, "Copy path", style::faint()),
    };
    let button = file_button(&id, group, glyph, tip, color);
    match copied {
        true => button,
        false => Hover::revealed(button, group),
    }
}

/// A small button `id` on the row of a file whose hover group is `group`.
pub fn file_button(
    id: &str,
    group: &SharedString,
    glyph: Icon,
    tip: &'static str,
    color: Rgba,
) -> Stateful<Div> {
    let own: SharedString = format!("{group}-{id}").into();
    div()
        .id(SharedString::from(id.to_owned()))
        .group(own.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(style::r(18.))
        .rounded(style::radius::R4)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
        .child(
            icon(glyph, style::icon::I11)
                .text_color(color)
                .when(color == style::faint(), |i| {
                    i.group_hover(own, |s| s.text_color(style::text()))
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_path_is_from_the_directory_given() {
        let file = FileTarget::at("/w", "/w/crates/a", "src/lib.rs", None);
        assert_eq!(file.path, "crates/a/src/lib.rs");
        assert_eq!(file.absolute(), "/w/crates/a/src/lib.rs");
    }

    #[test]
    fn a_file_outside_the_worktree_keeps_its_whole_path() {
        let file = FileTarget::at("/w", "/w", "/home/me/.config/x.yaml", None);
        assert_eq!(file.path, "/home/me/.config/x.yaml");
        assert_eq!(file.absolute(), "/home/me/.config/x.yaml");
        // A sibling whose name starts with the root's isn't in it.
        let file = FileTarget::at("/w", "/w", "/wx/a.rs", None);
        assert_eq!(file.path, "/wx/a.rs");
        assert!(!file.exists);
    }
}
