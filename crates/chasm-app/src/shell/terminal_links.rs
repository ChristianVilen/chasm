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

use std::path::{Path, PathBuf};
use std::rc::Rc;

use chasm_protocol::{SessionId, TerminalId, WorktreeRef};
use chasm_terminal_view::{LinkRouter, LinkTarget};
use gpui::{App, Context, SharedString, Window};

use super::*;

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
    /// A path printed by a remote terminal: copied only, never opened locally.
    CopyRemotePath(String),
    /// A URL printed by a remote terminal (loopback, `file://`, or web):
    /// copied only, never opened locally against the desktop.
    CopyRemoteUrl(String),
}

impl LinkRoute {
    pub(super) fn hint(&self) -> SharedString {
        match self {
            Self::View { .. } => "Open in the file viewer".into(),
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
            home: crate::paths::home_dir(),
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
            if !shell.host.id().is_local() {
                return route_for_host(shell.host.id(), target, inverted, &Place::default())
                    .map(|r| r.hint());
            }
            route_for_host(shell.host.id(), target, inverted, &shell.link_place(id, cx))
                .map(|r| r.hint())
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
        };
        self.request_browser(&open, window, cx);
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
        let place = if is_remote {
            Place::default()
        } else {
            self.link_place(id, cx)
        };
        let Some(route) = route_for_host(self.host.id(), target, inverted, &place) else {
            if is_remote {
                self.hint(
                    "Remote paths and local-only URLs aren't opened locally.",
                    cx,
                );
            }
            return;
        };
        match route {
            LinkRoute::CopyRemotePath(path) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone()));
                self.toast(format!("Copied remote path {path}"), None, cx);
            }
            LinkRoute::CopyRemoteUrl(url) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
                self.toast(format!("Copied remote URL {url}"), None, cx);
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
            LinkRoute::System(url) => crate::dev_control::open_url(&url, cx),
            LinkRoute::Worktree { worktree, .. } => self.select_worktree(worktree, cx),
        }
    }
}

/// Routes a terminal link respecting host provenance: remote terminals never
/// stat local disk or open paths, `file://`, or loopback URLs on the desktop.
pub(super) fn route_for_host(
    host: &crate::hosts::HostId,
    target: &LinkTarget,
    inverted: bool,
    place: &Place,
) -> Option<LinkRoute> {
    if !host.is_local() {
        return match target {
            LinkTarget::Url(url) => Some(LinkRoute::CopyRemoteUrl(url.clone())),
            LinkTarget::Path { path, .. } => Some(LinkRoute::CopyRemotePath(path.clone())),
        };
    }
    route(target, inverted, place)
}

/// Returns `true` for URLs that refer to a machine-local address (`file://`,
/// `localhost`, `127.0.0.0/8`, `::1`, `::ffff:127.0.0.1`, or `0.0.0.0`) so
/// remote terminals never open them against the local desktop.
pub(crate) fn is_local_only_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return raw.trim_start().to_ascii_lowercase().starts_with("file:");
    };
    if parsed.scheme().eq_ignore_ascii_case("file") {
        return true;
    }
    match parsed.host() {
        Some(url::Host::Domain(host)) => {
            let h = host.trim_end_matches('.').to_ascii_lowercase();
            h == "localhost" || h.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
        None => false,
    }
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
    fn remote_local_only_url_blocks_loopback_and_file_urls() {
        for local in [
            "file:///tmp/project/index.html",
            "http://localhost:3000/app",
            "http://sub.localhost:8080/",
            "http://127.0.0.1:5173/",
            "http://[::1]:4000/",
            "http://[::ffff:127.0.0.1]:3000/",
            "http://0.0.0.0:8000/",
        ] {
            assert!(is_local_only_url(local), "expected blocked: {local}");
        }
        for public in [
            "https://example.com/docs",
            "http://localhost.example/page",
            "https://github.com/org/repo",
        ] {
            assert!(!is_local_only_url(public), "expected allowed: {public}");
        }
    }

    #[test]
    fn remote_terminal_links_are_copy_only() {
        let remote = crate::hosts::HostId::Remote(crate::hosts::ServerId::parse("srv-1").unwrap());
        let place = Place::default();
        assert_eq!(
            route_for_host(
                &remote,
                &LinkTarget::Path {
                    path: "/home/dev/repo/src/main.rs".into(),
                    line: Some(42),
                    col: None,
                },
                false,
                &place
            ),
            Some(LinkRoute::CopyRemotePath(
                "/home/dev/repo/src/main.rs".into()
            ))
        );
        assert_eq!(
            route_for_host(
                &remote,
                &LinkTarget::Url("http://127.0.0.1:5173/app".into()),
                false,
                &place
            ),
            Some(LinkRoute::CopyRemoteUrl("http://127.0.0.1:5173/app".into()))
        );
        assert_eq!(
            route_for_host(
                &remote,
                &LinkTarget::Url("https://example.com/docs".into()),
                false,
                &place
            ),
            Some(LinkRoute::CopyRemoteUrl("https://example.com/docs".into()))
        );
    }
}
