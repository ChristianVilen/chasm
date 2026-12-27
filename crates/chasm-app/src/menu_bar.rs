//! The application's menu bar, built from one table, [`MENUS`].
//!
//! A command item runs a [`Cmd`] of the keymap and shows the key the keymap
//! in force gives it: the first direct chord that runs it, a ⌘ one before
//! the rest. A prefix key can't be a menu's key equivalent, so a command
//! the prefix alone runs shows none. The other items are the app's own and
//! the system's: About, Hide, the Edit menu's text actions, Minimize and
//! the rest, each with the key macOS gives it unless the keymap takes that
//! key for a command.
//!
//! GPUI shows a menu item's key from the first binding of the item's
//! action, so each item's action is bound to its key in [`KEY_CONTEXT`],
//! which no element has: the binding only names the key. A key pressed runs
//! the window's own binding first; the menu's key equivalent fires only
//! when no binding took the key, so nothing runs twice.
//!
//! macOS asks GPUI whether an item can run, which is whether something on
//! the focused element's path handles its action. The shell handles
//! [`Command`] while nothing over the panes holds the keys, and
//! [`SessionCommand`] while a session is shown as well, so those items dim
//! with them. Neither is rebuilt per selection: GPUI keeps every action of
//! every menu bar it was given.
//!
//! On Linux GPUI keeps the menus without showing them.

use gpui::{Action, App, Menu, MenuItem, OsAction, SystemMenuType, actions};

use crate::keymap::Keymap;
use crate::prefix::Cmd;

/// The key context of the bindings that only name an item's key. No
/// element has it, so they never run.
pub const KEY_CONTEXT: &str = "MenuBar";

/// Where "Report an Issue" goes.
const ISSUES_URL: &str = "https://github.com/raine/chasm/issues";

/// The docs site.
const DOCS_URL: &str = "https://chasm.build";

/// The URL of `path`, such as `/worktrees/`, on the docs site.
pub fn docs_url(path: &str) -> String {
    format!("{DOCS_URL}{path}")
}

/// Runs a [`Cmd`] from the menu bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = menu_bar, no_json)]
pub struct Command(pub Cmd);

/// Runs a [`Cmd`] that acts on the shown session from the menu bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = menu_bar, no_json)]
pub struct SessionCommand(pub Cmd);

actions!(
    menu_bar,
    [
        About,
        Hide,
        HideOthers,
        ShowAll,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        PasteAndMatchStyle,
        Delete,
        SelectAll,
        Minimize,
        Zoom,
        BringAllToFront,
        ReportIssue,
    ]
);

/// An item that isn't a command of the keymap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixed {
    About,
    CheckForUpdates,
    WhatsNew,
    Hide,
    HideOthers,
    ShowAll,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    PasteAndMatchStyle,
    Delete,
    SelectAll,
    Minimize,
    Zoom,
    BringAllToFront,
    ReportIssue,
}

impl Fixed {
    fn action(self) -> Box<dyn Action> {
        match self {
            Fixed::About => Box::new(About),
            Fixed::CheckForUpdates => Box::new(crate::updates::CheckForUpdates),
            Fixed::WhatsNew => Box::new(crate::updates::WhatsNew),
            Fixed::Hide => Box::new(Hide),
            Fixed::HideOthers => Box::new(HideOthers),
            Fixed::ShowAll => Box::new(ShowAll),
            Fixed::Quit => Box::new(crate::shell::Quit),
            Fixed::Undo => Box::new(Undo),
            Fixed::Redo => Box::new(Redo),
            Fixed::Cut => Box::new(Cut),
            Fixed::Copy => Box::new(Copy),
            Fixed::Paste => Box::new(Paste),
            Fixed::PasteAndMatchStyle => Box::new(PasteAndMatchStyle),
            Fixed::Delete => Box::new(Delete),
            Fixed::SelectAll => Box::new(SelectAll),
            Fixed::Minimize => Box::new(Minimize),
            Fixed::Zoom => Box::new(Zoom),
            Fixed::BringAllToFront => Box::new(BringAllToFront),
            Fixed::ReportIssue => Box::new(ReportIssue),
        }
    }

    /// The key macOS gives it. Quit's is bound to it already.
    fn key(self) -> Option<&'static str> {
        use chasm_editor::secondary;
        Some(match self {
            Fixed::Hide => secondary!("h"),
            Fixed::HideOthers => secondary!("alt-h"),
            Fixed::Undo => secondary!("z"),
            Fixed::Redo => secondary!("shift-z"),
            Fixed::Cut => secondary!("x"),
            Fixed::Copy => secondary!("c"),
            Fixed::Paste => secondary!("v"),
            // The editor's key for pasting as plain text.
            Fixed::PasteAndMatchStyle => secondary!("shift-v"),
            Fixed::SelectAll => secondary!("a"),
            Fixed::Minimize => secondary!("m"),
            _ => return None,
        })
    }

    /// What macOS knows the item as, which gives text fields in its own
    /// panels the item's key.
    fn os_action(self) -> Option<OsAction> {
        match self {
            Fixed::Undo => Some(OsAction::Undo),
            Fixed::Redo => Some(OsAction::Redo),
            Fixed::Cut => Some(OsAction::Cut),
            Fixed::Copy => Some(OsAction::Copy),
            Fixed::Paste => Some(OsAction::Paste),
            Fixed::SelectAll => Some(OsAction::SelectAll),
            _ => None,
        }
    }
}

/// An item of [`MENUS`].
#[derive(Debug)]
pub enum Item {
    /// Runs the command the config file calls `name`.
    Command {
        title: &'static str,
        name: &'static str,
        /// It acts on the shown session, and dims without one.
        session: bool,
    },
    Fixed(&'static str, Fixed),
    Submenu(&'static str, &'static [Item]),
    /// Turns notification banners on, or off.
    Banners,
    Services,
    Separator,
}

const fn cmd(title: &'static str, name: &'static str) -> Item {
    Item::Command {
        title,
        name,
        session: false,
    }
}

const fn session(title: &'static str, name: &'static str) -> Item {
    Item::Command {
        title,
        name,
        session: true,
    }
}

const fn fixed(title: &'static str, fixed: Fixed) -> Item {
    Item::Fixed(title, fixed)
}

use Item::Separator as SEP;

/// The menu bar, in Apple's order. macOS adds the rest itself, by the
/// menus' names: the Edit menu's AutoFill, dictation and Emoji & Symbols,
/// the View menu's Enter Full Screen, the Window menu's tiling and window
/// list, and the Help menu's search.
pub const MENUS: &[(&str, &[Item])] = &[
    (
        "Chasm",
        &[
            fixed("About Chasm", Fixed::About),
            fixed("Check for Updates…", Fixed::CheckForUpdates),
            fixed("What's New", Fixed::WhatsNew),
            SEP,
            cmd("Settings…", "show-settings"),
            cmd("Open Config File", "open-config"),
            SEP,
            Item::Banners,
            SEP,
            Item::Services,
            SEP,
            fixed("Hide Chasm", Fixed::Hide),
            fixed("Hide Others", Fixed::HideOthers),
            fixed("Show All", Fixed::ShowAll),
            SEP,
            fixed("Quit Chasm", Fixed::Quit),
        ],
    ),
    (
        "File",
        &[
            cmd("New Agent Tab", "new-agent-tab"),
            cmd("New Shell Tab", "new-shell-tab"),
            cmd("New Agent In…", "new-agent-in"),
            cmd("New Shell In…", "new-shell-in"),
            cmd("New Worktree…", "new-worktree"),
            cmd("Open Branch or PR…", "open-branch"),
            SEP,
            cmd("Open Project…", "open-project"),
            cmd("Switch Project…", "switch-project"),
            cmd("Add Project Root…", "add-project-root"),
            cmd("Open File…", "open-file"),
            cmd("Search Files…", "search-files"),
            cmd("Open in Editor", "open-in-editor"),
            cmd(crate::open_in::REVEAL, "reveal-in-finder"),
            SEP,
            cmd("Close Pane", "close-pane"),
            cmd("Close Tab", "close-tab"),
            cmd("Close Project", "close-project"),
        ],
    ),
    (
        "Edit",
        &[
            fixed("Undo", Fixed::Undo),
            fixed("Redo", Fixed::Redo),
            SEP,
            fixed("Cut", Fixed::Cut),
            fixed("Copy", Fixed::Copy),
            fixed("Paste", Fixed::Paste),
            fixed("Paste and Match Style", Fixed::PasteAndMatchStyle),
            fixed("Delete", Fixed::Delete),
            fixed("Select All", Fixed::SelectAll),
            SEP,
            Item::Submenu(
                "Find",
                &[
                    cmd("Find…", "find"),
                    cmd("Find Next", "find-next"),
                    cmd("Find Previous", "find-prev"),
                ],
            ),
        ],
    ),
    (
        "View",
        &[
            cmd("Toggle Sidebar", "toggle-sidebar"),
            cmd("Toggle Changes", "toggle-changes"),
            cmd("Maximize Changes", "maximise-changes"),
            cmd("Toggle Local Page", "toggle-browser"),
            cmd("Maximize Local Page", "maximise-browser"),
            cmd("Zoom Pane", "toggle-zoom"),
            SEP,
            cmd("Command Palette…", "command-palette"),
            cmd("History", "show-history"),
            cmd("Usage", "show-usage"),
            cmd("Search Past Sessions…", "search"),
            SEP,
            cmd("Make Text Bigger", "text-larger"),
            cmd("Make Text Smaller", "text-smaller"),
            cmd("Actual Size", "text-reset"),
        ],
    ),
    (
        "Session",
        &[
            session("Rename…", "rename-session"),
            session("Copy Session Link", "copy-session-link"),
            session("Mark as Read or Unread", "toggle-read"),
            SEP,
            session("Snooze…", "snooze-session"),
            session("Wake", "wake-session"),
            session("Archive", "archive-session"),
            cmd("Restore Archived…", "restore-session"),
            SEP,
            session("Stop Turn", "stop-turn"),
            session("Stop Agent", "stop-agent"),
            SEP,
            session("Fork", "fork-session"),
            session("Rewind…", "edit-last-prompt"),
            session("Edit Queued Prompt", "edit-queued-prompt"),
            session("Hand Over…", "hand-over"),
            session("Move to Worktree…", "move-to-worktree"),
            SEP,
            session("Choose Model…", "choose-model"),
            session("Choose Mode…", "choose-mode"),
            session("Choose Reasoning Effort…", "choose-effort"),
            session("Attach Files…", "attach-files"),
            SEP,
            cmd("Next Agent Needing You", "next-attention"),
        ],
    ),
    (
        "Window",
        &[
            fixed("Minimize", Fixed::Minimize),
            fixed("Zoom", Fixed::Zoom),
            SEP,
            cmd("Show Next Tab", "next-tab"),
            cmd("Show Previous Tab", "prev-tab"),
            cmd("Choose Tab…", "choose-window"),
            cmd("Rename Tab…", "rename-tab"),
            SEP,
            fixed("Bring All to Front", Fixed::BringAllToFront),
        ],
    ),
    (
        "Help",
        &[
            cmd("Keyboard Shortcuts", "show-keys"),
            cmd("Diagnostics", "show-diagnostics"),
            cmd("Copy Support Info", "copy-support-info"),
            SEP,
            cmd("Reveal Logs", "reveal-logs"),
            cmd("Open Daemon Log", "open-daemon-log"),
            cmd("Reveal Crash Reports", "reveal-crash-reports"),
            cmd("Reveal Data Folder", "reveal-data-folder"),
            SEP,
            fixed("Report an Issue", Fixed::ReportIssue),
        ],
    ),
];

impl Item {
    /// What the item runs.
    fn action(&self) -> Option<Box<dyn Action>> {
        match self {
            Item::Command { name, session, .. } => {
                let cmd = Cmd::from_name(name)?;
                Some(if *session {
                    Box::new(SessionCommand(cmd))
                } else {
                    Box::new(Command(cmd))
                })
            }
            Item::Fixed(_, fixed) => Some(fixed.action()),
            _ => None,
        }
    }

    /// The key the item shows, as `keymap` has it.
    fn key<'a>(&self, keymap: &'a Keymap) -> Option<&'a str> {
        match self {
            Item::Command { name, .. } => keymap.menu_key(Cmd::from_name(name)?),
            Item::Fixed(_, fixed) => fixed.key().filter(|key| !keymap.takes(key)),
            _ => None,
        }
    }
}

/// Every item's action with the key it shows, for [`crate::keymap::apply`]
/// to bind in [`KEY_CONTEXT`].
pub fn shortcuts(keymap: &Keymap) -> Vec<(String, Box<dyn Action>)> {
    fn walk(items: &[Item], keymap: &Keymap, out: &mut Vec<(String, Box<dyn Action>)>) {
        for item in items {
            if let Item::Submenu(_, items) = item {
                walk(items, keymap, out);
            } else if let Some((key, action)) = item.key(keymap).zip(item.action()) {
                out.push((key.to_owned(), action));
            }
        }
    }
    let mut out = Vec::new();
    for (_, items) in MENUS {
        walk(items, keymap, &mut out);
    }
    out
}

/// What the menu bar shows that changes.
#[derive(Default)]
struct State {
    /// Whether banners are on, where they can be.
    banners: Option<bool>,
}

impl gpui::Global for State {}

fn build(items: &[Item], banners: Option<bool>) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::new();
    let built = items.iter().filter_map(|item| match item {
        Item::Separator => Some(MenuItem::separator()),
        Item::Services => Some(MenuItem::os_submenu("Services", SystemMenuType::Services)),
        Item::Submenu(title, items) => Some(MenuItem::submenu(
            Menu::new(*title).items(build(items, banners)),
        )),
        Item::Banners => banners.map(|on| {
            use crate::notifications::{DisableBanners, EnableBanners};
            if on {
                MenuItem::action("Turn Off Notification Banners", DisableBanners)
            } else {
                MenuItem::action("Turn On Notification Banners…", EnableBanners)
            }
        }),
        Item::Command { title, .. } | Item::Fixed(title, _) => {
            let action = item.action()?;
            let os_action = match item {
                Item::Fixed(_, fixed) => fixed.os_action(),
                _ => None,
            };
            Some(MenuItem::Action {
                name: (*title).into(),
                action,
                os_action,
                checked: false,
                disabled: false,
            })
        }
    });
    // A separator only between items: the banner toggle may be away.
    for item in built {
        let separator = matches!(item, MenuItem::Separator);
        if !(separator && out.last().is_none_or(|l| matches!(l, MenuItem::Separator))) {
            out.push(item);
        }
    }
    if matches!(out.last(), Some(MenuItem::Separator)) {
        out.pop();
    }
    out
}

/// The menus to set, with banners on or off where they can be.
fn menus(banners: Option<bool>) -> Vec<Menu> {
    MENUS
        .iter()
        .map(|(name, items)| Menu::new(*name).items(build(items, banners)))
        .collect()
}

/// Sets the menu bar again, for keys bound anew.
pub fn refresh(cx: &mut App) {
    let banners = cx.try_global::<State>().and_then(|s| s.banners);
    cx.set_menus(menus(banners));
}

/// Shows banners as on or off, or no toggle where they can't be.
pub fn set_banners(banners: Option<bool>, cx: &mut App) {
    cx.set_global(State { banners });
    refresh(cx);
}

/// Handles the items that aren't the shell's commands.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &About, _| about());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &BringAllToFront, _| bring_all_to_front());
    cx.on_action(|_: &ReportIssue, cx| crate::dev_control::open_url(ISSUES_URL, cx));
    cx.on_action(|_: &Minimize, cx| in_window(cx, |w| w.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |w| w.zoom_window()));
    use chasm_editor as editor;
    use chasm_terminal_view as terminal;
    use chasm_ui::selectable;
    cx.on_action(|_: &Undo, cx| forward(cx, vec![Box::new(editor::Undo)]));
    cx.on_action(|_: &Redo, cx| forward(cx, vec![Box::new(editor::Redo)]));
    cx.on_action(|_: &Cut, cx| forward(cx, vec![Box::new(editor::Cut)]));
    cx.on_action(|_: &Copy, cx| {
        forward(
            cx,
            vec![
                Box::new(editor::Copy),
                Box::new(terminal::Copy),
                Box::new(selectable::CopySelection),
            ],
        )
    });
    cx.on_action(|_: &Paste, cx| {
        forward(cx, vec![Box::new(editor::Paste), Box::new(terminal::Paste)])
    });
    cx.on_action(|_: &PasteAndMatchStyle, cx| {
        forward(
            cx,
            vec![Box::new(editor::PasteAsText), Box::new(terminal::Paste)],
        )
    });
    cx.on_action(|_: &Delete, cx| forward(cx, vec![Box::new(editor::Delete)]));
    cx.on_action(|_: &SelectAll, cx| {
        forward(
            cx,
            vec![
                Box::new(editor::SelectAll),
                Box::new(terminal::SelectAll),
                Box::new(selectable::SelectAllText),
            ],
        )
    });
}

fn in_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window)) {
    if let Some(window) = cx.active_window() {
        window.update(cx, |_, window, _| f(window)).ok();
    }
}

/// Runs the first of `actions` the focused element handles, as its own key
/// would: an editor's, a terminal's or selectable text's.
fn forward(cx: &mut App, actions: Vec<Box<dyn Action>>) {
    let Some(window) = cx.active_window() else {
        return;
    };
    window
        .update(cx, |_, window, cx| {
            if let Some(action) =
                (actions.into_iter()).find(|a| window.is_action_available(&**a, cx))
            {
                window.dispatch_action(action, cx);
            }
        })
        .ok();
}

/// The standard About panel, with the bundle's name and version. A
/// controlled window's app shows nothing on the user's screen.
fn about() {
    #[cfg(target_os = "macos")]
    if !crate::dev_control::enabled() {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        // SAFETY: menu actions run on the main thread, where NSApp lives.
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, orderFrontStandardAboutPanel: std::ptr::null::<AnyObject>()];
        }
    }
}

/// Brings every window of the app forward, as macOS's Window menu does.
fn bring_all_to_front() {
    #[cfg(target_os = "macos")]
    if !crate::dev_control::enabled() {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        // SAFETY: menu actions run on the main thread, where NSApp lives.
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, arrangeInFront: std::ptr::null::<AnyObject>()];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<&'static Item> {
        fn walk(items: &'static [Item], out: &mut Vec<&'static Item>) {
            for item in items {
                match item {
                    Item::Submenu(_, items) => walk(items, out),
                    item => out.push(item),
                }
            }
        }
        let mut out = Vec::new();
        for (_, items) in MENUS {
            walk(items, &mut out);
        }
        out
    }

    #[test]
    fn every_command_item_names_a_command_once() {
        let mut seen = std::collections::HashSet::new();
        for item in items() {
            if let Item::Command { name, .. } = item {
                assert!(Cmd::from_name(name).is_some(), "{name} is no command");
                assert!(chasm_config::COMMAND_NAMES.contains(name), "{name}");
                assert!(seen.insert(*name), "{name} is in the menus twice");
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn configured(yaml: &str) -> Keymap {
        let parsed = chasm_config::parse(yaml, "", std::path::Path::new("/"));
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let config = parsed.config.unwrap();
        Keymap::new(&chasm_protocol::Interaction {
            keys: config.keys,
            ..Default::default()
        })
    }

    #[cfg(target_os = "macos")]
    fn shown(keymap: &Keymap, action: &dyn Action) -> Option<String> {
        shortcuts(keymap)
            .into_iter()
            .find(|(_, a)| a.partial_eq(action))
            .map(|(key, _)| key)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn items_show_the_keys_in_force() {
        let defaults = Keymap::default();
        let settings = Command(Cmd::ShowSettings);
        assert_eq!(shown(&defaults, &settings).as_deref(), Some("cmd-,"));
        // A ⌘ chord before the others.
        let next = Command(Cmd::StepTab { forward: true });
        assert_eq!(shown(&defaults, &next).as_deref(), Some("ctrl-cmd-n"));
        let archive = SessionCommand(Cmd::ArchiveSession);
        assert_eq!(shown(&defaults, &archive).as_deref(), Some("ctrl-cmd-a"));
        assert_eq!(shown(&defaults, &Minimize).as_deref(), Some("cmd-m"));
        assert_eq!(shown(&defaults, &Copy).as_deref(), Some("cmd-c"));
        // Only the prefix runs it.
        assert_eq!(shown(&defaults, &Command(Cmd::CloseProject)), None);

        let map = configured(
            "keys:\n  direct:\n    cmd-,: none\n    alt-cmd-,: show-settings\n    ctrl-cmd-s: none\n    cmd-m: toggle-sidebar\n",
        );
        assert_eq!(shown(&map, &settings).as_deref(), Some("alt-cmd-,"));
        let sidebar = Command(Cmd::ToggleSidebar);
        assert_eq!(shown(&map, &sidebar).as_deref(), Some("cmd-m"));
        // The keymap's command has the key, not Minimize.
        assert_eq!(shown(&map, &Minimize), None);
    }

    #[test]
    fn a_separator_never_starts_ends_or_doubles() {
        for banners in [None, Some(true), Some(false)] {
            for menu in menus(banners) {
                let separator = |i: Option<&MenuItem>| matches!(i, Some(MenuItem::Separator));
                assert!(!separator(menu.items.first()), "{}", menu.name);
                assert!(!separator(menu.items.last()), "{}", menu.name);
                for pair in menu.items.windows(2) {
                    assert!(
                        !(separator(pair.first()) && separator(pair.get(1))),
                        "{}",
                        menu.name
                    );
                }
            }
        }
    }
}
