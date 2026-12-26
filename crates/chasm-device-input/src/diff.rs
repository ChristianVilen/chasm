//! What changed between two reads of the UI tree.

use std::collections::{HashMap, HashSet};

use crate::tree::{ElementRef, Node, UiTree};

/// Frames closer than this are equal: layout rounds to pixels.
const FRAME_TOLERANCE: f64 = 0.5;

/// What an action changed on the screen, in the reading order of the trees.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeDiff {
    /// Another app, or the system, is in front now.
    pub process_changed: bool,
    pub added: Vec<Node>,
    pub removed: Vec<Node>,
    pub changed: Vec<Changed>,
    /// Elements that differ only in where they are.
    pub moved: Vec<ElementRef>,
}

impl TreeDiff {
    pub fn is_empty(&self) -> bool {
        *self == TreeDiff::default()
    }
}

/// One element before and after. Its number is the same in both.
#[derive(Clone, Debug, PartialEq)]
pub struct Changed {
    pub before: Node,
    pub after: Node,
}

/// How an element differs from an earlier read of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Difference {
    None,
    Moved,
    Content,
}

pub(crate) fn difference(before: &Node, after: &Node) -> Difference {
    let content = |n: &Node| {
        (
            n.kind,
            n.identifier.clone(),
            n.label.clone(),
            n.value.clone(),
            n.secret_len,
            (n.editing, n.selected, n.disabled),
        )
    };
    if content(before) != content(after) {
        return Difference::Content;
    }
    let still = match (before.frame, after.frame) {
        (Some(a), Some(b)) => a.is_near(&b, FRAME_TOLERANCE),
        (a, b) => a == b,
    };
    if still {
        Difference::None
    } else {
        Difference::Moved
    }
}

/// Whether both reads are of one element, and not of a view that has since
/// been given to something else.
fn is_same_element(before: &Node, after: &Node) -> bool {
    before.class == after.class && before.identifier == after.identifier
}

pub fn diff(before: &UiTree, after: &UiTree) -> TreeDiff {
    let old: HashMap<u32, &Node> = before.nodes.iter().map(|n| (n.element.number, n)).collect();
    let mut kept = HashSet::new();
    let mut result = TreeDiff {
        process_changed: before.process != after.process,
        ..TreeDiff::default()
    };
    for node in &after.nodes {
        let number = node.element.number;
        match old.get(&number) {
            Some(earlier) if is_same_element(earlier, node) => {
                kept.insert(number);
                match difference(earlier, node) {
                    Difference::None => {}
                    Difference::Moved => result.moved.push(node.element),
                    Difference::Content => result.changed.push(Changed {
                        before: (*earlier).clone(),
                        after: node.clone(),
                    }),
                }
            }
            _ => result.added.push(node.clone()),
        }
    }
    result.removed = before
        .nodes
        .iter()
        .filter(|n| !kept.contains(&n.element.number))
        .cloned()
        .collect();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{node, tree};
    use crate::tree::Kind;

    #[test]
    fn a_diff_separates_arrivals_departures_changes_and_moves() {
        let mut status = node(2, Kind::Text, "Ready");
        let mut row = node(3, Kind::Cell, "Row");
        let before = tree([node(1, Kind::Button, "Go"), status.clone(), row.clone()]);
        status.label = Some("Done".into());
        row.frame.as_mut().unwrap().y += 40.0;
        let after = tree([status, row, node(4, Kind::Button, "New")]);

        let d = diff(&before, &after);
        let names = |nodes: &[Node]| {
            nodes
                .iter()
                .map(|n| n.name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&d.added), ["New"]);
        assert_eq!(names(&d.removed), ["Go"]);
        assert_eq!(d.changed.len(), 1);
        assert_eq!(d.changed[0].before.name(), "Ready");
        assert_eq!(d.changed[0].after.name(), "Done");
        assert_eq!(d.moved.len(), 1);
        assert!(!d.is_empty() && !d.process_changed);
    }

    #[test]
    fn a_reused_view_is_a_departure_and_an_arrival() {
        let mut a = node(1, Kind::Cell, "Inbox");
        a.identifier = Some("inbox".into());
        let mut b = node(1, Kind::Cell, "Trash");
        b.identifier = Some("trash".into());
        let d = diff(&tree([a]), &tree([b]));
        assert_eq!((d.added.len(), d.removed.len()), (1, 1));
        assert!(d.changed.is_empty());
    }

    #[test]
    fn rounding_is_not_a_move() {
        let a = node(1, Kind::Text, "x");
        let mut b = a.clone();
        b.frame.as_mut().unwrap().x += 0.3;
        assert!(diff(&tree([a]), &tree([b])).is_empty());
    }

    #[test]
    fn a_secure_field_changes_by_length_alone() {
        let mut a = node(1, Kind::TextField, "Password");
        a.secure = true;
        a.secret_len = Some(0);
        let mut b = a.clone();
        b.secret_len = Some(4);
        assert_eq!(diff(&tree([a]), &tree([b])).changed.len(), 1);
    }
}
