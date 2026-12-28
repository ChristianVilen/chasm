//! Where a finger goes to reach a target.

use super::{ActError, Target};
use crate::geometry::{Point, Rect};
use crate::tree::{Kind, Node, UiTree};

/// Where on the screen a target is.
pub(super) struct Place {
    pub node: Option<Node>,
    pub point: Point,
    pub area: Rect,
}

/// Refuses an element that says it takes no touches. A place is touched
/// whatever is there.
pub(super) fn enabled<E>(place: &Place) -> Result<(), ActError<E>> {
    match &place.node {
        Some(node) if node.disabled => Err(ActError::Disabled(Box::new(node.clone()))),
        _ => Ok(()),
    }
}

pub(super) fn locate<E>(target: &Target, tree: &UiTree) -> Result<Place, ActError<E>> {
    let node = match target {
        Target::Point(point) => {
            if !tree.screen.contains(*point) {
                return Err(ActError::PointOffScreen(*point));
            }
            return Ok(Place {
                node: None,
                point: *point,
                area: around(*point, tree.screen.bounds()),
            });
        }
        Target::Element(element) => {
            let node = tree.get(element.number);
            node.filter(|n| n.element == *element)
                .ok_or_else(|| ActError::Stale {
                    now: node.cloned().map(Box::new),
                })?
        }
        Target::Query(query) => {
            let matching: Vec<&Node> = tree.nodes.iter().filter(|n| query.matches(n)).collect();
            // One that can be seen is meant over ones that can't.
            let on_screen: Vec<&Node> = matching
                .iter()
                .copied()
                .filter(|n| n.is_on_screen())
                .collect();
            match (on_screen.as_slice(), matching.as_slice()) {
                ([one], _) | ([], [one]) => *one,
                ([], []) => {
                    return Err(ActError::NotFound {
                        unseen: tree.unseen.clone(),
                    });
                }
                ([], several) | (several, _) => {
                    return Err(ActError::Ambiguous(
                        several.iter().map(|n| n.element).collect(),
                    ));
                }
            }
        }
    };
    if node.unplaced {
        return Err(ActError::Unplaced(Box::new(node.clone())));
    }
    let area = touchable(knob(node, tree).unwrap_or(node), tree).map_err(|by| {
        let target = Box::new(node.clone());
        match by {
            Some(by) => ActError::Covered { target, by },
            None => ActError::OffScreen(target),
        }
    })?;
    // In a text view it is at the first character, and would put the cursor
    // there.
    let point = (node.point).filter(|p| area.contains(*p) && !node.kind.is_text_input());
    Ok(Place {
        point: point.unwrap_or_else(|| area.center()),
        area,
        node: Some(node.clone()),
    })
}

/// The way of a slider's thumb, which lies across.
#[derive(Clone, Copy, Debug)]
pub(super) struct Track {
    pub thumb: Point,
    /// How far from the left of its way the thumb is, from 0 to 1.
    along: f64,
    /// How far the thumb goes in all.
    pub length: f64,
    /// Whether the slider's least is at the right, as where people read from
    /// there.
    reversed: bool,
}

impl Track {
    /// That of a slider that says how far it is in percent, or wants to be
    /// touched at its thumb.
    pub fn of(node: &Node, place: &Place) -> Option<Self> {
        /// The thumb's middle stops this far from the ends.
        const INSET: f64 = 17.5;
        /// What a value in whole percent and the thumb's place may differ by.
        const SAME: f64 = 0.03;
        let frame = node.frame.filter(|_| node.kind == Kind::Slider)?;
        let length = frame.width - 2.0 * INSET;
        if frame.height > frame.width || length <= 0.0 {
            return None;
        }
        let at = node.point.unwrap_or_else(|| frame.center());
        let shown = ((at.x - frame.x - INSET) / length).clamp(0.0, 1.0);
        let is_shown = |share: f64| (shown - share).abs() <= SAME;
        let (along, reversed) = match node.value.as_deref().and_then(percent) {
            None => (shown, false),
            Some(told) if is_shown(told) => (shown, false),
            Some(told) if is_shown(1.0 - told) => (shown, true),
            Some(told) => (told, false),
        };
        Some(Self {
            thumb: Point::new(frame.x + INSET + length * along, place.point.y),
            along,
            length,
            reversed,
        })
    }

    /// Where the thumb is once the slider is at `share`.
    pub fn at(&self, share: f64) -> Point {
        let along = match self.reversed {
            true => 1.0 - share,
            false => share,
        };
        Point::new(
            self.thumb.x + self.length * (along - self.along),
            self.thumb.y,
        )
    }
}

/// The share that `text` such as `40%` or `40,5 %` tells.
fn percent(text: &str) -> Option<f64> {
    let number = text.trim().strip_suffix('%')?.trim_end();
    let share = number.replace(',', ".").parse::<f64>().ok()? / 100.0;
    (0.0..=1.0).contains(&share).then_some(share)
}

/// The part of `node` that a finger reaches, or else what is over it, if
/// anything is.
fn touchable(node: &Node, tree: &UiTree) -> Result<Rect, Option<String>> {
    let area = node.visible.ok_or_else(|| node.behind.clone())?;
    let height = tree.screen.bounds().height;
    covers(node, tree)
        .try_fold(area, |area, by| uncovered(area, by, height).ok_or(by))
        .map_err(|by| {
            Some(match by.kind {
                Kind::Keyboard => "the keyboard".to_owned(),
                Kind::Alert => format!("an alert ({:?})", by.name()),
                _ => TAB_BAR.to_owned(),
            })
        })
}

/// Whether something is over `node`, so that a tap wouldn't reach it.
pub fn is_covered(node: &Node, tree: &UiTree) -> bool {
    matches!(touchable(node, tree), Err(Some(_)))
}

pub(super) fn fields_at(point: Point, tree: &UiTree) -> impl Iterator<Item = &Node> {
    let fields = (tree.nodes.iter()).filter(|n| n.kind.is_text_input() && !n.unplaced);
    fields.filter(move |n| n.visible.is_some_and(|area| area.contains(point)))
}

/// Whether `focused` has the keyboard because of a tap at `point` on the
/// screen `before`, rather than having kept it from earlier: the focus moves
/// some time after the tap, or not at all if no field is there.
pub(super) fn is_field_at(point: Point, focused: &Node, before: &UiTree) -> bool {
    let is_it = |n: &Node| n.element.number == focused.element.number;
    // Without a place, that the focus moved to it has to do.
    if focused.unplaced {
        return before.focused().is_none_or(|had| !is_it(had));
    }
    let mut there = fields_at(point, before);
    if before.focused().is_some_and(is_it) {
        // With another field there too, it isn't known which one was tapped.
        return there.next().is_some_and(is_it) && there.next().is_none();
    }
    // A field may move from under the finger as the keyboard comes.
    there.any(is_it) || focused.visible.is_some_and(|area| area.contains(point))
}

/// The part of a switch that takes touches. SwiftUI names the whole row as the
/// switch, with its label, and only the switch inside answers a finger.
fn knob<'a>(node: &Node, tree: &'a UiTree) -> Option<&'a Node> {
    if node.kind != Kind::Switch {
        return None;
    }
    let holds = |n: &&Node| {
        std::iter::successors(n.parent, |p| tree.nodes[*p].parent)
            .any(|p| tree.nodes[p].element == node.element)
    };
    tree.nodes
        .iter()
        .filter(|n| n.kind == Kind::Switch && n.is_on_screen())
        .find(holds)
}

/// The keyboard, alerts and tab bars that lie over `node`, which the tree
/// lists beside what they cover. Lists go on under a tab bar.
fn covers<'a>(node: &'a Node, tree: &'a UiTree) -> impl Iterator<Item = &'a Node> {
    let with_ancestors =
        move || std::iter::successors(Some(node), |n: &&Node| n.parent.map(|p| &tree.nodes[p]));
    // A sheet lies over the tab bar, whose own parts may be in a list.
    let scrolled = with_ancestors()
        .any(|n| matches!(n.kind, Kind::ScrollView | Kind::Table | Kind::Collection))
        && !with_ancestors().any(|n| n.kind == Kind::Sheet || is_tab_bar(n));
    tree.nodes.iter().filter(move |n| {
        (matches!(n.kind, Kind::Keyboard | Kind::Alert) || scrolled && is_tab_bar(n))
            && n.is_on_screen()
            && !with_ancestors().any(|outer| outer.element.number == n.element.number)
            && (n.kind == Kind::Alert || overlaps(node, n))
    })
}

pub(super) const TAB_BAR: &str = "the tab bar";

fn is_tab_bar(n: &Node) -> bool {
    n.class.contains("TabBar")
}

fn overlaps(a: &Node, b: &Node) -> bool {
    matches!((a.visible, b.visible), (Some(a), Some(b)) if a.intersection(&b).is_some())
}

/// The largest area in `bounds` with `point` in its middle.
fn around(point: Point, bounds: Rect) -> Rect {
    let reach = |at: f64, end: f64| at.min(end - at);
    let (dx, dy) = (reach(point.x, bounds.width), reach(point.y, bounds.height));
    Rect::new(point.x - dx, point.y - dy, dx * 2.0, dy * 2.0)
}

/// The part of `area` that `by` leaves on a screen of this height. A cover at
/// the top or the bottom takes everything up to that edge with it, since a
/// touch between the two is for the system. An alert covers all of it, since
/// nothing beside an alert takes touches.
fn uncovered(area: Rect, by: &Node, screen: f64) -> Option<Rect> {
    let cover = by.visible.filter(|_| by.kind != Kind::Alert)?;
    let (mut top, mut bottom) = (area.y, area.y + area.height);
    if cover.y + cover.height / 2.0 < screen / 2.0 {
        top = top.max(cover.y + cover.height);
    } else {
        bottom = bottom.min(cover.y);
    }
    let height = bottom - top;
    // Enough for a finger to land on.
    (height >= 8.0).then_some(Rect {
        y: top,
        height,
        ..area
    })
}
