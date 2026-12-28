//! A device's screen for a model to read: the elements that say or do
//! something, each once, with a short name to act on it by.
//!
//! A tree has several elements for what a person sees as one: a row with
//! its cell, its content view and three labels. [`Screen::brief`] keeps the
//! outermost that can be acted on and gives it the texts within.

use std::collections::{BTreeSet, HashMap, HashSet};

use chasm_device_protocol::{
    ElementRef, Node, Point, Rect, Screen as Lit, Selector, Target, Traits, UiTree, folded,
    is_invisible,
};
use chasm_protocol::{DeviceChanges, DeviceElement, DeviceMoved, DeviceScreen, DeviceUnseen};

/// How many elements a screen lists, unless all are asked for. More than a
/// person could see on one, as what is left out seems not to be there.
const LISTED: usize = 200;
/// How many of those that changed, and of those that were added.
const CHANGED: usize = 25;
/// What is gone is rarely of interest, as after a scroll.
const GONE: usize = 4;
/// Elements a text may mean.
const NEAR: usize = 8;
/// How much of a text is shown, in characters.
const TEXT: usize = 120;
/// How much where an element is looked at by itself.
const WHOLE_TEXT: usize = 2000;

/// How many of those that changed places.
const MOVED: usize = 8;

/// The state of what something is over. That comes and goes with the
/// keyboard, and isn't told as a change.
const COVERED: &str = "covered";

/// `text` from the device on one line, without what could disguise it or
/// steer a terminal, and at most `max` characters long.
pub(super) fn plain(text: &str, max: usize) -> String {
    let shown: String = seen(text).collect();
    let mut out = String::new();
    let mut left = max;
    for word in shown.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
            left = left.saturating_sub(1);
        }
        for c in word.chars() {
            if left == 0 {
                out.push('…');
                return out;
            }
            out.push(c);
            left -= 1;
        }
    }
    out
}

/// As [`plain`], but with every space, for what a field holds: they are part
/// of it. A long one is cut in the middle, as text is added at the end.
fn spaced(text: &str, max: usize) -> String {
    let text: Vec<char> = seen(text).collect();
    if text.len() <= max {
        return text.into_iter().collect();
    }
    let (start, end) = (&text[..max / 2], &text[text.len() - max.div_ceil(2)..]);
    start.iter().chain(&['…']).chain(end).collect()
}

/// The characters of `text` that can be seen or take up room, any space as a
/// plain one.
fn seen(text: &str) -> impl Iterator<Item = char> {
    let space = |c: char| c.is_control() || c.is_whitespace();
    (text.chars().filter(|c| !is_invisible(*c))).map(move |c| if space(c) { ' ' } else { c })
}

/// `NavigationBar` as `navigation bar`, and `UIView` as `ui view`.
fn words(name: &str) -> String {
    let name: Vec<char> = plain(name, 40).chars().collect();
    let mut out = String::new();
    for (i, c) in name.iter().enumerate() {
        let lower = |at: Option<&char>| at.is_some_and(|c| c.is_lowercase());
        let starts = lower(i.checked_sub(1).and_then(|i| name.get(i))) || lower(name.get(i + 1));
        if i > 0 && c.is_uppercase() && starts {
            out.push(' ');
        }
        out.extend(c.to_lowercase());
    }
    out
}

fn is_field(n: &Node) -> bool {
    n.traits.has(Traits::TEXT_FIELD) || matches!(n.kind.as_str(), "TextField" | "TextView")
}

fn scrolls(n: &Node) -> bool {
    n.traits.has(Traits::SCROLLS)
        || matches!(n.kind.as_str(), "ScrollView" | "Table" | "CollectionView")
}

/// Whether it is there to be tapped.
pub(super) fn acts(n: &Node) -> bool {
    n.traits.has(Traits::BUTTON)
        || is_field(n)
        || matches!(
            n.kind.as_str(),
            "Button"
                | "Cell"
                | "Link"
                | "Switch"
                | "Slider"
                | "Tab"
                | "Stepper"
                | "SegmentedControl"
        )
}

/// Whether it is the header or the footer of a list, which is a cell that
/// does nothing.
fn is_header(n: &Node) -> bool {
    n.element.class.contains("HeaderFooter")
}

/// The alert that iOS itself shows over everything, by its index.
pub(super) fn system_asks(tree: &UiTree) -> Option<usize> {
    (tree.app.as_deref() == Some("com.apple.springboard"))
        .then(|| tree.nodes.iter().position(|n| n.kind == "Alert"))?
}

/// Whether an app has anything on the screen yet. One that starts has a bare
/// window at first.
pub(super) fn shows_something(tree: &UiTree) -> bool {
    let names = |n: &Node| {
        !matches!(n.kind.as_str(), "" | "Application" | "Window")
            || n.kind.is_empty()
                && (!label(n).is_empty()
                    || n.traits.has(Traits::BUTTON)
                    || n.traits.has(Traits::TEXT_FIELD))
    };
    tree.nodes.iter().any(names)
}

fn is_keyboard(n: &Node) -> bool {
    matches!(n.kind.as_str(), "Keyboard" | "Key")
        || (n.kind.is_empty() && n.element.class == "Keyboard")
}

fn kind(n: &Node) -> String {
    let name = match n.kind.as_str() {
        _ if n.is_secure() => "secure field",
        "Text" => "",
        "TextField" => "field",
        "TextView" => "text area",
        "Cell" => "row",
        "Table" | "Collection" | "CollectionView" => "list",
        "ScrollView" => "scroll area",
        "" if n.traits.has(Traits::BUTTON) => "button",
        "" if n.traits.has(Traits::TEXT_FIELD) => "field",
        "" if n.traits.has(Traits::BUSY) => "spinner",
        "" if n.traits.has(Traits::SCROLLS) => "scroll area",
        "" => "",
        other => return words(other),
    };
    name.to_owned()
}

fn label(n: &Node) -> &str {
    n.element.label.as_deref().unwrap_or_default().trim()
}

fn state(n: &Node) -> Vec<String> {
    let named = [
        (Traits::DISABLED, "disabled"),
        (Traits::SELECTED, "selected"),
        (Traits::FOCUSED, "focused"),
        (Traits::BUSY, "busy"),
        (Traits::COVERED, COVERED),
        (Traits::UNPLACED, DeviceElement::UNPLACED),
    ];
    let mut state: Vec<String> = (named.iter())
        .filter(|(bit, _)| n.traits.has(*bit))
        .map(|(_, name)| (*name).to_owned())
        .collect();
    if kind(n) == "spinner" {
        state.retain(|s| s != "busy");
    }
    if n.is_secure() {
        let filled = n.value.as_ref().is_some_and(|v| !v.is_empty());
        state.push(if filled { "filled" } else { "empty" }.to_owned());
    }
    state
}

/// What it is named in commands, such as `e12`.
fn name(n: &Node) -> String {
    format!("e{}", n.element.id)
}

fn element(n: &Node, depth: u32, text: String, max: usize) -> DeviceElement {
    let shown = |t: &Option<String>| {
        t.as_deref()
            .map(|t| plain(t, max))
            .filter(|t| !t.is_empty())
    };
    let held = spaced(n.value.as_deref().unwrap_or_default(), max);
    let empty = held.is_empty();
    let value = match is_field(n) {
        _ if n.is_secure() => None,
        // An empty one is told from one that couldn't be read.
        true => Some(held),
        false => shown(&n.value).filter(|v| *v != text),
    };
    DeviceElement {
        id: name(n),
        kind: kind(n),
        text,
        placeholder: shown(&n.placeholder).filter(|_| empty),
        value,
        identifier: shown(&n.element.identifier),
        state: state(n),
        row: None,
        depth,
        frame: [n.frame.x, n.frame.y, n.frame.width, n.frame.height].map(|v| v.round() as i32),
        source: None,
    }
}

/// Whether to tell of what is in another place among its like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Moves<'a> {
    /// Something scrolled, past what stays where it is.
    Untold,
    /// What was dragged and all that holds it, if something was.
    Told(&'a [u64]),
}

/// What is on a screen.
#[derive(Clone, Debug, Default)]
pub(super) struct Screen {
    pub app: Option<String>,
    pub size: [i32; 2],
    pub keyboard: bool,
    pub elements: Vec<DeviceElement>,
    pub unseen: Vec<DeviceUnseen>,
    detailed: bool,
    /// Headers of lists, which stay in sight as their rows scroll by.
    headers: HashSet<String>,
    /// All that the fields hold whose text is cut where they are listed, by
    /// their names.
    held: HashMap<String, String>,
}

struct Walk<'a> {
    nodes: &'a [Node],
    children: Vec<Vec<usize>>,
    max: usize,
    out: Vec<DeviceElement>,
}

/// The size of the screen as the interface is turned, in points.
pub(super) fn size(lit: Option<&Lit>) -> [i32; 2] {
    use chasm_device_protocol::Orientation::*;
    let Some(lit) = lit else { return [0, 0] };
    let [w, h] = [lit.width, lit.height].map(|v| v.round() as i32);
    match lit.orientation {
        Portrait | PortraitUpsideDown => [w, h],
        LandscapeLeft | LandscapeRight => [h, w],
    }
}

/// What element `i` is in, from the inside out. As in [`children`], a
/// parent that doesn't come before its child counts as none.
fn above(nodes: &[Node], i: usize) -> impl Iterator<Item = usize> {
    let up = |i: &usize| nodes[*i].parent.map(|p| p as usize).filter(|p| p < i);
    std::iter::successors(up(&i), up)
}

/// The children of each element. A parent that doesn't come before its
/// child, which no shim sends, counts as none.
fn children(nodes: &[Node]) -> (Vec<Vec<usize>>, Vec<usize>) {
    let mut children = vec![Vec::new(); nodes.len()];
    let mut roots = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        match n.parent.map(|p| p as usize).filter(|p| *p < i) {
            Some(p) => children[p].push(i),
            None => roots.push(i),
        }
    }
    (children, roots)
}

impl Screen {
    /// The elements worth a model's attention.
    pub fn brief(tree: &UiTree, size: [i32; 2]) -> Self {
        let (children, roots) = children(&tree.nodes);
        let mut walk = Walk {
            nodes: &tree.nodes,
            children,
            max: TEXT,
            out: Vec::new(),
        };
        // What the system asks is over everything, and only it can be reached.
        let asked = system_asks(tree);
        for root in asked.map_or(roots, |alert| vec![alert]) {
            walk.brief(root, 0, "");
        }
        name_rows(&mut walk.out);
        name_columns(&mut walk.out);
        // Its texts may be out of view, which isn't the app's fault.
        for row in walk.out.iter_mut().filter(|e| e.kind == "row") {
            let [_, y, _, h] = row.frame;
            if y < 0 || y + h > size[1] {
                row.state.push("cut-off".into());
            }
        }
        // Of a row all but out of view only an edge is left, without words.
        let mut from = 0;
        while let Some(at) = (from..walk.out.len()).find(|i| is_edge(&walk.out[*i])) {
            let holds = walk
                .out
                .get(at + 1)
                .is_some_and(|e| e.depth > walk.out[at].depth);
            from = if holds { at + 1 } else { at };
            if !holds {
                walk.out.remove(at);
            }
        }
        Self::with(tree, size, walk.out, false)
    }

    /// Every element, or those of `of`, an index in the tree, with their
    /// places and identifiers.
    pub fn whole(tree: &UiTree, size: [i32; 2], of: Option<usize>) -> Self {
        let (children, roots) = children(&tree.nodes);
        let mut walk = Walk {
            nodes: &tree.nodes,
            children,
            max: if of.is_some() { WHOLE_TEXT } else { TEXT },
            out: Vec::new(),
        };
        for root in of.map_or(roots, |of| vec![of]) {
            walk.whole(root, 0);
        }
        Self::with(tree, size, walk.out, true)
    }

    fn with(tree: &UiTree, size: [i32; 2], elements: Vec<DeviceElement>, detailed: bool) -> Self {
        Self {
            app: tree.app.as_deref().map(|a| plain(a, TEXT)),
            size,
            keyboard: tree.nodes.iter().any(is_keyboard),
            elements,
            unseen: (tree.unseen.iter())
                .map(|u| DeviceUnseen {
                    frame: [u.frame.x, u.frame.y, u.frame.width, u.frame.height]
                        .map(|v| v.round() as i32),
                    why: plain(&u.why, TEXT),
                })
                .collect(),
            detailed,
            headers: (tree.nodes.iter())
                .filter(|n| is_header(n))
                .map(name)
                .collect(),
            held: (tree.nodes.iter())
                .filter(|n| is_field(n) && !n.is_secure())
                .filter_map(|n| Some((name(n), n.value.clone()?)))
                .filter(|(_, held)| held.chars().count() > TEXT)
                .collect(),
        }
    }

    /// Where in the list `n` is.
    fn listed(&self, n: &Node) -> Option<usize> {
        let name = name(n);
        self.elements.iter().position(|e| e.id == name)
    }

    pub fn is_busy(&self) -> bool {
        (self.elements.iter()).any(|e| e.kind == "spinner" || e.state.iter().any(|s| s == "busy"))
    }

    /// To be shown, cut to a length that is read at a glance.
    pub fn show(&self) -> DeviceScreen {
        let listed = if self.detailed {
            self.elements.len()
        } else {
            LISTED
        };
        DeviceScreen {
            app: self.app.clone(),
            size: self.size,
            keyboard: self.keyboard,
            elements: self.elements.iter().take(listed).cloned().collect(),
            more: self.elements.len().saturating_sub(listed) as u32,
            unseen: self.unseen.clone(),
            detailed: self.detailed,
        }
    }

    /// Whether `a` of this screen says and is what `b` of the one before did.
    fn is_same(&self, before: &Screen, a: &DeviceElement, b: &DeviceElement) -> bool {
        let state = |e: &DeviceElement| {
            let state = e.state.iter().filter(|s| *s != COVERED);
            state.cloned().collect::<Vec<_>>()
        };
        (&a.kind, &a.text, &a.value, &a.placeholder, state(a))
            == (&b.kind, &b.text, &b.value, &b.placeholder, state(b))
            && self.held.get(&a.id) == before.held.get(&b.id)
    }

    /// The elements that changed places among their like since `before`, as
    /// a row does that is put elsewhere, each with what it comes after now.
    /// What only scrolled along didn't. `dragged` are what was dragged and
    /// all that holds it: of two that could have passed each other it is that
    /// one, and it moved as well if its like stayed where they were.
    pub fn moved(&self, before: &Screen, dragged: &[u64]) -> Vec<DeviceMoved> {
        let groups = self.alike(before);
        let mut moved: Vec<DeviceMoved> = groups
            .iter()
            .flat_map(|alike| out_of_order(alike, dragged))
            .collect();
        let carried = groups.iter().find_map(|alike| {
            let one = alike.pairs.iter().find(|p| is_one_of(p.now, dragged))?;
            let others = alike.pairs.iter().filter(|p| p.now.id != one.now.id);
            let mut others: Vec<Pair> = others.copied().collect();
            if others.is_empty() {
                others = self.beside(before, one.now);
            }
            let by = one.way();
            let far = |by: i32, size: i32| by.abs() > size / 2;
            let left = far(by[0], one.now.frame[2]) || far(by[1], one.now.frame[3]);
            // Else all of it scrolled.
            let stayed = |p: &Pair| (0..2).any(|n| (p.way()[n] - by[n]).abs() > SLACK);
            (left && others.iter().any(stayed)).then(|| DeviceMoved {
                element: one.now.clone(),
                after: alike.before(one.now, false),
            })
        });
        if let Some(carried) = carried
            && moved.is_empty()
        {
            moved.push(carried);
        }
        moved
    }

    /// Whether `said` in `tree`, which this is of, was put elsewhere since
    /// `before`: it is, or is in, what was `dragged` or changed places with
    /// another.
    pub fn has_moved(&self, before: &Screen, said: &Said, dragged: &[u64], tree: &UiTree) -> bool {
        let itself = said.within(tree);
        let has = |moved: Vec<DeviceMoved>| moved.iter().any(|m| is_one_of(&m.element, &itself));
        let passed = |alike: &Alike| out_of_order(alike, &itself);
        has(self.moved(before, dragged))
            || has(self.alike(before).iter().flat_map(passed).collect())
    }

    /// What people act on that is on both screens, with its like. What is in
    /// another of them goes where that goes.
    fn alike<'a>(&'a self, before: &'a Screen) -> Vec<Alike<'a>> {
        let mut alike: Vec<Alike> = Vec::new();
        let mut within: Option<u32> = None;
        for now in &self.elements {
            within = within.filter(|depth| now.depth > *depth);
            let acting = ACTING.contains(&now.kind.as_str());
            // A row without a name has what it holds told.
            let unnamed = now.text.is_empty();
            if within.is_some() || !acting || unnamed {
                continue;
            }
            if self.headers.contains(&now.id) || now.is_unplaced() {
                continue;
            }
            within = Some(now.depth);
            let key = (now.kind.as_str(), now.depth);
            let at = alike.iter().position(|a| a.key == key);
            let at = at.unwrap_or_else(|| {
                alike.push(Alike {
                    key,
                    now: Vec::new(),
                    pairs: Vec::new(),
                });
                alike.len() - 1
            });
            alike[at].now.push(Pair { was: now, now });
            let was = before.elements.iter().find(|b| b.id == now.id);
            if let Some(was) = was.filter(|b| !b.is_unplaced() && b.kind == now.kind) {
                alike[at].pairs.push(Pair { was, now });
            }
        }
        alike
    }

    /// What is on both screens beside `one`, of any kind.
    fn beside<'a>(&'a self, before: &'a Screen, one: &DeviceElement) -> Vec<Pair<'a>> {
        let beside = |e: &&DeviceElement| e.depth == one.depth && e.id != one.id;
        let placed = |e: &&DeviceElement| !e.is_unplaced();
        let here = self.elements.iter().filter(beside).filter(placed);
        here.filter_map(|now| {
            let was = before.elements.iter().find(|b| b.id == now.id);
            was.filter(placed).map(|was| Pair { was, now })
        })
        .collect()
    }

    /// How it differs from `before`; `None` if it is mostly another.
    pub fn since(&self, before: &Screen, moves: Moves<'_>) -> Option<DeviceChanges> {
        if self.app != before.app || self.size != before.size {
            return None;
        }
        let same = |a: &DeviceElement, b: &DeviceElement| self.is_same(before, a, b);
        let mut changes = DeviceChanges::default();
        for e in &self.elements {
            match before.elements.iter().find(|b| b.id == e.id) {
                None => changes.added.push(e.clone()),
                Some(b) if !same(e, b) => changes.changed.push(e.clone()),
                Some(_) => {}
            }
        }
        if changes.added.len() * 10 >= self.elements.len() * 6 && !changes.added.is_empty() {
            return None;
        }
        let now: HashSet<&str> = self.elements.iter().map(|e| e.id.as_str()).collect();
        let gone = (before.elements.iter()).filter(|b| !now.contains(b.id.as_str()));
        // One made anew that is the same to a reader is only listed under
        // its new name.
        changes.gone = gone
            .filter(|b| !changes.added.iter().any(|a| same(a, b)))
            .cloned()
            .collect();
        let mut cut = |list: &mut Vec<DeviceElement>, keep: usize| {
            changes.more += list.len().saturating_sub(keep) as u32;
            list.truncate(keep);
        };
        cut(&mut changes.changed, CHANGED);
        cut(&mut changes.added, CHANGED);
        if changes.gone.len() > GONE {
            changes.more_gone = (changes.gone.len() - GONE / 2) as u32;
            changes.gone.truncate(GONE / 2);
        }
        if let Moves::Told(dragged) = moves {
            changes.moved = self.moved(before, dragged);
            changes.more += changes.moved.len().saturating_sub(MOVED) as u32;
            changes.moved.truncate(MOVED);
        }
        changes.keyboard = (self.keyboard != before.keyboard).then_some(self.keyboard);
        Some(changes)
    }
}

/// What people put elsewhere or act on, by [`kind`].
const ACTING: [&str; 6] = ["row", "button", "link", "tab", "image", "switch"];

/// How far apart two are that stand at the same place but for rounding.
const SLACK: i32 = 2;

/// An element then and now.
#[derive(Clone, Copy)]
struct Pair<'a> {
    was: &'a DeviceElement,
    now: &'a DeviceElement,
}

impl Pair<'_> {
    /// How far it went to the right and down.
    fn way(&self) -> [i32; 2] {
        std::array::from_fn(|n| self.now.frame[n] - self.was.frame[n])
    }
}

/// Elements of one kind that are equally deep.
struct Alike<'a> {
    key: (&'a str, u32),
    /// All that are there now, each as what it was too.
    now: Vec<Pair<'a>>,
    /// Those that were there before.
    pairs: Vec<Pair<'a>>,
}

impl Alike<'_> {
    /// The text of the one that comes before `one`, in its column if they
    /// are read `down`.
    fn before(&self, one: &DeviceElement, down: bool) -> Option<String> {
        let all = reading(&self.now, |pair| pair.now.frame, down);
        let at = all.iter().position(|pair| pair.now.id == one.id)?;
        let before = all[at.checked_sub(1)?].now;
        let beside = (before.frame[0] - one.frame[0]).abs() <= one.frame[2] / 2;
        (!down || beside).then(|| before.text.clone())
    }
}

fn is_one_of(e: &DeviceElement, ids: &[u64]) -> bool {
    reference(&e.id).is_some_and(|id| ids.contains(&id))
}

/// `all` as people read them: line by line, or `down` one column after the
/// other.
fn reading<'a>(all: &[Pair<'a>], at: impl Fn(&Pair) -> [i32; 4], down: bool) -> Vec<Pair<'a>> {
    let mut all = all.to_vec();
    // Along which they are in one line or column, and along which in order.
    let ways = |pair: &Pair| {
        let [x, y, w, h] = at(pair);
        match down {
            true => (x, w, y),
            false => (y, h, x),
        }
    };
    all.sort_by_key(|pair| ways(pair).0);
    let mut sorted = Vec::new();
    while let Some(first) = all.first() {
        let (from, size, _) = ways(first);
        // What begins in the first half of one is beside it.
        let beside = all.partition_point(|pair| ways(pair).0 <= from + size / 2);
        let mut line: Vec<_> = all.drain(..beside).collect();
        line.sort_by_key(|pair| ways(pair).2);
        sorted.extend(line);
    }
    sorted
}

/// Those of `all` that come elsewhere among the others than they did: as few
/// as explain it, whether they are lines of a list or cards in columns.
fn out_of_order(alike: &Alike, dragged: &[u64]) -> Vec<DeviceMoved> {
    let all = &alike.pairs[..];
    if all.len() < 2 {
        return Vec::new();
    }
    let moved = |down: bool| {
        let then = reading(all, |pair| pair.was.frame, down);
        let now = reading(all, |pair| pair.now.frame, down);
        let rank = |pair: &Pair| then.iter().position(|p| p.now.id == pair.now.id);
        let ranks: Vec<_> = now.iter().filter_map(rank).collect();
        let is_dragged = |i: &usize| is_one_of(now[*i].now, dragged);
        let alone = (0..now.len()).find(is_dragged).filter(|out| {
            let rest = ranks.iter().enumerate().filter(|(i, _)| i != out);
            rest.map(|(_, rank)| rank).is_sorted() && !ranks.is_sorted()
        });
        let mut out = match alone {
            Some(one) => vec![one],
            None => besides_longest_run(&ranks),
        };
        if down {
            // One can be the last of a column and the first of the next.
            let column = |i: &usize| {
                let Pair { was, now } = now[*i];
                (now.frame[0] - was.frame[0]).abs() > now.frame[2] / 2
            };
            let others = (0..now.len()).filter(|i| !out.contains(i) && column(i));
            let others: Vec<_> = others.collect();
            // All of them went along where it scrolled.
            if others.len() + out.len() < now.len() {
                out.extend(others);
            }
        }
        (out.into_iter())
            .map(|i| DeviceMoved {
                element: now[i].now.clone(),
                after: alike.before(now[i].now, down),
            })
            .collect::<Vec<_>>()
    };
    let (lines, columns) = (moved(false), moved(true));
    // A card that only changed its column may still be read in order.
    match (lines.len(), columns.len()) {
        (0, 1) => columns,
        // Those in one column closed up, past cards of the next.
        (_, 0) => columns,
        (n, m) if m > 0 && m <= n => columns,
        _ => lines,
    }
}

/// The places in `ranks` that aren't part of its longest rising run.
fn besides_longest_run(ranks: &[usize]) -> Vec<usize> {
    // How long the longest run is that ends at each, and what is before it.
    let mut ends: Vec<(usize, Option<usize>)> = Vec::new();
    for (i, rank) in ranks.iter().enumerate() {
        let before = (0..i)
            .filter(|j| ranks[*j] < *rank)
            .max_by_key(|j| ends[*j].0);
        ends.push((before.map_or(1, |j| ends[j].0 + 1), before));
    }
    let mut at = (0..ranks.len()).max_by_key(|i| ends[*i].0);
    let mut run = HashSet::new();
    while let Some(i) = at {
        run.insert(i);
        at = ends[i].1;
    }
    (0..ranks.len()).filter(|i| !run.contains(i)).collect()
}

/// Has each of the things that stand side by side in columns, each under a
/// title of its own, say which column it is in.
fn name_columns(elements: &mut [DeviceElement]) {
    /// The most that is between a title and what is below it.
    const GAP: i32 = 40;
    let near = |a: i32, b: i32| (a - b).abs() <= SLACK;
    // Those of one kind, depth and width, by the first of them.
    let mut kinds: Vec<Vec<usize>> = Vec::new();
    for (i, e) in elements.iter().enumerate() {
        if ACTING.contains(&e.kind.as_str()) && e.kind != "tab" && !e.is_unplaced() {
            let of = kinds.iter_mut().find(|alike| {
                let first = &elements[alike[0]];
                (&first.kind, first.depth) == (&e.kind, e.depth) && near(first.frame[2], e.frame[2])
            });
            match of {
                Some(alike) => alike.push(i),
                None => kinds.push(vec![i]),
            }
        }
    }
    let mut named = Vec::new();
    for alike in kinds {
        let mut columns: Vec<(i32, Vec<usize>)> = Vec::new();
        for i in alike {
            let left = elements[i].frame[0];
            match columns.iter_mut().find(|(x, _)| near(*x, left)) {
                Some((_, column)) => column.push(i),
                None => columns.push((left, vec![i])),
            }
        }
        let mut titles = HashMap::new();
        for (x, column) in &columns {
            let Some(top) = column.iter().map(|i| elements[*i].frame[1]).min() else {
                continue;
            };
            let width = elements[column[0]].frame[2];
            let title = (elements.iter())
                .filter(|e| e.kind.is_empty() && !e.text.is_empty())
                .filter(|e| {
                    let [ex, y, w, h] = e.frame;
                    (0..=GAP).contains(&(top - y - h)) && ex >= x - 8 && ex + w <= x + width + 8
                })
                .max_by_key(|e| e.frame[2]);
            if let Some(title) = title {
                titles.insert(*x, title.text.clone());
            }
        }
        let distinct: HashSet<&String> = titles.values().collect();
        if columns.len() < 2 || distinct.len() < columns.len() {
            continue;
        }
        for (x, column) in columns {
            named.extend(column.into_iter().map(|i| (i, titles[&x].clone())));
        }
    }
    for (i, title) in named {
        elements[i].row.get_or_insert(title);
    }
}

fn is_edge(e: &DeviceElement) -> bool {
    let cut = e.state.iter().any(|s| s == "cut-off");
    cut && e.text.is_empty() && e.identifier.is_none()
}

/// Has each element that others are the same as say which row it is in.
fn name_rows(elements: &mut [DeviceElement]) {
    let mut times: HashMap<(String, String), u32> = HashMap::new();
    let key = |e: &DeviceElement| (e.kind.clone(), e.text.clone());
    for e in elements.iter().filter(|e| e.kind != "row") {
        *times.entry(key(e)).or_default() += 1;
    }
    let mut row: Option<(u32, String)> = None;
    for e in elements {
        if row.as_ref().is_some_and(|(depth, _)| e.depth <= *depth) {
            row = None;
        }
        if e.kind == "row" {
            row = Some((e.depth, e.text.clone()));
        } else if !e.kind.is_empty() && times.get(&key(e)).is_some_and(|n| *n > 1) {
            e.row = row.as_ref().map(|r| r.1.clone()).filter(|r| !r.is_empty());
        }
    }
}

impl Walk<'_> {
    fn whole(&mut self, i: usize, depth: u32) {
        let n = &self.nodes[i];
        if n.kind == "Key" {
            return;
        }
        let mut e = element(n, depth, plain(label(n), self.max), self.max);
        if e.kind.is_empty() && e.text.is_empty() {
            e.kind = words(n.element.class.rsplit('.').next().unwrap_or_default());
        }
        self.out.push(e);
        for c in self.children[i].clone() {
            self.whole(c, depth + 1);
        }
    }

    fn in_same_kind(&self, i: usize) -> bool {
        let outer = above(self.nodes, i).find(|i| acts(&self.nodes[*i]));
        outer.is_some_and(|o| kind(&self.nodes[o]) == kind(&self.nodes[i]))
    }

    fn in_alert(&self, i: usize) -> bool {
        let mut around = std::iter::once(i).chain(above(self.nodes, i));
        around.any(|i| self.nodes[i].kind == "Alert")
    }

    /// `said` is the folded text of the element this is within.
    fn brief(&mut self, i: usize, depth: u32, said: &str) {
        let n = &self.nodes[i];
        let own = label(n);
        // The arrow at the end of a row says nothing that the row doesn't.
        let arrow = own == "chevron" && n.traits.has(Traits::DISABLED);
        if is_keyboard(n) || arrow || is_symbol(self.nodes, n) {
            return;
        }
        // Of how the system builds an alert.
        let part = n.kind == "ScrollView" && own.is_empty() && self.in_alert(i);
        // SwiftUI has a menu's button in a button of the same name.
        let nested = acts(n) && self.in_same_kind(i);
        let mut push = |text: String| {
            let said = folded(&text);
            self.out.push(element(n, depth, text, TEXT));
            said
        };
        if is_field(n) {
            push(plain(own, TEXT));
            return;
        }
        let (said, depth) = if acts(n) {
            let mut texts = Vec::new();
            if !own.is_empty() {
                texts.push(own.to_owned());
            }
            texts_within(self.nodes, &self.children, i, &mut texts);
            let text = plain(&texts.join(", "), TEXT);
            match nested && !text.is_empty() && folded(&text) == said {
                true => (said.to_owned(), depth),
                false => (push(text), depth + 1),
            }
        } else if part {
            (said.to_owned(), depth)
        } else if scrolls(n) || matches!(n.kind.as_str(), "Alert" | "Sheet" | "Dialog") {
            push(plain(own, TEXT));
            (said.to_owned(), depth + 1)
        } else if n.traits.has(Traits::BUSY) {
            push(plain(own, TEXT));
            return;
        } else if self.children[i].is_empty() {
            let shown = [Some(own), n.value.as_deref()]
                .into_iter()
                .flatten()
                .any(|t| !t.is_empty() && (said.is_empty() || !said.contains(&folded(t))));
            // One without words is still something to tap or look for.
            let named = said.is_empty() && n.kind != "Text" && n.element.identifier.is_some();
            if shown || named {
                push(plain(own, TEXT));
            }
            return;
        } else {
            // A container that says what nothing in it does.
            let mut inner = Vec::new();
            texts_within(self.nodes, &self.children, i, &mut inner);
            let inner = folded(&inner.join(" "));
            let bar = matches!(n.kind.as_str(), "Window" | "Application" | "NavigationBar");
            if !own.is_empty() && !bar && !inner.contains(&folded(own)) {
                push(plain(own, TEXT));
            }
            (said.to_owned(), depth)
        };
        for c in self.children[i].clone() {
            self.brief(c, depth, &said);
        }
    }
}

/// Whether it is the picture in a tab that has a name. iOS calls it by what the
/// symbol shows, such as "Gear shape, filled", which nobody reads there.
fn is_symbol(nodes: &[Node], n: &Node) -> bool {
    let tab = n.parent.and_then(|p| nodes.get(p as usize));
    n.kind == "Image" && tab.is_some_and(|tab| tab.kind == "Tab" && !label(tab).is_empty())
}

/// Adds the texts within element `i` that aren't of something to act on by
/// itself, each once.
fn texts_within(nodes: &[Node], children: &[Vec<usize>], i: usize, texts: &mut Vec<String>) {
    for &c in &children[i] {
        let n = &nodes[c];
        if acts(n) || is_keyboard(n) || is_symbol(nodes, n) {
            continue;
        }
        for text in [
            Some(label(n)),
            n.value.as_deref().filter(|_| !n.is_secure()),
        ]
        .into_iter()
        .flatten()
        {
            let new = folded(text);
            if !new.is_empty() && !texts.iter().any(|t| folded(t).contains(&new)) {
                texts.push(text.to_owned());
            }
        }
        texts_within(nodes, children, c, texts);
    }
}

/// Something that says a text that was looked for.
#[derive(Clone, Debug)]
pub(super) struct Said {
    element: ElementRef,
    /// All that it says, so that one that says something else now is told
    /// from what it was.
    texts: [Option<String>; 3],
    pub covered: bool,
    /// Only by its identifier, which nobody sees.
    pub hidden: bool,
    pub frame: Rect,
}

impl Said {
    /// The IDs of it and of all that holds it in `tree`.
    fn within(&self, tree: &UiTree) -> Vec<u64> {
        held_by(tree, self.element.id)
    }
}

/// The IDs of element `id` of `tree` and of all that holds it.
pub(super) fn held_by(tree: &UiTree, id: u64) -> Vec<u64> {
    let nodes = &tree.nodes;
    let Some(at) = nodes.iter().position(|n| n.element.id == id) else {
        return vec![id];
    };
    (std::iter::once(at).chain(above(nodes, at)))
        .map(|i| nodes[i].element.id)
        .collect()
}

impl PartialEq for Said {
    /// Whether it is the same that says the same, wherever it is.
    fn eq(&self, other: &Self) -> bool {
        self.element == other.element && self.texts == other.texts
    }
}

/// Whether the line of `e` shows `text`, which is folded.
fn shows(e: &DeviceElement, text: &str) -> bool {
    let shown = [Some(&e.text), e.value.as_ref(), e.placeholder.as_ref()];
    let mut shown = shown.into_iter().flatten();
    !text.is_empty() && shown.any(|t| folded(t).contains(text))
}

/// Whether `said`, which is in `there`, only came or changed within what the
/// same app shows in both trees: an element at its place, or a list. A new
/// screen, a sheet or an alert is in the tree while it still slides in, and
/// takes no touches until it is there.
pub(super) fn in_place(other: &UiTree, there: &UiTree, said: &Said) -> bool {
    let stays = |n: &Node| {
        let same = |o: &&Node| o.element.id == n.element.id && o.element.class == n.element.class;
        let covered = |n: &Node| n.traits.has(Traits::COVERED);
        !covered(n)
            && !n.traits.has(Traits::UNPLACED)
            && (other.nodes.iter().find(same)).is_some_and(|o| o.frame == n.frame && !covered(o))
    };
    let is_list = |n: &Node| {
        let kinds = ["Table", "Collection", "CollectionView"];
        kinds.contains(&n.kind.as_str()) || n.traits.has(Traits::SCROLLS)
    };
    let mut at = (there.nodes.iter()).position(|n| n.element.id == said.element.id);
    let within = std::iter::from_fn(|| {
        let node = there.nodes.get(at?)?;
        at = node.parent.map(|p| p as usize);
        Some(node)
    });
    let mut within = within.enumerate();
    other.app == there.app
        && !said.covered
        && within.any(|(n, node)| (n == 0 || is_list(node)) && stays(node))
}

/// All that says `text` or has it as a part, in any case: the elements of
/// `tree` by themselves, and the lines of `screen` for what only they show,
/// such as the texts of several elements together or an empty field's hint.
/// Those that only have it as their identifier count if nothing else says
/// it.
pub(super) fn saying(tree: &UiTree, screen: &Screen, text: &str) -> Vec<Said> {
    let (says, text) = (Selector::text(text), folded(text));
    let nodes = tree.nodes.iter().filter(|n| says.matches(n));
    let mut said: Vec<Said> = nodes
        .map(|n| Said {
            element: n.element.clone(),
            texts: [n.value.clone(), None, None],
            covered: n.traits.has(Traits::COVERED),
            hidden: !reads(n, &text),
            frame: n.frame,
        })
        .collect();
    // A line that changed says nothing anew if the part that matters stayed.
    let (parts, _) = children(&tree.nodes);
    let holds = |id: u64| {
        let at = tree.nodes.iter().position(|n| n.element.id == id);
        let mut left: Vec<usize> = at.into_iter().collect();
        while let Some(i) = left.pop() {
            if says.matches(&tree.nodes[i]) && reads(&tree.nodes[i], &text) {
                return true;
            }
            left.extend(&parts[i]);
        }
        false
    };
    for e in screen.elements.iter().filter(|e| shows(e, &text)) {
        let id = reference(&e.id).unwrap_or_default();
        if holds(id) {
            continue;
        }
        let [x, y, width, height] = e.frame.map(|v| v as f32);
        said.push(Said {
            element: ElementRef {
                id,
                ..ElementRef::default()
            },
            texts: [Some(e.text.clone()), e.value.clone(), e.placeholder.clone()],
            covered: e.state.iter().any(|s| s == COVERED),
            hidden: false,
            frame: Rect {
                x,
                y,
                width,
                height,
            },
        });
    }
    if said.iter().any(|s| !s.hidden) {
        said.retain(|s| !s.hidden);
    }
    said
}

/// Whether `n` has `text`, which is folded, where people see or hear it.
fn reads(n: &Node, text: &str) -> bool {
    let is_empty = n.value.as_deref().is_none_or(str::is_empty);
    let shown = [
        n.element.label.as_deref(),
        n.value.as_deref().filter(|_| !n.is_secure()),
        (n.placeholder.as_deref()).filter(|_| is_field(n) && is_empty),
    ];
    (shown.into_iter().flatten()).any(|t| folded(t).contains(text))
}

/// What a text names on the screen.
#[derive(Debug, PartialEq)]
pub(super) enum Found {
    /// The element at this index of the tree.
    One(usize),
    /// Several do, or only contain it: the listed elements it may be.
    Maybe(Vec<DeviceElement>),
    Nothing,
}

/// What a text is compared with.
#[derive(Clone, Copy, PartialEq)]
enum By {
    /// What people see or hear of an element.
    Text,
    /// Its identifier, which only the app's code has.
    Identifier,
}

/// Whether `text` names the element at `i` only by its identifier.
pub(super) fn is_hidden_name(tree: &UiTree, screen: &Screen, i: usize, text: &str) -> bool {
    !named(tree, screen, text, By::Text).contains(&i)
        && named(tree, screen, text, By::Identifier).contains(&i)
}

/// The elements that say exactly `text` themselves, in any case, by their
/// indexes.
fn exact(tree: &UiTree, screen: &Screen, text: &str, by: By) -> Vec<usize> {
    let asked = folded(text);
    if asked.is_empty() {
        return Vec::new();
    }
    let nodes = &tree.nodes;
    let listed = |i: usize| screen.listed(&nodes[i]).map(|at| &screen.elements[at]);
    let exact = |i: &usize| {
        let n = &nodes[*i];
        let is = |t: Option<&str>| t.is_some_and(|t| folded(t) == asked);
        if by == By::Identifier {
            return !is_keyboard(n) && is(n.element.identifier.as_deref());
        }
        !is_keyboard(n)
            && (is(n.element.label.as_deref())
                || (is_field(n) && is(n.placeholder.as_deref()))
                || is(listed(*i).map(|e| e.text.as_str()))
                || (!is_field(n) && is(n.value.as_deref())))
    };
    (0..nodes.len()).filter(exact).collect()
}

/// As [`exact`], each as what of it can be acted on: a card for a text in it.
fn named(tree: &UiTree, screen: &Screen, text: &str, by: By) -> Vec<usize> {
    let nodes = &tree.nodes;
    // Of what is within one another, only what can be acted on.
    let holder = |i: usize| {
        std::iter::once(i)
            .chain(above(nodes, i))
            .find(|i| acts(&nodes[*i]))
            .unwrap_or(i)
    };
    let mut found: Vec<usize> = (exact(tree, screen, text, by).into_iter())
        .map(holder)
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The field directly below the title at `title`, an index in the tree, if
/// there is one and not several.
fn field_below(tree: &UiTree, screen: &Screen, title: usize) -> Option<usize> {
    /// The most that is between them.
    const GAP: f32 = 24.0;
    let nodes = &tree.nodes;
    let above = &nodes[title];
    // A row that isn't a list's header is something by itself.
    if acts(above) && !is_header(above) {
        return None;
    }
    let at = screen.listed(above)?;
    let mut after = (screen.elements[at + 1..].iter())
        .filter(|e| !(e.kind == "row" && e.text.is_empty()))
        .map(|e| nodes.iter().position(|n| name(n) == e.id));
    let field = after.next()??;
    let (a, f) = (above.frame, nodes[field].frame);
    let gap = f.y - (a.y + a.height);
    let is_below = (-1.0..=GAP).contains(&gap) && f.x < a.x + a.width && a.x < f.x + f.width;
    let several = after.next().flatten().is_some_and(|i| is_field(&nodes[i]));
    (is_field(&nodes[field]) && is_below && !several).then_some(field)
}

/// As [`find`], for what is to be typed into: of several that say `text` the
/// one field, or the field that `text` is the title of.
pub(super) fn find_field(tree: &UiTree, screen: &Screen, text: &str) -> Found {
    for by in [By::Text, By::Identifier] {
        let named = named(tree, screen, text, by);
        let fields = named.iter().copied().filter(|i| is_field(&tree.nodes[*i]));
        match (&fields.collect::<Vec<_>>()[..], &named[..]) {
            ([one], _) => return Found::One(*one),
            ([], [title]) => {
                if let Some(field) = field_below(tree, screen, *title) {
                    return Found::One(field);
                }
            }
            ([], _) => {}
            // Which of them is for whoever asked to say.
            (several, _) => return listed(tree, screen, several),
        }
    }
    find(tree, screen, text)
}

/// As [`find`], for what a share of is asked for: of several that say `text`
/// the one slider.
pub(super) fn find_slider(tree: &UiTree, screen: &Screen, text: &str) -> Found {
    for by in [By::Text, By::Identifier] {
        let named = named(tree, screen, text, by);
        let sliders = (named.into_iter()).filter(|i| tree.nodes[*i].kind == "Slider");
        match &sliders.collect::<Vec<_>>()[..] {
            [one] => return Found::One(*one),
            [] => {}
            several => return listed(tree, screen, several),
        }
    }
    find(tree, screen, text)
}

/// That it may be any of those at `found`.
fn listed(tree: &UiTree, screen: &Screen, found: &[usize]) -> Found {
    let them = (found.iter())
        .filter_map(|i| Some(screen.elements[screen.listed(&tree.nodes[*i])?].clone()));
    Found::Maybe(them.take(NEAR).collect())
}

/// Of elements within one another only the outermost, but not a row around
/// something that can be acted on.
fn apart(nodes: &[Node], mut found: Vec<usize>) -> Vec<usize> {
    let all = found.clone();
    let holds = |row: usize| {
        let mut acting = all.iter().filter(|i| acts(&nodes[**i]));
        acting.any(|i| above(nodes, *i).any(|p| p == row))
    };
    found.retain(|i| nodes[*i].kind != "Cell" || !holds(*i));
    let all = found.clone();
    found.retain(|i| !above(nodes, *i).any(|p| all.contains(&p)));
    found
}

/// Finds the element that says exactly `text`, in any case. One that can be
/// acted on and says it itself comes before those that only hold it. What
/// has it as its identifier is meant only if nothing says it, as whoever
/// asks may not know of that.
pub(super) fn find(tree: &UiTree, screen: &Screen, text: &str) -> Found {
    let asked = folded(text);
    if asked.is_empty() {
        return Found::Nothing;
    }
    let nodes = &tree.nodes;
    let can_act = |i: &usize| acts(&nodes[*i]) && !is_header(&nodes[*i]);
    let near = |by: By| -> Vec<DeviceElement> {
        let part = Selector::text(text);
        let is_near = |e: &&DeviceElement| {
            let node = nodes.iter().find(|n| name(n) == e.id);
            shows(e, &asked)
                || node.is_some_and(|n| match by {
                    By::Text => reads(n, &asked),
                    By::Identifier => part.matches(n),
                })
        };
        let near = screen.elements.iter().filter(is_near);
        near.take(NEAR).cloned().collect()
    };
    let mut by = By::Text;
    if exact(tree, screen, text, by).is_empty() {
        let near = near(by);
        if !near.is_empty() {
            return Found::Maybe(near);
        }
        by = By::Identifier;
    }
    let mut itself = exact(tree, screen, text, by);
    itself.retain(can_act);
    if let [one] = apart(nodes, itself)[..] {
        return Found::One(one);
    }
    let mut found = apart(nodes, named(tree, screen, text, by));
    if found.len() > 1 {
        let acting: Vec<usize> = found.iter().copied().filter(can_act).collect();
        if acting.len() == 1 {
            found = acting;
        }
    }
    match found[..] {
        [one] => return Found::One(one),
        [] => {}
        _ => return listed(tree, screen, &found),
    }
    match near(by) {
        near if near.is_empty() => Found::Nothing,
        near => Found::Maybe(near),
    }
}

/// The one element that has most of the words of `text`, as one whose name
/// gained a word has. Rows made alike share many, so three quarters have to
/// be there, in a text not much longer than what was asked.
pub(super) fn most_alike<'a>(screen: &'a Screen, text: &str) -> Option<&'a DeviceElement> {
    let words = |text: &str| -> BTreeSet<String> {
        let words = folded(text);
        let words = words
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()));
        let words = words.filter(|w| !w.is_empty());
        words.map(str::to_owned).collect()
    };
    let asked = words(text);
    if asked.len() < 2 {
        return None;
    }
    let alike = screen.elements.iter().filter_map(|e| {
        let texts = [Some(&e.text), e.value.as_ref(), e.placeholder.as_ref()];
        let shared = texts.into_iter().flatten().map(|t| {
            let has = words(t);
            let shared = asked.intersection(&has).count();
            if has.len() <= asked.len() * 2 {
                shared
            } else {
                0
            }
        });
        let shared = shared.max()?;
        (shared * 4 >= asked.len() * 3).then_some((shared, e))
    });
    let alike: Vec<_> = alike.collect();
    let most = alike.iter().map(|(shared, _)| *shared).max()?;
    let mut best = alike.iter().filter(|(shared, _)| *shared == most);
    let (one, None) = (best.next()?, best.next()) else {
        return None;
    };
    Some(one.1)
}

/// The largest area that scrolls, else the whole screen.
pub(super) fn scroll_area(tree: &UiTree, size: [i32; 2]) -> [f32; 4] {
    let whole = [0.0, 0.0, size[0] as f32, size[1] as f32];
    let areas = tree.nodes.iter().filter(|n| scrolls(n) && !is_keyboard(n));
    let areas = areas.map(|n| on_screen(n, size));
    areas
        .max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])))
        .filter(|a| a[2] >= 40.0 && a[3] >= 40.0)
        .unwrap_or(whole)
}

/// The part of the element that is on the screen: left, top, width and
/// height.
pub(super) fn on_screen(n: &Node, size: [i32; 2]) -> [f32; 4] {
    let f = n.frame;
    let (left, top) = (f.x.max(0.0), f.y.max(0.0));
    let right = (f.x + f.width).min(size[0] as f32);
    let bottom = (f.y + f.height).min(size[1] as f32);
    [left, top, (right - left).max(0.0), (bottom - top).max(0.0)]
}

/// What else is where the middle of element `id` is, without holding it or
/// being in it: something that may be over it.
pub(super) fn at_the_same_place(tree: &UiTree, id: u64) -> Option<String> {
    let nodes = &tree.nodes;
    let at = nodes.iter().position(|n| n.element.id == id)?;
    let f = nodes[at].frame;
    let (x, y) = (f.x + f.width / 2.0, f.y + f.height / 2.0);
    let holds = |outer, inner| outer == inner || above(nodes, inner).any(|i| i == outer);
    let tall = nodes.first().map_or(f32::MAX, |app| app.frame.height / 2.0);
    let there = |i: &usize| {
        let (n, f) = (&nodes[*i], nodes[*i].frame);
        // A bar names itself, but its place is all that it may use.
        !label(n).is_empty()
            && !matches!(n.kind.as_str(), "Toolbar" | "NavigationBar")
            && f.height < tall
            && (f.x..f.x + f.width).contains(&x)
            && (f.y..f.y + f.height).contains(&y)
            && !holds(*i, at)
            && !holds(at, *i)
    };
    (0..nodes.len())
        .rfind(there)
        .map(|i| label(&nodes[i]).to_owned())
}

/// The button that goes back, if the app shows one.
pub(super) fn back_button(tree: &UiTree) -> Option<usize> {
    tree.nodes.iter().position(|n| {
        let named = n.kind == "BackButton" || n.element.identifier.as_deref() == Some("BackButton");
        named || (acts(n) && folded(label(n)) == "back")
    })
}

/// `120,340`, or `120 340`.
pub(super) fn point(text: &str) -> Option<Point> {
    let (x, y) = text.trim().split_once([',', ' '])?;
    let at = Point::new(x.trim().parse().ok()?, y.trim().parse().ok()?);
    at.is_finite().then_some(at)
}

/// The share that `75%` is of a slider, from 0 to 1.
pub(super) fn share(text: &str) -> Option<f32> {
    chasm_device_protocol::percent(text).map(|share| share as f32)
}

/// Whether what scrolls around `from` did so as a finger went to `to`, and
/// nothing in it moved in another way. Its rows went along with the finger
/// then, all but those that stay in sight, as a header does.
pub(super) fn only_scrolled(before: &UiTree, after: &UiTree, from: &Target, to: &Target) -> bool {
    /// Less is a list that settles, and what frames differ by when rounded.
    const LEAST: f32 = 6.0;
    const SAME: f32 = 1.5;
    let nodes = &before.nodes;
    let mut scrollers = (0..nodes.len()).filter(|i| scrolls(&nodes[*i]));
    let scroller = match from {
        Target::Point(at) => scrollers.rfind(|i| nodes[*i].frame.contains(*at)),
        Target::Element(e) => (nodes.iter().position(|n| n.element == *e))
            .and_then(|at| above(nodes, at).find(|i| scrolls(&nodes[*i]))),
        Target::Match(_) => None,
    };
    let Some(scroller) = scroller else {
        return false;
    };
    let way = |i: usize| {
        let now = after.nodes.iter().find(|n| n.element == nodes[i].element)?;
        let (a, b) = (nodes[i].frame, now.frame);
        Some((b.x - a.x, b.y - a.y))
    };
    let is_dragged = |i: usize| matches!(from, Target::Element(e) if nodes[i].element == *e);
    let is_in = |i: usize, outer: &dyn Fn(usize) -> bool| {
        std::iter::once(i).chain(above(nodes, i)).any(outer)
    };
    let within = |i: &usize| above(nodes, *i).any(|p| p == scroller);
    let stays = |i: usize| is_header(&nodes[i]) || nodes[i].kind.contains("ScrollBar");
    // One that is moved by itself says nothing of the rest.
    let rest =
        (0..nodes.len()).filter(|i| within(i) && !is_in(*i, &is_dragged) && !is_in(*i, &stays));
    let ways: Vec<_> = rest.filter_map(way).collect();
    let Some(first) = ways.first().copied() else {
        return false;
    };
    let place = |target: &Target| match target {
        Target::Point(at) => Some(*at),
        Target::Element(e) => (nodes.iter().find(|n| n.element == *e)).map(|n| n.frame.center()),
        Target::Match(_) => None,
    };
    let along = place(from).zip(place(to)).is_some_and(|(from, to)| {
        let (x, y) = (to.x - from.x, to.y - from.y);
        first.0.abs().max(first.1.abs()) >= LEAST && first.0 * x + first.1 * y > 0.0
    });
    let together = |(x, y): (f32, f32)| (x - first.0).abs() <= SAME && (y - first.1).abs() <= SAME;
    // Rows that make place all go one way as well, but not the one that is
    // put between them.
    let dragged = (0..nodes.len()).find(|i| is_dragged(*i)).and_then(way);
    along && ways.into_iter().all(together) && dragged.is_none_or(together)
}

/// The number in `e12`.
pub(super) fn reference(text: &str) -> Option<u64> {
    let digits = text.trim().trim_start_matches('@').strip_prefix('e')?;
    let plain = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| digits.parse().ok())?
}

#[cfg(test)]
mod tests {
    use chasm_device_protocol::{ElementRef, Rect};

    use super::*;

    fn node(id: u64, parent: Option<u32>, kind: &str, label: &str) -> Node {
        Node {
            element: ElementRef {
                id,
                label: (!label.is_empty()).then(|| label.into()),
                ..ElementRef::default()
            },
            kind: kind.into(),
            parent,
            frame: Rect {
                x: 0.0,
                y: 10.0 * id as f32,
                width: 100.0,
                height: 10.0,
            },
            ..Node::default()
        }
    }

    fn tree(nodes: Vec<Node>) -> UiTree {
        UiTree {
            nodes,
            ..UiTree::default()
        }
    }

    fn brief(tree: &UiTree) -> Screen {
        Screen::brief(tree, [400, 800])
    }

    fn lines(screen: &Screen) -> Vec<String> {
        (screen.elements.iter())
            .map(|e| {
                format!(
                    "{}{} {}:{}",
                    " ".repeat(e.depth as usize),
                    e.id,
                    e.kind,
                    e.text
                )
            })
            .collect()
    }

    #[test]
    fn an_element_with_most_of_the_words_is_taken_to_be_meant() {
        let named = tree(vec![
            node(1, None, "Button", "Alder, Liked, Sloop, 9.8 m, A2"),
            node(2, None, "Button", "Add to list"),
        ]);
        let screen = brief(&named);
        let like = |asked| most_alike(&screen, asked).map(|e| e.id.as_str());
        assert_eq!(like("Alder, Sloop, 9.8 m, A2"), Some("e1"));
        assert_eq!(like("Birch, Sloop, 9.8 m, A3"), None);
        assert_eq!(like("Sign in to add"), None);
        assert_eq!(like("Alder"), None);
    }

    #[test]
    fn a_tab_is_named_without_its_symbol() {
        let bar = tree(vec![
            node(1, None, "", "Tab Bar"),
            node(2, Some(0), "Tab", "Jobs"),
            node(3, Some(1), "Image", "Checklist with checkmarks"),
            node(4, Some(0), "Tab", ""),
            node(5, Some(3), "Image", "Gear shape"),
        ]);
        let tabs = lines(&brief(&bar));
        let tabs: Vec<_> = tabs.iter().filter(|l| !l.contains("Tab Bar")).collect();
        assert_eq!(tabs, ["e2 tab:Jobs", "e4 tab:Gear shape"]);
    }

    #[test]
    fn what_comes_in_a_list_is_in_place_and_on_a_new_screen_is_not() {
        let says = |tree: &UiTree, text: &str| saying(tree, &brief(tree), text).remove(0);
        let before = notes();
        let mut row = notes();
        row.nodes.push(node(20, Some(1), "Cell", "Milk is out"));
        assert!(in_place(&before, &row, &says(&row, "Milk is out")));

        // The same element says something else.
        let mut changed = notes();
        changed.nodes[6].element.label = Some("Plans, Home".into());
        assert!(in_place(&before, &changed, &says(&changed, "Home")));

        let page = tree(vec![
            node(1, None, "Window", "Notes"),
            node(30, Some(0), "Table", ""),
            node(31, Some(1), "Cell", "Milk is out"),
        ]);
        assert!(!in_place(&before, &page, &says(&page, "Milk is out")));
        let mut alert = notes();
        let at = alert.nodes.len() as u32;
        alert.nodes.push(node(40, Some(0), "Alert", ""));
        alert.nodes.push(node(41, Some(at), "Text", "Milk is out"));
        assert!(!in_place(&before, &alert, &says(&alert, "Milk is out")));

        // Under something that came over the list.
        let mut under = row.clone();
        under.nodes[1].traits = Traits(Traits::COVERED);
        assert!(!in_place(&before, &under, &says(&under, "Milk is out")));
        // A list that itself moves.
        let mut moved = row;
        moved.nodes[1].frame.x = 30.0;
        assert!(!in_place(&before, &moved, &says(&moved, "Milk is out")));
    }

    fn notes() -> UiTree {
        tree(vec![
            node(1, None, "Window", "Notes"),
            node(2, Some(0), "Table", ""),
            node(3, Some(1), "Cell", ""),
            node(4, Some(2), "Text", "Groceries"),
            node(5, Some(2), "Text", "Milk"),
            node(6, Some(2), "Button", "Delete"),
            node(7, Some(1), "Cell", "Plans, Trip"),
            node(8, Some(6), "Text", "Plans"),
            node(9, Some(0), "Button", "New"),
            node(10, Some(8), "Text", "New"),
            node(11, Some(0), "Keyboard", ""),
            node(12, Some(10), "Key", "q"),
        ])
    }

    #[test]
    fn a_row_is_one_line_with_its_texts() {
        let screen = brief(&notes());
        assert_eq!(
            lines(&screen),
            [
                "e2 list:",
                " e3 row:Groceries, Milk",
                "  e6 button:Delete",
                " e7 row:Plans, Trip",
                "e9 button:New",
            ]
        );
        assert!(screen.keyboard);
    }

    /// A list with a field and a button made of a text and an icon.
    fn todos(icon: &str, typed: &str) -> UiTree {
        let mut field = node(3, Some(0), "TextField", "");
        field.value = Some(typed.into());
        field.placeholder = Some("New todo".into());
        tree(vec![
            node(1, None, "Table", ""),
            node(2, Some(0), "Button", ""),
            node(4, Some(1), "Text", "Buy milk"),
            node(5, Some(1), "Image", icon),
            field,
        ])
    }

    #[test]
    fn whatever_a_line_shows_is_said() {
        let said = |tree: &UiTree, text: &str| saying(tree, &brief(tree), text);
        let (done, open) = (todos("Selected", ""), todos("Circle", ""));
        assert_eq!(brief(&open).elements[1].text, "Buy milk, Circle");
        for e in brief(&open).elements {
            for text in [Some(e.text), e.value, e.placeholder].into_iter().flatten() {
                assert!(text.is_empty() || !said(&open, &text).is_empty(), "{text}");
            }
        }
        assert!(said(&done, "Buy milk, Circle").is_empty());
        // The text by itself is the same as before, whatever is beside it.
        assert_eq!(said(&done, "Buy milk"), said(&open, "Buy milk"));
        assert_ne!(said(&done, "buy milk, "), said(&open, "buy milk, "));
        // A hint is there until something is typed.
        assert_eq!(said(&open, "new todo").len(), 1);
        assert!(said(&todos("Circle", "Eggs"), "new todo").is_empty());
        assert!(said(&open, " ").is_empty());
    }

    #[test]
    fn a_field_shows_the_spaces_it_holds() {
        let field = |typed: &str| {
            let field = brief(&todos("Circle", typed)).elements.remove(2);
            (field.value.unwrap(), field.placeholder.is_some())
        };
        assert_eq!(field(""), (String::new(), true));
        assert_eq!(field("\u{200b}"), (String::new(), true));
        assert_eq!(field("   "), ("   ".into(), false));
        assert_eq!(field(" Buy  milk "), (" Buy  milk ".into(), false));
        assert_eq!(field("Buy\nmilk\u{a0}"), ("Buy milk ".into(), false));
        let long = field(&format!("{}the end", "x ".repeat(TEXT))).0;
        assert_eq!(long.chars().count(), TEXT + 1);
        assert!(long.starts_with("x x ") && long.contains('…') && long.ends_with(" the end"));
        // Looked for, it is found whatever its spaces.
        let said = |typed: &str, text: &str| {
            let tree = todos("Circle", typed);
            !saying(&tree, &brief(&tree), text).is_empty()
        };
        assert!(said(" Eggs  and ham ", "eggs and ham"));
        assert!(said("Eggs", " Eggs "));
        assert!(said("", "new todo") && !said("   ", "new todo"));
        // Typing only spaces is a change.
        let before = brief(&todos("Circle", ""));
        let changes = brief(&todos("Circle", "   "))
            .since(&before, Moves::Told(&[]))
            .unwrap();
        assert_eq!(changes.changed.len(), 1);
    }

    #[test]
    fn what_is_added_to_a_long_text_is_a_change() {
        let long = "Radiator in the bedroom stays cold. Ask for a visit after New Year, and \
                    mention that the thermostat was replaced in the autumn but the pipe never \
                    warms up, not even with the valve fully open.";
        let before = brief(&todos("Circle", long));
        let changed = |typed: &str| {
            let changes = brief(&todos("Circle", typed))
                .since(&before, Moves::Told(&[]))
                .unwrap();
            let changed = changes.changed.into_iter().next();
            changed.map(|e| e.value.unwrap())
        };
        assert_eq!(changed(long), None);
        let added = changed(&format!("{long} Also ask about the hallway radiator.")).unwrap();
        assert!(
            added.ends_with(" Also ask about the hallway radiator."),
            "{added}"
        );
        // Also where neither end shows it.
        assert!(changed(&long.replace("autumn", "spring")).is_some());
    }

    #[test]
    fn a_hint_under_a_secret_is_not_shown() {
        let mut tree = todos("Circle", "hunter2");
        tree.nodes[4].traits.0 |= Traits::SECURE;
        let hint = |tree: &UiTree| brief(tree).elements[2].placeholder.clone();
        assert_eq!(hint(&tree), None);
        tree.nodes[4].value = None;
        assert_eq!(hint(&tree).as_deref(), Some("New todo"));
    }

    #[test]
    fn what_cannot_be_seen_in_a_text_does_not_count() {
        let tree = tree(vec![node(
            1,
            None,
            "Text",
            "Co\u{ad}op\u{200b}\u{a0}era\u{200e}tion",
        )]);
        let shown = brief(&tree).elements[0].text.clone();
        assert_eq!(shown, "Coop eration");
        assert_eq!(saying(&tree, &brief(&tree), &shown).len(), 1);
        assert_eq!(saying(&tree, &brief(&tree), "co\u{ad}op").len(), 1);
        assert_eq!(find(&tree, &brief(&tree), &shown), Found::One(0));
    }

    #[test]
    fn a_row_that_ends_below_the_screen_says_so() {
        let tree = tree(vec![
            node(1, None, "Table", ""),
            node(39, Some(0), "Cell", "Whole"),
            node(40, Some(0), "Cell", "Half"),
        ]);
        let states = |e: &DeviceElement| e.state.clone();
        let shown = Screen::brief(&tree, [100, 405]);
        let states: Vec<_> = shown.elements.iter().map(states).collect();
        assert_eq!(states, [vec![], vec![], vec!["cut-off".to_owned()]]);
    }

    #[test]
    fn what_the_system_asks_is_all_there_is_to_act_on() {
        let mut tree = tree(vec![
            node(1, None, "Window", ""),
            node(2, Some(0), "Text", "3.44"),
            node(3, None, "Alert", "Open in Notes?"),
            node(4, Some(2), "ScrollView", ""),
            node(5, Some(3), "Button", "Open"),
        ]);
        let alert = ["e3 alert:Open in Notes?", " e5 button:Open"];
        assert_eq!(lines(&brief(&tree))[1..], alert, "an app's own");
        tree.app = Some("com.apple.springboard".into());
        assert_eq!(lines(&brief(&tree)), alert);
    }

    #[test]
    fn everything_is_there_when_asked_for() {
        let whole = Screen::whole(&notes(), [400, 800], None);
        assert_eq!(whole.elements.len(), 11, "all but the key");
        let row = Screen::whole(&notes(), [400, 800], Some(2));
        assert_eq!(lines(&row).len(), 4);
    }

    #[test]
    fn a_text_names_what_a_tap_on_it_reaches() {
        let tree = notes();
        let screen = brief(&tree);
        let find = |text: &str| find(&tree, &screen, text);
        assert_eq!(find("new"), Found::One(8));
        assert_eq!(find("Groceries"), Found::One(2));
        assert_eq!(find("Groceries, Milk"), Found::One(2));
        assert_eq!(find("PLANS"), Found::One(6));
        assert_eq!(find("q"), Found::Nothing);
        let Found::Maybe(near) = find("Pla") else {
            panic!()
        };
        assert_eq!(near[0].id, "e7");
    }

    #[test]
    fn two_of_the_same_are_not_chosen_between() {
        let tree = tree(vec![
            node(1, None, "Button", "Delete"),
            node(2, None, "Button", "Delete"),
            node(3, None, "Text", "Title"),
            node(4, None, "Button", "Title"),
        ]);
        let screen = brief(&tree);
        assert!(matches!(find(&tree, &screen, "Delete"), Found::Maybe(m) if m.len() == 2));
        assert_eq!(find(&tree, &screen, "title"), Found::One(3));
    }

    fn put(mut n: Node, class: &str, frame: [f32; 4]) -> Node {
        let [x, y, width, height] = frame;
        n.element.class = class.into();
        n.frame = Rect {
            x,
            y,
            width,
            height,
        };
        n
    }

    /// A SwiftUI form with titles over its fields.
    fn details(title: &str) -> UiTree {
        let header = "SwiftUI.ListCollectionViewHeaderFooter";
        let cell = "SwiftUI.ListCollectionViewCell";
        let mut field = node(565, Some(3), "TextField", "");
        field.value = Some(title.into());
        field.placeholder = Some("Title".into());
        let mut notes = node(579, Some(7), "TextView", "");
        notes.value = Some(String::new());
        notes.placeholder = Some("Notes".into());
        let row = [16.0, 411.7, 370.0, 52.0];
        tree(vec![
            put(
                node(548, None, "Collection", ""),
                "List",
                [0.0, 62.0, 402.0, 812.0],
            ),
            put(
                node(553, Some(0), "Cell", ""),
                header,
                [16.0, 132.0, 370.0, 40.3],
            ),
            put(
                node(558, Some(1), "Text", "Title"),
                "Text",
                [16.0, 132.0, 370.0, 40.3],
            ),
            put(
                node(559, Some(0), "Cell", ""),
                cell,
                [16.0, 172.3, 370.0, 52.0],
            ),
            put(field, "SwiftUI.UIKitTextField", [36.0, 187.3, 330.0, 22.0]),
            put(
                node(567, Some(0), "Cell", ""),
                header,
                [16.0, 242.0, 370.0, 40.3],
            ),
            put(
                node(572, Some(5), "Text", "Notes"),
                "Text",
                [16.0, 242.0, 370.0, 40.3],
            ),
            put(
                node(573, Some(0), "Cell", ""),
                cell,
                [16.0, 282.3, 370.0, 94.3],
            ),
            put(
                notes,
                "SwiftUI.VerticalTextView",
                [36.0, 297.3, 330.0, 64.3],
            ),
            put(node(583, Some(0), "Cell", ""), cell, row),
            put(node(589, Some(9), "Switch", "Due Date"), "Switch", row),
        ])
    }

    #[test]
    fn a_list_that_scrolled_is_told_from_one_whose_row_was_moved() {
        // Where each row is, by its number.
        let list = |rows: &[(u64, f32)]| {
            let mut nodes = vec![put(
                node(1, None, "Table", ""),
                "List",
                [0.0, 100.0, 400.0, 600.0],
            )];
            for (id, y) in rows {
                let row = node(*id, Some(0), "Cell", &format!("Row {id}"));
                nodes.push(put(row, "Cell", [0.0, *y, 400.0, 40.0]));
            }
            UiTree {
                nodes,
                ..UiTree::default()
            }
        };
        let before = list(&[(2, 100.0), (3, 140.0), (4, 180.0), (5, 220.0)]);
        let row = |i: usize| Target::Element(before.nodes[i].element.clone());
        let place = Target::Point(Point::new(200.0, 110.0));
        let scrolled = list(&[(3, 100.0), (4, 140.0), (5, 180.0), (6, 220.0)]);
        // Row 2 went below row 4.
        let put_in = list(&[(3, 100.0), (4, 140.0), (2, 180.0), (5, 220.0)]);
        let above = Target::Point(Point::new(200.0, 20.0));
        for from in [row(1), row(3), place] {
            assert!(only_scrolled(&before, &scrolled, &from, &above), "{from:?}");
            assert!(!only_scrolled(&before, &before, &from, &above), "{from:?}");
            assert!(!only_scrolled(&before, &put_in, &from, &above), "{from:?}");
        }
        // Rows that are swiped away leave their place to those below.
        let left = |y| Target::Point(Point::new(0.0, y));
        let first_gone = list(&[(3, 100.0), (4, 140.0), (5, 180.0)]);
        assert!(!only_scrolled(&before, &first_gone, &row(1), &left(120.0)));
        let third_gone = list(&[(2, 100.0), (3, 140.0), (5, 180.0)]);
        assert!(!only_scrolled(&before, &third_gone, &row(3), &above));
        // One that is dragged about freely.
        let freely = list(&[(2, 300.0), (3, 140.0), (4, 180.0), (5, 220.0)]);
        assert!(!only_scrolled(&before, &freely, &row(1), &left(320.0)));
    }

    /// Elements that can be acted on, by number, text and place.
    fn placed(kind: &str, all: &[(u64, &str, [f32; 4])]) -> Screen {
        let nodes = all.iter().map(|(id, label, frame)| {
            let kind = if *id < 10 { "Text" } else { kind };
            put(node(*id, None, kind, label), "V", *frame)
        });
        brief(&tree(nodes.collect()))
    }

    fn moves(before: &Screen, after: &Screen, dragged: &[u64]) -> Vec<(String, String)> {
        let moved = after.moved(before, dragged).into_iter();
        let after = |m: DeviceMoved| (m.element.text, m.after.unwrap_or_default());
        moved.map(after).collect()
    }

    #[test]
    fn a_row_that_was_put_elsewhere_is_told_with_its_place() {
        let list = |rows: &[(u64, &'static str)], top: f32| {
            let row = |(i, (id, text)): (usize, &(u64, &'static str))| {
                (*id, *text, [0.0, top + 40.0 * i as f32, 400.0, 40.0])
            };
            placed(
                "Cell",
                &rows.iter().enumerate().map(row).collect::<Vec<_>>(),
            )
        };
        let rows = [(10, "Alder"), (11, "Birch"), (12, "Cedar"), (13, "Fir")];
        let before = list(&rows, 100.0);
        let told = |of: &str, after: &str| vec![(of.to_owned(), after.to_owned())];
        let up = list(&[rows[3], rows[0], rows[1], rows[2]], 100.0);
        assert_eq!(moves(&before, &up, &[]), told("Fir", ""));
        let down = list(&[rows[1], rows[2], rows[0], rows[3]], 100.0);
        assert_eq!(moves(&before, &down, &[]), told("Alder", "Cedar"));
        // Of two neighbours it is the one that was dragged.
        let swapped = list(&[rows[1], rows[0], rows[2], rows[3]], 100.0);
        assert_eq!(moves(&before, &swapped, &[10]), told("Alder", "Birch"));
        assert_eq!(moves(&before, &swapped, &[11]), told("Birch", ""));
        // A list that scrolled has them in the same order.
        assert_eq!(moves(&before, &list(&rows, 20.0), &[]), []);
        assert_eq!(moves(&before, &list(&rows[1..], 100.0), &[]), []);
    }

    #[test]
    fn an_identifier_names_nothing_that_a_text_has_as_a_part() {
        let mut chart = node(1, None, "Button", "Chart");
        chart.element.identifier = Some("map".into());
        let view = node(2, None, "Button", "Map view");
        let both = tree(vec![chart, view]);
        let Found::Maybe(near) = find(&both, &brief(&both), "map") else {
            panic!("it is one");
        };
        assert_eq!(near[0].text, "Map view");
        assert_eq!(near.len(), 1);

        // Which of two sliders is not for a title to say.
        let slider = |id| {
            let mut slider = node(id, None, "Slider", "");
            slider.element.identifier = Some("volume".into());
            slider
        };
        let sound = tree(vec![node(1, None, "Text", "Volume"), slider(2), slider(3)]);
        let found = find_slider(&sound, &brief(&sound), "volume");
        assert!(matches!(found, Found::Maybe(them) if them.len() == 2));
    }

    #[test]
    fn what_was_dragged_moved_though_its_like_are_in_order() {
        let row = |id, text, top| (id, text, [0.0, top, 400.0, 40.0]);
        // From the end of one section to the start of the next.
        let before = [
            row(1, "Today", 100.0),
            row(10, "Alder", 140.0),
            row(11, "Fir", 180.0),
            row(2, "Later", 220.0),
            row(12, "Birch", 260.0),
        ];
        let mut after = before;
        (after[3], after[2]) = (row(2, "Later", 180.0), row(11, "Fir", 220.0));
        let told = |of: &str, after: &str| vec![(of.to_owned(), after.to_owned())];
        let [was, now] = [before, after].map(|rows| placed("Cell", &rows));
        assert_eq!(moves(&was, &now, &[11]), told("Fir", "Alder"));
        // It is the only card.
        let lone = |x| {
            placed(
                "Button",
                &[row(1, "Jobs", 20.0), (10, "Fix", [x, 90.0, 90.0, 40.0])],
            )
        };
        assert_eq!(moves(&lone(20.0), &lone(150.0), &[10]), told("Fix", ""));
        assert_eq!(moves(&lone(20.0), &lone(20.0), &[10]), []);
        // All of it went along with the finger.
        let up = before.map(|(id, text, [x, y, w, h])| (id, text, [x, y - 60.0, w, h]));
        assert_eq!(moves(&was, &placed("Cell", &up), &[11]), []);
    }

    #[test]
    fn a_row_moves_with_what_is_in_it_and_comes_after_what_is_new() {
        let list = |rows: &[(u64, &'static str)]| {
            let mut nodes = Vec::new();
            for (i, (id, text)) in rows.iter().enumerate() {
                let top = 100.0 + 40.0 * i as f32;
                let at = nodes.len() as u32;
                nodes.push(put(
                    node(*id, None, "Cell", text),
                    "V",
                    [0.0, top, 400.0, 40.0],
                ));
                let add = node(id + 50, Some(at), "Button", "Add");
                nodes.push(put(add, "V", [340.0, top, 50.0, 40.0]));
            }
            tree(nodes)
        };
        let before = list(&[(10, "Alder"), (11, "Birch"), (12, "Cedar")]);
        let after = list(&[(11, "Birch"), (13, "Milk"), (10, "Alder"), (12, "Cedar")]);
        let [was, now] = [&before, &after].map(brief);
        // The finger was on its button.
        let grip = held_by(&before, 60);
        assert_eq!(
            moves(&was, &now, &grip),
            [("Alder".to_owned(), "Milk".to_owned())]
        );
        // Either of two that changed places did.
        let new = |text: &str| {
            let said = saying(&after, &now, text);
            said.iter()
                .any(|said| now.has_moved(&was, said, &[], &after))
        };
        assert!(new("Alder") && new("Birch") && !new("Cedar"));
    }

    #[test]
    fn a_card_says_its_column_and_that_it_went_to_another() {
        let titles = |x: f32| [x + 4.0, 184.0, 95.0, 18.0];
        let card = |x: f32, n: f32| [x, 210.0 + 89.0 * n, 103.0, 81.0];
        let board = |fill: [f32; 4], mend: f32| {
            placed(
                "Button",
                &[
                    (1, "To do", titles(20.0)),
                    (2, "Doing", titles(149.0)),
                    (3, "Done", titles(279.0)),
                    (10, "Fix", card(20.0, 0.0)),
                    (11, "Test", card(149.0, 0.0)),
                    (12, "Paint", card(279.0, 0.0)),
                    (13, "Fill", fill),
                    (14, "Mend", card(20.0, mend)),
                ],
            )
        };
        let before = board(card(20.0, 1.0), 2.0);
        let after = board(card(149.0, 1.0), 1.0);
        let column = |screen: &Screen, text: &str| {
            let card = screen.elements.iter().find(|e| e.text == text);
            card.and_then(|e| e.row.clone())
        };
        assert_eq!(column(&before, "Fill").as_deref(), Some("To do"));
        assert_eq!(column(&after, "Fill").as_deref(), Some("Doing"));
        assert_eq!(column(&after, "Paint").as_deref(), Some("Done"));
        let told = [("Fill".to_owned(), "Test".to_owned())];
        assert_eq!(moves(&before, &after, &[]), told);
        // The one above it was made anew elsewhere, and it closed up.
        let without = |mend| {
            let all = [
                (11, "Test", card(149.0, 0.0)),
                (12, "Paint", card(279.0, 0.0)),
                (14, "Mend", card(20.0, mend)),
            ];
            placed("Button", &all)
        };
        assert_eq!(moves(&without(1.0), &without(0.0), &[]), []);
        assert_eq!(moves(&before, &after, &[13]), told);
        // It is new there for whoever expects it, with what is in it.
        let said = Said {
            element: ElementRef {
                id: 13,
                ..ElementRef::default()
            },
            texts: Default::default(),
            covered: false,
            hidden: false,
            frame: Rect::default(),
        };
        let there = tree(vec![node(13, None, "Button", "Fill")]);
        assert!(after.has_moved(&before, &said, &[], &there));
    }

    #[test]
    fn a_name_is_what_the_screen_says_before_what_the_code_calls_it() {
        let mut tab = node(2, None, "Button", "Chart");
        tab.element.identifier = Some("map".into());
        let map = node(1, None, "Text", "Map");
        let both = tree(vec![map, tab.clone()]);
        let one = |tree: &UiTree, text: &str| match find(tree, &brief(tree), text) {
            Found::One(at) => Some(tree.nodes[at].element.id),
            _ => None,
        };
        assert_eq!(one(&both, "map"), Some(1));
        assert!(!is_hidden_name(&both, &brief(&both), 0, "Map"));
        let said = saying(&both, &brief(&both), "Map");
        assert_eq!((said.len(), said[0].hidden), (1, false));
        // Nothing else has the name.
        let alone = tree(vec![tab]);
        assert_eq!(one(&alone, "Map"), Some(2));
        assert!(is_hidden_name(&alone, &brief(&alone), 0, "Map"));
        assert!(saying(&alone, &brief(&alone), "Map")[0].hidden);
    }

    #[test]
    fn a_share_is_of_the_slider_that_has_the_name() {
        assert_eq!(share("75%"), Some(0.75));
        assert_eq!(share(" 12.5 % "), Some(0.125));
        for none in ["75", "101%", "-1%", "nan%", "Row 2"] {
            assert_eq!(share(none), None, "{none}");
        }
        let nodes = vec![
            put(
                node(1, None, "Text", "Volume"),
                "Label",
                [0.0, 100.0, 80.0, 20.0],
            ),
            put(
                node(2, None, "Slider", "Volume"),
                "S",
                [0.0, 130.0, 300.0, 30.0],
            ),
        ];
        let mut tree = UiTree {
            nodes,
            ..UiTree::default()
        };
        assert!(matches!(
            find_slider(&tree, &brief(&tree), "volume"),
            Found::One(1)
        ));
        // Its title says it, and only the code has a name for it.
        tree.nodes[1].element.label = None;
        tree.nodes[1].element.identifier = Some("volume".into());
        assert!(matches!(
            find_slider(&tree, &brief(&tree), "volume"),
            Found::One(1)
        ));
    }

    #[test]
    fn what_is_typed_goes_into_the_field_of_that_name() {
        let into = |tree: &UiTree, text: &str| match find_field(tree, &brief(tree), text) {
            // The shim refuses what isn't a field.
            Found::One(at) if is_field(&tree.nodes[at]) => Some(tree.nodes[at].element.id),
            _ => None,
        };
        let mut form = details("Email landlord");
        assert_eq!(into(&form, "Title"), Some(565));
        assert_eq!(into(&form, "notes"), Some(579));
        // Only a title says it.
        form.nodes[4].placeholder = None;
        form.nodes[8].placeholder = None;
        assert_eq!(into(&form, "Title"), Some(565));
        assert_eq!(into(&form, "Notes"), Some(579));
        // Another field under the same title.
        let mut both = form.clone();
        both.nodes[5] = put(
            node(567, Some(0), "Cell", ""),
            "Cell",
            [16.0, 224.3, 370.0, 52.0],
        );
        both.nodes[6] = put(
            node(572, Some(5), "TextField", ""),
            "Field",
            [36.0, 239.3, 330.0, 22.0],
        );
        assert_eq!(into(&both, "Title"), None);
        // Two fields of the name.
        let mut two = details("");
        two.nodes[8].placeholder = Some("Title".into());
        assert_eq!(into(&two, "Title"), None);
        // A list's row above a field isn't its title.
        form.nodes[1].element.class = "SwiftUI.ListCollectionViewCell".into();
        assert_eq!(into(&form, "Title"), None);
    }

    #[test]
    fn of_several_that_say_a_text_the_one_that_can_be_acted_on_is_tapped() {
        let tapped = |tree: &UiTree, text: &str| match find(tree, &brief(tree), text) {
            Found::One(at) => Ok(tree.nodes[at].element.id),
            Found::Maybe(near) => Err(near.len()),
            Found::Nothing => Err(0),
        };
        // A title and the field under it.
        let mut form = details("");
        assert_eq!(tapped(&form, "Title"), Ok(565));
        assert_eq!(tapped(&form, "notes"), Ok(579));
        // A row that can be tapped itself, and is no title.
        form.nodes[1].element.class = "SwiftUI.ListCollectionViewCell".into();
        assert_eq!(tapped(&form, "Title"), Err(2));
        // Two fields.
        let mut two = details("");
        two.nodes[8].placeholder = Some("Title".into());
        assert_eq!(tapped(&two, "Title"), Err(3));

        // A row that says what the one button in it says, and one with two.
        let row = |buttons: u64| {
            let mut nodes = vec![node(1, None, "Table", ""), node(2, Some(0), "Cell", "Add")];
            nodes.extend((0..buttons).map(|n| node(3 + n, Some(1), "Button", "Add")));
            tree(nodes)
        };
        assert_eq!(tapped(&row(0), "Add"), Ok(2));
        assert_eq!(tapped(&row(1), "Add"), Ok(3));
        assert_eq!(tapped(&row(2), "Add"), Err(2));
    }

    #[test]
    fn what_says_a_text_itself_comes_before_cards_that_hold_it() {
        let tapped = |tree: &UiTree| match find(tree, &brief(tree), "Open in winter") {
            Found::One(at) => Ok(tree.nodes[at].element.id),
            Found::Maybe(near) => Err(near.iter().map(|e| e.id.clone()).collect()),
            Found::Nothing => Err(Vec::new()),
        };
        // A filter over cards, each with a badge of the same words.
        let list = |filters: u64| {
            let mut nodes = vec![node(1, None, "ScrollView", "")];
            nodes.extend((0..filters).map(|n| node(2 + n, Some(0), "Button", "Open in winter")));
            for (id, hut) in [(10, "Kestrel Hut"), (20, "Lantern Cabin")] {
                let card = nodes.len() as u32;
                nodes.push(node(id, Some(0), "Button", hut));
                nodes.push(node(id + 1, Some(card), "Text", "Open in winter"));
            }
            tree(nodes)
        };
        assert_eq!(tapped(&list(1)), Ok(2));
        // Two that say it themselves, or none.
        assert!(matches!(tapped(&list(2)), Err(near) if near[..2] == ["e2", "e3"]));
        assert_eq!(tapped(&list(0)), Err(vec!["e10".into(), "e20".into()]));

        // The button is in a card that says it as well.
        let mut inside = list(1);
        inside.nodes[1].parent = Some(2);
        inside.nodes.swap(1, 2);
        inside.nodes[2].parent = Some(1);
        inside.nodes[3].parent = Some(1);
        assert_eq!(tapped(&inside), Ok(2));

        // Cards whose whole name has the words in it.
        let mut longer = list(1);
        for card in [2, 4] {
            longer.nodes[card].element.label = Some("Kestrel Hut, Open in winter".into());
        }
        assert_eq!(tapped(&longer), Ok(2));
    }

    #[test]
    fn a_screen_full_of_rows_is_listed_to_the_last() {
        let mut nodes = vec![node(1, None, "Table", "")];
        for row in 0..14 {
            let (id, at) = (10 * (row + 1), nodes.len() as u32);
            nodes.push(node(id, Some(0), "Cell", ""));
            for (n, says) in ["Done", "Repot the big ficus", "Details"]
                .iter()
                .enumerate()
            {
                nodes.push(node(id + 1 + n as u64, Some(at), "Button", says));
            }
        }
        let shown = Screen::brief(&tree(nodes), [402, 2000]).show();
        assert_eq!(
            (shown.elements.last().unwrap().id.as_str(), shown.more),
            ("e143", 0)
        );
    }

    #[test]
    fn changes_are_told_once_and_a_new_screen_whole() {
        let before = brief(&notes());
        let mut nodes = notes().nodes;
        nodes[8].traits = Traits(Traits::DISABLED);
        nodes.truncate(10);
        nodes.push(node(20, Some(0), "Text", "Saved"));
        let after = brief(&tree(nodes));
        let changes = after.since(&before, Moves::Told(&[])).unwrap();
        let ids = |list: &[DeviceElement]| list.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&changes.added), ["e20"]);
        assert_eq!(ids(&changes.changed), ["e9"]);
        assert!(changes.gone.is_empty());
        assert_eq!(changes.keyboard, Some(false));
        let other = brief(&tree(vec![node(30, None, "Text", "Home")]));
        assert_eq!(other.since(&before, Moves::Told(&[])), None);
    }

    #[test]
    fn text_is_cut_and_has_nothing_to_steer_a_terminal_with() {
        assert_eq!(plain("a\n\u{1b}[31mb\u{202e}c\t d", 50), "a [31mbc d");
        assert_eq!(plain("abcdef", 3), "abc…");
        assert_eq!(plain("abc", 3), "abc");
    }

    #[test]
    fn a_row_of_which_only_an_edge_is_left_is_not_listed() {
        let nodes = vec![
            node(1, None, "Table", ""),
            node(40, Some(0), "Cell", ""),
            node(41, Some(0), "Cell", ""),
            node(42, Some(2), "Button", "Add"),
        ];
        let shown = Screen::brief(&tree(nodes), [100, 405]);
        assert_eq!(lines(&shown), ["e1 list:", " e41 row:", "  e42 button:Add"]);
    }

    #[test]
    fn a_button_in_a_button_of_its_name_is_one() {
        let shown = brief(&tree(vec![
            node(1, None, "Button", "Sort"),
            node(2, Some(0), "Button", ""),
            node(3, Some(1), "Text", "Sort"),
            node(4, Some(0), "Switch", "Sort"),
        ]));
        assert_eq!(lines(&shown), ["e1 button:Sort", " e4 switch:Sort"]);
    }

    /// A list of `rows`, each with a button "Add" in it.
    fn shop(rows: &[&str]) -> UiTree {
        let mut nodes = vec![node(1, None, "Table", "")];
        for (n, row) in rows.iter().enumerate() {
            let (id, at) = (10 * (n as u64 + 1), nodes.len() as u32);
            nodes.push(node(id, Some(0), "Cell", row));
            nodes.push(node(id + 1, Some(at), "Button", "Add"));
        }
        tree(nodes)
    }

    #[test]
    fn what_is_there_more_than_once_says_its_row() {
        let rows = |t: &UiTree| -> Vec<_> {
            (brief(t).elements.into_iter().filter(|e| e.kind == "button"))
                .map(|e| e.row)
                .collect()
        };
        let named = |r: &str| Some(r.to_owned());
        assert_eq!(
            rows(&shop(&["Rice", "Salt"])),
            [named("Rice"), named("Salt")]
        );
        assert_eq!(rows(&shop(&["Rice"])), [None]);
        let shop = shop(&["Rice", "Salt"]);
        let Found::Maybe(near) = find(&shop, &brief(&shop), "Add") else {
            panic!()
        };
        assert_eq!(near[1].row, named("Salt"));
    }

    #[test]
    fn what_the_keyboard_covers_is_no_change() {
        let before = brief(&notes());
        let mut nodes = notes().nodes;
        nodes[8].traits = Traits(Traits::COVERED);
        let after = brief(&tree(nodes));
        assert_eq!(after.elements.last().unwrap().state, ["covered"]);
        assert_eq!(
            after.since(&before, Moves::Told(&[])),
            Some(DeviceChanges::default())
        );
    }

    #[test]
    fn an_element_whose_place_is_unknown_says_so() {
        let mut nodes = notes().nodes;
        nodes[8].frame = Rect::default();
        nodes[8].traits = Traits(Traits::UNPLACED);
        let screen = brief(&tree(nodes));
        assert_eq!(screen.elements.last().unwrap().state, ["place-unknown"]);
    }

    #[test]
    fn what_may_be_over_an_element_is_named() {
        let mut nodes = notes().nodes;
        nodes[0].frame.height = 400.0;
        assert_eq!(
            at_the_same_place(&tree(nodes.clone()), 9),
            None,
            "its own text"
        );
        let mut banner = node(30, Some(0), "Text", "A banner");
        banner.frame = Rect {
            y: 60.0,
            height: 60.0,
            ..banner.frame
        };
        nodes.push(banner);
        let found = at_the_same_place(&tree(nodes.clone()), 9);
        assert_eq!(found.as_deref(), Some("A banner"));
        // What only holds others is not over them.
        let last = nodes.len() - 1;
        nodes[last].kind = "Toolbar".into();
        assert_eq!(at_the_same_place(&tree(nodes.clone()), 9), None);
        nodes[last].kind = "Other".into();
        nodes[last].frame.height = 300.0;
        assert_eq!(at_the_same_place(&tree(nodes), 9), None);
    }

    #[test]
    fn a_kind_is_said_in_words() {
        assert_eq!(words("NavigationBar"), "navigation bar");
        assert_eq!(words("UIWebView"), "ui web view");
    }

    #[test]
    fn places_and_references_are_told_from_text() {
        assert_eq!(reference("e12"), Some(12));
        assert_eq!(reference("@e12"), Some(12));
        assert_eq!(reference("else"), None);
        assert_eq!(point("120,340"), Some(Point::new(120.0, 340.0)));
        assert_eq!(point("Sign in"), None);
        assert_eq!(point("nan,1"), None);
    }
}
