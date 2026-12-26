//! Where a ⌘-click (Ctrl-click off macOS) on a terminal's link goes, and
//! the hint naming it.
//!
//! - A file reference opens in the changes panel's file viewer at its
//!   line, or in the editor with Shift. A relative path resolves against
//!   the terminal's working directory, then its worktree's root; only a
//!   file that exists is a link.
//! - Another listed worktree's directory switches to that worktree.
//! - A local web page (`localhost` or loopback) opens in Chasm's browser
//!   beside an agent of the terminal's tab or worktree, or in the system
//!   browser with Shift or when no agent can show it. Any other web URL
//!   opens in the system browser, Shift or not: Chasm's browser shows only
//!   local pages.
//! - A `file://` URL naming a file opens as a file reference; any other
//!   opens with the system.
//! - From a server's terminal, a public web or mail address opens in the
//!   system browser, as does a web address of the server itself, such as
//!   `localhost`, by way of a port of this machine. A file reference opens
//!   in the file viewer, once the server says it is a file; what isn't one,
//!   or with Shift, is copied.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use chasm_protocol::{FileFact, SessionId, TerminalId, WorktreeRef};
use chasm_terminal_view::{LinkRouter, LinkTarget};
use gpui::{App, Context, SharedString, Window};

use super::*;
use crate::chat::PathProbe;

/// Where a link goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LinkRoute {
    View {
        path: PathBuf,
        line: Option<u32>,
    },
    Edit {
        path: PathBuf,
        line: Option<u32>,
    },
    /// A local page in `session`'s browser; `name` is the agent's.
    Browser {
        session: SessionId,
        name: String,
        url: String,
    },
    /// The system's handler for `url`.
    System(String),
    Worktree {
        worktree: WorktreeRef,
        label: String,
    },
    /// The first of `files` that the server says is one, at its line, in the
    /// file viewer, or `otherwise`.
    ServerFile {
        files: Vec<(PathBuf, Option<u32>)>,
        otherwise: Box<LinkRoute>,
    },
    /// A path printed by a remote terminal: copied only, never opened locally.
    CopyRemotePath(String),
    /// A web page on the server itself, opened through a port of this
    /// machine.
    ServerPage(String),
    /// A `file://` URL of the server, or one no browser opens: copied only,
    /// never opened against the desktop.
    CopyRemoteUrl(String),
}

impl LinkRoute {
    pub(super) fn hint(&self) -> SharedString {
        match self {
            Self::View { .. } | Self::ServerFile { .. } => "Open in the file viewer".into(),
            Self::Edit { .. } => "Open in the editor".into(),
            Self::Browser { name, .. } => format!("Open in Chasm's browser beside {name}").into(),
            Self::System(url)
                if url
                    .get(..5)
                    .is_some_and(|s| s.eq_ignore_ascii_case("file:")) =>
            {
                "Open in the default app".into()
            }
            Self::System(_) => "Open in the system browser".into(),
            Self::Worktree { label, .. } => format!("Switch to worktree {label}").into(),
            Self::CopyRemotePath(_) => "Copy remote path".into(),
            Self::ServerPage(_) => "Open in the system browser".into(),
            Self::CopyRemoteUrl(_) => "Copy remote URL".into(),
        }
    }
}

/// What a terminal's links resolve against.
#[derive(Debug, Default)]
pub(super) struct Place {
    /// Its working directory, as its shell reports it.
    pub cwd: Option<PathBuf>,
    /// The worktree it was created in.
    pub worktree: Option<WorktreeRef>,
    pub home: Option<PathBuf>,
    /// The listed worktrees, with their labels.
    pub worktrees: Vec<(WorktreeRef, String)>,
    /// The agent whose browser would show a local page, and its name.
    pub browser: Option<(SessionId, String)>,
}

/// Where `target` goes from a terminal at `place`, Shift held if
/// `inverted`; `None` if it doesn't open.
pub(super) fn route(target: &LinkTarget, inverted: bool, place: &Place) -> Option<LinkRoute> {
    match target {
        LinkTarget::Url(url) => route_url(url, inverted, place),
        LinkTarget::Path { path, line, .. } => route_path(path, *line, inverted, place),
    }
}

fn route_url(url: &str, inverted: bool, place: &Place) -> Option<LinkRoute> {
    if !chasm_terminal_view::openable(url) {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() == "file" {
        if let Ok(path) = parsed.to_file_path()
            && let Some(path) = path.to_str()
        {
            let (bare, line, _) = chasm_terminal_view::split_citation(path);
            for (path, line) in [(path, None), (bare, line)] {
                if Path::new(path).is_file() {
                    return Some(file(PathBuf::from(path), line, inverted));
                }
            }
        }
        return Some(LinkRoute::System(url.to_owned()));
    }
    let local = chasm_protocol::BrowserUrl::try_from(url.to_owned()).is_ok();
    match &place.browser {
        Some((session, name)) if local && !inverted => Some(LinkRoute::Browser {
            session: *session,
            name: name.clone(),
            url: url.to_owned(),
        }),
        _ => Some(LinkRoute::System(url.to_owned())),
    }
}

fn file(path: PathBuf, line: Option<u32>, inverted: bool) -> LinkRoute {
    match inverted {
        false => LinkRoute::View { path, line },
        true => LinkRoute::Edit { path, line },
    }
}

fn route_path(path: &str, line: Option<u32>, inverted: bool, place: &Place) -> Option<LinkRoute> {
    for found in candidates(path, place) {
        let Ok(meta) = std::fs::metadata(&found) else {
            continue;
        };
        if meta.is_file() {
            return Some(file(found, line, inverted));
        }
        if meta.is_dir() {
            return worktree_at(&found, place);
        }
    }
    None
}

/// Where `path` may be: itself if absolute, in the home directory after
/// `~/`, else in the working directory, then the worktree's root.
fn candidates(path: &str, place: &Place) -> Vec<PathBuf> {
    if path == "~" || path.starts_with("~/") {
        return crate::paths::expand_tilde(path, place.home.as_deref())
            .into_iter()
            .collect();
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return vec![p.to_owned()];
    }
    let root = place.worktree.as_ref().map(|w| PathBuf::from(&w.path));
    let mut bases: Vec<PathBuf> = place.cwd.iter().cloned().chain(root).collect();
    bases.dedup();
    bases.into_iter().map(|base| base.join(p)).collect()
}

/// The listed worktree whose root is `dir`, unless it is the terminal's
/// own.
fn worktree_at(dir: &Path, place: &Place) -> Option<LinkRoute> {
    let real = chasm_core::os::canonicalize(dir).ok();
    let is = |root: &str| {
        let root = Path::new(root);
        root == dir
            || real
                .as_deref()
                .is_some_and(|real| chasm_core::os::canonicalize(root).is_ok_and(|r| r == real))
    };
    let (worktree, label) = place.worktrees.iter().find(|(w, _)| is(&w.path))?;
    if place.worktree.as_ref() == Some(worktree) {
        return None;
    }
    Some(LinkRoute::Worktree {
        worktree: worktree.clone(),
        label: label.clone(),
    })
}

impl Shell {
    /// What terminal `id`'s links resolve against.
    fn link_place(&self, id: TerminalId, cx: &App) -> Place {
        let row = self.all.any_shell(id);
        let worktrees = (self.all.projects.iter())
            .flat_map(|p| {
                p.worktrees.iter().map(|w| {
                    let worktree = WorktreeRef {
                        project: p.id.clone(),
                        path: w.path.clone(),
                    };
                    (worktree, w.label.clone())
                })
            })
            .collect();
        Place {
            cwd: row.and_then(|r| r.cwd.as_ref()).map(PathBuf::from),
            worktree: row.map(|r| r.worktree.clone()),
            home: match self.host.id().is_local() {
                true => crate::paths::home_dir(),
                false => Some(crate::paths::SERVER_HOME.into()),
            },
            worktrees,
            browser: self.link_browser(id, row.map(|r| &r.worktree), cx),
        }
    }

    /// The agent whose browser shows a local page from terminal `id`: one
    /// sharing its tab, the browser's own first, else one in its
    /// `worktree` with a browser open, else the latest there.
    fn link_browser(
        &self,
        id: TerminalId,
        worktree: Option<&WorktreeRef>,
        cx: &App,
    ) -> Option<(SessionId, String)> {
        if !browser::available() {
            return None;
        }
        let named = |session: SessionId| {
            let row = self.all.agent(session)?;
            Some((session, sidebar::model::agent_name(Some(row))))
        };
        if self.loose.is_none()
            && let Some(tab) = &self.tab
        {
            let shown = tab.visible();
            let selected = |s: Selection| shown.iter().any(|(_, b)| Selection::from(b) == s);
            if selected(Selection::Terminal(id)) {
                let agents: Vec<SessionId> = (shown.iter())
                    .filter_map(|(_, b)| Selection::from(b).agent())
                    .collect();
                let owner = self.browser_owner.filter(|o| agents.contains(o));
                if let Some(found) = owner.or(agents.first().copied()).and_then(named) {
                    return Some(found);
                }
            }
        }
        let worktree = worktree?;
        let agents = || {
            (self.all.agents())
                .filter(|a| a.worktree.as_ref() == Some(worktree) && a.side_chat_of.is_none())
        };
        let open = agents().find(|a| self.browser_open(a.id, cx));
        let latest = || agents().max_by_key(|a| a.last_activity_ms);
        open.or_else(latest).and_then(|a| named(a.id))
    }

    /// The router of terminal `id`'s links, reading the shell's state as
    /// each link is hovered.
    pub(super) fn link_router(id: TerminalId, cx: &Context<Self>) -> LinkRouter {
        let shell = cx.weak_entity();
        Rc::new(move |target, inverted, cx| {
            let shell = shell.upgrade()?;
            let shell = shell.read(cx);
            let host = shell.host.id();
            let route = route_for_host(host, target, inverted, &shell.link_place(id, cx))?;
            if let LinkRoute::ServerFile { files, otherwise } = &route
                && let Some(probe) = PathProbe::try_probe(cx)
                && (files.iter()).all(|(p, _)| probe.is_file_on(host, p) == Some(false))
            {
                return Some(otherwise.hint());
            }
            Some(route.hint())
        })
    }

    /// Goes to `url` in the browser of `session`, whose chat shows,
    /// opening it if it is closed. The changes panel would hide it, so it
    /// gives way.
    pub(super) fn show_in_browser(
        &mut self,
        session: SessionId,
        url: chasm_protocol::BrowserUrl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_changes(cx);
        let open = chasm_protocol::OpenBrowser {
            session,
            split: None,
            url: Some(url),
            call: None,
        };
        self.request_browser(&open, window, cx);
    }

    /// Shows the first of `files` that the server says is one, or else does
    /// `otherwise`.
    fn open_server_reference(
        &mut self,
        worktree: Option<WorktreeRef>,
        mut files: Vec<(PathBuf, Option<u32>)>,
        otherwise: LinkRoute,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = files.iter().map(|(p, _)| p.to_string_lossy().into_owned());
        let (host, paths) = (self.host.id().clone(), paths.collect());
        let facts = crate::server_files::ServerFiles::global(cx)
            .update(cx, |files, cx| files.facts(&host, paths, cx));
        cx.spawn_in(window, async move |this, cx| {
            let is_file = |fact: &FileFact| matches!(fact, FileFact::File { .. });
            let found = (facts.await.ok()).and_then(|facts| facts.iter().position(is_file));
            let _ = this.update_in(cx, |this, window, cx| match found {
                _ if *this.host.id() != host => {}
                Some(at) => {
                    let (path, line) = files.swap_remove(at);
                    let view = crate::chat::ViewFile {
                        worktree,
                        path,
                        line,
                    };
                    this.view_file(&view, window, cx);
                }
                None => this.copy_remote(otherwise, cx),
            });
        })
        .detach();
    }

    fn copy_remote(&mut self, route: LinkRoute, cx: &mut Context<Self>) {
        let (what, text) = match route {
            LinkRoute::CopyRemotePath(path) => ("path", path),
            LinkRoute::CopyRemoteUrl(url) => ("URL", url),
            _ => return,
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        self.toast(format!("Copied remote {what} {text}"), None, cx);
    }

    /// Opens the link terminal `id` was ⌘-clicked on, where its hint
    /// said.
    pub(super) fn open_terminal_link(
        &mut self,
        id: TerminalId,
        target: &LinkTarget,
        inverted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_remote = !self.host.id().is_local();
        let place = self.link_place(id, cx);
        let Some(route) = route_for_host(self.host.id(), target, inverted, &place) else {
            if is_remote {
                self.hint("This link can't be opened from a server.", cx);
            }
            return;
        };
        match route {
            LinkRoute::ServerFile { files, otherwise } => {
                self.open_server_reference(place.worktree, files, *otherwise, window, cx);
            }
            route @ (LinkRoute::CopyRemotePath(_) | LinkRoute::CopyRemoteUrl(_)) => {
                self.copy_remote(route, cx)
            }
            LinkRoute::View { path, line } => {
                let view = crate::chat::ViewFile {
                    worktree: place.worktree,
                    path,
                    line,
                };
                self.view_file(&view, window, cx);
            }
            LinkRoute::Edit { path, line } => {
                self.edit_file(path, line, place.worktree.as_ref(), cx);
            }
            LinkRoute::Browser { session, url, .. } => {
                let Ok(url) = chasm_protocol::BrowserUrl::try_from(url) else {
                    return;
                };
                // A terminal sharing the agent's tab shows its browser;
                // else the agent shows, with it.
                let beside = self.tab.as_ref().is_some_and(|tab| {
                    self.loose.is_none()
                        && (tab.visible().iter())
                            .any(|(_, b)| Selection::from(b) == Selection::Agent(session))
                });
                if beside {
                    self.browser_owner = Some(session);
                } else {
                    self.show(Selection::Agent(session), cx);
                }
                self.show_in_browser(session, url, window, cx);
            }
            LinkRoute::ServerPage(url) => {
                self.open_own_url(&url, cx);
            }
            LinkRoute::System(url) => crate::dev_control::open_url(&url, cx),
            LinkRoute::Worktree { worktree, .. } => self.select_worktree(worktree, cx),
        }
    }
}

/// Where a link to one of a server's `files` goes; `copied` if none can be.
fn server_file(files: Vec<(PathBuf, Option<u32>)>, inverted: bool, copied: LinkRoute) -> LinkRoute {
    match files.is_empty() || inverted {
        true => copied,
        false => LinkRoute::ServerFile {
            files,
            otherwise: Box::new(copied),
        },
    }
}

/// The files that a server's `file://` `url` may name, whatever it calls
/// its host, and their lines: with a citation's line, then without.
fn url_files(url: &str) -> Vec<(PathBuf, Option<u32>)> {
    let path = (url::Url::parse(url).ok())
        .filter(|url| url.scheme() == "file")
        .and_then(|url| markup::file_links::percent_decode(url.path()));
    let Some(path) = path else {
        return Vec::new();
    };
    let (bare, line, _) = chasm_terminal_view::split_citation(&path);
    let mut files = vec![(PathBuf::from(&path), None)];
    if line.is_some() {
        files.push((PathBuf::from(bare), line));
    }
    files
}

/// Routes a terminal link respecting host provenance: remote terminals open
/// public URLs, web pages of their server through a port of this machine,
/// and files of the server, but never stat local disk or open its files.
pub(super) fn route_for_host(
    host: &crate::hosts::HostId,
    target: &LinkTarget,
    inverted: bool,
    place: &Place,
) -> Option<LinkRoute> {
    if !host.is_local() {
        return match target {
            LinkTarget::Url(url) if super::link_policy::opens_from_remote(url) => {
                Some(LinkRoute::System(url.clone()))
            }
            LinkTarget::Url(url) if crate::remote_ports::own_port(url).is_some() => {
                Some(LinkRoute::ServerPage(url.clone()))
            }
            LinkTarget::Url(url) => {
                let copied = LinkRoute::CopyRemoteUrl(url.clone());
                Some(server_file(url_files(url), inverted, copied))
            }
            LinkTarget::Path { path, line, .. } => {
                let files = candidates(path, place).into_iter().map(|p| (p, *line));
                let copied = LinkRoute::CopyRemotePath(path.clone());
                Some(server_file(files.collect(), inverted, copied))
            }
        };
    }
    route(target, inverted, place)
}

#[cfg(test)]
mod tests {
    use chasm_protocol::ProjectId;

    use super::*;

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn path(p: &str, line: Option<u32>) -> LinkTarget {
        LinkTarget::Path {
            path: p.into(),
            line,
            col: None,
        }
    }

    fn url(u: &str) -> LinkTarget {
        LinkTarget::Url(u.into())
    }

    /// A worktree `main` holding `src/lib.rs` and a terminal in its `src`,
    /// with a sibling worktree `feature`.
    fn fixture() -> (tempfile::TempDir, Place) {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let feature = dir.path().join("feature");
        std::fs::create_dir_all(main.join("src")).unwrap();
        std::fs::create_dir_all(&feature).unwrap();
        std::fs::write(main.join("src/lib.rs"), "fn x() {}\n").unwrap();
        std::fs::write(main.join("src/my file.ts"), "x\n").unwrap();
        std::fs::write(main.join("README.md"), "x\n").unwrap();
        let s = |p: &Path| p.to_str().unwrap().to_owned();
        let place = Place {
            cwd: Some(main.join("src")),
            worktree: Some(wt(&s(&main))),
            home: Some(dir.path().to_owned()),
            worktrees: vec![
                (wt(&s(&main)), "main".into()),
                (wt(&s(&feature)), "feature".into()),
            ],
            browser: Some((crate::sidebar::model::tests::id(1), "Claude".into())),
        };
        (dir, place)
    }

    #[test]
    fn a_file_reference_opens_in_the_viewer_or_with_shift_the_editor() {
        let (dir, place) = fixture();
        let lib = dir.path().join("main/src/lib.rs");
        let readme = dir.path().join("main/README.md");
        for (target, inverted, want) in [
            // Relative to the cwd.
            (
                path("lib.rs", Some(12)),
                false,
                LinkRoute::View {
                    path: dir.path().join("main/src/lib.rs"),
                    line: Some(12),
                },
            ),
            (
                path("./lib.rs", Some(3)),
                true,
                LinkRoute::Edit {
                    path: dir.path().join("main/src/./lib.rs"),
                    line: Some(3),
                },
            ),
            // Relative to the worktree's root, as cargo prints it.
            (
                path("src/lib.rs", Some(1)),
                false,
                LinkRoute::View {
                    path: dir.path().join("main/src/lib.rs"),
                    line: Some(1),
                },
            ),
            (
                path("README.md", None),
                false,
                LinkRoute::View {
                    path: readme,
                    line: None,
                },
            ),
            (
                path(lib.to_str().unwrap(), Some(2)),
                false,
                LinkRoute::View {
                    path: lib.clone(),
                    line: Some(2),
                },
            ),
            (
                path("~/main/src/my file.ts", None),
                false,
                LinkRoute::View {
                    path: dir.path().join("main/src/my file.ts"),
                    line: None,
                },
            ),
        ] {
            assert_eq!(route(&target, inverted, &place), Some(want), "{target:?}");
        }
    }

    #[test]
    fn a_missing_file_or_plain_directory_is_no_link() {
        let (dir, place) = fixture();
        for target in [
            path("nope.rs", Some(1)),
            path("src", None),
            path("/no/such/file.rs", None),
            // The terminal's own worktree.
            path(dir.path().join("main").to_str().unwrap(), None),
        ] {
            assert_eq!(route(&target, false, &place), None, "{target:?}");
        }
    }

    #[test]
    fn another_worktree_switches_to_it() {
        let (dir, place) = fixture();
        let feature = dir.path().join("feature");
        let want = LinkRoute::Worktree {
            worktree: wt(feature.to_str().unwrap()),
            label: "feature".into(),
        };
        for target in [
            path(feature.to_str().unwrap(), None),
            path(&format!("{}/", feature.display()), None),
            path("~/feature", None),
            path("../../feature", None),
        ] {
            assert_eq!(
                route(&target, false, &place).as_ref(),
                Some(&want),
                "{target:?}"
            );
        }
        assert_eq!(want.hint(), "Switch to worktree feature");
    }

    #[test]
    fn a_local_page_opens_in_chasms_browser_and_shift_inverts_it() {
        let (_dir, mut place) = fixture();
        let session = place.browser.as_ref().unwrap().0;
        let local = "http://localhost:5173/app";
        let embedded = LinkRoute::Browser {
            session,
            name: "Claude".into(),
            url: local.into(),
        };
        assert_eq!(route(&url(local), false, &place), Some(embedded.clone()));
        assert_eq!(embedded.hint(), "Open in Chasm's browser beside Claude");
        let system = LinkRoute::System(local.into());
        assert_eq!(route(&url(local), true, &place), Some(system.clone()));
        assert_eq!(system.hint(), "Open in the system browser");
        for loopback in ["http://127.0.0.1:8000", "https://[::1]:3000/x"] {
            assert!(matches!(
                route(&url(loopback), false, &place),
                Some(LinkRoute::Browser { .. })
            ));
        }
        // Without an agent to show it, the system's browser does.
        place.browser = None;
        assert_eq!(route(&url(local), false, &place), Some(system));
    }

    #[test]
    fn other_web_pages_open_in_the_system_browser_shift_or_not() {
        let (_dir, place) = fixture();
        for u in ["https://example.com/a", "http://localhost.example/"] {
            for inverted in [false, true] {
                assert_eq!(
                    route(&url(u), inverted, &place),
                    Some(LinkRoute::System(u.into()))
                );
            }
        }
        assert_eq!(route(&url("javascript:alert(1)"), false, &place), None);
    }

    #[test]
    fn a_file_url_naming_a_file_opens_as_one() {
        let (dir, place) = fixture();
        let lib = dir.path().join("main/src/lib.rs");
        let u = url::Url::from_file_path(&lib).unwrap();
        assert_eq!(
            route(&url(&format!("{u}:12:5")), false, &place),
            Some(LinkRoute::View {
                path: lib.clone(),
                line: Some(12)
            })
        );
        assert_eq!(
            route(&url(u.as_str()), true, &place),
            Some(LinkRoute::Edit {
                path: lib,
                line: None
            })
        );
        let dir_url = url::Url::from_file_path(dir.path()).unwrap().to_string();
        let opened = route(&url(&dir_url), false, &place).unwrap();
        assert_eq!(opened, LinkRoute::System(dir_url));
        assert_eq!(opened.hint(), "Open in the default app");
    }

    #[test]
    fn a_servers_public_links_and_files_open() {
        let remote = crate::hosts::HostId::Remote(crate::hosts::ServerId::parse("srv-1").unwrap());
        let (dir, mut place) = fixture();
        place.home = Some(crate::paths::SERVER_HOME.into());
        let main = dir.path().join("main");
        let files =
            |target: &LinkTarget, inverted| match route_for_host(&remote, target, inverted, &place)
            {
                Some(LinkRoute::ServerFile { files, otherwise }) => (files, *otherwise),
                other => panic!("{other:?}"),
            };
        // Whether this machine has them or not.
        for name in ["lib.rs", "none.rs"] {
            assert_eq!(
                files(&path(name, Some(42)), false),
                (
                    vec![
                        (main.join("src").join(name), Some(42)),
                        (main.join(name), Some(42)),
                    ],
                    LinkRoute::CopyRemotePath(name.into())
                )
            );
            assert_eq!(
                route_for_host(&remote, &path(name, None), true, &place),
                Some(LinkRoute::CopyRemotePath(name.into()))
            );
        }
        assert_eq!(
            files(&path("~/a.md", None), false).0,
            [(PathBuf::from("~/a.md"), None)]
        );
        let at_line = "file://build-box/srv/a%20b.rs:12";
        assert_eq!(
            files(&url(at_line), false),
            (
                vec![
                    (PathBuf::from("/srv/a b.rs:12"), None),
                    (PathBuf::from("/srv/a b.rs"), Some(12)),
                ],
                LinkRoute::CopyRemoteUrl(at_line.into())
            )
        );
        assert_eq!(
            route_for_host(
                &remote,
                &LinkTarget::Url("http://127.0.0.1:5173/app".into()),
                false,
                &place
            ),
            Some(LinkRoute::ServerPage("http://127.0.0.1:5173/app".into()))
        );
        assert_eq!(
            route_for_host(
                &remote,
                &LinkTarget::Url("https://example.com/docs".into()),
                false,
                &place
            ),
            Some(LinkRoute::System("https://example.com/docs".into()))
        );
    }
}
