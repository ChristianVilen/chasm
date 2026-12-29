//! Tooltips: a label, and after it as key caps the key that does what the
//! control does. A control that runs a command names it, and its key is
//! looked up in the keymap in force when the tooltip opens, so it follows
//! the config file and shows nothing while no key runs the command.

use gpui::{AnyView, App, SharedString};

use crate::keymap;
use crate::prefix::Cmd;

/// A tooltip that is only `label`.
pub fn text(label: impl Into<SharedString>, cx: &mut App) -> AnyView {
    keyed(label, None::<SharedString>, cx)
}

/// `label`, with the key that runs `cmd`: its direct shortcut if it has
/// one, else the prefix and the key after it.
pub fn command(label: impl Into<SharedString>, cmd: Cmd, cx: &mut App) -> AnyView {
    let key = keymap::shortcut(cmd, cx);
    keyed(label, key, cx)
}

/// `label`, with the key that runs the first command in `cmds` with a
/// direct shortcut, else the first with any shortcut.
pub fn any_command(label: impl Into<SharedString>, cmds: &[Cmd], cx: &mut App) -> AnyView {
    let key = cmds
        .iter()
        .find_map(|&cmd| keymap::direct_shortcut(cmd, cx))
        .or_else(|| cmds.iter().find_map(|&cmd| keymap::shortcut(cmd, cx)));
    keyed(label, key, cx)
}

/// `label`, with `key` as it is shown (`⇧⌘D`, `esc`, or a sequence such
/// as `⌃F O` with its steps apart) when there is one.
pub fn keyed(
    label: impl Into<SharedString>,
    key: Option<impl Into<SharedString>>,
    cx: &mut App,
) -> AnyView {
    chasm_ui::tip::labelled(label, key, cx)
}
