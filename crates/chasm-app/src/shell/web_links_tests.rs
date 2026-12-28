use chasm_protocol::SessionStatus;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use super::super::side_chat::tests::{PARENT, shown};
use super::super::tests::id;
use super::*;

const LOCAL: &str = "http://localhost:4173/review/";
const AWAY: &str = "https://example.com/a";
/// The side chat in a pane beside [`PARENT`]'s.
const SIDE: u8 = 1;

/// A shell showing [`PARENT`]'s chat beside its side chat's, pane
/// `selected` selected.
fn chats(cx: &mut TestAppContext, selected: u8) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = shown(cx, SessionStatus::Idle {}, true, selected);
    let cx = &mut window_cx;
    cx.update(|_, cx| {
        crate::shell::init(cx);
        crate::changes::init(cx);
    });
    (shell, window_cx)
}

fn link(shell: &Entity<Shell>, from: LinkFrom, url: &str) -> Rc<LinkAction> {
    match web_link(url, from, &shell.downgrade()) {
        Some(Link::Action(action)) => action,
        _ => panic!("{url} isn't Chasm's to open"),
    }
}

fn click(link: &LinkAction, modifiers: Modifiers, cx: &mut VisualTestContext) {
    cx.simulate_modifiers_change(modifiers);
    cx.update(|window, cx| (link.open)(window, cx));
    cx.simulate_modifiers_change(Modifiers::none());
    cx.run_until_parked_with_frame();
}

fn tooltip(link: &LinkAction, cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        let tip = (link.tooltip)(window, cx);
        let tip = tip.downcast::<chasm_ui::tip::Tip>().unwrap();
        tip.read(cx).label().to_string()
    })
}

fn browser_open(shell: &Entity<Shell>, session: u8, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, cx| shell.browser_open(id(session), cx))
}

#[gpui::test]
fn a_local_page_goes_to_the_chats_browser_and_shift_to_the_systems(cx: &mut TestAppContext) {
    let (shell, mut cx) = chats(cx, 1);
    let cx = &mut cx;
    let local = link(&shell, LinkFrom::Chat(id(PARENT)), LOCAL);
    let tip = tooltip(&local, cx);
    assert!(tip.starts_with("Open in Chasm's browser beside "), "{tip}");
    assert!(tip.contains(LOCAL), "{tip}");
    assert!(
        tip.ends_with("-click to open in the system browser"),
        "{tip}"
    );

    click(&local, Modifiers::shift(), cx);
    assert_eq!(cx.platform().opened_url().as_deref(), Some(LOCAL));
    assert!(!browser_open(&shell, PARENT, cx));

    // Closed, it opens; the changes panel, which would hide it, closes.
    shell.update_in(cx, |shell, window, cx| shell.toggle_changes(window, cx));
    click(&local, Modifiers::none(), cx);
    assert!(browser_open(&shell, PARENT, cx));
    shell.read_with(cx, |shell, _| assert!(shell.shown_changes().is_none()));
}

#[gpui::test]
fn other_pages_go_to_the_systems_browser(cx: &mut TestAppContext) {
    let (shell, mut cx) = chats(cx, 1);
    let cx = &mut cx;
    let from = LinkFrom::Chat(id(PARENT));
    for modifiers in [Modifiers::none(), Modifiers::shift()] {
        for url in [AWAY, "http://localhost.example/", "http://me@localhost:1/"] {
            let away = link(&shell, from, url);
            assert_eq!(
                tooltip(&away, cx),
                format!("Open in the system browser · {url}")
            );
            click(&away, modifiers, cx);
            assert_eq!(cx.platform().opened_url().as_deref(), Some(url));
        }
    }
    assert!(!browser_open(&shell, PARENT, cx));
    // What isn't a web page is left to what opened it before.
    for url in ["mailto:a@example.com", "javascript:alert(1)", "file:///x"] {
        assert!(web_link(url, from, &shell.downgrade()).is_none());
    }
}

#[gpui::test]
fn a_side_chats_page_opens_beside_its_parent(cx: &mut TestAppContext) {
    let (shell, mut cx) = chats(cx, 2);
    let cx = &mut cx;
    let local = link(&shell, LinkFrom::Chat(id(SIDE)), LOCAL);
    click(&local, Modifiers::none(), cx);
    assert!(browser_open(&shell, PARENT, cx));
    assert!(!browser_open(&shell, SIDE, cx));
}

#[gpui::test]
fn a_page_linked_where_no_agent_is_goes_to_the_systems_browser(cx: &mut TestAppContext) {
    let (shell, mut cx) = chats(cx, 1);
    let cx = &mut cx;
    shell.update_in(cx, |shell, window, cx| shell.open_history(window, cx));
    // Nothing previewed, and a session no longer listed.
    for from in [LinkFrom::History, LinkFrom::Chat(id(99))] {
        click(&link(&shell, from, LOCAL), Modifiers::none(), cx);
        assert_eq!(cx.platform().opened_url().as_deref(), Some(LOCAL));
    }
    assert!(!browser_open(&shell, PARENT, cx));
}
