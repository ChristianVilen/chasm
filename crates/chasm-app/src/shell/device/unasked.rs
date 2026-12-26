//! The pane of a worktree opens by itself when an agent has its device
//! started or uses it, so that the user sees what it does.
//!
//! It does so once for as long as the worktree has the device: what the user
//! closes stays closed. It waits until a chat of the worktree is in view, as
//! a page an agent opens does, and never takes the keyboard. Where the user
//! has something else beside the chat, or there is no room, it stays closed,
//! and the button's dot tells of the device.

use std::collections::{HashMap, HashSet};

use chasm_protocol::layout::{Axis, Node};
use chasm_protocol::{DeviceRow, DevicesSnapshot, WorktreeRef};
use gpui::{App, Context, Window};

use super::super::Shell;
use super::super::browser::Beside;
use super::{Opened, lease};
use crate::style;

/// The least width that a pane of the tab keeps, in design pixels, or the
/// device's stays closed.
const LEAST_CHAT: f32 = 320.;

pub(super) struct Unasked {
    /// A device the worktree has had since before this opens no pane: the
    /// user has seen it, and closed its pane or never opened it.
    from_ms: i64,
    /// Since when each worktree has had the device that opens no pane
    /// anymore.
    settled: HashMap<WorktreeRef, i64>,
    /// Worktrees whose pane opens once a chat of theirs is in view.
    waiting: HashSet<WorktreeRef>,
}

impl Default for Unasked {
    fn default() -> Self {
        Self {
            from_ms: chasm_core::clock::system_ms(),
            settled: HashMap::new(),
            waiting: HashSet::new(),
        }
    }
}

/// Whether an agent had the device started or uses it.
fn agents(row: &DeviceRow) -> bool {
    let started = row.lease.as_ref().is_some_and(|l| l.session.is_some());
    started || lease::is_agents(row)
}

impl Unasked {
    /// Takes in what chasmd says of the devices, with the panes that are
    /// open.
    pub fn note(&mut self, all: &DevicesSnapshot, opened: &Opened) {
        let had = |w: &WorktreeRef| Some(lease::row_of(all, w)?.lease.as_ref()?.since_ms);
        self.settled.retain(|w, _| had(w).is_some());
        self.waiting.retain(|w| had(w).is_some());
        for row in &all.devices {
            let Some(since) = row.lease.as_ref().map(|l| l.since_ms) else {
                continue;
            };
            let worktree = &row.worktree;
            if since < self.from_ms || opened.contains(worktree) {
                self.settle(worktree, since);
            } else if self.settled.get(worktree) != Some(&since)
                && lease::is_active(row)
                && agents(row)
            {
                self.waiting.insert(worktree.clone());
            }
        }
    }

    /// The device that `worktree` has had since then opens no pane anymore.
    fn settle(&mut self, worktree: &WorktreeRef, since_ms: i64) {
        self.waiting.remove(worktree);
        self.settled.insert(worktree.clone(), since_ms);
    }
}

/// How many panes are side by side in `node`, at most.
fn columns(node: &Node) -> usize {
    match node {
        Node::Leaf { .. } => 1,
        Node::Split {
            axis,
            first,
            second,
            ..
        } => match axis {
            Axis::LeftRight => columns(first) + columns(second),
            Axis::TopBottom => columns(first).max(columns(second)),
        },
    }
}

impl Shell {
    /// The user, or what is in the way, decided on the pane of `worktree`.
    pub(super) fn settle_device(&mut self, worktree: &WorktreeRef, cx: &App) {
        let since = (self.devices_known(cx))
            .and_then(|all| lease::row_of(all, worktree)?.lease.as_ref())
            .map(|lease| lease.since_ms);
        if let Some(since) = since {
            self.devices.unasked.settle(worktree, since);
        }
    }

    /// Opens the pane an agent's use of the device asks for, if a chat of
    /// its worktree is in view and nothing is in its place.
    pub(in crate::shell) fn open_unasked_device(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.devices.unasked.waiting.is_empty() || !self.workspace_loaded || self.page_open() {
            return;
        }
        let Some(worktree) = (self.selected_worktree())
            .filter(|w| self.devices.unasked.waiting.contains(w))
            .filter(|_| self.chat_beside_device().is_some())
        else {
            return;
        };
        let taken = self.beside_maximised()
            || self.shown_changes().is_some()
            || self.browser_shown_for(cx).is_some();
        if taken || !self.device_fits(window) {
            self.settle_device(&worktree, cx);
        } else {
            self.set_device_open(&worktree, true, cx);
        }
    }

    /// Whether a device's pane leaves those of the tab enough width.
    fn device_fits(&self, window: &Window) -> bool {
        let rem = window.rem_size();
        let width = crate::titlebar::content_bounds(window).size.width
            - style::r(self.sidebar_width).to_pixels(rem);
        let left = width - self.browser_divider.width(Beside::Device, width, rem);
        let columns = match &self.tab {
            Some(tab) if self.loose.is_none() && !tab.window.zoomed => columns(&tab.window.root),
            _ => 1,
        };
        left >= style::r(LEAST_CHAT * columns as f32).to_pixels(rem)
    }
}
