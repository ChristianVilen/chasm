//! The device's user interface as a tree of elements.

use serde::{Deserialize, Serialize};

use crate::{MAX_NODES, Rect, clip, is_default};

/// The elements on the screen, each after its parent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiTree {
    /// The frontmost app's bundle identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub nodes: Vec<Node>,
    /// Elements were left out to keep the message within its bounds.
    #[serde(default, skip_serializing_if = "is_default")]
    pub truncated: bool,
    /// Areas whose content the tree can't see.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unseen: Vec<Unseen>,
    /// A menu folds back into the button it came from, which with its
    /// neighbours may be missing until it has.
    #[serde(default, skip_serializing_if = "is_default")]
    pub closing: bool,
}

/// An area drawn by something the tree doesn't reach, such as a web view.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Unseen {
    pub frame: Rect,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(flatten)]
    pub element: ElementRef,
    /// What a person would call it, such as `Button`, where its class is the
    /// app's own name for it. Empty if there is no better word than element.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// The parent's index in [`UiTree::nodes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// What an empty field shows, which isn't its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub frame: Rect,
    #[serde(default, skip_serializing_if = "is_default")]
    pub traits: Traits,
}

/// Names an element and says what it looked like. The number alone isn't
/// safe: a list reuses the element of a row that scrolled away for another
/// row. So the rest is compared before an action, and a mismatch is
/// [`crate::Stop::Stale`], never a tap on something else.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ElementRef {
    pub id: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// What an element is and does. Unknown bits are preserved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Traits(pub u32);

impl Traits {
    pub const BUTTON: u32 = 1 << 0;
    pub const TEXT_FIELD: u32 = 1 << 1;
    /// Its text is secret. The value is never written to the journal.
    pub const SECURE: u32 = 1 << 2;
    pub const FOCUSED: u32 = 1 << 3;
    pub const DISABLED: u32 = 1 << 4;
    pub const SELECTED: u32 = 1 << 5;
    /// Shows that work is in progress, such as a spinner.
    pub const BUSY: u32 = 1 << 6;
    pub const SCROLLS: u32 = 1 << 7;
    /// Something is over it, so that a tap wouldn't reach it. Not every shim
    /// tells.
    pub const COVERED: u32 = 1 << 8;
    /// Another process draws it and where isn't known, so it has no frame and
    /// can only be tapped by its place in a picture. Not every shim tells.
    pub const UNPLACED: u32 = 1 << 9;

    pub const fn has(self, bits: u32) -> bool {
        self.0 & bits == bits
    }
}

impl Node {
    pub fn is_secure(&self) -> bool {
        self.traits.has(Traits::SECURE)
    }

    /// Cuts the element's text to [`crate::MAX_DETAIL`] bytes each.
    pub(crate) fn clip(&mut self) {
        self.element.clip();
        for text in [&mut self.value, &mut self.placeholder]
            .into_iter()
            .flatten()
        {
            clip(text);
        }
        clip(&mut self.kind);
    }

    /// About how many bytes it takes in a message, never less than it does.
    pub(crate) fn cost(&self) -> usize {
        let text = |t: &Option<String>| t.as_ref().map_or(0, String::len);
        160 + self.element.cost() + self.kind.len() + text(&self.value) + text(&self.placeholder)
    }
}

impl ElementRef {
    /// As [`Node::cost`].
    pub(crate) fn cost(&self) -> usize {
        let text = |t: &Option<String>| t.as_ref().map_or(0, String::len);
        96 + self.class.len() + text(&self.identifier) + text(&self.label)
    }

    pub(crate) fn clip(&mut self) {
        clip(&mut self.class);
        for text in [&mut self.identifier, &mut self.label]
            .into_iter()
            .flatten()
        {
            clip(text);
        }
    }
}

impl UiTree {
    /// Cuts the tree to what a message holds: long text is clipped, and the
    /// elements past the bounds are left out, which leaves every parent in.
    pub fn bound(&mut self) {
        let mut cost = 0;
        let mut kept = 0;
        for node in self.nodes.iter_mut().take(MAX_NODES) {
            node.clip();
            cost += node.cost();
            if cost > crate::bound::LIST_BYTES {
                break;
            }
            kept += 1;
        }
        if kept < self.nodes.len() {
            self.nodes.truncate(kept);
            self.truncated = true;
        }
        if let Some(app) = &mut self.app {
            clip(app);
        }
        Unseen::bound(&mut self.unseen);
    }
}

impl Unseen {
    pub(crate) fn bound(all: &mut Vec<Self>) {
        all.truncate(64);
        all.iter_mut().for_each(|u| clip(&mut u.why));
    }
}
