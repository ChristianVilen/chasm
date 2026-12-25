use chasm_protocol::SessionStatus;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};

use super::super::side_chat::tests::{PARENT, shown};
use super::super::tests::id;
use super::*;

const LOCAL: &str = "http://localhost:4173/review/";
const AWAY: &str = "https://example.com/a";
/// The side chat in a pane beside [`PARENT`]'s.
const SIDE: u8 = 1;

/// A shell showing [`PARENT`]'s chat beside its side chat's, pane
/// `selected` selected.
fn chats(cx: &mut TestAppContext, selected: u8) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = shown(cx, SessionStatus::Idle {}, true, selected);
    cx.update(|_, cx| {
        crate::shell::init(cx);
        crate::changes::init(cx);
    });
    (shell, cx)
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
    cx.run_until_parked();
}

fn tooltip(link: &LinkAction, cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        let tip = (link.tooltip)(window, cx);
        let tip = tip.downcast::<chasm_ui::tip::Tip>().unwrap();
        tip.read(cx).label().to_string()
    })
}

/// The labels of the menu a right-click on `link` opens.
fn menu(shell: &Entity<Shell>, link: &LinkAction, cx: &mut VisualTestContext) -> Vec<String> {
    let at = point(px(200.), px(200.));
    cx.update(|window, cx| (link.menu.as_ref().unwrap())(at, window, cx));
    cx.run_until_parked();
    shell.update(cx, |shell, cx| {
        let items = shell.menu_items(shell.menu.as_ref().unwrap(), cx).unwrap();
        items.iter().map(|item| item.label.to_string()).collect()
    })
}

fn browser_open(shell: &Entity<Shell>, session: u8, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, cx| shell.browser_open(id(session), cx))
}

#[gpui::test]
fn a_local_page_goes_to_the_chats_browser_and_shift_to_the_systems(cx: &mut TestAppContext) {
    let (shell, cx) = chats(cx, 1);
    let local = link(&shell, LinkFrom::Chat(id(PARENT)), LOCAL);
    let tip = tooltip(&local, cx);
    assert!(tip.starts_with("Open in Chasm's browser beside "), "{tip}");
    assert!(tip.contains(LOCAL), "{tip}");
    assert!(
        tip.ends_with("-click to open in the system browser"),
        "{tip}"
    );

    click(&local, Modifiers::shift(), cx);
    assert_eq!(cx.opened_url().as_deref(), Some(LOCAL));
    assert!(!browser_open(&shell, PARENT, cx));

    // Closed, it opens; the changes panel, which would hide it, closes.
    shell.update_in(cx, |shell, window, cx| shell.toggle_changes(window, cx));
    click(&local, Modifiers::none(), cx);
    assert!(browser_open(&shell, PARENT, cx));
    shell.read_with(cx, |shell, _| assert!(shell.shown_changes().is_none()));
}

#[gpui::test]
fn other_pages_go_to_the_systems_browser(cx: &mut TestAppContext) {
    let (shell, cx) = chats(cx, 1);
    let from = LinkFrom::Chat(id(PARENT));
    for modifiers in [Modifiers::none(), Modifiers::shift()] {
        for url in [AWAY, "http://localhost.example/", "http://me@localhost:1/"] {
            let away = link(&shell, from, url);
            assert_eq!(
                tooltip(&away, cx),
                format!("Open in the system browser · {url}")
            );
            click(&away, modifiers, cx);
            assert_eq!(cx.opened_url().as_deref(), Some(url));
        }
    }
    assert!(!browser_open(&shell, PARENT, cx));
    // What isn't a web page is left to what opened it before.
    for url in ["mailto:a@example.com", "javascript:alert(1)", "file:///x"] {
        assert!(web_link(url, from, &shell.downgrade()).is_none());
    }
}

#[gpui::test]
fn without_chasms_browser_a_local_page_goes_to_the_systems(cx: &mut TestAppContext) {
    let (shell, cx) = chats(cx, 1);
    browser::MISSING.set(true);
    let local = link(&shell, LinkFrom::Chat(id(PARENT)), LOCAL);
    assert_eq!(
        tooltip(&local, cx),
        format!("Open in the system browser · {LOCAL}")
    );
    assert_eq!(
        menu(&shell, &local, cx),
        ["Open in the system browser", "Copy link"]
    );
    click(&local, Modifiers::none(), cx);
    browser::MISSING.set(false);
    assert_eq!(cx.opened_url().as_deref(), Some(LOCAL));
    assert!(!browser_open(&shell, PARENT, cx));
}

#[gpui::test]
fn a_right_click_offers_chasms_browser_for_local_pages_only(cx: &mut TestAppContext) {
    let (shell, cx) = chats(cx, 1);
    let from = LinkFrom::Chat(id(PARENT));
    let local = link(&shell, from, LOCAL);
    assert_eq!(
        menu(&shell, &local, cx),
        [
            "Open in Chasm's browser",
            "Open in the system browser",
            "Copy link"
        ]
    );
    let away = link(&shell, from, AWAY);
    assert_eq!(
        menu(&shell, &away, cx),
        ["Open in the system browser", "Copy link"]
    );
}

#[gpui::test]
fn a_side_chats_page_opens_beside_its_parent(cx: &mut TestAppContext) {
    let (shell, cx) = chats(cx, 2);
    let local = link(&shell, LinkFrom::Chat(id(SIDE)), LOCAL);
    click(&local, Modifiers::none(), cx);
    assert!(browser_open(&shell, PARENT, cx));
    assert!(!browser_open(&shell, SIDE, cx));
}

#[gpui::test]
fn a_page_linked_where_no_agent_is_goes_to_the_systems_browser(cx: &mut TestAppContext) {
    let (shell, cx) = chats(cx, 1);
    shell.update_in(cx, |shell, window, cx| shell.open_history(window, cx));
    // Nothing previewed, and a session no longer listed.
    for from in [LinkFrom::History, LinkFrom::Chat(id(99))] {
        click(&link(&shell, from, LOCAL), Modifiers::none(), cx);
        assert_eq!(cx.opened_url().as_deref(), Some(LOCAL));
    }
    assert!(!browser_open(&shell, PARENT, cx));
}

#[gpui::test]
fn replies_and_prompts_link_pages_and_a_plan_to_approve_does_not(cx: &mut TestAppContext) {
    let (shell, cx) = chats(cx, 1);
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    chat.read_with(cx, |chat, _| {
        let (linked, plan) = chat.web_link_styles();
        for style in linked {
            assert!(style.web_link.as_ref().is_some_and(|f| f(LOCAL).is_some()));
        }
        assert!(plan.web_link.is_none());
    });
}
