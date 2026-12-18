//! The menu bar's commands: what dims them and what they run.

use gpui::{Action, TestAppContext, VisualTestContext};

use super::sidebar_view::tests::mount;
use super::subagent_tests::shown;
use crate::menu_bar::{Command, SessionCommand};
use crate::prefix::{Cmd, Run};

fn available(action: &dyn Action, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.is_action_available(action, cx))
}

#[gpui::test]
fn session_items_dim_without_a_session_shown(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    shell.update_in(cx, |shell, window, cx| window.focus(&shell.focus, cx));
    cx.run_until_parked();
    assert!(available(&Command(Cmd::ToggleSidebar), cx));
    assert!(!available(&SessionCommand(Cmd::ArchiveSession), cx));
}

#[gpui::test]
fn items_run_their_command_and_dim_under_the_palette(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    assert!(available(&Command(Cmd::ToggleSidebar), cx));
    assert!(available(&SessionCommand(Cmd::ArchiveSession), cx));

    cx.dispatch_action(Command(Cmd::ToggleSidebar));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.sidebar_hidden));

    // The palette holds the keys, and the menu's commands wait for it.
    cx.dispatch_action(Run(Cmd::CommandPalette));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.chooser.is_some()));
    assert!(!available(&Command(Cmd::ToggleSidebar), cx));
    assert!(!available(&SessionCommand(Cmd::ArchiveSession), cx));
}
