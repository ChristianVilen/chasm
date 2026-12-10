//! The ⌃F prefix, like tmux's: ⌃F arms it and the next key runs one
//! command of the keymap and is never typed.
//!
//! While armed, focus is on the prefix's own element, which takes no text
//! input, so the next key reaches neither the focused terminal nor an
//! input method. A command runs as an action dispatched from the focus the
//! prefix was armed from, as if bound there. Escape, an unknown key, a
//! click, a focus change or the window going inactive disarm it.
//!
//! A key that starts sequences, as `a` does `a c`, keeps the prefix armed
//! for the key after it. One whose commands all repeat, as `r` resizing
//! with `h j k l` does, stays on for more until any other key; its
//! commands run from the prefix itself, which keeps focus.
//!
//! While armed, a [`strip`] takes the status bar's place, naming the
//! sequence's keys once its first is pressed. `?`, unless a binding takes
//! it, opens the [`card`] of every key and leaves the prefix armed
//! for the key that follows.

use chasm_protocol::layout::{Axis, Direction};
use std::collections::BTreeMap;

use gpui::{
    App, Div, FocusHandle, FontWeight, KeyBinding, Keystroke, Modifiers, NoAction, Pixels,
    SharedString, actions, div, prelude::*,
};

use crate::keymap::{Keymap, Leader, Step};
use crate::style;
use crate::style::Typed as _;

actions!(
    prefix,
    [
        /// Arms the prefix.
        ArmPrefix,
    ]
);

/// A window command: what a prefix key or a direct shortcut asks for.
/// What it acts on is resolved when it runs: the selected worktree, its
/// active tab and that tab's selected pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    /// A new shell tab in this worktree.
    NewShellTab,
    /// A new shell tab in a worktree picked from a list.
    NewShellIn,
    /// A new agent tab in this worktree.
    NewAgentTab,
    /// A new agent tab in a worktree picked from a list.
    NewAgentIn,
    /// A new shell, or agent, beside the selected pane: right of it or
    /// below it.
    Split {
        agent: bool,
        axis: Axis,
    },
    /// The next or previous tab, wrapping.
    StepTab {
        forward: bool,
    },
    /// The tab with this number, from 1, if there is one.
    Tab(u8),
    /// The tab selected before this one.
    LastTab,
    /// Picks a tab or a worktree from every worktree's.
    ChooseWindow,
    RenameTab,
    CloseTab,
    /// Closes the selected pane, an agent's or a terminal's.
    ClosePane,
    /// Closes the selected pane if it shows a terminal.
    CloseTerminal,
    /// The next or previous sidebar line, as a click on it.
    StepLine {
        forward: bool,
    },
    /// The sidebar line with this number, from 1, as a click on it, if
    /// there is one.
    Line(u8),
    /// The pane next to the selected one that way; it doesn't wrap.
    Focus(Direction),
    /// The next or previous pane, wrapping.
    Cycle {
        forward: bool,
    },
    ToggleZoom,
    /// Swaps the selected pane's place with the next or previous pane's,
    /// wrapping; the selection goes with it.
    SwapCycle {
        forward: bool,
    },
    /// Swaps the selected pane's place with that of the pane next to it
    /// that way; the selection goes with it.
    Swap(Direction),
    /// Moves every pane of the tab one place on in cycle order.
    RotatePanes,
    /// Moves the nearest divider of that direction's axis that way.
    Resize(Direction),
    /// Shows the worktree's popup shell, or hides it.
    TogglePopup,
    /// Sends a literal ⌃F where the prefix was armed.
    SendPrefix,
    /// The next agent that needs the user, in the whole channel, wrapping.
    NextAttention,
    /// Searches every harness's past sessions, to continue one.
    Search,
    /// Opens the selected worktree in the user's editor.
    OpenInEditor,
    /// Asks to remove the selected worktree, as its menu's "Remove
    /// worktree…" does.
    RemoveWorktree,
    /// Opens the sheet that cleans up every project's worktrees.
    CleanUpWorktrees,
    /// Sets git up in the selected folder project's folder, as its menu's
    /// "Set up git…" does.
    SetUpGit,
    /// Rebases the selected worktree's branch onto its base, as `chasm
    /// worktree rebase` does.
    RebaseWorktree,
    /// Merges the selected worktree's branch into its base, as `chasm
    /// worktree merge --rebase` does, then offers to remove the worktree.
    MergeWorktree,
    /// Copies the selected worktree's branch name.
    CopyBranchName,
    /// Edits the shown session's name in its pane's header, as its menu's
    /// "Rename" does.
    RenameSession,
    /// Copies what chasmd knows of the shown session for a bug report, as
    /// its menu's "Copy debug info" does.
    CopyDebugInfo,
    /// Lists only the current project in the sidebar, or every project
    /// again.
    ToggleFocus,
    /// Shows the changes panel beside the tabs, or hides it.
    ToggleChanges,
    /// Opens the Processes popover for every worktree, or closes it.
    ShowProcesses,
    /// Lists the ports Chasm's processes listen on, to open or copy one.
    OpenPort,
    /// Lists the jobs, runaways first, to stop one.
    StopProcess,
    /// Shows the changes panel over the tabs, or back beside them.
    MaximiseChanges,
    /// Asks for the name of a project's new worktree.
    NewWorktree,
    /// Opens the config file in the user's editor.
    OpenConfig,
    /// Lists every command with its keys, to run one.
    CommandPalette,
    /// Opens the profile switcher.
    SwitchProfile,
    /// Picks a project to go back to where the user was in it.
    SwitchProject,
    /// Goes back to the project visited before this one.
    LastProject,
    /// Opens the find bar of the focused chat or terminal, or selects its
    /// query.
    Find,
    /// The next match of the focused pane's find: down a chat, to the
    /// older match in a terminal.
    FindNext,
    /// The previous match of the focused pane's find.
    FindPrev,
    /// A step up in the text size.
    TextLarger,
    /// A step down in the text size.
    TextSmaller,
    /// The text size back to the default.
    TextReset,
    /// Opens the list of every key, without the prefix.
    ShowKeys,
    /// Runs a configured popup: the call `n` of the keymap.
    Popup(u16),
    /// A key kept for a later feature: it only says so.
    Reserved(&'static str),
}

/// Runs a [`Cmd`]: what prefix keys and direct shortcuts dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = prefix, no_json)]
pub struct Run(pub Cmd);

/// The key context of the armed prefix's element.
pub const KEY_CONTEXT: &str = "Prefix";

/// Where a row's keys do something: the card dims a row whose keys do
/// nothing where the keyboard is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Needs {
    Always,
    /// A window of more than one pane.
    Panes,
    /// A worktree of more than one window.
    Windows,
    /// A pane to close.
    Closes,
}

/// A line of the card: the commands whose keys it shows and what they do.
/// The keys come from the keymap; `labels` are how the built-in keys are
/// shown, grouped.
struct Row {
    commands: &'static [&'static str],
    labels: &'static [&'static str],
    text: &'static str,
    needs: Needs,
    /// Whether its keys close something.
    closes: bool,
}

const fn row(
    commands: &'static [&'static str],
    labels: &'static [&'static str],
    text: &'static str,
) -> Row {
    Row {
        commands,
        labels,
        text,
        needs: Needs::Always,
        closes: false,
    }
}

impl Row {
    const fn needs(self, needs: Needs) -> Self {
        Self { needs, ..self }
    }

    const fn closing(self) -> Self {
        Self {
            closes: true,
            ..self
        }
    }
}

/// The card's groups, in order; `Popups` follows them. tmux's own keys
/// (`%` `"` `&` `{` `}` `:`) and the sidebar's `(` `)` work but aren't
/// listed.
const GROUPS: &[(&str, &[Row])] = &[
    (
        "Panes",
        &[
            row(
                &["split-right", "split-down"],
                &["v", "s"],
                "split right / down",
            ),
            row(
                &["focus-left", "focus-down", "focus-up", "focus-right"],
                &["h", "j", "k", "l"],
                "focus pane",
            )
            .needs(Needs::Panes),
            row(
                &[
                    "swap-left",
                    "swap-down",
                    "swap-up",
                    "swap-right",
                    "swap-prev",
                    "swap-next",
                ],
                &["m"],
                "move pane…",
            )
            .needs(Needs::Panes),
            row(&["next-pane"], &["o"], "next pane").needs(Needs::Panes),
            row(&["toggle-zoom"], &["z"], "zoom").needs(Needs::Panes),
            row(
                &["resize-left", "resize-right", "resize-up", "resize-down"],
                &["r"],
                "resize…",
            )
            .needs(Needs::Panes),
            row(&["close-pane"], &["x"], "close pane")
                .needs(Needs::Closes)
                .closing(),
        ],
    ),
    (
        "Windows",
        &[
            row(&["new-shell-tab"], &["c"], "shell window"),
            row(&["new-shell-in"], &["i"], "shell in…"),
            row(
                &["next-tab", "prev-tab"],
                &["n", "b"],
                "next / previous window",
            )
            .needs(Needs::Windows),
            row(
                &[
                    "tab-1", "tab-2", "tab-3", "tab-4", "tab-5", "tab-6", "tab-7", "tab-8", "tab-9",
                ],
                &["1–9"],
                "window by number",
            )
            .needs(Needs::Windows),
            row(&["last-tab"], &["⇥"], "last window"),
            row(&["choose-window"], &["w"], "choose a window…"),
            row(&["rename-tab"], &[","], "rename window"),
            row(&["close-tab"], &["q"], "close window").closing(),
        ],
    ),
    (
        "Agents: a, then",
        &[
            row(&["new-agent-tab"], &["a c"], "agent window"),
            row(
                &["split-agent-right", "split-agent-down"],
                &["a v", "a s"],
                "agent split right / down",
            ),
            row(&["new-agent-in"], &["a i"], "agent in…"),
            row(&["new-worktree"], &["a n"], "agent in a new worktree"),
        ],
    ),
    (
        "Project",
        &[
            row(&["next-attention"], &["Space"], "next agent that needs you"),
            row(&["toggle-changes"], &["d"], "show changes"),
            row(&["maximise-changes"], &["⌃E"], "maximise changes"),
            row(&["open-in-editor"], &["e"], "open in editor"),
            row(&["switch-project"], &["⌃J"], "switch project…"),
            row(&["last-project"], &["⌃L"], "last project"),
            row(&["switch-profile"], &["⌃P"], "switch profile"),
            row(&["toggle-focus"], &["⌃O"], "focus on this project"),
            row(&["remove-worktree"], &["⌃X"], "remove worktree…").closing(),
            row(&["clean-up-worktrees"], &["⌃W"], "clean up worktrees…"),
        ],
    ),
];

/// The card of every key's groups for the keys that run without the
/// prefix, which `show-keys` lists. `labels` are how the built-in keys
/// show, compactly; they stand for every built-in key of the commands.
const DIRECT_GROUPS: &[(&str, &[Row])] = &[
    (
        "Panes",
        &[
            row(
                &["split-right", "split-down"],
                &["⌘D", "⇧⌘D"],
                "split right / down",
            ),
            row(
                &["split-agent-right", "split-agent-down"],
                &["⌘\\", "⇧⌘\\"],
                "agent split right / down",
            ),
            row(
                &["focus-left", "focus-down", "focus-up", "focus-right"],
                &["⌃⌘←↓↑→", "⌥⌘←↓↑→", "⌃⌘HJKL"],
                "focus pane",
            )
            .needs(Needs::Panes),
            row(
                &["next-pane", "prev-pane"],
                &["⌘]", "⌘["],
                "next / previous pane",
            )
            .needs(Needs::Panes),
            row(
                &["swap-left", "swap-down", "swap-up", "swap-right"],
                &["⌥⇧⌘←↓↑→"],
                "move pane",
            )
            .needs(Needs::Panes),
            row(
                &["resize-left", "resize-down", "resize-up", "resize-right"],
                &["⌃⇧⌘←↓↑→"],
                "resize",
            )
            .needs(Needs::Panes),
            row(&["toggle-zoom"], &["⌃⌘Z", "⇧⌘↩"], "zoom").needs(Needs::Panes),
            row(&["close-pane"], &["⌘W"], "close pane")
                .needs(Needs::Closes)
                .closing(),
        ],
    ),
    (
        "Windows",
        &[
            row(&["new-agent-tab"], &["⌘T"], "agent window"),
            row(&["new-shell-tab"], &["⇧⌘T"], "shell window"),
            row(&["new-agent-in"], &["⌘I"], "agent in…"),
            row(&["new-shell-in"], &["⇧⌘I"], "shell in…"),
            row(
                &["next-tab", "prev-tab"],
                &["⇧⌘]", "⇧⌘[", "⌃⌘N", "⌃⌘P"],
                "next / previous window",
            )
            .needs(Needs::Windows),
            row(
                &[
                    "tab-1", "tab-2", "tab-3", "tab-4", "tab-5", "tab-6", "tab-7", "tab-8", "tab-9",
                ],
                &["⌘1–9"],
                "window by number",
            )
            .needs(Needs::Windows),
            row(&["choose-window"], &["⌘P"], "choose a window…"),
            row(&["rename-tab"], &["⇧⌘R"], "rename window"),
            row(&["close-tab"], &["⇧⌘W"], "close window").closing(),
        ],
    ),
    (
        "Project",
        &[
            row(&["new-worktree"], &["⌘N"], "new worktree"),
            row(
                &[
                    "line-1", "line-2", "line-3", "line-4", "line-5", "line-6", "line-7", "line-8",
                    "line-9",
                ],
                &["⌥⌘1–9"],
                "sidebar line by number",
            ),
            row(
                &["next-line", "prev-line"],
                &["⌥⌘J", "⌥⌘K"],
                "next / previous sidebar line",
            ),
            row(&["next-attention"], &["⇧⌘A"], "next agent that needs you"),
            row(&["toggle-changes"], &["⌘B"], "show changes"),
            row(&["maximise-changes"], &["⇧⌘B"], "maximise changes"),
            row(&["toggle-popup"], &["⌘J"], "popup shell"),
            row(&["open-in-editor"], &["⌘O"], "open in editor"),
            row(&["switch-project"], &["⇧⌘J"], "switch project…"),
            row(&["switch-profile"], &["⌥⌘P"], "switch profile"),
        ],
    ),
    (
        "App",
        &[
            row(&["command-palette"], &["⇧⌘P"], "commands"),
            row(&["search"], &["⌘K"], "search past sessions"),
            row(
                &["find", "find-next", "find-prev"],
                &["⌘F", "⌘G", "⇧⌘G"],
                "find",
            ),
            row(
                &["text-larger", "text-smaller", "text-reset"],
                &["⌘+", "⌘-", "⌘0"],
                "text size",
            ),
            row(&["show-keys"], &["⌘/"], "all keys"),
            row(&["open-config"], &["⌘,"], "open config file"),
        ],
    ),
];

/// What the strip says of the keys after a sequence's first, by the
/// commands they run; `labels` are how the built-in ones show, grouped.
/// A key after it that runs none of these shows its command's name.
const AFTER: &[Row] = &[
    row(&["new-agent-tab"], &["c"], "agent window"),
    row(
        &["split-agent-right", "split-agent-down"],
        &["v", "s"],
        "agent split right / down",
    ),
    row(&["new-agent-in"], &["i"], "agent in…"),
    row(&["new-worktree"], &["n"], "in a new worktree"),
    row(
        &["resize-left", "resize-down", "resize-up", "resize-right"],
        &["h", "j", "k", "l"],
        "move the divider",
    ),
    row(
        &["swap-left", "swap-down", "swap-up", "swap-right"],
        &["h", "j", "k", "l"],
        "move",
    ),
    row(
        &["swap-next", "swap-prev"],
        &["n", "b"],
        "swap with next / previous",
    ),
];

/// The keys `commands` show as the keymap has them: `labels`, the
/// built-in keys' own grouping, while they are the built-in ones, else the
/// keys now bound, in order. Empty if none is bound.
fn shown(commands: &[&str], labels: &[&str], keymap: &Keymap) -> Vec<SharedString> {
    let cmds: Vec<Cmd> = commands
        .iter()
        .filter_map(|name| Cmd::from_name(name))
        .collect();
    let bound: Vec<&str> = cmds.iter().flat_map(|cmd| keymap.keys_of(*cmd)).collect();
    let defaults = keymap.default_prefix();
    let defaults: Vec<&str> = (defaults.iter())
        .filter(|(_, name)| commands.contains(name))
        .map(|(key, _)| key.as_str())
        .collect();
    shown_keys(&bound, &defaults, labels)
}

/// `labels` while `bound` are the keys of `defaults`, else `bound` as
/// keycaps, in order.
fn shown_keys(bound: &[&str], defaults: &[&str], labels: &[&str]) -> Vec<SharedString> {
    // Nothing bound, as when there is no prefix, shows nothing.
    if bound.is_empty() {
        return Vec::new();
    }
    let same = |a: &[&str], b: &[&str]| {
        let set = |keys: &[&str]| -> std::collections::BTreeSet<String> {
            keys.iter().map(|k| chasm_config::canonical(k)).collect()
        };
        set(a) == set(b)
    };
    if same(bound, defaults) {
        return labels
            .iter()
            .map(|l| SharedString::from((*l).to_owned()))
            .collect();
    }
    let mut seen = Vec::new();
    for key in bound.iter().copied() {
        let label = SharedString::from(crate::keymap::display_key(key));
        if !seen.contains(&label) {
            seen.push(label);
        }
    }
    seen
}

/// The keys without the prefix that run `commands`, as [`shown`] has them.
fn shown_direct(commands: &[&str], labels: &[&str], keymap: &Keymap) -> Vec<SharedString> {
    let cmds: Vec<Cmd> = commands
        .iter()
        .filter_map(|name| Cmd::from_name(name))
        .collect();
    let bound: Vec<&str> = (keymap.direct_keys())
        .filter(|(_, cmd)| cmds.contains(cmd))
        .map(|(key, _)| key)
        .collect();
    let defaults: Vec<&str> = (keymap.default_direct().iter())
        .filter(|(_, name)| commands.contains(name))
        .map(|(key, _)| key.as_str())
        .collect();
    shown_keys(&bound, &defaults, labels)
}

/// The groups of the keys without the prefix as the keymap has them, the
/// rows left without keys dropped.
fn direct_groups(keymap: &Keymap, here: &Here) -> Vec<(&'static str, Vec<Line>)> {
    let mut out: Vec<(&'static str, Vec<Line>)> = DIRECT_GROUPS
        .iter()
        .map(|(name, rows)| {
            let lines = rows.iter().filter_map(|r| {
                let keys = shown_direct(r.commands, r.labels, keymap);
                (!keys.is_empty()).then(|| Line {
                    keys,
                    text: r.text.into(),
                    args: None,
                    dim: !here.has(r.needs),
                    closes: r.closes,
                })
            });
            (*name, lines.collect())
        })
        .collect();
    out.retain(|(_, lines)| !lines.is_empty());
    out
}

/// Where the keyboard is when the card opens, which its heading names and
/// its dimming follows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Here {
    /// What the selected pane shows: a terminal's program, or "this chat".
    pub title: Option<String>,
    /// The panes of the active window.
    pub panes: usize,
    /// The active window's number, from 1, and how many the worktree has.
    pub window: Option<(usize, usize)>,
    /// Whether there is a pane for `x` to close.
    pub closes: bool,
}

impl Here {
    fn has(&self, needs: Needs) -> bool {
        match needs {
            Needs::Always => true,
            Needs::Panes => self.panes > 1,
            Needs::Windows => self.window.is_some_and(|(_, n)| n > 1),
            Needs::Closes => self.closes,
        }
    }

    /// The card's heading: "⌃F in zsh · 2 panes · window 1 of 4", or
    /// "Keys in zsh" for the list of every key, which `lead` is "Keys" for.
    fn heading(&self, lead: &str) -> String {
        let mut text = match &self.title {
            Some(title) => format!("{lead} in {title}"),
            None => lead.to_owned(),
        };
        if self.panes > 1 {
            text.push_str(&format!(" · {} panes", self.panes));
        }
        if let Some((at, n)) = self.window.filter(|(_, n)| *n > 1) {
            text.push_str(&format!(" · window {at} of {n}"));
        }
        text
    }
}

/// A line of the card as it shows now.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    keys: Vec<SharedString>,
    text: SharedString,
    /// A popup binding's arguments, shown in mono after its text.
    args: Option<SharedString>,
    /// Its keys do nothing where the keyboard is.
    dim: bool,
    closes: bool,
}

/// The card's groups as the keymap has them, the rows whose keys do
/// nothing `here` dimmed. A row without keys left is dropped, and a group
/// without rows.
fn groups(
    keymap: &Keymap,
    popups: &BTreeMap<String, chasm_config::Popup>,
    here: &Here,
) -> Vec<(&'static str, Vec<Line>)> {
    let mut out: Vec<(&'static str, Vec<Line>)> = GROUPS
        .iter()
        .map(|(name, rows)| {
            let lines = rows.iter().filter_map(|r| {
                let keys = shown(r.commands, r.labels, keymap);
                (!keys.is_empty()).then(|| Line {
                    keys,
                    text: r.text.into(),
                    args: None,
                    dim: !here.has(r.needs),
                    closes: r.closes,
                })
            });
            (*name, lines.collect())
        })
        .collect();
    out.push(("Popups", popup_lines(keymap, popups)));
    out.retain(|(_, lines)| !lines.is_empty());
    out
}

/// The popup shell, then a line for each distinct popup call the keymap
/// binds, with every key bound to it, sorted by popup, then arguments, so
/// a popup's variants sit together. A popup reads as its `title`, else its
/// name.
fn popup_lines(keymap: &Keymap, popups: &BTreeMap<String, chasm_config::Popup>) -> Vec<Line> {
    let mut calls: BTreeMap<(&str, &str), Vec<SharedString>> = BTreeMap::new();
    for (key, cmd) in keymap.prefix_keys().chain(keymap.direct_keys()) {
        let Some(call) = keymap.call(cmd) else {
            continue;
        };
        let keys = calls.entry((&call.name, &call.args)).or_default();
        let key = SharedString::from(crate::keymap::display_key(key));
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    // A plain key before a chord.
    for keys in calls.values_mut() {
        keys.sort_by(|a, b| (a.chars().count(), a).cmp(&(b.chars().count(), b)));
    }
    let shell = shown(&["toggle-popup"], &["p"], keymap);
    let shell = (!shell.is_empty()).then(|| Line {
        keys: shell,
        text: "shell".into(),
        args: None,
        dim: false,
        closes: false,
    });
    shell
        .into_iter()
        .chain(calls.into_iter().map(|((name, args), keys)| {
            let title = (popups.get(name).and_then(|p| p.title.as_deref())).unwrap_or(name);
            Line {
                keys,
                text: SharedString::from(title.to_owned()),
                args: (!args.is_empty()).then(|| SharedString::from(args.to_owned())),
                dim: false,
                closes: false,
            }
        }))
        .collect()
}

/// The key that opens the card while the prefix stays armed, unless the
/// keymap binds it.
const CARD_KEY: &str = "?";

/// Whether `keystroke` is [`CARD_KEY`], unbound, which opens the card.
pub fn asks_for_card(keymap: &Keymap, keystroke: &Keystroke) -> bool {
    keymap.step(None, keystroke) == Step::None
        && Keystroke::parse_with_os(CARD_KEY, gpui::OperatingSystem::Mac)
            .is_ok_and(|k| keystroke.should_match(&gpui::KeybindingKeystroke::from_keystroke(k)))
}

/// [`CARD_KEY`], if the keymap leaves it to open the card.
fn card_key(keymap: &Keymap) -> Option<&'static str> {
    Keystroke::parse_with_os(CARD_KEY, gpui::OperatingSystem::Mac)
        .is_ok_and(|k| keymap.step(None, &k) == Step::None)
        .then_some(CARD_KEY)
}

/// Binds the keys no binding may take from the armed prefix: `global` are
/// the keys bound outside every context, which the armed prefix unbinds so
/// they reach it as unknown keys and only disarm it. The prefix key and
/// the shortcuts are bound by [`crate::keymap::apply`].
pub fn bind_keys(global: &[&'static str], cx: &mut App) {
    cx.bind_keys(
        global
            .iter()
            .map(|key| KeyBinding::new(key, NoAction, Some(KEY_CONTEXT))),
    );
}

/// The prefix's state, kept by the window's shell.
pub struct Prefix {
    pub focus: FocusHandle,
    /// Armed, with what had focus before.
    armed: Option<Option<FocusHandle>>,
    /// Whether the armed prefix shows its card, as `?` asks.
    card: bool,
    /// Whether it isn't the prefix at all but the list of every key, which
    /// `show-keys` opens and which keeps the keyboard until it is closed.
    keys: bool,
    /// The first key of a sequence, pressed: the prefix waits for the key
    /// after it.
    leader: Option<Leader>,
    /// A key the prefix took and that is still down: its repeats are
    /// swallowed too, wherever focus went.
    pub held: Option<Held>,
}

/// A key the prefix took, as gpui named it, and the modifiers held with
/// it.
pub struct Held {
    key: String,
    modifiers: Modifiers,
}

impl Held {
    /// `key`, pressed with `modifiers`, as the window has them.
    pub fn new(key: &str, modifiers: Modifiers) -> Self {
        Self {
            key: key.to_owned(),
            modifiers,
        }
    }

    /// Whether `key` is this key.
    pub fn is(&self, key: &str) -> bool {
        self.key == key
    }

    /// Whether the modifiers changing to `modifiers` ends the hold. gpui
    /// names a key by what it types, so a Shift or Option let go of first
    /// renames its release (`!` comes up as `1`), and a ⌘ chord's release
    /// never comes: the key is let go of, as far as can be told.
    pub fn ended_by(&self, modifiers: Modifiers) -> bool {
        let m = (modifiers.shift, modifiers.alt, modifiers.platform);
        let held = &self.modifiers;
        m != (held.shift, held.alt, held.platform)
    }
}

impl Prefix {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            armed: None,
            card: false,
            keys: false,
            leader: None,
            held: None,
        }
    }

    pub fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    pub fn arm(&mut self, origin: Option<FocusHandle>) {
        // The origin is never the prefix itself.
        let origin = origin.filter(|o| *o != self.focus);
        self.armed = Some(origin);
        self.card = false;
        self.keys = false;
        self.leader = None;
    }

    /// Shows the list of every key, which takes the keyboard as the armed
    /// prefix does.
    pub fn open_keys(&mut self, origin: Option<FocusHandle>) {
        self.arm(origin);
        self.card = true;
        self.keys = true;
    }

    /// Whether the list of every key is open.
    pub fn viewing_keys(&self) -> bool {
        self.keys && self.is_armed()
    }

    /// Waits for the key after `leader`, the card closed.
    pub fn lead(&mut self, leader: Leader) {
        if self.is_armed() {
            self.card = false;
            self.leader = Some(leader);
        }
    }

    /// The first key of a sequence the armed prefix waits after.
    pub fn leader(&self) -> Option<&Leader> {
        self.leader.as_ref().filter(|_| self.is_armed())
    }

    /// Shows the card of every key; the prefix stays armed.
    pub fn show_card(&mut self) {
        self.card = self.is_armed();
    }

    /// Whether the armed prefix shows its card.
    pub fn card_open(&self) -> bool {
        self.card && self.is_armed()
    }

    /// Gives focus back to `origin` instead when it disarms, as when the
    /// view it was armed from went away.
    pub fn retarget(&mut self, origin: Option<FocusHandle>) {
        if let Some(armed) = &mut self.armed {
            *armed = origin;
        }
    }

    /// Disarms it, giving back what had focus before, if it was armed.
    pub fn disarm(&mut self) -> Option<Option<FocusHandle>> {
        self.card = false;
        self.keys = false;
        self.leader = None;
        self.armed.take()
    }
}

/// What the armed prefix is over, which sets what its strip offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    /// The panes: every key works, and `?` opens the card.
    Panes,
    /// A popup, where only the keys that act on it work; `shell` if it is
    /// the popup shell, which `p` hides.
    Popup { shell: bool },
}

/// The strip in the status bar's place while the prefix is armed: the
/// prefix, then on the right the keys that leave it. It takes no focus,
/// keeps to one line and is as tall as the status bar it covers. With
/// the card open it no longer offers `/`; after a sequence's first key it
/// names the keys that may follow.
pub fn strip(keymap: &Keymap, over: Over, card: bool, leader: Option<&Leader>) -> Div {
    let prefix = crate::keymap::prefix_label(keymap);
    if let Some(leader) = leader {
        return leader_strip(keymap, leader);
    }
    let send = |to: &str| {
        entry(
            shown(&["send-prefix"], &[&prefix], keymap),
            format!("send {prefix} to the {to}").into(),
        )
    };
    let entries = match over {
        Over::Popup { shell } => vec![
            entry(
                shown(&["toggle-popup"], &["p"], keymap),
                "hide the popup".into(),
            )
            .filter(|_| shell),
            send("popup"),
        ],
        Over::Panes => vec![
            card_key(keymap)
                .filter(|_| !card)
                .and_then(|k| entry(vec![k.into()], "all keys".into())),
            entry(
                shown(&["command-palette"], &[":"], keymap),
                "commands".into(),
            ),
            send("pane"),
        ],
    };
    bar()
        .child(strip_cell(prefix))
        .child(div().flex_1().min_w_0())
        .children(entries.into_iter().flatten())
        .children(entry(vec!["esc".into()], "cancel".into()))
}

/// The strip after a sequence's first key: what it is, then each key that
/// may follow and what it does.
fn leader_strip(keymap: &Keymap, leader: &Leader) -> Div {
    let (title, entries, end) = after_leader(keymap, leader);
    bar()
        .child(strip_cell(title))
        .child(div().flex_1().min_w_0())
        .children(
            entries
                .into_iter()
                .filter_map(|(keys, text)| entry(keys, text)),
        )
        .children(entry(vec!["esc".into()], end.into()))
}

/// What the strip after `leader` says: its name, the keys that may follow
/// with what they do, and what Escape does: "done" for one that stays on,
/// "cancel" for one that waits for one key.
fn after_leader(
    keymap: &Keymap,
    leader: &Leader,
) -> (
    SharedString,
    Vec<(Vec<SharedString>, SharedString)>,
    &'static str,
) {
    let prefix = crate::keymap::prefix_label(keymap);
    let after: Vec<(&str, Cmd)> = keymap.keys_after(leader).collect();
    let defaults: Vec<(&str, &str)> = keymap.defaults_after(leader).collect();
    let mut covered: Vec<Cmd> = Vec::new();
    let mut entries = Vec::new();
    for row in AFTER {
        let cmds: Vec<Cmd> = (row.commands.iter())
            .filter_map(|n| Cmd::from_name(n))
            .collect();
        let bound: Vec<&str> = (after.iter())
            .filter(|(_, c)| cmds.contains(c))
            .map(|(k, _)| *k)
            .collect();
        if bound.is_empty() {
            continue;
        }
        let built_in: Vec<&str> = (defaults.iter())
            .filter(|(_, n)| row.commands.contains(n))
            .map(|(k, _)| *k)
            .collect();
        covered.extend(cmds);
        entries.push((shown_keys(&bound, &built_in, row.labels), row.text.into()));
    }
    for (key, cmd) in after.iter().filter(|(_, c)| !covered.contains(c)) {
        entries.push((
            vec![crate::keymap::display_key(key).into()],
            keymap.name_of(*cmd).into(),
        ));
    }
    let only = |is: fn(&Cmd) -> bool| after.iter().all(|(_, c)| is(c));
    let title: SharedString = if leader.sticky && only(|c| matches!(c, Cmd::Resize(_))) {
        "Resize".into()
    } else if leader.sticky && only(|c| matches!(c, Cmd::Swap(_) | Cmd::SwapCycle { .. })) {
        "Move pane".into()
    } else {
        format!("{prefix} {}", crate::keymap::display_key(&leader.key)).into()
    };
    (
        title,
        entries,
        if leader.sticky { "done" } else { "cancel" },
    )
}

/// A strip's entry: its keycaps, then what they do; `None` without keys.
fn entry(keys: Vec<SharedString>, text: SharedString) -> Option<Div> {
    (!keys.is_empty()).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(5.))
            .child(
                div()
                    .flex()
                    .gap(style::r(2.))
                    .children(keys.into_iter().map(kbd)),
            )
            .child(text)
    })
}

/// The strip's name for what is armed, in the accent.
fn strip_cell(text: SharedString) -> Div {
    div()
        .flex_none()
        .h(style::r(18.))
        .px(style::r(7.))
        .flex()
        .items_center()
        .rounded(style::radius::R4)
        .bg(style::accent())
        .text_color(style::on_accent())
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// A brief word in the status bar's place, as for a key kept for later.
pub fn hint(text: SharedString) -> Div {
    bar().child(div().text_color(style::text2()).child(text))
}

fn bar() -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(style::height::H26)
        .flex()
        .items_center()
        .gap(style::r(14.))
        .px(style::r(13.))
        .border_t_1()
        .border_color(style::border())
        .bg(style::panel2())
        .text_color(style::muted())
        .ty(style::ty::CAPTION)
        .whitespace_nowrap()
        .overflow_hidden()
}

fn kbd(label: SharedString) -> Div {
    div()
        .min_w(style::r(16.))
        .h(style::r(16.))
        .px(style::r(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .bg(style::wash())
        .text_color(style::text2())
        .ty(style::ty::MICRO.mono())
        .children(steps(&label))
}

/// A keycap's keys: one, or a sequence's, spaced apart within the cap.
fn steps(label: &str) -> impl Iterator<Item = Div> + use<> {
    let parts: Vec<SharedString> = label.split(' ').map(|p| p.to_owned().into()).collect();
    let spaced = parts.len() > 1;
    (parts.into_iter().enumerate()).map(move |(i, part)| {
        div()
            .when(spaced && i > 0, |d| d.ml(style::r(4.)))
            .child(part)
    })
}

/// The narrowest a column of the card gets, and the room between two.
const COLUMN: f32 = 205.;
const COLUMN_GAP: f32 = 20.;

/// How many columns of groups fit a card `width` wide, at `rem_size`.
pub fn card_columns(width: Pixels, rem_size: Pixels) -> usize {
    let column = style::r(COLUMN).to_pixels(rem_size);
    let gap = style::r(COLUMN_GAP).to_pixels(rem_size);
    let fit = ((width + gap) / (column + gap)).floor();
    // Truncation is intended: `fit` is a small whole number.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fit = fit.max(1.) as usize;
    fit
}

/// Splits groups `heights` tall, in order, into at most `n` columns,
/// keeping the tallest column as short as it can be.
fn columns(heights: &[usize], n: usize) -> Vec<std::ops::Range<usize>> {
    let len = heights.len();
    let n = n.clamp(1, len.max(1));
    // Each way to cut between groups, as bits, of which there are a few.
    let mut best: Option<(usize, Vec<usize>)> = None;
    for cuts in 0u32..1 << len.saturating_sub(1) {
        if cuts.count_ones() as usize != n - 1 {
            continue;
        }
        let bounds: Vec<usize> = std::iter::once(0)
            .chain((1..len).filter(|at| cuts & 1 << (at - 1) != 0))
            .chain(std::iter::once(len))
            .collect();
        let tallest = (bounds.windows(2))
            .map(|w| heights[w[0]..w[1]].iter().sum::<usize>())
            .max()
            .unwrap_or(0);
        if best.as_ref().is_none_or(|(t, _)| tallest < *t) {
            best = Some((tallest, bounds));
        }
    }
    let bounds = best.map_or_else(|| vec![0, len], |(_, b)| b);
    bounds.windows(2).map(|w| w[0]..w[1]).collect()
}

/// A line of the card is this tall.
const LINE: f32 = 22.;

/// The card `?` opens over the panes: every key, grouped, the groups
/// flowing into `n` columns, headed with where they act. Keys that do
/// nothing `here` are dimmed, and keys that close something tinted. Its
/// keys scroll when the card is given less height than they need.
pub fn card(
    keymap: &Keymap,
    popups: &BTreeMap<String, chasm_config::Popup>,
    here: &Here,
    n: usize,
) -> Div {
    let groups = (groups(keymap, popups, here).into_iter())
        .map(|(name, lines)| (name.to_owned(), lines))
        .collect();
    card_of(
        here.heading(&crate::keymap::prefix_label(keymap)),
        groups,
        n,
    )
}

/// The card `show-keys` opens: the keys that run without the prefix,
/// grouped, then the prefix's, when there is one, each group named after
/// it.
pub fn keys_card(
    keymap: &Keymap,
    popups: &BTreeMap<String, chasm_config::Popup>,
    here: &Here,
    n: usize,
) -> Div {
    let prefix = crate::keymap::prefix_label(keymap);
    let mut all: Vec<(String, Vec<Line>)> = (direct_groups(keymap, here).into_iter())
        .map(|(name, lines)| (name.to_owned(), lines))
        .collect();
    all.extend(
        (groups(keymap, popups, here).into_iter()).map(|(name, lines)| {
            let shown = if name == "Popups" || prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix} · {name}")
            };
            (shown, lines)
        }),
    );
    card_of(here.heading("Keys"), all, n)
}

fn card_of(heading: String, groups: Vec<(String, Vec<Line>)>, n: usize) -> Div {
    let heights: Vec<usize> = groups.iter().map(|(_, lines)| lines.len() + 1).collect();
    let mut groups = groups.into_iter();
    let cols = columns(&heights, n).into_iter().map(|range| {
        div().flex_1().min_w_0().flex().flex_col().children(
            groups
                .by_ref()
                .take(range.len())
                .map(|(name, lines)| group(&name, lines)),
        )
    });
    div()
        .flex()
        .flex_col()
        .gap(style::r(8.))
        .pt(style::r(10.))
        .px(style::r(16.))
        .pb(style::r(6.))
        .bg(style::panel())
        .border_1()
        .border_color(style::edge())
        .rounded(style::radius::R10)
        .overflow_hidden()
        .shadow(crate::new_worktree::modal_shadow())
        .text_color(style::text2())
        .ty(style::ty::LABEL)
        .child(
            div()
                .flex_none()
                .text_color(style::text())
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(heading),
        )
        .child(
            div()
                .id("prefix-card-keys")
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .gap(style::r(COLUMN_GAP))
                .children(cols),
        )
}

/// A group: its name, then its lines, the keycaps right-aligned in a
/// gutter as wide as the group's widest keys.
fn group(name: &str, lines: Vec<Line>) -> Div {
    let cell = |dim: bool| {
        div()
            .h(style::r(LINE))
            .flex()
            .items_center()
            .when(dim, |d| d.opacity(0.38))
    };
    let keys = lines.iter().map(|line| {
        cell(line.dim)
            .gap(style::r(2.))
            .children(line.keys.iter().map(|k| card_kbd(k.clone(), line.closes)))
    });
    let texts = lines.iter().map(|line| {
        let args = line.args.clone().map(|args| {
            div()
                .min_w_0()
                .ml(style::r(4.))
                .truncate()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::text2())
                .child(args)
        });
        let text = div().min_w_0().truncate().child(line.text.clone());
        cell(line.dim)
            .min_w_0()
            .overflow_hidden()
            .child(if args.is_some() {
                text.flex_none()
            } else {
                text
            })
            .children(args)
    });
    div()
        .pb(style::r(8.))
        .flex()
        .flex_col()
        .child(
            div()
                .pt(style::r(2.))
                .pb(style::r(3.))
                .text_color(style::faint())
                .ty(style::ty::MICRO)
                .font_weight(FontWeight::SEMIBOLD)
                .child(name.to_uppercase()),
        )
        .child(
            div()
                .flex()
                .gap(style::r(9.))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_end()
                        .children(keys),
                )
                .child(div().flex_1().min_w_0().flex().flex_col().children(texts)),
        )
}

fn card_kbd(label: SharedString, closes: bool) -> Div {
    div()
        .min_w(style::r(17.))
        .h(style::r(17.))
        .px(style::r(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .bg(if closes {
            style::alpha(style::fail(), 0.12)
        } else {
            style::wash()
        })
        .text_color(if closes { style::fail() } else { style::text() })
        .ty(style::ty::CAPTION)
        .children(steps(&label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    fn ks(s: &'static str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    /// A key as macOS reports it: shifted symbols lose their shift, a
    /// shifted letter keeps it, a Ctrl chord types nothing.
    fn typed(key: &str, modifiers: Modifiers, key_char: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    const fn split(agent: bool, axis: Axis) -> Cmd {
        Cmd::Split { agent, axis }
    }

    /// The keymap and popups of a config file.
    fn configured(yaml: &str) -> (Keymap, BTreeMap<String, chasm_config::Popup>) {
        let parsed = chasm_config::parse(yaml, "", std::path::Path::new("/"));
        let config = parsed.config.unwrap();
        let interaction = chasm_protocol::Interaction {
            keys: config.keys,
            popups: config.popups,
            popup_sizes: config.popup_sizes,
        };
        (Keymap::new(&interaction), interaction.popups)
    }

    fn line<'a>(groups: &'a [(&str, Vec<Line>)], text: &str) -> &'a Line {
        (groups.iter().flat_map(|(_, lines)| lines))
            .find(|l| l.text == text)
            .unwrap_or_else(|| panic!("no line {text:?}"))
    }

    fn keys(line: &Line) -> Vec<&str> {
        line.keys.iter().map(|k| &**k).collect()
    }

    const SPLIT: Here = Here {
        title: None,
        panes: 2,
        window: Some((1, 3)),
        closes: true,
    };

    #[test]
    fn the_card_groups_the_built_in_keys() {
        let groups = groups(&Keymap::default(), &BTreeMap::new(), &SPLIT);
        let names: Vec<_> = groups.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            ["Panes", "Windows", "Agents: a, then", "Project", "Popups"]
        );
        assert_eq!(keys(line(&groups, "split right / down")), ["v", "s"]);
        assert_eq!(keys(line(&groups, "move pane…")), ["m"]);
        assert_eq!(keys(line(&groups, "resize…")), ["r"]);
        assert_eq!(keys(line(&groups, "window by number")), ["1–9"]);
        assert_eq!(keys(line(&groups, "shell in…")), ["i"]);
        assert_eq!(keys(line(&groups, "next / previous window")), ["n", "b"]);
        assert_eq!(keys(line(&groups, "close window")), ["q"]);
        assert_eq!(
            keys(line(&groups, "agent split right / down")),
            ["a v", "a s"]
        );
        // No listed key needs Shift.
        for (_, lines) in &groups {
            for l in lines {
                for k in l.keys.iter().flat_map(|k| k.split(' ')) {
                    let capital = k.chars().count() == 1 && k.chars().all(char::is_uppercase);
                    assert!(!capital && !k.contains('⇧'), "{k}");
                }
            }
        }
        // The popup shell starts the popups.
        let popups = &groups[4].1;
        assert_eq!(popups.len(), 1);
        assert_eq!((keys(&popups[0]), &*popups[0].text), (vec!["p"], "shell"));
        assert!(line(&groups, "close pane").closes);
        assert!(line(&groups, "close window").closes);
        assert!(!line(&groups, "zoom").closes);
    }

    #[test]
    fn the_keys_card_lists_the_cmd_keys_then_the_prefix_s() {
        let (keymap, popups) = configured("");
        let names = |keymap: &Keymap| -> Vec<String> {
            let direct = direct_groups(keymap, &SPLIT);
            direct.iter().map(|(name, _)| (*name).to_owned()).collect()
        };
        assert_eq!(names(&keymap), ["Panes", "Windows", "Project", "App"]);
        let direct = direct_groups(&keymap, &SPLIT);
        assert_eq!(keys(line(&direct, "move pane")), ["⌥⇧⌘←↓↑→"]);
        assert_eq!(keys(line(&direct, "resize")), ["⌃⇧⌘←↓↑→"]);
        assert_eq!(keys(line(&direct, "window by number")), ["⌘1–9"]);
        assert_eq!(keys(line(&direct, "all keys")), ["⌘/"]);
        assert_eq!(keys(line(&direct, "find")), ["⌘F", "⌘G", "⇧⌘G"]);
        // A key the file moved shows as bound.
        let (moved, _) =
            configured("keys:\n  direct:\n    cmd-b: none\n    cmd-e: toggle-changes\n");
        let direct = direct_groups(&moved, &SPLIT);
        assert_eq!(keys(line(&direct, "show changes")), ["⌘E"]);
        // Every row names commands the keymap has.
        for (_, rows) in DIRECT_GROUPS {
            for row in *rows {
                for name in row.commands {
                    assert!(Cmd::from_name(name).is_some(), "{name}");
                }
            }
        }
        let _ = popups;
    }

    #[test]
    fn a_popup_bound_without_the_prefix_is_on_the_card() {
        let (keymap, popups) = configured(
            "popups:\n  workmux: { command: w, title: workmux }\nkeys:\n  direct:\n    cmd-shift-e: popup workmux\n",
        );
        let groups = groups(&keymap, &popups, &SPLIT);
        let (name, lines) = groups.last().unwrap();
        assert_eq!(*name, "Popups");
        assert!(
            lines
                .iter()
                .any(|l| &*l.text == "workmux" && keys(l) == ["⇧⌘E"])
        );
        // With no prefix it is all the card has.
        let (keymap, popups) = configured(
            "popups:\n  workmux: { command: w, title: workmux }\nkeys:\n  prefix_key: none\n  direct:\n    cmd-shift-e: popup workmux\n",
        );
        let groups = groups_of(&keymap, &popups);
        assert_eq!(groups, ["Popups"]);
    }

    fn groups_of(
        keymap: &Keymap,
        popups: &BTreeMap<String, chasm_config::Popup>,
    ) -> Vec<&'static str> {
        groups(keymap, popups, &SPLIT)
            .iter()
            .map(|(n, _)| *n)
            .collect()
    }

    #[test]
    fn the_keys_heading_has_no_prefix() {
        let here = Here {
            title: Some("zsh".into()),
            ..SPLIT
        };
        assert_eq!(
            here.heading("Keys"),
            "Keys in zsh · 2 panes · window 1 of 3"
        );
        assert_eq!(Here::default().heading("Keys"), "Keys");
    }

    #[test]
    fn the_keys_list_takes_the_keyboard_until_it_is_closed() {
        let mut prefix = Prefix::new(gpui::TestAppContext::single().update(|cx| cx.focus_handle()));
        prefix.open_keys(None);
        assert!(prefix.viewing_keys() && prefix.card_open());
        prefix.disarm();
        assert!(!prefix.viewing_keys() && !prefix.is_armed());
        prefix.arm(None);
        assert!(!prefix.viewing_keys(), "an armed prefix is not the list");
    }

    #[test]
    fn a_rebound_row_shows_the_keys_now_bound() {
        let (keymap, popups) = configured(
            "keys:\n  prefix:\n    '|': split-right\n    v: none\n    '%': none\n    y: choose-window\n    p: none\n",
        );
        let groups = groups(&keymap, &popups, &SPLIT);
        // Its commands lost their grouping: the keys bound now, in order.
        assert_eq!(keys(line(&groups, "split right / down")), ["|", "s", "\""]);
        assert_eq!(keys(line(&groups, "choose a window…")), ["w", "y"]);
        // Untouched rows keep their own grouping.
        assert_eq!(
            keys(line(&groups, "agent split right / down")),
            ["a v", "a s"]
        );
        // A row left without keys goes, and a group left without rows.
        assert!(groups.iter().all(|(name, _)| *name != "Popups"));
    }

    #[test]
    fn popup_rows_merge_keys_and_sort_by_popup_then_arguments() {
        let (keymap, popups) = configured(
            "popups:\n  notes: { command: n }\n  files: { command: f, title: files }\n  dirs: { command: d, title: dirs-zoxide }\n\
             keys:\n  prefix:\n    ctrl-n: popup notes\n    ctrl-r: popup files -d\n    f: popup files\n    ctrl-f: popup files\n    ctrl-y: popup files  --include-ignored\n    ctrl-d: popup dirs\n",
        );
        let groups = groups(&keymap, &popups, &SPLIT);
        let (name, lines) = groups.last().unwrap();
        assert_eq!(*name, "Popups");
        let shown: Vec<_> = lines
            .iter()
            .map(|l| (keys(l), &*l.text, l.args.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                (vec!["p"], "shell", None),
                (vec!["⌃D"], "dirs-zoxide", None),
                (vec!["f", "⌃F"], "files", None),
                (vec!["⌃Y"], "files", Some("--include-ignored")),
                (vec!["⌃R"], "files", Some("-d")),
                (vec!["⌃N"], "notes", None),
            ]
        );
    }

    #[test]
    fn keys_that_do_nothing_here_are_dimmed() {
        let keymap = Keymap::default();
        let dim =
            |here: &Here, text: &str| line(&groups(&keymap, &BTreeMap::new(), here), text).dim;
        let alone = Here {
            title: Some("this chat".into()),
            panes: 1,
            window: Some((1, 1)),
            closes: false,
        };
        for text in [
            "focus pane",
            "move pane…",
            "next pane",
            "zoom",
            "resize…",
            "next / previous window",
            "window by number",
            "close pane",
        ] {
            assert!(dim(&alone, text), "{text} alone");
            assert!(!dim(&SPLIT, text), "{text} in a split");
        }
        for text in [
            "split right / down",
            "shell window",
            "close window",
            "shell",
        ] {
            assert!(!dim(&alone, text), "{text}");
        }
    }

    #[test]
    fn the_heading_names_where_the_keys_act() {
        let here = Here {
            title: Some("zsh".into()),
            ..SPLIT
        };
        assert_eq!(here.heading("⌃F"), "⌃F in zsh · 2 panes · window 1 of 3");
        let chat = Here {
            title: Some("this chat".into()),
            panes: 1,
            window: Some((1, 1)),
            closes: true,
        };
        assert_eq!(chat.heading("⌃F"), "⌃F in this chat");
    }

    #[test]
    fn question_mark_opens_the_card_and_keeps_the_prefix_armed() {
        let keymap = Keymap::default();
        let slash = typed("/", Modifiers::none(), Some("/"));
        let question = typed("/", Modifiers::shift(), Some("?"));
        assert!(asks_for_card(&keymap, &question));
        assert!(!asks_for_card(&keymap, &slash), "/ is left free");
        assert!(!asks_for_card(&keymap, &ks("x")));
        assert_eq!(card_key(&keymap), Some("?"));
        // A binding wins, and the strip offers no key for the card.
        let (keymap, _) = configured("keys:\n  prefix:\n    '?': toggle-zoom\n");
        assert!(!asks_for_card(&keymap, &question));
        assert_eq!(card_key(&keymap), None);

        let mut prefix = Prefix::new(gpui::TestAppContext::single().update(|cx| cx.focus_handle()));
        prefix.show_card();
        assert!(!prefix.card_open(), "only an armed prefix shows it");
        prefix.arm(None);
        prefix.show_card();
        assert!(prefix.is_armed() && prefix.card_open());
        // A sequence's first key closes it.
        prefix.lead(Leader {
            key: "a".into(),
            sticky: false,
        });
        assert!(!prefix.card_open() && prefix.leader().is_some());
        prefix.disarm();
        assert!(!prefix.card_open() && prefix.leader().is_none());
        prefix.arm(None);
        assert!(!prefix.card_open(), "arming again starts without it");
        prefix.lead(Leader {
            key: "r".into(),
            sticky: true,
        });
        prefix.arm(None);
        assert!(prefix.leader().is_none(), "nor waits after a key");
    }

    #[test]
    fn groups_flow_into_columns_that_fit() {
        let rem = px(16.);
        assert_eq!(card_columns(px(100.), rem), 1);
        assert_eq!(card_columns(px(429.), rem), 1);
        assert_eq!(card_columns(px(430.), rem), 2);
        assert_eq!(card_columns(px(2000.), rem), 8);
        let heights = [10, 10, 8, 7];
        assert_eq!(columns(&heights, 8), [0..1, 1..2, 2..3, 3..4]);
        assert_eq!(columns(&heights, 2), [0..2, 2..4]);
        assert_eq!(columns(&heights, 3), [0..1, 1..2, 2..4]);
        assert_eq!(columns(&heights, 1), vec![0..4]);
    }

    #[test]
    fn a_held_key_ends_when_its_modifiers_change() {
        let shift = Modifiers::shift();
        let none = Modifiers::default();
        // Shift+1 arrives as `!`; with Shift let go of first, `1` comes up.
        assert!(Held::new("!", shift).ended_by(none));
        // ⌘K's release never comes; letting go of ⌘ ends it.
        assert!(Held::new("k", Modifiers::command()).ended_by(none));
        assert!(Held::new("π", Modifiers::alt()).ended_by(none));
        // Control is no part of a key's name.
        assert!(!Held::new("p", none).ended_by(Modifiers::control()));
        assert!(!Held::new("!", shift).ended_by(shift));
    }

    #[test]
    fn keys_run_their_commands() {
        use Cmd::*;
        use Direction::*;
        let keymap = Keymap::default();
        let none = Modifiers::none();
        let ctrl = Modifiers::control();
        let cases = [
            (typed("c", none, Some("c")), NewShellTab),
            (typed("i", none, Some("i")), NewShellIn),
            (typed("v", none, Some("v")), split(false, Axis::LeftRight)),
            (typed("%", none, Some("%")), split(false, Axis::LeftRight)),
            (typed("s", none, Some("s")), split(false, Axis::TopBottom)),
            (typed("\"", none, Some("\"")), split(false, Axis::TopBottom)),
            (typed("n", none, Some("n")), StepTab { forward: true }),
            (typed("b", none, Some("b")), StepTab { forward: false }),
            (typed("1", none, Some("1")), Tab(1)),
            (typed("9", none, Some("9")), Tab(9)),
            (typed("tab", none, Some("\t")), LastTab),
            (typed("w", none, Some("w")), ChooseWindow),
            (typed(",", none, Some(",")), RenameTab),
            (typed("q", none, Some("q")), CloseTab),
            (typed("&", none, Some("&")), CloseTab),
            (typed("x", none, Some("x")), ClosePane),
            (typed("(", none, Some("(")), StepLine { forward: false }),
            (typed(")", none, Some(")")), StepLine { forward: true }),
            (typed("h", none, Some("h")), Focus(Left)),
            (typed("j", none, Some("j")), Focus(Down)),
            (typed("k", none, Some("k")), Focus(Up)),
            (typed("l", none, Some("l")), Focus(Right)),
            (typed("left", none, None), Focus(Left)),
            (typed("down", none, None), Focus(Down)),
            (typed("up", none, None), Focus(Up)),
            (typed("right", none, None), Focus(Right)),
            (typed("o", none, Some("o")), Cycle { forward: true }),
            (typed("z", none, Some("z")), ToggleZoom),
            (typed("{", none, Some("{")), SwapCycle { forward: false }),
            (typed("}", none, Some("}")), SwapCycle { forward: true }),
            (typed("p", none, Some("p")), TogglePopup),
            (typed("f", ctrl, None), SendPrefix),
            (typed("space", none, Some(" ")), NextAttention),
            (typed("d", none, Some("d")), ToggleChanges),
            (typed("e", none, Some("e")), OpenInEditor),
            (typed(":", none, Some(":")), CommandPalette),
            // A symbol typed with a modifier on another layout matches
            // by what it types.
            (
                typed("5", Modifiers::shift(), Some("%")),
                split(false, Axis::LeftRight),
            ),
            (
                typed("]", Modifiers::shift(), Some("}")),
                SwapCycle { forward: true },
            ),
        ];
        for (key, cmd) in cases {
            assert_eq!(keymap.step(None, &key), Step::Run(cmd), "{key:?}");
        }
        assert!(matches!(keymap.command(&ks("f")), Some(Reserved(_))));
        assert_eq!(keymap.step(None, &ks("ctrl-p")), Step::Run(SwitchProfile));
        assert_eq!(keymap.step(None, &ks("ctrl-o")), Step::Run(ToggleFocus));
        assert_eq!(keymap.step(None, &ks("ctrl-e")), Step::Run(MaximiseChanges));
        assert_eq!(keymap.step(None, &ks("ctrl-x")), Step::Run(RemoveWorktree));
        assert_eq!(
            keymap.step(None, &ks("ctrl-w")),
            Step::Run(CleanUpWorktrees)
        );
    }

    #[test]
    fn a_sequences_first_key_waits_for_the_next() {
        use Cmd::*;
        use Direction::*;
        let keymap = Keymap::default();
        let lead = |key: &'static str| match keymap.step(None, &ks(key)) {
            Step::Leader(leader) => leader,
            other => panic!("{key} is {other:?}"),
        };
        let a = lead("a");
        assert!(!a.sticky);
        let after = |leader: &Leader, key| keymap.step(Some(leader), &ks(key));
        assert_eq!(after(&a, "c"), Step::Run(NewAgentTab));
        assert_eq!(after(&a, "a"), Step::Run(NewAgentTab));
        assert_eq!(after(&a, "i"), Step::Run(NewAgentIn));
        assert_eq!(after(&a, "v"), Step::Run(split(true, Axis::LeftRight)));
        assert_eq!(after(&a, "s"), Step::Run(split(true, Axis::TopBottom)));
        assert_eq!(after(&a, "n"), Step::Run(NewWorktree));
        assert_eq!(after(&a, "x"), Step::None);
        // r and m stay on: everything after them repeats.
        let r = lead("r");
        assert!(r.sticky);
        assert_eq!(after(&r, "h"), Step::Run(Resize(Left)));
        assert_eq!(after(&r, "j"), Step::Run(Resize(Down)));
        assert_eq!(after(&r, "up"), Step::Run(Resize(Up)));
        assert_eq!(after(&r, "l"), Step::Run(Resize(Right)));
        assert_eq!(after(&r, "r"), Step::None);
        let m = lead("m");
        assert!(m.sticky);
        assert_eq!(after(&m, "h"), Step::Run(Swap(Left)));
        assert_eq!(after(&m, "n"), Step::Run(SwapCycle { forward: true }));
        assert_eq!(after(&m, "b"), Step::Run(SwapCycle { forward: false }));
    }

    #[test]
    fn the_strip_after_a_first_key_names_what_may_follow() {
        let keymap = Keymap::default();
        let lead = |keymap: &Keymap, key: &'static str| match keymap.step(None, &ks(key)) {
            Step::Leader(leader) => leader,
            other => panic!("{key} is {other:?}"),
        };
        let shown = |keymap: &Keymap, key: &'static str| {
            let (title, entries, end) = after_leader(keymap, &lead(keymap, key));
            let entries: Vec<(Vec<String>, String)> = (entries.into_iter())
                .map(|(k, t)| (k.iter().map(ToString::to_string).collect(), t.to_string()))
                .collect();
            (title.to_string(), entries, end)
        };
        let row = |keys: &[&str], text: &str| {
            (
                keys.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>(),
                text.to_owned(),
            )
        };
        assert_eq!(
            shown(&keymap, "a"),
            (
                "⌃F a".to_owned(),
                vec![
                    row(&["c"], "agent window"),
                    row(&["v", "s"], "agent split right / down"),
                    row(&["i"], "agent in…"),
                    row(&["n"], "in a new worktree"),
                ],
                "cancel"
            )
        );
        assert_eq!(
            shown(&keymap, "r"),
            (
                "Resize".to_owned(),
                vec![row(&["h", "j", "k", "l"], "move the divider")],
                "done"
            )
        );
        assert_eq!(
            shown(&keymap, "m"),
            (
                "Move pane".to_owned(),
                vec![
                    row(&["h", "j", "k", "l"], "move"),
                    row(&["n", "b"], "swap with next / previous"),
                ],
                "done"
            )
        );
        // The file's own sequences show what they run.
        let (keymap, _) = configured(
            "popups: { dirs: { command: d } }\nkeys:\n  prefix:\n    g d: popup dirs\n    g z: toggle-zoom\n    a n: none\n",
        );
        assert_eq!(
            shown(&keymap, "g"),
            (
                "⌃F g".to_owned(),
                vec![row(&["d"], "popup dirs"), row(&["z"], "toggle-zoom")],
                "cancel"
            )
        );
        assert!(
            !shown(&keymap, "a")
                .1
                .contains(&row(&["n"], "in a new worktree"))
        );
    }

    #[test]
    fn other_keys_run_nothing() {
        for key in [
            "shift-p",
            "escape",
            "0",
            "shift-tab",
            "shift-c",
            "shift-x",
            "t",
            "cmd-c",
            "ctrl-c",
            "alt-h",
            "enter",
        ] {
            assert_eq!(Keymap::default().step(None, &ks(key)), Step::None, "{key}");
        }
    }
}
