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
    let covers = Covers::of(tree);
    let touched = knob(node, tree).unwrap_or(node);
    let area = covers.reach(touched).map_err(|blocked| {
        let target = Box::new(node.clone());
        match blocked {
            Blocked::Covered(Cover { name, hint, .. }) => ActError::Covered {
                target,
                by: name,
                hint,
            },
            Blocked::OffScreen => ActError::OffScreen(target),
        }
    })?;
    let middle = area.center();
    let point = match node.point.filter(|_| !node.kind.is_text_input()) {
        Some(point) if area.contains(point) => point,
        // At its height something may be over it.
        Some(point) if is_across(&area, point.x) => Point::new(point.x, middle.y),
        _ => middle,
    };
    Ok(Place {
        point,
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
        Self::at_height(node, place.point.y)
    }

    fn thumb_of(node: &Node) -> Option<f64> {
        Self::at_height(node, 0.0).map(|track| track.thumb.x)
    }

    fn at_height(node: &Node, y: f64) -> Option<Self> {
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
        let (along, reversed) = match node
            .value
            .as_deref()
            .and_then(chasm_device_protocol::percent)
        {
            None => (shown, false),
            Some(told) if is_shown(told) => (shown, false),
            Some(told) if is_shown(1.0 - told) => (shown, true),
            Some(told) => (told, false),
        };
        Some(Self {
            thumb: Point::new(frame.x + INSET + length * along, y),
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

/// Enough for a finger, or half of what is smaller.
const ENOUGH: f64 = 8.0;

/// Something that lies over a part of the screen.
#[derive(Clone, Debug)]
struct Cover {
    name: String,
    /// How to get out from under it.
    hint: &'static str,
    area: Rect,
}

/// A bar, which lies over what scrolls in the same layer and sheet.
struct Bar<'a> {
    node: &'a Node,
    sheet: Option<u32>,
    cover: Cover,
}

/// All that lies over other elements of a tree, which lists it beside them.
pub struct Covers<'a> {
    tree: &'a UiTree,
    alerts: Vec<(&'a Node, Cover)>,
    keyboard: Option<Keyboard<'a>>,
    bars: Vec<Bar<'a>>,
}

struct Keyboard<'a> {
    keys: &'a Node,
    window: &'a Node,
    /// With the bars above and below the keys.
    area: Rect,
}

const UP: &str = "scroll up a little";
const DOWN: &str = "scroll down a little";
/// As far as a bar may be from the edge of the screen that it is at, with
/// nothing between them that an app gets touches for.
const EDGE: f64 = 80.0;

impl<'a> Covers<'a> {
    pub fn of(tree: &'a UiTree) -> Self {
        let screen = tree.screen.bounds();
        let shown = || tree.nodes.iter().filter(|n| n.is_on_screen());
        let alerts = shown().filter(|n| n.kind == Kind::Alert).map(|alert| {
            // Nothing beside an alert takes touches.
            let cover = Cover {
                name: format!("an alert ({:?})", alert.name()),
                hint: "answer it first",
                area: screen,
            };
            (alert, cover)
        });
        let keyboard = tree.keyboard_window().and_then(|(window, area)| {
            Some(Keyboard {
                keys: shown().find(|n| n.kind == Kind::Keyboard)?,
                window: &tree.nodes[window],
                area,
            })
        });
        Self {
            tree,
            alerts: alerts.collect(),
            keyboard,
            bars: bars(tree),
        }
    }

    /// Whether something is over `node`, so that a tap wouldn't reach it.
    pub fn is_covered(&self, node: &Node) -> bool {
        matches!(self.reach(node), Err(Blocked::Covered(_)))
    }

    /// Those that may lie over `node`. Lists go on under bars.
    fn over(&self, node: &Node) -> Vec<Cover> {
        let tree = self.tree;
        let screen = tree.screen.bounds();
        let alerts = self.alerts.iter().filter(|(n, _)| !is_in(node, n, tree));
        let mut found: Vec<Cover> = alerts.map(|(_, cover)| cover.clone()).collect();
        if let Some(keyboard) = &self.keyboard
            && !is_in(node, keyboard.keys, tree)
        {
            // What is in a window of its own beside the keys is a part of it,
            // such as its bar and the button for dictation.
            let area = match is_in(node, keyboard.window, tree) {
                true if is_keyboards(keyboard.window) => None,
                true => keyboard.keys.visible,
                false => Some(keyboard.area),
            };
            found.extend(area.map(|area| Cover {
                name: "the keyboard".into(),
                hint: "scroll, or hide the keyboard",
                area: to_edges(area, &screen),
            }));
        }
        // The parts of a tab bar may be in a list of their own.
        if !above(node, tree).any(is_scroller) || above(node, tree).any(is_tab_bar) {
            return found;
        }
        let own_sheet = sheet(node, tree);
        let bars = (self.bars.iter())
            .filter(|b| b.node.layer == node.layer && b.sheet == own_sheet)
            .filter(|b| !is_in(node, b.node, tree));
        found.extend(bars.map(|b| b.cover.clone()));
        if own_sheet.is_none() {
            found.push(Cover {
                name: "the status bar".into(),
                hint: UP,
                area: Rect::new(0.0, 0.0, screen.width, status_bar(&screen)),
            });
        }
        found
    }

    /// The part of `node` that a finger reaches.
    fn reach(&self, node: &Node) -> Result<Rect, Blocked> {
        let area = node.visible.ok_or_else(|| match &node.behind {
            Some(name) => Blocked::Covered(Cover {
                name: name.clone(),
                hint: "close it first",
                area: self.tree.screen.bounds(),
            }),
            None => Blocked::OffScreen,
        })?;
        let whole = node.frame.unwrap_or(area);
        let is_enough = |r: &Rect| {
            *r == area
                || r.width >= ENOUGH.min(whole.width / 2.0)
                    && r.height >= ENOUGH.min(whole.height / 2.0)
        };
        let at = favoured(node).filter(|x| (area.x..=area.x + area.width).contains(x));
        // A slider can be touched beside its thumb, a row whose value alone
        // opens it can't.
        let is_useful = |r: &Rect| {
            is_enough(r) && (node.kind == Kind::Slider || at.is_none_or(|x| is_across(r, x)))
        };
        let mut free = vec![area];
        for cover in self.over(node) {
            free = (free.iter())
                .flat_map(|part| part.beside(&cover.area))
                .collect();
            if !free.iter().any(is_useful) {
                return Err(Blocked::Covered(cover));
            }
        }
        // It isn't certain that a control lies over what it overlaps, and not
        // under it, so what is in its area alone is still touched.
        for control in floating(node, self.tree) {
            let left: Vec<Rect> = free.iter().flat_map(|r| r.beside(&control)).collect();
            if left.iter().any(is_useful) {
                free = left;
            }
        }
        let rank = |r: &Rect| (at.is_some_and(|x| is_across(r, x)), r.area());
        let best = free.into_iter().filter(is_useful).max_by(|a, b| {
            let ((a, size), (b, other)) = (rank(a), rank(b));
            a.cmp(&b).then(size.total_cmp(&other))
        });
        best.ok_or(Blocked::OffScreen)
    }

    /// What is over `node` at `point`.
    pub(super) fn at(&self, point: Point, node: &Node) -> Option<(String, &'static str)> {
        let mut over = self.over(node).into_iter();
        let cover = over.find(|c| c.area.contains(point))?;
        let area = node.frame?;
        (area.intersection(&cover.area).is_some()).then_some((cover.name, cover.hint))
    }
}

/// Why nothing of an element can be touched.
#[derive(Debug)]
enum Blocked {
    OffScreen,
    Covered(Cover),
}

/// How far from the left of the screen `node` is best touched.
fn favoured(node: &Node) -> Option<f64> {
    match node.kind {
        Kind::Slider => Track::thumb_of(node),
        // In a text view it is at the first character, and would put the
        // cursor there.
        kind if kind.is_text_input() => None,
        _ => node.point.map(|p| p.x),
    }
}

fn is_across(area: &Rect, x: f64) -> bool {
    (area.x..=area.x + area.width).contains(&x)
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

fn bars(tree: &UiTree) -> Vec<Bar<'_>> {
    let screen = tree.screen.bounds();
    let mut found = Vec::new();
    for node in tree.nodes.iter() {
        let Some(area) = node.visible else { continue };
        let (name, areas) = match node.kind {
            _ if is_tab_bar(node) => ("the tab bar", vec![to_edges(area, &screen)]),
            Kind::NavigationBar => {
                // It is at the top of what it belongs to, wherever that is.
                let sheet = above(node, tree).find(|n| n.kind == Kind::Sheet);
                let top = sheet.and_then(|s| s.visible).map_or(0.0, |s| s.y);
                let area = to_top(title(node, area, tree), top);
                ("the title bar", vec![area])
            }
            // The items float, and what is between them can be touched.
            Kind::Toolbar if is_floating(node) => {
                let items = controls(tree).filter(|n| is_in(n, node, tree));
                let items = items.filter_map(|n| n.visible);
                ("the toolbar", items.map(|area| glass(&area)).collect())
            }
            Kind::Toolbar => ("the toolbar", vec![to_edges(area, &screen)]),
            _ => continue,
        };
        found.extend(areas.into_iter().map(|area| {
            let is_above =
                node.kind == Kind::NavigationBar || area.center().y < screen.height / 2.0;
            Bar {
                node,
                sheet: sheet(node, tree),
                cover: Cover {
                    name: name.to_owned(),
                    hint: if is_above { UP } else { DOWN },
                    area,
                },
            }
        }));
    }
    found
}

/// `area` with what is between it and the top or the bottom of the screen, if
/// it is at one of them. A touch there is for the system.
fn to_edges(area: Rect, screen: &Rect) -> Rect {
    let area = to_top(area, 0.0);
    match area.y + area.height >= screen.height - EDGE {
        true => Rect {
            height: screen.height - area.y,
            ..area
        },
        false => area,
    }
}

fn to_top(area: Rect, top: f64) -> Rect {
    match (0.0..=EDGE).contains(&(area.y - top)) {
        true => Rect::new(area.x, top, area.width, area.y + area.height - top),
        false => area,
    }
}

fn is_scroller(n: &Node) -> bool {
    matches!(
        n.kind,
        Kind::ScrollView | Kind::Table | Kind::Collection | Kind::WebView
    )
}

fn above<'a>(node: &'a Node, tree: &'a UiTree) -> impl Iterator<Item = &'a Node> {
    std::iter::successors(Some(node), |n| n.parent.map(|p| &tree.nodes[p]))
}

fn is_in(node: &Node, outer: &Node, tree: &UiTree) -> bool {
    above(node, tree).any(|n| n.element.number == outer.element.number)
}

fn sheet(node: &Node, tree: &UiTree) -> Option<u32> {
    let sheet = above(node, tree).find(|n| n.kind == Kind::Sheet);
    sheet.map(|s| s.element.number)
}

/// Where an item of a floating toolbar takes touches, which is more than its
/// own frame, whatever its kind and height.
fn glass(item: &Rect) -> Rect {
    const SIDE: f64 = 18.0;
    const HALF_HEIGHT: f64 = 39.0;
    let middle = item.center();
    let half_height = HALF_HEIGHT.max(item.height / 2.0);
    Rect::new(
        item.x - SIDE,
        middle.y - half_height,
        item.width + 2.0 * SIDE,
        2.0 * half_height,
    )
}

/// The part of a title bar that takes touches. One with a large title may keep
/// its height once that has scrolled away, and lets touches through there.
fn title(bar: &Node, area: Rect, tree: &UiTree) -> Rect {
    /// The height of the row of buttons at most.
    const ROW: f64 = 54.0;
    /// The height that a large title adds, and what is under it.
    const LARGE: f64 = 52.0;
    const MARGIN: f64 = 7.0;
    let end = area.y + area.height;
    let parts = (tree.nodes.iter())
        .filter(|n| n.kind != Kind::Other && !std::ptr::eq(*n, bar) && is_in(n, bar, tree));
    let shown = (parts.filter_map(|n| n.visible)).map(|v| v.y + v.height + MARGIN);
    let least = match area.height > LARGE + 40.0 {
        true => (end - LARGE).min(area.y + ROW),
        false => end,
    };
    let end = shown.fold(least, f64::max).min(end);
    Rect {
        height: end - area.y,
        ..area
    }
}

/// How far down the status bar takes touches, which the tree doesn't show.
fn status_bar(screen: &Rect) -> f64 {
    let (short, long) = (
        screen.width.min(screen.height),
        screen.width.max(screen.height),
    );
    match () {
        () if short > 500.0 => 32.0,
        // An iPhone on its side has none.
        () if screen.width > screen.height => 0.0,
        () if long > short * 2.0 => 54.0,
        () => 20.0,
    }
}

fn is_tab_bar(n: &Node) -> bool {
    n.class.contains("TabBar")
}

fn is_keyboards(window: &Node) -> bool {
    window.class.contains("Keyboard") || window.class.contains("TextEffects")
}

fn is_floating(n: &Node) -> bool {
    n.class.contains("Floating")
}

/// What takes touches by itself.
fn controls(tree: &UiTree) -> impl Iterator<Item = &Node> {
    tree.nodes.iter().filter(|n| {
        n.kind.is_text_input()
            || matches!(
                n.kind,
                Kind::Button
                    | Kind::Link
                    | Kind::Switch
                    | Kind::Slider
                    | Kind::Picker
                    | Kind::SegmentedControl
                    | Kind::Tab
            )
    })
}

/// The controls that seem to float over the list that `node` is in.
fn floating<'a>(node: &'a Node, tree: &'a UiTree) -> impl Iterator<Item = Rect> + 'a {
    let scrolls = above(node, tree).skip(1).any(is_scroller);
    let own_sheet = sheet(node, tree);
    (controls(tree))
        .filter(move |n| scrolls && n.layer == node.layer)
        .filter(move |n| !above(n, tree).any(is_scroller) && sheet(n, tree) == own_sheet)
        .filter(move |n| !is_in(node, n, tree))
        .filter_map(|n| n.visible)
}

/// The largest area in `bounds` with `point` in its middle.
fn around(point: Point, bounds: Rect) -> Rect {
    let reach = |at: f64, end: f64| at.min(end - at);
    let (dx, dy) = (reach(point.x, bounds.width), reach(point.y, bounds.height));
    Rect::new(point.x - dx, point.y - dy, dx * 2.0, dy * 2.0)
}
