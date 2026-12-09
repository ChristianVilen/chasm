//! The ⌃F prefix, like tmux's: ⌃F arms it and the next key runs one
//! command from [`COMMANDS`] and is never typed.
//!
//! While armed, focus is on the prefix's own element, which takes no text
//! input, so the next key reaches neither the focused terminal nor an
//! input method. A command runs as an action dispatched from the focus the
//! prefix was armed from, as if bound there. Escape, an unknown key, a
//! click, a focus change or the window going inactive disarm it.
//!
//! While armed, a [`strip`] takes the status bar's place. `?`, unless a
//! binding takes it, opens the [`card`] of every key and leaves the prefix
//! armed for the key that follows.

use chasm_protocol::layout::{Axis, Direction};
use std::collections::BTreeMap;

use gpui::{
    App, Div, FocusHandle, FontWeight, KeyBinding, Keystroke, Modifiers, NoAction, Pixels,
    SharedString, actions, div, prelude::*,
};

use crate::keymap::Keymap;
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
    /// Rebases the selected worktree's branch onto its base, as `chasm
    /// worktree rebase` does.
    RebaseWorktree,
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

/// The card's groups, in order; `Popups` follows them.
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
                &["split-agent-right", "split-agent-down"],
                &["V", "S"],
                "agent split right / down",
            ),
            row(
                &["focus-left", "focus-down", "focus-up", "focus-right"],
                &["h", "j", "k", "l"],
                "focus pane",
            )
            .needs(Needs::Panes),
            row(
                &["swap-left", "swap-down", "swap-up", "swap-right"],
                &["H", "J", "K", "L"],
                "move pane",
            )
            .needs(Needs::Panes),
            row(
                &["swap-prev", "swap-next"],
                &["{", "}"],
                "swap previous / next",
            )
            .needs(Needs::Panes),
            row(&["next-pane"], &["o"], "next pane").needs(Needs::Panes),
            row(&["toggle-zoom"], &["z"], "zoom").needs(Needs::Panes),
            row(
                &["resize-left", "resize-right", "resize-up", "resize-down"],
                &["<", ">", "-", "+"],
                "resize",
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
            row(&["new-shell-tab"], &["c"], "new shell window"),
            row(&["new-agent-tab"], &["t"], "new agent window"),
            row(&["new-shell-in"], &["⌃O"], "new window elsewhere…"),
            row(
                &["next-tab", "prev-tab"],
                &["n", "N"],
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
            row(&["close-tab"], &["&"], "close window").closing(),
        ],
    ),
    (
        "Project",
        &[
            row(&["next-attention"], &["Space"], "next agent that needs you"),
            row(
                &["prev-line", "next-line"],
                &["(", ")"],
                "sidebar up / down",
            ),
            row(&["toggle-focus"], &["F"], "show only this project"),
            row(&["toggle-changes"], &["d"], "show changes"),
            row(&["maximise-changes"], &["D"], "maximise changes"),
            row(&["open-in-editor"], &["e"], "open in editor"),
            row(&["remove-worktree"], &["X"], "remove worktree"),
            row(&["clean-up-worktrees"], &["W"], "clean up worktrees"),
        ],
    ),
];

/// The keys `commands` show as the keymap has them: `labels`, the
/// built-in keys' own grouping, while they are the built-in ones, else the
/// keys now bound, in order. Empty if none is bound.
fn shown(commands: &[&str], labels: &[&'static str], keymap: &Keymap) -> Vec<SharedString> {
    let cmds: Vec<Cmd> = commands
        .iter()
        .filter_map(|name| Cmd::from_name(name))
        .collect();
    let bound: Vec<&str> = cmds.iter().flat_map(|cmd| keymap.keys_of(*cmd)).collect();
    let defaults: Vec<&str> = chasm_config::DEFAULT_PREFIX
        .iter()
        .filter(|(_, name)| commands.contains(name))
        .map(|(key, _)| *key)
        .collect();
    let same = |a: &[&str], b: &[&str]| {
        let set = |keys: &[&str]| -> std::collections::BTreeSet<String> {
            keys.iter().map(|k| chasm_config::canonical(k)).collect()
        };
        set(a) == set(b)
    };
    if same(&bound, &defaults) {
        return labels.iter().map(|l| SharedString::from(*l)).collect();
    }
    let mut seen = Vec::new();
    for key in bound {
        let label = SharedString::from(crate::keymap::display_key(key));
        if !seen.contains(&label) {
            seen.push(label);
        }
    }
    seen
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

    /// The card's heading: "⌃F in zsh · 2 panes · window 1 of 4".
    fn heading(&self, prefix: &str) -> String {
        let mut text = match &self.title {
            Some(title) => format!("{prefix} in {title}"),
            None => prefix.to_owned(),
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
    for (key, cmd) in keymap.prefix_keys() {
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

/// Whether `keystroke` is `?`, which opens the card while the prefix
/// stays armed, unless the keymap binds it.
pub fn asks_for_card(keymap: &Keymap, keystroke: &Keystroke) -> bool {
    question().is_some_and(|q| {
        keymap.command(keystroke).is_none()
            && keystroke.should_match(&gpui::KeybindingKeystroke::from_keystroke(q))
    })
}

/// Whether `?` is left to open the card: the keymap binds it to nothing.
fn card_key_free(keymap: &Keymap) -> bool {
    question().is_some_and(|q| keymap.command(&q).is_none())
}

fn question() -> Option<Keystroke> {
    Keystroke::parse_with_os("?", gpui::OperatingSystem::Mac).ok()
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
/// the card open it no longer offers `?`.
pub fn strip(keymap: &Keymap, over: Over, card: bool) -> Div {
    let prefix = crate::keymap::prefix_label(keymap);
    let entry = |keys: Vec<SharedString>, text: SharedString| {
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
    };
    let cell = div()
        .flex_none()
        .h(style::r(18.))
        .px(style::r(7.))
        .flex()
        .items_center()
        .rounded(style::radius::R4)
        .bg(style::accent())
        .text_color(style::on_accent())
        .font_weight(FontWeight::SEMIBOLD)
        .child(prefix.clone());
    let send = |to: &str| {
        entry(
            shown(&["send-prefix"], &["a"], keymap),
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
            entry(vec!["?".into()], "all keys".into()).filter(|_| !card && card_key_free(keymap)),
            entry(
                shown(&["command-palette"], &[":"], keymap),
                "commands".into(),
            ),
            send("pane"),
        ],
    };
    bar()
        .child(cell)
        .child(div().flex_1().min_w_0())
        .children(entries.into_iter().flatten())
        .children(entry(vec!["esc".into()], "cancel".into()))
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
        .child(label)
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
    let groups = groups(keymap, popups, here);
    let heights: Vec<usize> = groups.iter().map(|(_, lines)| lines.len() + 1).collect();
    let mut groups = groups.into_iter();
    let cols = columns(&heights, n).into_iter().map(|range| {
        div().flex_1().min_w_0().flex().flex_col().children(
            groups
                .by_ref()
                .take(range.len())
                .map(|(name, lines)| group(name, lines)),
        )
    });
    let heading = here.heading(&crate::keymap::prefix_label(keymap));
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
        .child(label)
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
        assert_eq!(names, ["Panes", "Windows", "Project", "Popups"]);
        assert_eq!(keys(line(&groups, "split right / down")), ["v", "s"]);
        assert_eq!(keys(line(&groups, "move pane")), ["H", "J", "K", "L"]);
        assert_eq!(keys(line(&groups, "window by number")), ["1–9"]);
        assert_eq!(keys(line(&groups, "new window elsewhere…")), ["⌃O"]);
        // The popup shell starts the popups.
        let popups = &groups[3].1;
        assert_eq!(popups.len(), 1);
        assert_eq!((keys(&popups[0]), &*popups[0].text), (vec!["p"], "shell"));
        assert!(line(&groups, "close pane").closes);
        assert!(line(&groups, "close window").closes);
        assert!(!line(&groups, "zoom").closes);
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
        assert_eq!(keys(line(&groups, "agent split right / down")), ["V", "S"]);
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
            "move pane",
            "swap previous / next",
            "next pane",
            "zoom",
            "resize",
            "next / previous window",
            "window by number",
            "close pane",
        ] {
            assert!(dim(&alone, text), "{text} alone");
            assert!(!dim(&SPLIT, text), "{text} in a split");
        }
        for text in [
            "split right / down",
            "new shell window",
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
        let question = typed("/", Modifiers::shift(), Some("?"));
        assert!(asks_for_card(&keymap, &question));
        assert!(!asks_for_card(
            &keymap,
            &typed("/", Modifiers::none(), Some("/"))
        ));
        assert!(!asks_for_card(&keymap, &ks("x")));
        // A binding for `?` wins.
        assert!(card_key_free(&Keymap::default()));
        let (keymap, _) = configured("keys:\n  prefix:\n    '?': toggle-zoom\n");
        assert!(!asks_for_card(&keymap, &question));
        // Nor does the strip offer it.
        assert!(!card_key_free(&keymap));

        let mut prefix = Prefix::new(gpui::TestAppContext::single().update(|cx| cx.focus_handle()));
        prefix.show_card();
        assert!(!prefix.card_open(), "only an armed prefix shows it");
        prefix.arm(None);
        prefix.show_card();
        assert!(prefix.is_armed() && prefix.card_open());
        prefix.disarm();
        assert!(!prefix.card_open());
        prefix.arm(None);
        assert!(!prefix.card_open(), "arming again starts without it");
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
        let shift = Modifiers::shift();
        let ctrl = Modifiers::control();
        let cases = [
            (typed("c", none, Some("c")), NewShellTab),
            (typed("c", shift, Some("C")), NewShellIn),
            (typed("o", ctrl, None), NewShellIn),
            (typed("t", none, Some("t")), NewAgentTab),
            (typed("x", shift, Some("X")), RemoveWorktree),
            (typed("w", shift, Some("W")), CleanUpWorktrees),
            (typed("v", none, Some("v")), split(false, Axis::LeftRight)),
            (typed("%", none, Some("%")), split(false, Axis::LeftRight)),
            (typed("s", none, Some("s")), split(false, Axis::TopBottom)),
            (typed("\"", none, Some("\"")), split(false, Axis::TopBottom)),
            (typed("v", shift, Some("V")), split(true, Axis::LeftRight)),
            (typed("s", shift, Some("S")), split(true, Axis::TopBottom)),
            (typed("n", none, Some("n")), StepTab { forward: true }),
            (typed("n", shift, Some("N")), StepTab { forward: false }),
            (typed("1", none, Some("1")), Tab(1)),
            (typed("9", none, Some("9")), Tab(9)),
            (typed("tab", none, Some("\t")), LastTab),
            (typed("w", none, Some("w")), ChooseWindow),
            (typed(",", none, Some(",")), RenameTab),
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
            (typed("h", shift, Some("H")), Swap(Left)),
            (typed("j", shift, Some("J")), Swap(Down)),
            (typed("k", shift, Some("K")), Swap(Up)),
            (typed("l", shift, Some("L")), Swap(Right)),
            (typed("<", none, Some("<")), Resize(Left)),
            (typed(">", none, Some(">")), Resize(Right)),
            (typed("-", none, Some("-")), Resize(Up)),
            (typed("+", none, Some("+")), Resize(Down)),
            (typed("p", none, Some("p")), TogglePopup),
            (typed("a", none, Some("a")), SendPrefix),
            (typed("space", none, Some(" ")), NextAttention),
            (typed("f", shift, Some("F")), ToggleFocus),
            (typed("d", none, Some("d")), ToggleChanges),
            (typed("d", shift, Some("D")), MaximiseChanges),
            (typed(":", none, Some(":")), CommandPalette),
            // A symbol typed with a modifier on another layout matches
            // by what it types.
            (typed("5", shift, Some("%")), split(false, Axis::LeftRight)),
            (typed("]", shift, Some("}")), SwapCycle { forward: true }),
        ];
        for (key, cmd) in cases {
            assert_eq!(keymap.command(&key), Some(cmd), "{key:?}");
        }
        assert!(matches!(keymap.command(&ks("f")), Some(Reserved(_))));
        assert_eq!(keymap.command(&ks("ctrl-p")), Some(SwitchProfile));
    }

    #[test]
    fn other_keys_run_nothing() {
        for key in [
            "shift-p",
            "escape",
            "q",
            "0",
            "shift-tab",
            "ctrl-shift-o",
            "cmd-c",
            "ctrl-c",
            "alt-h",
            "enter",
        ] {
            assert_eq!(Keymap::default().command(&ks(key)), None, "{key}");
        }
    }
}
