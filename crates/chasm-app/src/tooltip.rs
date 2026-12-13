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

/// `label`, with `key` as it is shown (`⇧⌘D`, `esc`, or a sequence such
/// as `⌃F O` with its steps apart) when there is one.
pub fn keyed(
    label: impl Into<SharedString>,
    key: Option<impl Into<SharedString>>,
    cx: &mut App,
) -> AnyView {
    chasm_ui::tip::labelled(label, key, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Keymap;

    /// The label and key caps of the tooltip `build` makes.
    fn shown(
        cx: &mut gpui::TestAppContext,
        build: impl FnOnce(&mut App) -> AnyView,
    ) -> (String, Vec<String>) {
        cx.update(|cx| {
            let view = build(cx).downcast::<chasm_ui::tip::Tip>().unwrap();
            let tip = view.read(cx);
            let steps = tip.steps().map(|s| s.to_string()).collect();
            (tip.label().to_string(), steps)
        })
    }

    fn configured(yaml: &str) -> Keymap {
        let parsed = chasm_config::parse(yaml, "", std::path::Path::new("/"));
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let config = parsed.config.unwrap();
        Keymap::new(&chasm_protocol::Interaction {
            keys: config.keys,
            scripts: config.scripts,
            popups: config.popups,
            popup_sizes: config.popup_sizes,
            ..Default::default()
        })
    }

    #[gpui::test]
    fn a_command_s_tooltip_shows_the_key_the_keymap_in_force_gives_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let focus = |cx: &mut App| command("Focus on this project", Cmd::ToggleFocus, cx);
        cx.update(|cx| keymap::apply(&Keymap::default(), cx));
        assert_eq!(
            shown(cx, focus),
            (
                "Focus on this project".to_owned(),
                chasm_editor::by_platform!(
                    vec!["⌥⌘F".to_owned()],
                    vec!["Ctrl+Shift+Space".to_owned(), "Ctrl+O".to_owned()]
                )
            )
        );

        // The file's key replaces the built-in one.
        let rebound = "keys:\n  direct:\n    alt-cmd-f: none\n    ctrl-cmd-o: toggle-focus\n";
        cx.update(|cx| keymap::apply(&configured(rebound), cx));
        assert_eq!(
            shown(cx, focus).1,
            vec![chasm_editor::by_platform!("⌃⌘O", "Ctrl+Super+O")]
        );

        // Without a direct key, the prefix and the key after it, a cap each.
        let prefix_only = "keys:\n  direct:\n    alt-cmd-f: none\n";
        cx.update(|cx| keymap::apply(&configured(prefix_only), cx));
        assert_eq!(
            shown(cx, focus).1,
            chasm_editor::by_platform!(vec!["⌃F", "⌃O"], vec!["Ctrl+Shift+Space", "Ctrl+O"])
        );

        // Unbound everywhere: the label alone.
        let unbound = "keys:\n  direct:\n    alt-cmd-f: none\n  prefix:\n    ctrl-o: none\n";
        cx.update(|cx| keymap::apply(&configured(unbound), cx));
        assert_eq!(shown(cx, focus).1, Vec::<String>::new());
    }
}
