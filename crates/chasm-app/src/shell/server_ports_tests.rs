//! A server's ports, from the sidebar, menus, palette and links.

use std::sync::Arc;

use chasm_client::tunnel::ForwardError;
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::*;
use crate::hosts::{HostRegistry, ServerRecord};
use crate::remote_ports::tests::FakeForwards;

pub(in crate::shell) struct Window {
    pub root: Entity<Root>,
    pub shell: Entity<Shell>,
    pub forwards: Arc<FakeForwards>,
    host: HostId,
    _dir: tempfile::TempDir,
}

/// A window with this machine shown and the server `build-box`, whose
/// ports go to the ones `offset` above.
pub(in crate::shell) fn window(
    offset: u16,
    cx: &mut TestAppContext,
) -> (Window, &mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    let id = ServerId::parse("srv").unwrap();
    let host = HostId::Remote(id.clone());
    let registry = cx.update(HostRegistry::init_offline);
    let forwards = Arc::new(FakeForwards {
        offset,
        ..Default::default()
    });
    registry.update(cx, |r, cx| {
        let record = ServerRecord::new(id.clone(), "build-box", "dev@build", "store", "stable");
        r.attach_remote_offline(record, cx).unwrap();
        r.set_forwards(&id, forwards.clone());
    });
    let paths = ChannelPaths::new(
        chasm_core::channel::Channel::parse("test").unwrap(),
        dir.path(),
        u32::MAX,
    );
    let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
    cx.run_until_parked();
    let shell = root.read_with(cx, |r, _| r.shell_for(&host).unwrap().clone());
    let window = Window {
        root,
        shell,
        forwards,
        host,
        _dir: dir,
    };
    (window, cx)
}

impl Window {
    /// What the machine shown says: its toasts, then its notice.
    pub fn said(&self, cx: &VisualTestContext) -> Vec<String> {
        self.root.read_with(cx, |r, cx| {
            let shown = r.active_shell().read(cx);
            let toasts = shown.toasts.toasts.iter().map(|t| t.text.to_string());
            let failed = match &shown.notice {
                Some(Notice::Failed(text)) => Some(text.clone()),
                _ => None,
            };
            toasts.chain(failed).collect()
        })
    }
}

#[gpui::test]
fn a_click_on_a_port_opens_it_and_stays_at_the_machine_shown(cx: &mut TestAppContext) {
    let (w, cx) = window(0, cx);
    w.root.update_in(cx, |r, window, cx| {
        r.handle_hosted_sidebar_event(w.host.clone(), SidebarEvent::OpenPort(5173), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some("http://localhost:5173/"));
    assert!(w.said(cx).is_empty(), "the same number needs no word");
    assert!(w.root.read_with(cx, |r, _| r.active_host.is_local()));
}

#[gpui::test]
fn another_port_is_named(cx: &mut TestAppContext) {
    let (w, cx) = window(1, cx);
    w.shell.update(cx, |s, cx| {
        assert_eq!(
            s.server_ports(cx).unwrap().place(5173),
            ":5173 on build-box"
        );
        s.sidebar_event(SidebarEvent::OpenPort(5173), cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some("http://localhost:5174/"));
    let arrow = "localhost:5174 → build-box :5173";
    assert_eq!(w.said(cx), [arrow]);
    w.shell.read_with(cx, |s, cx| {
        assert_eq!(s.server_ports(cx).unwrap().place(5173), arrow);
    });
}

#[gpui::test]
fn a_menu_copies_what_works_here_and_stops(cx: &mut TestAppContext) {
    let (w, cx) = window(1, cx);
    let pick = |port, pick, cx: &mut VisualTestContext| {
        let id = w.host.remote_id().unwrap().clone();
        w.shell
            .update(cx, |s, cx| s.port_picked(&id, port, pick, cx));
        cx.run_until_parked();
        cx.read_from_clipboard().and_then(|c| c.text())
    };
    let copied = pick(5173, PortPick::CopyUrl, cx);
    assert_eq!(copied.as_deref(), Some("http://localhost:5174"));
    let copied = pick(5432, PortPick::CopyHost, cx);
    assert_eq!(copied.as_deref(), Some("localhost:5433"));
    assert_eq!(cx.opened_url(), None);

    let menu = |cx: &mut VisualTestContext| {
        w.shell.update(cx, |s, cx| {
            let target = MenuTarget::RemoteHost(w.host.remote_id().unwrap().clone());
            s.sidebar_event(SidebarEvent::OpenMenu(target, Default::default()), cx);
            let items = s.menu_items(s.menu.as_ref().unwrap(), cx).unwrap();
            s.menu = None;
            items
                .iter()
                .map(|i| i.label.to_string())
                .collect::<Vec<_>>()
        })
    };
    assert!(menu(cx).contains(&"Stop forwarding :5432".to_owned()));
    pick(5432, PortPick::Stop, cx);
    assert!(!menu(cx).contains(&"Stop forwarding :5432".to_owned()));
    assert_eq!(w.forwards.forwarded.lock().unwrap().len(), 1);
}

#[gpui::test]
fn links_keep_their_path_and_only_web_pages_open(cx: &mut TestAppContext) {
    let (w, cx) = window(1, cx);
    w.shell.update_in(cx, |s, window, cx| {
        let link = chasm_terminal_view::LinkTarget::Url("http://127.0.0.1:5173/a?b=c#d".into());
        let id = format!("{:026}", 3).parse().unwrap();
        s.open_terminal_link(id, &link, false, window, cx);
        assert!(!s.open_own_url("file:///home/dev/index.html", cx));
        assert!(!s.open_own_url("https://example.com/", cx));
    });
    cx.run_until_parked();
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("http://127.0.0.1:5174/a?b=c#d")
    );
    let local = w.root.read_with(cx, |r, _| r.active_shell().clone());
    local.update(cx, |s, cx| {
        assert!(!s.open_own_url("http://localhost:5173/", cx));
    });
}

#[gpui::test]
fn a_failure_is_said_where_the_user_looks(cx: &mut TestAppContext) {
    let (w, cx) = window(0, cx);
    *w.forwards.fails.lock().unwrap() = Some(ForwardError::NothingListens);
    w.shell.update(cx, |s, cx| {
        s.sidebar_event(SidebarEvent::OpenPort(5173), cx)
    });
    cx.run_until_parked();
    assert_eq!(
        w.said(cx),
        ["Nothing listens on port 5173 on build-box."],
        "the machine shown is another"
    );
    assert_eq!(cx.opened_url(), None);
}

#[gpui::test]
fn forwards_follow_their_server(cx: &mut TestAppContext) {
    let (w, cx) = window(0, cx);
    let id = w.host.remote_id().unwrap().clone();
    let registry = cx.update(|_, cx| HostRegistry::global(cx));
    registry.update(cx, |r, cx| {
        r.disconnect_remote(&id, cx).unwrap();
        r.reconnect_remote(&id, cx).unwrap();
        r.probe_wake_all();
        r.remove_remote(&id, cx).unwrap();
    });
    assert_eq!(
        *w.forwards.calls.lock().unwrap(),
        ["suspend", "resume", "probe", "end"]
    );
}

#[cfg(unix)]
#[gpui::test]
fn the_editor_connects_to_the_server_itself(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::sidebar::menu::OpenIn;

    let (w, cx) = window(0, cx);
    let worktree = WorktreeRef {
        project: chasm_protocol::ProjectId("p".into()),
        path: "/srv/app".into(),
    };
    let use_editor = |name: &str, cx: &mut VisualTestContext| {
        let program = w._dir.path().join(name);
        std::fs::write(&program, "").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let command = program.to_str().unwrap().to_owned();
        cx.update(|_, cx| {
            cx.set_global(crate::open_in::EditorConfig(chasm_config::Editor {
                command: Some(command.clone()),
                ..Default::default()
            }))
        });
        command
    };
    let open = |cx: &mut VisualTestContext| {
        w.shell.update(cx, |s, cx| {
            s.open_worktree(&worktree, OpenIn::Editor, cx);
            s.open_changed_file("/srv/app/a.rs", Some(3), OpenIn::Editor, cx);
            std::mem::take(&mut s.launched)
        })
    };
    let blocked =
        |cx: &mut VisualTestContext| (w.shell).read_with(cx, |s, cx| s.editor_blocked(true, cx));
    let code = use_editor("code", cx);
    let at = "vscode-remote://ssh-remote+dev%40build/srv/app";
    assert_eq!(
        open(cx),
        [
            format!("{code} --folder-uri '{at}'"),
            format!("{code} -g --file-uri '{at}/a.rs:3'"),
        ]
    );
    assert_eq!(blocked(cx), None);
    use_editor("subl", cx);
    assert!(open(cx).is_empty());
    let why = crate::open_in::SERVER_EDITORS;
    assert_eq!(blocked(cx).as_deref(), Some(why));
    w.shell.read_with(cx, |s, _| {
        assert_eq!(s.hint.as_ref().unwrap().0.to_string(), why);
    });
}

#[cfg(unix)]
#[gpui::test]
fn the_servers_config_opens_in_an_editor_as_its_files_do(cx: &mut TestAppContext) {
    use chasm_protocol::{FetchBody, FetchReq};
    use std::os::unix::fs::PermissionsExt as _;

    let (w, cx) = window(0, cx);
    let hub = w.shell.read_with(cx, |s, _| s.hub.clone());
    let asked = |cx: &mut VisualTestContext| {
        hub.read_with(cx, |hub, _| {
            let of = |r: &FetchReq| matches!(r, FetchReq::ConfigFile {});
            let asked = hub.asked().iter().filter(|(_, r)| of(r));
            asked.map(|(req, _)| *req).collect::<Vec<_>>()
        })
    };
    // No editor here opens files over SSH: said, and nothing is made there.
    w.shell.update(cx, |s, cx| s.open_config(None, cx));
    w.shell.read_with(cx, |s, _| {
        let said = s.hint.as_ref().unwrap().0.to_string();
        assert_eq!(said, crate::open_in::SERVER_EDITORS);
    });
    assert!(asked(cx).is_empty());

    let code = w._dir.path().join("code");
    std::fs::write(&code, "").unwrap();
    std::fs::set_permissions(&code, std::fs::Permissions::from_mode(0o755)).unwrap();
    let code = code.to_str().unwrap().to_owned();
    cx.update(|_, cx| {
        cx.set_global(crate::open_in::EditorConfig(chasm_config::Editor {
            command: Some(code.clone()),
            ..Default::default()
        }))
    });
    w.shell.update(cx, |s, cx| s.open_config(Some(4), cx));
    let path = "/home/dev/.config/chasm/config.yaml".to_owned();
    let body = Ok(FetchBody::ConfigFile { path });
    let req = asked(cx)[0];
    hub.update(cx, |hub, cx| hub.answer(req, body, cx));
    cx.run_until_parked();
    let at = "vscode-remote://ssh-remote+dev%40build/home/dev/.config/chasm/config.yaml:4";
    w.shell.read_with(cx, |s, _| {
        assert_eq!(s.launched, [format!("{code} -g --file-uri '{at}'")]);
    });
}

#[gpui::test]
fn files_for_a_terminal_go_to_its_server(cx: &mut TestAppContext) {
    let (w, cx) = window(0, cx);
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    for name in ["a b.mov", "c.png"] {
        std::fs::write(file(name), b"x").unwrap();
    }
    std::fs::create_dir(file("folder")).unwrap();
    let paths = w.shell.read_with(cx, |s, _| s.paths.clone());
    let send = |files: &[&str], cx: &mut VisualTestContext| {
        let files = files.iter().map(|f| file(f)).collect();
        cx.update(|_, cx| crate::remote_files::send_to_terminal(&w.host, paths.clone(), files, cx))
    };
    let end = |mut sending: chasm_terminal_view::Sending, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let done = std::mem::replace(&mut sending.done, gpui::Task::ready(Ok(Vec::new())));
        futures_lite::future::block_on(done)
    };

    let sending = send(&["a b.mov", "c.png"], cx);
    assert_eq!((sending.shown)(), "Sending…");
    let there = ["/srv/pastes/1/a b.mov", "/srv/pastes/2/c.png"];
    assert_eq!(end(sending, cx), Ok(there.map(Into::into).to_vec()));

    // A folder can't go, and nothing goes without it.
    let sending = send(&["c.png", "folder"], cx);
    assert_eq!(end(sending, cx), Err("folder is a folder".into()));
    let sending = send(&["c.png"], cx);
    (sending.cancel)();
    assert!(end(sending, cx).is_err());
    assert_eq!(*w.forwards.files.lock().unwrap(), ["a b.mov", "c.png"]);

    *w.forwards.refuses.lock().unwrap() = Some(|| std::io::Error::other("disk full").into());
    let sending = send(&["c.png"], cx);
    let why = "c.png didn't reach build-box: disk full";
    assert_eq!(end(sending, cx), Err(why.into()));
}
