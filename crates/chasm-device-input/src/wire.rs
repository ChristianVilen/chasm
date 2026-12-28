//! The guest helper's snapshot of the accessibility tree, and how it becomes a
//! [`UiTree`]. `src/guest/tree.m` is the other side.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use crate::geometry::{Point, Rect, Rotation, Screen, Size};
use crate::tree::{
    ElementRef, Fingerprint, Focus, Kind, Node, Taker, UiTree, Unseen, UnseenReason,
};

/// The guest helper's answer about the first responder.
#[derive(Debug, Deserialize)]
pub struct RawFocus {
    pub pid: i32,
    /// Its traits, if there is one.
    pub traits: Option<u64>,
}

impl From<RawFocus> for Focus {
    fn from(raw: RawFocus) -> Self {
        let taker = match raw.traits {
            None => Taker::Nothing,
            Some(t) if t & traits::SECURE != 0 => Taker::SecureField,
            Some(t) if t & traits::TEXT_ENTRY != 0 => Taker::Field,
            Some(_) => Taker::Other,
        };
        Focus {
            process: raw.pid,
            taker,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct RawTree {
    pub pid: i32,
    pub nodes: Vec<RawNode>,
    pub truncated: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RawNode {
    #[serde(rename = "ref")]
    pub number: Option<u32>,
    /// The parent's index in the list, which comes before the node.
    pub parent: Option<usize>,
    pub class: String,
    /// The UIKit class the view derives from.
    pub base: String,
    #[serde(rename = "id")]
    pub identifier: Option<String>,
    pub label: Option<String>,
    pub value: Option<String>,
    pub placeholder: Option<String>,
    pub frame: Option<[f64; 4]>,
    /// Where the app wants it to be touched, which is in the middle if it says
    /// nothing of it.
    pub point: Option<[f64; 2]>,
    #[serde(rename = "type")]
    pub automation_type: u32,
    pub traits: u64,
    /// Another process draws this one's content, which could not be read.
    pub unread: bool,
}

impl RawNode {
    fn rect(&self) -> Option<Rect> {
        self.frame.map(|[x, y, w, h]| Rect::new(x, y, w, h))
    }
}

/// Bits of `UIAccessibilityTraits`. Those from 17 up are UIKit's own.
mod traits {
    pub const BUTTON: u64 = 1;
    pub const LINK: u64 = 1 << 1;
    pub const IMAGE: u64 = 1 << 2;
    pub const SELECTED: u64 = 1 << 3;
    pub const STATIC_TEXT: u64 = 1 << 6;
    pub const NOT_ENABLED: u64 = 1 << 8;
    pub const SEARCH_FIELD: u64 = 1 << 10;
    pub const HEADER: u64 = 1 << 16;
    pub const TEXT_ENTRY: u64 = 1 << 18;
    pub const EDITING: u64 = 1 << 21;
    pub const SECURE: u64 = 1 << 24;
    pub const TAB: u64 = 1 << 28;
    pub const TEXT_VIEW: u64 = 1 << 47;
}

/// XCTest's numbers for element types, which accessibility snapshots use too
/// except below 9.
fn kind(raw: &RawNode) -> Kind {
    let has = |bit| raw.traits & bit != 0;
    if raw.class.contains("ActivityIndicator") || raw.base.contains("ActivityIndicator") {
        return Kind::Spinner;
    }
    match raw.automation_type {
        1 => Kind::Application,
        2 => Kind::Window,
        // UIKit's alerts and action sheets both call themselves sheets.
        3 if raw.class.starts_with("_UIAlertController") => Kind::Alert,
        3 => Kind::Sheet,
        6 => Kind::Alert,
        9 if has(traits::LINK) => Kind::Link,
        9 | 84..=88 if has(traits::TAB) => Kind::Tab,
        9 | 13 | 14 | 16 | 17 | 54 | 84..=88 => Kind::Button,
        19 => Kind::Keyboard,
        20 => Kind::Key,
        21 => Kind::NavigationBar,
        24 => Kind::Toolbar,
        26 => Kind::Table,
        32 => Kind::Collection,
        33 => Kind::Slider,
        35 => Kind::Progress,
        36 => Kind::Spinner,
        37 => Kind::SegmentedControl,
        38 | 39 | 51 => Kind::Picker,
        40 | 41 => Kind::Switch,
        42 => Kind::Link,
        43 | 44 => Kind::Image,
        45 => Kind::SearchField,
        46 => Kind::ScrollView,
        49 | 50 => Kind::TextField,
        52 => Kind::TextView,
        58 => Kind::WebView,
        75 => Kind::Cell,
        // Apps that draw their own controls, and web pages, say what an
        // element is through traits alone.
        _ if has(traits::TEXT_ENTRY) && has(traits::SEARCH_FIELD) => Kind::SearchField,
        _ if has(traits::TEXT_ENTRY) && has(traits::TEXT_VIEW) => Kind::TextView,
        _ if has(traits::TEXT_ENTRY) => Kind::TextField,
        _ if has(traits::TAB) => Kind::Tab,
        _ if has(traits::LINK) => Kind::Link,
        _ if has(traits::BUTTON) => Kind::Button,
        48 => Kind::Text,
        _ if has(traits::STATIC_TEXT) || has(traits::HEADER) => Kind::Text,
        _ if has(traits::IMAGE) => Kind::Image,
        _ => Kind::Other,
    }
}

impl Kind {
    /// Whether it shows only the part of its content inside its own frame.
    fn clips(self) -> bool {
        matches!(
            self,
            Kind::ScrollView | Kind::Table | Kind::Collection | Kind::WebView
        )
    }
}

/// Text that says something, or `None`.
fn text(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// What a raw element became.
#[derive(Clone, Copy)]
struct Placed {
    /// Its own index in the tree, or that of its closest ancestor in it.
    node: Option<usize>,
    /// The area it and its ancestors leave visible.
    clip: Option<Rect>,
    /// It repeats an element already in the tree, as does all it contains.
    repeated: bool,
    /// What its frame and those in it are relative to.
    on: Coordinates,
    /// The layer it is in, by its place among them.
    layer: Option<usize>,
    drawn: Drawn,
}

/// Where on the app's screen the frames of a process that draws a part of it
/// belong. It gives them from the corner of its own part.
#[derive(Clone, Copy, Default)]
struct Drawn {
    /// What to add to a frame.
    by: (f64, f64),
    /// The part that another process is about to draw in, as the app says.
    host: Option<Rect>,
    /// It is the placeholder of that process.
    placeholder: bool,
    /// Its part doesn't fit what it drew, so nothing says where that is.
    lost: Option<Rect>,
}

impl Drawn {
    /// Whether what is in it are the windows of a process that has the whole
    /// screen.
    fn fills(&self, screen: Rect) -> bool {
        self.placeholder && self.host.is_some_and(|h| h.is_near(&screen, 2.0))
    }

    fn moved(&self, r: Rect) -> Rect {
        Rect::new(r.x + self.by.0, r.y + self.by.1, r.width, r.height)
    }

    /// Of `raw`, which is in the part that is `self`.
    fn to(mut self, raw: &RawNode, page: Option<Page>, screen: Rect) -> Self {
        let frame = raw.rect();
        // One that has the whole screen gives places on the screen, also in
        // its smaller windows.
        if self.placeholder
            && let Some(host) = self.host.take()
            && !host.is_near(&screen, 2.0)
        {
            let fits = |a: f64, b: f64| (a - b).abs() <= 2.0;
            match frame {
                Some(f) if fits(host.width, f.width) && fits(host.height, f.height) => {
                    self.by = (host.x - f.x, host.y - f.y);
                }
                _ => self.lost = Some(host),
            }
        }
        match page {
            Some(Page::Off(x, y)) => self.by = (self.by.0 + x, self.by.1 + y),
            Some(Page::Lost(view)) => self.lost = Some(self.moved(view)),
            None => {}
        }
        self.placeholder = raw.class == PLACEHOLDER;
        if raw.class == HOST {
            self.host = frame.map(|f| self.moved(f));
        }
        self
    }
}

/// What an app's own tree has in place of what another process draws.
const PLACEHOLDER: &str = "AXRemoteElement";
/// The view in which an app shows another process's part.
const HOST: &str = "_UISceneHostingView";
/// No bar over a web page is higher.
const HIGHEST_BAR: f64 = 200.0;

/// Where a web page is that isn't where it says.
#[derive(Clone, Copy)]
enum Page {
    /// This far from there.
    Off(f64, f64),
    /// Somewhere in this view.
    Lost(Rect),
}

/// The pages in Safari's sheet that aren't where they say, by the element that
/// holds the page.
///
/// One that has just loaded may leave out the bar above it, for as long as
/// nothing moves it. The view it is in knows better: the middle that it gives
/// is that of the whole page, however far that goes on.
fn misplaced_pages(nodes: &[RawNode]) -> HashMap<usize, Page> {
    let class = |at: usize| nodes[at].class.as_str();
    let up = |at: usize| nodes[at].parent.filter(|p| *p < at);
    let mut known = HashSet::new();
    let mut found = HashMap::new();
    for (at, page) in nodes.iter().enumerate() {
        let is_page = page.class == "WebAccessibilityObjectWrapper";
        let holder = (up(at).filter(|p| is_page && class(*p) == page.class))
            .and_then(up)
            .filter(|p| class(*p) == "WKAccessibilityWebPageObject");
        // The first one is the document.
        let Some(holder) = holder.filter(|h| known.insert(*h)) else {
            continue;
        };
        let around = || std::iter::successors(up(holder), |p| up(*p));
        let view = around().find(|p| class(*p) == "WKContentView");
        if !around().any(|p| class(p) == "_SFWebView") {
            continue;
        }
        let (Some(area), Some(view)) = (page.rect(), view.map(|v| &nodes[v])) else {
            continue;
        };
        let (Some(part), Some([x, y])) = (view.rect(), view.point) else {
            continue;
        };
        let (x, y) = (x - area.center().x, y - area.center().y);
        if x.abs() <= 2.0 && y.abs() <= 2.0 {
            continue;
        }
        let leaves_out_bar = (area.y - part.y).abs() <= 2.0 || area.y.abs() <= 2.0;
        let is_bar = |by: f64| (-2.0..HIGHEST_BAR).contains(&by);
        found.insert(
            holder,
            match leaves_out_bar && is_bar(x) && is_bar(y) {
                true => Page::Off(x, y),
                false => Page::Lost(part),
            },
        );
    }
    found
}

/// The placeholders without contents that stand beside one with them. A
/// process may have more than one window in its part, and names only what is
/// in the first.
fn spare_placeholders(nodes: &[RawNode]) -> HashSet<usize> {
    let is_placeholder = |at: &usize| nodes.get(*at).is_some_and(|n| n.class == PLACEHOLDER);
    let read: HashSet<usize> = (nodes.iter().filter_map(|n| n.parent))
        .filter(is_placeholder)
        .collect();
    let beside: HashSet<usize> = (read.iter().filter_map(|at| nodes[*at].parent))
        .filter(|p| nodes[*p].class == "_UIScenePresentationView")
        .collect();
    (nodes.iter().enumerate())
        .filter(|(at, n)| is_placeholder(at) && !read.contains(at) && n.unread)
        .filter(|(_, n)| n.parent.is_some_and(|p| beside.contains(&p)))
        .map(|(at, _)| at)
        .collect()
}

/// The parts in which a web page or Safari itself is still to come. Until the
/// page's process has started, a web view has no placeholder for it, and
/// Safari's sheet has nothing but an empty bar until Safari has. Then there is
/// a document with nothing in it, as an empty page has for good, so only
/// Safari's word that it loads tells.
fn loading(nodes: &[RawNode]) -> HashSet<usize> {
    const WEB: &str = "WebAccessibilityObjectWrapper";
    let class = |at: usize| nodes.get(at).map_or("", |n| n.class.as_str());
    let up = |at: usize| nodes.get(at)?.parent;
    let mut holds: HashMap<usize, Vec<usize>> = HashMap::new();
    for (at, node) in nodes.iter().enumerate() {
        if let Some(parent) = node.parent {
            holds.entry(parent).or_default().push(at);
        }
    }
    let is_loading = |at: usize| {
        let held = holds.get(&at).map_or(&[][..], Vec::as_slice);
        match class(at) {
            "SFSafariLaunchPlaceholderView" => true,
            "WKContentView" => held.is_empty(),
            "WKScrollView" => (held.iter()).all(|h| {
                matches!(
                    class(*h),
                    "_UITouchPassthroughView" | "_UIScrollViewScrollIndicator"
                )
            }),
            WEB if held.is_empty() => {
                let is_document = up(at).is_some_and(|p| {
                    class(p) == WEB
                        && up(p).is_some_and(|p| class(p) == "WKAccessibilityWebPageObject")
                });
                let mut around = std::iter::successors(up(at), |p| up(*p));
                is_document
                    && around.any(|p| {
                        let id = nodes[p].identifier.as_deref().unwrap_or_default();
                        class(p) == "_SFBrowserView" && id.contains("IsPageLoaded=false")
                    })
            }
            _ => false,
        }
    };
    (0..nodes.len()).filter(|at| is_loading(*at)).collect()
}

/// What an app presents in one of its windows: its own screen first, then each
/// sheet, popover, menu, alert or further screen over all before it. The tree
/// lists them beside one another.
struct Layer {
    /// The window, by its place in the snapshot, as is the next.
    window: usize,
    at: usize,
    what: &'static str,
    /// The first text in it.
    title: Option<String>,
    /// It has contents. UIKit may keep one that has none.
    says_something: bool,
    /// Where a sheet or a popover is.
    front: Option<Rect>,
    /// A tap beside it closes it, so nothing before it takes any.
    closes: bool,
}

const SHEET: &str = "a sheet";
/// What UIKit names the area beside a sheet or a popover, in any language.
const CLOSES: &str = "PopoverDismissRegion";

impl Layer {
    fn starts(raw: &RawNode) -> Option<&'static str> {
        match raw.class.as_str() {
            "UITransitionView" => Some("another screen"),
            "_UIContextMenuContainerView" => Some("a menu"),
            _ => None,
        }
    }

    /// Notes one of the elements in it.
    fn has(&mut self, raw: &RawNode, kind: Kind) {
        if raw.identifier.as_deref() == Some(CLOSES) {
            self.closes = true;
            return;
        }
        match kind {
            Kind::Sheet => self.what = SHEET,
            Kind::Alert => self.what = "an alert",
            _ if raw.class == "_UIPopoverView" => self.what = "a popover",
            _ => {}
        }
        let named = text(raw.label.clone()).is_some();
        self.says_something |= named || raw.unread || !matches!(kind, Kind::Other | Kind::Sheet);
        if self.title.is_none() && matches!(kind, Kind::Text | Kind::Alert) {
            self.title = text(raw.label.clone());
        }
    }

    /// The part it covers of what is before it on a screen of `bounds`.
    ///
    /// A sheet that is closed only by the app looks the same as one beside
    /// which the app can be used, so of either only what it is over is.
    fn covers(&self, bounds: Rect) -> Rect {
        let whole = |s: &Rect| s.width >= bounds.width * 0.95 && s.height >= bounds.height * 0.85;
        match self.front {
            Some(sheet) if self.what == SHEET && !self.closes && !whole(&sheet) => sheet,
            _ => bounds,
        }
    }

    fn name(&self) -> String {
        match &self.title {
            Some(title) => format!("{} ({title:?})", self.what),
            None => self.what.to_owned(),
        }
    }
}

/// The area of what is in the layer `own`, for one that isn't in a sheet or a
/// popover, such as a date picker's calendar. What fills the screen only to
/// hold the rest doesn't count.
fn contents(nodes: &[Node], within: &[Option<usize>], own: usize, bounds: Rect) -> Option<Rect> {
    let holds: HashSet<usize> = nodes.iter().filter_map(|n| n.parent).collect();
    (nodes.iter().zip(within).enumerate())
        .filter(|(_, (n, layer))| **layer == Some(own) && !closes(n))
        .filter_map(|(at, (n, _))| Some((at, n.visible?)))
        .filter(|(at, area)| !holds.contains(at) || !area.is_near(&bounds, 1.0))
        .map(|(_, area)| area)
        .reduce(|all, area| all.union(&area))
}

fn closes(node: &Node) -> bool {
    node.identifier.as_deref() == Some(CLOSES)
}

/// Takes from what each of `nodes` shows the part that a later one of the
/// `layers` covers. `within` has the layer of each node.
fn cover(nodes: &mut [Node], within: &[Option<usize>], layers: &[Layer], bounds: Rect) {
    let fronts: Vec<Option<Rect>> = (layers.iter().enumerate())
        .map(|(own, l)| l.front.or_else(|| contents(nodes, within, own, bounds)))
        .collect();
    for (node, own) in nodes.iter_mut().zip(within) {
        let Some(own) = *own else { continue };
        if let Some(front) = fronts[own].filter(|_| closes(node)) {
            node.visible = node.visible.and_then(|area| area.without(&front));
            if node.visible.is_none() {
                node.behind = Some(layers[own].name());
            }
        }
        let over = (layers[own + 1..].iter())
            .filter(|l| l.window == layers[own].window && l.says_something);
        for layer in over {
            let Some(area) = node.visible else { break };
            node.visible = area.without(&layer.covers(bounds));
            if node.visible.is_none() {
                node.behind = Some(layer.name());
            }
        }
    }
}

/// What the frames in a snapshot are relative to.
#[derive(Clone, Copy)]
enum Coordinates {
    Interface,
    /// The unrotated panel, however the interface is turned on it.
    Panel,
    /// A window that lies on its side, with the interface's left edge along
    /// its top.
    LeftOnTop(Rect),
    /// The same with the interface's left edge along its bottom.
    LeftAtBottom(Rect),
}

impl Coordinates {
    fn of(raw: &RawTree, screen: &Screen) -> Self {
        // The system's own shell, which shows alerts and the home screen.
        if raw
            .nodes
            .first()
            .is_some_and(|app| app.base == "UISystemShellApplication")
        {
            return Coordinates::Panel;
        }
        // On the inner screen of a folding iPhone, UIKit turns the frames of an
        // app in landscape around the wrong corner. That leaves its windows
        // beside the screen by the difference of the screen's sides.
        let Size { width, height } = screen.size();
        let offset = width - height;
        if screen.size() == screen.panel || offset <= 0.0 {
            return Coordinates::Interface;
        }
        let windows = raw
            .nodes
            .iter()
            .filter(|n| n.parent == Some(0) && kind(n) == Kind::Window)
            .filter_map(RawNode::rect);
        for window in windows {
            if window.is_near(&Rect::new(offset, 0.0, height, width), 1.0) {
                return Coordinates::LeftOnTop(window);
            }
            if window.is_near(&Rect::new(0.0, -offset, height, width), 1.0) {
                return Coordinates::LeftAtBottom(window);
            }
        }
        Coordinates::Interface
    }

    /// Those of `window`, in an app of these coordinates. The keyboard's may
    /// not turn with the interface, on an iPad with iOS 26 among others.
    /// `keyboard` is what it shows of one.
    fn of_window(self, window: Rect, keyboard: Option<Rect>, screen: &Screen) -> Self {
        let Size { width, height } = screen.panel;
        if !matches!(self, Coordinates::Interface)
            || !window.is_near(&Rect::new(0.0, 0.0, width, height), 1.0)
        {
            return self;
        }
        let left_upright = match screen.rotation {
            Rotation::Upright => false,
            // The window's size is the same either way, but a keyboard as wide
            // as the screen is always at its bottom.
            Rotation::UpsideDown => keyboard.is_some_and(|keys| {
                keys.width > width * 0.9 && keys.y < height - (keys.y + keys.height)
            }),
            Rotation::Clockwise | Rotation::Counterclockwise => true,
        };
        if left_upright {
            Coordinates::Panel
        } else {
            self
        }
    }

    fn to_interface(self, frame: Rect, screen: &Screen) -> Rect {
        let Rect {
            x,
            y,
            width,
            height,
        } = frame;
        match self {
            Coordinates::Interface => frame,
            Coordinates::Panel => screen.from_panel(frame),
            Coordinates::LeftOnTop(window) => {
                let right = window.x + window.width;
                Rect::new(y - window.y, right - x - width, height, width)
            }
            Coordinates::LeftAtBottom(window) => {
                let bottom = window.y + window.height;
                Rect::new(bottom - y - height, x - window.x, height, width)
            }
        }
    }
}

/// Whether a menu folds back to where it came from, and no button is there.
/// On iOS 27 the buttons of a bar are gone from the tree while a menu of one
/// is open, and come back only once it has folded back, which is up to a
/// second after the picture is at rest.
fn is_closing(raw: &RawTree) -> bool {
    let shown = |class: &str| raw.nodes.iter().any(|n| n.class == class);
    if shown("_UIContextMenuContainerView") || !shown("UIKit._UIMorphAnimationContainerView") {
        return false;
    }
    // `UIKit.MagicMorphView`, or `_UIMagicMorphView` before iOS 27.
    let ends = raw
        .nodes
        .iter()
        .filter(|n| n.class.ends_with("MagicMorphView"));
    let mut ends = ends.filter_map(RawNode::rect).peekable();
    let is_there = |area: Rect| {
        (raw.nodes.iter().filter(|n| kind(n) == Kind::Button))
            .any(|n| n.rect().is_some_and(|r| r.intersection(&area).is_some()))
    };
    ends.peek().is_some() && !ends.any(is_there)
}

/// The keyboards shown, by each node they are in.
fn keyboards(nodes: &[RawNode]) -> HashMap<usize, Rect> {
    let mut found = HashMap::new();
    for node in nodes.iter().filter(|n| kind(n) == Kind::Keyboard) {
        let Some(area) = node.rect() else { continue };
        let around = std::iter::successors(node.parent, |at| nodes.get(*at)?.parent);
        found.extend(around.map(|at| (at, area)));
    }
    found
}

/// Builds the tree from a snapshot, leaving out views that name nothing and
/// decorations. `first_number` is added to the helper's numbers, so that
/// those of a restarted helper are new.
pub fn build_tree(raw: RawTree, screen: Screen, first_number: u32) -> UiTree {
    let bounds = screen.bounds();
    let closing = is_closing(&raw);
    let coordinates = Coordinates::of(&raw, &screen);
    let mut placed: Vec<Placed> = Vec::with_capacity(raw.nodes.len());
    let mut nodes: Vec<Node> = Vec::new();
    let mut unseen = Vec::new();
    let mut seen = HashSet::new();
    let mut labels: HashMap<usize, (Kind, String)> = HashMap::new();

    let keyboards = keyboards(&raw.nodes);
    let pages = misplaced_pages(&raw.nodes);
    let spare = spare_placeholders(&raw.nodes);
    let loading = loading(&raw.nodes);
    let windows: HashSet<usize> = (raw.nodes.iter().enumerate())
        .filter(|(_, n)| kind(n) == Kind::Window)
        .map(|(at, _)| at)
        .collect();
    let mut layers: Vec<Layer> = Vec::new();
    let mut within: Vec<Option<usize>> = Vec::new();

    for (at, mut raw_node) in raw.nodes.into_iter().enumerate() {
        raw_node.unread = raw_node.unread && !spare.contains(&at) || loading.contains(&at);
        let up = match raw_node.parent {
            Some(parent) => placed.get(parent).copied(),
            None => None,
        }
        .unwrap_or(Placed {
            node: None,
            clip: Some(bounds),
            repeated: false,
            on: coordinates,
            layer: None,
            drawn: Drawn::default(),
        });
        let number = raw_node.number.unwrap_or(0);
        let repeated = up.repeated || (number != 0 && !seen.insert(number));
        if repeated {
            placed.push(Placed { repeated, ..up });
            continue;
        }

        let is_outer = raw_node.parent == Some(0) || up.drawn.fills(bounds);
        let drawn = up.drawn.to(&raw_node, pages.get(&at).copied(), bounds);
        let window = raw_node.parent.filter(|p| windows.contains(p));
        let layer = match (window, Layer::starts(&raw_node)) {
            (Some(window), Some(what)) => {
                layers.push(Layer {
                    window,
                    at,
                    what,
                    title: None,
                    says_something: false,
                    front: None,
                    closes: false,
                });
                Some(layers.len() - 1)
            }
            _ => up.layer,
        };
        // The first one of a window has a view of this class as well.
        let is_sheet = raw_node.class == "UIDropShadowView"
            && layer.is_some_and(|l| {
                let first = layers.iter().position(|o| o.window == layers[l].window);
                first != Some(l) && raw_node.parent == Some(layers[l].at)
            });
        let kind = match is_sheet {
            true => Kind::Sheet,
            false => kind(&raw_node),
        };
        if let Some(layer) = layer {
            layers[layer].has(&raw_node, kind);
        }
        let on = match raw_node.rect() {
            Some(window) if kind == Kind::Window && is_outer => {
                up.on
                    .of_window(window, keyboards.get(&at).copied(), &screen)
            }
            _ => up.on,
        };
        let frame = match (raw_node.parent, on) {
            // The shell gives the size of the device's main screen here, and
            // an app that of the interface.
            (None, Coordinates::Panel) => Some(bounds),
            (None, _) => raw_node.rect(),
            _ => raw_node
                .rect()
                .map(|frame| on.to_interface(drawn.moved(frame), &screen)),
        };
        // All that is known of something lost is the part it is in.
        let lost = drawn.lost.map(|part| on.to_interface(part, &screen));
        let frame = frame.filter(|_| lost.is_none());
        if let Some(layer) = layer.filter(|_| is_sheet || raw_node.class == "_UIPopoverView") {
            layers[layer].front = frame;
        }
        let point = raw_node.point.and_then(|[x, y]| {
            let at = on.to_interface(drawn.moved(Rect::new(x, y, 0.0, 0.0)), &screen);
            let (at, middle) = (Point { x: at.x, y: at.y }, frame?.center());
            let is_apart = (at.x - middle.x).abs() > 1.0 || (at.y - middle.y).abs() > 1.0;
            is_apart.then_some(at)
        });
        let visible = up.clip.and_then(|clip| frame.or(lost)?.intersection(&clip));
        // A table makes some rows before they come into view, and what is in
        // them isn't laid out yet: it says it is at the top of the table.
        let clip = if kind.clips() || kind == Kind::Cell && visible.is_none() {
            visible
        } else {
            up.clip
        };
        if raw_node.unread && visible.is_some() {
            unseen.push(Unseen {
                element: up.node.map(|n| nodes[n].element),
                frame: visible,
                reason: UnseenReason::OtherProcess,
            });
        }

        let secure = raw_node.traits & traits::SECURE != 0;
        let label = text(raw_node.label);
        let identifier = text(raw_node.identifier);
        let placeholder = text(raw_node.placeholder);
        // An empty field reports its placeholder as its value.
        let held = raw_node.value.filter(|v| Some(v) != placeholder.as_ref());
        let (value, secret_len) = if secure {
            (None, Some(held.map_or(0, |v| v.chars().count())))
        } else if kind.is_text_input() {
            (Some(held.unwrap_or_default()), None)
        } else {
            (text(held), None)
        };

        let decoration = raw_node.class.contains("ScrollIndicator")
            || kind == Kind::Text
                && value.is_none()
                && up
                    .node
                    .and_then(|n| labels.get(&n))
                    .is_some_and(|(outer, name)| {
                        *outer != Kind::Text && Some(name) == label.as_ref()
                    });
        let says_something =
            kind != Kind::Other || label.is_some() || value.is_some() || identifier.is_some();
        if decoration || !says_something || number == 0 {
            placed.push(Placed {
                clip,
                on,
                layer,
                drawn,
                ..up
            });
            continue;
        }

        if let Some(label) = &label {
            labels.insert(nodes.len(), (kind, label.clone()));
        }
        let element = ElementRef {
            number: first_number + number,
            fingerprint: Fingerprint::of(&raw_node.class, identifier.as_deref(), label.as_deref()),
        };
        placed.push(Placed {
            node: Some(nodes.len()),
            clip,
            repeated: false,
            on,
            layer,
            drawn,
        });
        within.push(layer);
        nodes.push(Node {
            element,
            parent: up.node,
            kind,
            class: raw_node.class,
            identifier,
            label,
            value,
            placeholder,
            frame,
            visible,
            point,
            behind: None,
            layer,
            unplaced: lost.is_some(),
            secure,
            secret_len,
            editing: raw_node.traits & traits::EDITING != 0,
            selected: raw_node.traits & traits::SELECTED != 0,
            disabled: raw_node.traits & traits::NOT_ENABLED != 0,
        });
    }

    cover(&mut nodes, &within, &layers, bounds);
    let names_something = nodes.iter().any(|n| {
        !matches!(n.kind, Kind::Application | Kind::Window | Kind::Other)
            || n.kind == Kind::Other && n.label.is_some()
    });
    if !names_something && unseen.is_empty() {
        unseen.push(Unseen {
            element: nodes.first().map(|n| n.element),
            frame: Some(bounds),
            reason: UnseenReason::NothingExposed,
        });
    }
    without_empty_windows(UiTree {
        process: raw.pid,
        screen,
        nodes,
        unseen,
        truncated: raw.truncated,
        closing,
    })
}

/// Leaves out windows with neither a name nor contents. The system and UIKit
/// keep many, and make and remove them without anything to see.
fn without_empty_windows(tree: UiTree) -> UiTree {
    let parents = tree.nodes.iter().filter_map(|n| n.parent);
    let parents: HashSet<u32> = parents.map(|p| tree.nodes[p].element.number).collect();
    tree.retain(|n| {
        n.kind != Kind::Window
            || n.label.is_some()
            || n.identifier.is_some()
            || parents.contains(&n.element.number)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::screen;
    use crate::tree::Scope;
    use serde_json::json;

    fn built(nodes: serde_json::Value) -> UiTree {
        let raw = serde_json::from_value(json!({"pid": 7, "nodes": nodes, "truncated": false}));
        build_tree(raw.unwrap(), screen(), 1000)
    }

    fn app(rest: impl IntoIterator<Item = serde_json::Value>) -> UiTree {
        let app = json!({"ref": 1, "class": "UIApplication", "label": "App", "type": 1,
            "frame": [0, 0, 400, 800]});
        built([app].into_iter().chain(rest).collect())
    }

    /// An app's list at y 200 and 600, and over it what `over` makes, whose
    /// first element has the reference 20 and is in the window.
    fn presenting(over: impl IntoIterator<Item = serde_json::Value>) -> UiTree {
        let button = |number: u32, y: u32| {
            json!({"ref": number, "parent": 3, "class": "UIButton", "type": 9, "label": "Add",
                "traits": 1, "frame": [300, y, 40, 20]})
        };
        let window = json!({"ref": 2, "parent": 0, "class": "UIWindow", "type": 2,
            "frame": [0, 0, 400, 800]});
        let own = |number: u32, parent: u32, class: &str| json!({"ref": number, "parent": parent, "class": class, "frame": [0, 0, 400, 800]});
        let screen = [
            window,
            own(3, 1, "UITransitionView"),
            own(4, 2, "UIDropShadowView"),
            button(5, 200),
            button(6, 600),
        ];
        app(screen.into_iter().chain(over))
    }

    /// A view that says nothing, a child of the element at `parent`.
    fn view(number: u32, parent: u32, class: &str, frame: [u32; 4]) -> serde_json::Value {
        json!({"ref": number, "parent": parent, "class": class, "frame": frame})
    }

    fn says(number: u32, parent: u32, text: &str, y: u32) -> serde_json::Value {
        json!({"ref": number, "parent": parent, "class": "UILabel", "type": 48, "label": text,
            "frame": [100, y, 90, 20]})
    }

    /// Which of the two buttons are on the screen, and what they are behind.
    fn adds(t: &UiTree) -> Vec<(bool, Option<&str>)> {
        (t.nodes.iter().filter(|n| n.name() == "Add"))
            .map(|n| (n.is_on_screen(), n.behind.as_deref()))
            .collect()
    }

    const WHOLE: [u32; 4] = [0, 0, 400, 800];
    /// A place in the snapshot of [`presenting`].
    const WINDOW: u32 = 1;
    const OVER: u32 = 6;

    #[test]
    fn a_sheet_covers_what_it_is_over_and_the_rest_if_a_tap_there_closes_it() {
        let sheet = |frame, closes: bool| {
            let mut region = view(21, OVER, "UIDimmingView", WHOLE);
            if closes {
                region["id"] = "PopoverDismissRegion".into();
                region["label"] = "dismiss popup".into();
            }
            presenting([
                view(20, WINDOW, "UITransitionView", WHOLE),
                region,
                view(22, OVER, "UIDropShadowView", frame),
                says(23, OVER + 2, "New item", 500),
            ])
        };
        let half = [8, 400, 384, 392];
        let behind = Some("a sheet (\"New item\")");
        assert_eq!(adds(&sheet(half, true)), [(false, behind); 2]);
        assert_eq!(adds(&sheet(half, false)), [(true, None), (false, behind)]);
        // What closes it is tapped beside it.
        let t = sheet(half, true);
        let region = t.nodes.iter().find(|n| n.name() == "dismiss popup");
        let beside = Rect::new(0.0, 0.0, 400.0, 400.0);
        assert_eq!(region.unwrap().visible, Some(beside));
        // One as tall as the screen allows leaves only the clock.
        let tall = sheet([0, 60, 400, 740], false);
        assert_eq!(adds(&tall), [(false, behind); 2]);
        let sheets = |t: &UiTree| t.nodes.iter().filter(|n| n.kind == Kind::Sheet).count();
        assert_eq!([sheets(&tall), sheets(&presenting([]))], [1, 0]);
        assert!(
            tall.nodes
                .iter()
                .any(|n| n.name() == "New item" && n.is_on_screen())
        );
        assert_eq!(adds(&presenting([])), [(true, None); 2]);
    }

    #[test]
    fn what_closes_a_date_pickers_calendar_is_tapped_beside_it() {
        // As a compact date picker opens it, in no popover's view.
        let calendar = |frame: [u32; 4]| {
            let [x, y, width, _] = frame;
            let mut region = view(24, OVER, "UIAccessibilityElement", WHOLE);
            region["id"] = "PopoverDismissRegion".into();
            region["label"] = "dismiss popup".into();
            let t = presenting([
                view(20, WINDOW, "UITransitionView", WHOLE),
                json!({"ref": 21, "parent": OVER, "class": "UIDatePicker", "type": 51,
                    "frame": frame}),
                json!({"ref": 22, "parent": OVER + 1, "class": "UICollectionView", "type": 32,
                    "frame": [x, y + 80, width, 230]}),
                json!({"ref": 23, "parent": OVER + 2, "class": "_UICalendarDateViewCell",
                    "type": 75, "label": "Thursday 31. December", "frame": [x + 140, y + 270, 40, 40]}),
                region,
            ]);
            let region = t.nodes.iter().find(|n| closes(n)).unwrap();
            (region.visible, region.behind.is_some())
        };
        let below = Rect::new(0.0, 470.0, 400.0, 330.0);
        assert_eq!(calendar([50, 138, 320, 332]), (Some(below), false));
        // Nowhere beside it.
        assert_eq!(calendar([0, 5, 400, 790]), (None, true));
    }

    #[test]
    fn a_popover_a_menu_and_a_further_screen_cover_everything() {
        for (layer, inner, what) in [
            ("UITransitionView", "_UIPopoverView", "a popover (\"Hi\")"),
            ("UITransitionView", "UIView", "another screen (\"Hi\")"),
            ("_UIContextMenuContainerView", "UIView", "a menu (\"Hi\")"),
        ] {
            let t = presenting([
                view(20, WINDOW, layer, WHOLE),
                view(21, OVER, inner, [50, 50, 100, 100]),
                says(22, OVER + 1, "Hi", 60),
            ]);
            assert_eq!(adds(&t), [(false, Some(what)); 2]);
        }
    }

    #[test]
    fn a_layer_with_nothing_in_it_and_one_of_another_window_cover_nothing() {
        let empty = [
            view(20, WINDOW, "UITransitionView", WHOLE),
            view(21, OVER, "UIView", WHOLE),
        ];
        assert_eq!(adds(&presenting(empty)), [(true, None); 2]);
        let mut window = view(20, 0, "UIWindow", WHOLE);
        window["type"] = 2.into();
        let other = [
            window,
            view(21, OVER, "UITransitionView", WHOLE),
            says(22, OVER + 1, "Toast", 60),
        ];
        assert_eq!(adds(&presenting(other)), [(true, None); 2]);
    }

    #[test]
    fn views_that_name_nothing_are_left_out_and_keep_their_contents() {
        let t = app([
            json!({"ref": 2, "parent": 0, "class": "UIView", "frame": [0, 0, 400, 800]}),
            json!({"ref": 3, "parent": 1, "class": "UIButton", "type": 9, "label": "Go",
                "id": "go", "traits": 1, "frame": [10, 10, 50, 20]}),
            json!({"ref": 4, "parent": 2, "class": "UIButtonLabel", "type": 48, "label": "Go",
                "traits": 64, "frame": [12, 12, 20, 16]}),
        ]);
        let shown: Vec<_> = t.nodes.iter().map(|n| (n.kind, n.name())).collect();
        assert_eq!(shown, [(Kind::Application, "App"), (Kind::Button, "Go")]);
        assert_eq!(t.nodes[1].parent, Some(0));
        assert_eq!(t.nodes[1].element.number, 1003);
        assert!(t.unseen.is_empty());
    }

    /// Where a button of `app` is, measured on an iPhone Duo's inner screen.
    fn placed(app: &str, rotation: Rotation, window: [f64; 4], button: [f64; 4]) -> Rect {
        let inner = Screen {
            panel: Size {
                width: 669.0,
                height: 951.0,
            },
            rotation,
            ..screen()
        };
        let Size { width, height } = inner.size();
        let nodes = json!([
            {"ref": 1, "class": "App", "base": app, "type": 1, "frame": [0, 0, width, height]},
            {"ref": 2, "parent": 0, "class": "UIWindow", "type": 2, "frame": window},
            {"ref": 3, "parent": 1, "class": "UIButton", "type": 9, "label": "Go",
                "frame": button},
        ]);
        let raw = json!({"pid": 7, "nodes": nodes, "truncated": false});
        let tree = build_tree(serde_json::from_value(raw).unwrap(), inner, 0);
        assert_eq!(tree.nodes[1].frame, Some(inner.bounds()), "{rotation:?}");
        tree.nodes[2].frame.unwrap()
    }

    #[test]
    fn an_app_turned_around_the_wrong_corner_is_placed_where_it_is_shown() {
        let app = "UIApplication";
        let shown = Rect::new(0.0, 0.0, 60.0, 40.0);
        let beside = [282.0, 0.0, 669.0, 951.0];
        let button = [911.0, 0.0, 40.0, 60.0];
        assert_eq!(
            placed(app, Rotation::Counterclockwise, beside, button),
            shown
        );
        let above = [0.0, -282.0, 669.0, 951.0];
        let button = [0.0, 609.0, 40.0, 60.0];
        assert_eq!(placed(app, Rotation::Clockwise, above, button), shown);
        // Other devices have the interface's own frames.
        let window = [0.0, 0.0, 951.0, 669.0];
        let button = [0.0, 0.0, 60.0, 40.0];
        assert_eq!(placed(app, Rotation::Clockwise, window, button), shown);
    }

    #[test]
    fn the_systems_shell_is_placed_from_the_panels_coordinates() {
        let shell = "UISystemShellApplication";
        let window = [0.0, 0.0, 669.0, 951.0];
        let at = |rotation, button| placed(shell, rotation, window, button);
        let button = [190.0, 543.0, 140.0, 48.0];
        assert_eq!(
            at(Rotation::Upright, button),
            Rect::new(190.0, 543.0, 140.0, 48.0)
        );
        assert_eq!(
            at(Rotation::UpsideDown, [339.0, 360.0, 140.0, 48.0]),
            Rect::new(190.0, 543.0, 140.0, 48.0)
        );
        assert_eq!(
            at(Rotation::Counterclockwise, [361.0, 480.0, 48.0, 140.0]),
            Rect::new(331.0, 361.0, 140.0, 48.0)
        );
        assert_eq!(
            at(Rotation::Clockwise, [260.0, 331.0, 48.0, 140.0]),
            Rect::new(331.0, 361.0, 140.0, 48.0)
        );
    }

    #[test]
    fn a_window_left_upright_in_a_turned_app_is_placed_by_itself() {
        let turned = |rotation| Screen {
            panel: Size {
                width: 834.0,
                height: 1210.0,
            },
            rotation,
            ..screen()
        };
        let nodes = json!([
            {"ref": 1, "class": "App", "base": "UIApplication", "type": 1,
                "frame": [0, 0, 1210, 834]},
            {"ref": 2, "parent": 0, "class": "UIWindow", "type": 2, "frame": [0, 0, 1210, 834]},
            {"ref": 3, "parent": 1, "class": "UIButton", "type": 9, "label": "Go",
                "frame": [10, 20, 100, 40]},
            {"ref": 4, "parent": 0, "class": "UITextEffectsWindow", "type": 2,
                "frame": [0, 0, 834, 1210]},
            {"ref": 5, "parent": 3, "class": "UIButton", "type": 9, "label": "Key",
                "frame": [3, 0, 370, 1210]},
        ]);
        for rotation in [Rotation::Clockwise, Rotation::Counterclockwise] {
            let screen = turned(rotation);
            let raw = json!({"pid": 7, "nodes": nodes, "truncated": false});
            let tree = build_tree(serde_json::from_value(raw).unwrap(), screen, 0);
            let frame = |name| {
                let node = tree.nodes.iter().find(|n| n.name() == name);
                node.unwrap().frame.unwrap()
            };
            assert_eq!(frame("Go"), Rect::new(10.0, 20.0, 100.0, 40.0));
            let key = screen.from_panel(Rect::new(3.0, 0.0, 370.0, 1210.0));
            assert_eq!(frame("Key"), key, "{rotation:?}");
            assert_eq!((key.width, key.height), (1210.0, 370.0));
        }
    }

    #[test]
    fn a_keyboard_left_upright_is_at_the_bottom_of_an_upside_down_screen() {
        let keyboard = |rotation, y: f64| {
            let screen = Screen {
                rotation,
                ..screen()
            };
            let Size { width, height } = screen.panel;
            let nodes = json!([
                {"ref": 1, "class": "App", "base": "UIApplication", "type": 1,
                    "frame": [0, 0, width, height]},
                {"ref": 2, "parent": 0, "class": "UIWindow", "type": 2,
                    "frame": [0, 0, width, height]},
                {"ref": 3, "parent": 1, "class": "UIKeyboard", "type": 19,
                    "frame": [0, y, width, 300]},
            ]);
            let raw = json!({"pid": 7, "nodes": nodes, "truncated": false});
            let tree = build_tree(serde_json::from_value(raw).unwrap(), screen, 0);
            let keys = tree.nodes.iter().find(|n| n.kind == Kind::Keyboard);
            keys.unwrap().frame.unwrap().y
        };
        let bottom = screen().panel.height - 300.0;
        assert_eq!(keyboard(Rotation::UpsideDown, 0.0), bottom);
        assert_eq!(keyboard(Rotation::UpsideDown, bottom), bottom);
        assert_eq!(keyboard(Rotation::Upright, bottom), bottom);
    }

    #[test]
    fn empty_windows_are_left_out_and_alerts_are_told_apart() {
        let window = |n: u32| {
            json!({"ref": n, "parent": 0, "class": "UIWindow", "type": 2,
            "frame": [0, 0, 400, 800]})
        };
        let t = app([
            window(2),
            window(3),
            json!({"ref": 4, "parent": 2, "class": "_UIAlertControllerPhoneTVMacView",
                "type": 3, "label": "Sure?", "frame": [50, 300, 300, 200]}),
            json!({"ref": 5, "parent": 3, "class": "UIButton", "type": 9, "label": "OK",
                "frame": [60, 400, 100, 40]}),
            json!({"ref": 6, "parent": 2, "class": "SomeSheet", "type": 3,
                "frame": [0, 0, 400, 800]}),
        ]);
        let kinds: Vec<_> = t.nodes.iter().map(|n| (n.kind, n.parent)).collect();
        assert_eq!(
            kinds,
            [
                (Kind::Application, None),
                (Kind::Window, Some(0)),
                (Kind::Alert, Some(1)),
                (Kind::Button, Some(2)),
                (Kind::Sheet, Some(1)),
            ]
        );
    }

    #[test]
    fn rows_scrolled_out_of_their_table_are_not_on_screen() {
        let row = |n: u32, y: f64| {
            json!({"ref": n, "parent": 1, "class": "Cell", "type": 75, "label": format!("Row {n}"),
                "frame": [0, y, 400, 40]})
        };
        let t = app([
            json!({"ref": 2, "parent": 0, "class": "UITableView", "type": 26,
                "frame": [0, 100, 400, 300]}),
            row(3, 50.0),
            row(4, 380.0),
            row(5, 500.0),
        ]);
        let on_screen: Vec<_> = t.nodes[2..].iter().map(Node::is_on_screen).collect();
        assert_eq!(on_screen, [false, true, false]);
        assert_eq!(
            t.nodes[3].visible,
            Some(Rect::new(0.0, 380.0, 400.0, 20.0)),
            "clipped to the table"
        );
        assert_eq!(t.scoped(Scope::OnScreen).nodes.len(), 3);
    }

    #[test]
    fn what_is_in_a_row_out_of_view_is_too_wherever_it_says_it_is() {
        let t = app([
            json!({"ref": 2, "parent": 0, "class": "UITableView", "type": 26,
                "frame": [0, 0, 400, 800]}),
            json!({"ref": 3, "parent": 1, "class": "Cell", "type": 75,
                "frame": [0, 900, 400, 40]}),
            json!({"ref": 4, "parent": 2, "class": "UILabel", "type": 48, "label": "Zoo",
                "frame": [0, 0, 100, 20]}),
        ]);
        assert_eq!(t.nodes[3].label.as_deref(), Some("Zoo"));
        assert!(!t.nodes[3].is_on_screen());
    }

    #[test]
    fn a_secure_field_gives_up_only_its_length() {
        let field = |value: &str| {
            app([
                json!({"ref": 2, "parent": 0, "class": "UITextField", "type": 50, "id": "pw",
                "placeholder": "Secret", "value": value, "traits": 0x1040000u64,
                "frame": [0, 0, 10, 10]}),
            ])
        };
        let filled = field("hunter2");
        assert!(filled.nodes[1].secure && filled.nodes[1].kind == Kind::TextField);
        assert_eq!(filled.nodes[1].value, None);
        assert_eq!(filled.nodes[1].secret_len, Some(7));
        assert!(!format!("{filled:?}").contains("hunter2"));
        assert_eq!(field("Secret").nodes[1].secret_len, Some(0));
    }

    #[test]
    fn an_empty_field_does_not_hold_its_placeholder() {
        let t = app([
            json!({"ref": 2, "parent": 0, "class": "UITextField", "type": 49,
            "placeholder": "Name", "value": "Name", "traits": 0x240000, "frame": [0, 0, 10, 10]}),
        ]);
        assert_eq!(t.nodes[1].value.as_deref(), Some(""));
        assert_eq!(t.nodes[1].placeholder.as_deref(), Some("Name"));
        assert!(t.focused().is_some());
    }

    #[test]
    fn content_of_another_process_is_reported_when_it_was_not_read() {
        let remote = |frame: [f64; 4]| {
            app([
                json!({"ref": 2, "parent": 0, "class": "WKWebView", "type": 58, "id": "web",
                    "frame": frame}),
                json!({"ref": 3, "parent": 1, "class": "AXRemoteElement", "type": 83,
                    "frame": frame, "unread": true}),
            ])
        };
        let t = remote([0.0, 100.0, 400.0, 700.0]);
        assert_eq!(t.unseen.len(), 1);
        assert_eq!(t.unseen[0].reason, UnseenReason::OtherProcess);
        assert_eq!(t.unseen[0].element, Some(t.nodes[1].element));
        let below = remote([0.0, 900.0, 400.0, 700.0]);
        assert!(below.unseen.is_empty(), "it isn't on the screen");
    }

    /// A share sheet at y 500, whose process says its part is `drawn` large.
    fn shared(drawn: [f64; 4]) -> UiTree {
        let part = [10.0, 500.0, 380.0, 300.0];
        let own = |number: u32, parent: u32, class: &str, frame: [f64; 4]| json!({"ref": number, "parent": parent, "class": class, "frame": frame});
        app([
            own(2, 0, "_UISceneHostingView", part),
            own(3, 1, "_UIScenePresentationView", part),
            // It may give its size in pixels.
            own(4, 2, "AXRemoteElement", [0.0, 0.0, 760.0, 600.0]),
            own(5, 3, "UITransitionView", drawn),
            json!({"ref": 6, "parent": 4, "class": "UICollectionViewCell", "type": 75,
                "label": "Copy", "frame": [20.0, 200.0, 80.0, 90.0], "point": [60.0, 230.0]}),
            json!({"ref": 7, "parent": 2, "class": "AXRemoteElement", "frame": part,
                "unread": true}),
        ])
    }

    #[test]
    fn what_another_process_draws_is_where_its_part_is() {
        let t = shared([0.0, 0.0, 380.0, 300.0]);
        let copy = t.nodes.iter().find(|n| n.name() == "Copy").unwrap();
        assert_eq!(copy.frame, Some(Rect::new(30.0, 700.0, 80.0, 90.0)));
        assert_eq!(copy.point, Some(Point { x: 70.0, y: 730.0 }));
        assert!(!copy.unplaced);
        // Its other window has nothing to read.
        assert!(t.unseen.is_empty());
        // One that says where it is on the screen is left there.
        let t = shared([10.0, 500.0, 380.0, 300.0]);
        let copy = t.nodes.iter().find(|n| n.name() == "Copy").unwrap();
        assert_eq!(copy.frame, Some(Rect::new(20.0, 200.0, 80.0, 90.0)));
    }

    #[test]
    fn what_does_not_fit_the_part_it_is_in_has_no_place() {
        let t = shared([0.0, 0.0, 200.0, 300.0]);
        let copy = t.nodes.iter().find(|n| n.name() == "Copy").unwrap();
        assert!(copy.unplaced && copy.is_on_screen());
        assert_eq!((copy.frame, copy.point), (None, None));
    }

    #[test]
    fn a_process_that_has_the_whole_screen_is_placed_by_the_screen() {
        let screen = Screen {
            panel: Size {
                width: 400.0,
                height: 800.0,
            },
            rotation: Rotation::Clockwise,
            ..screen()
        };
        let all = [0.0, 0.0, 800.0, 400.0];
        let raw = |keys: [f64; 4]| {
            let own = |number: u32, parent: u32, class: &str, frame: [f64; 4]| json!({"ref": number, "parent": parent, "class": class, "frame": frame});
            let mut done = own(7, 5, "_UIButtonBarButton", [700.0, 140.0, 38.0, 36.0]);
            done["type"] = 9.into();
            done["label"] = "Done".into();
            let mut window = own(8, 4, "UIRemoteKeyboardWindow", [0.0, 0.0, 400.0, 800.0]);
            window["type"] = 2.into();
            let mut keyboard = own(9, 7, "UIKeyboardAutomatic", keys);
            keyboard["type"] = 19.into();
            serde_json::from_value(json!({"pid": 1, "truncated": false, "nodes": [
                {"ref": 1, "class": "UIApplication", "type": 1, "frame": all},
                {"ref": 2, "parent": 0, "class": "UIWindow", "type": 2, "frame": all},
                own(3, 1, "_UISceneHostingView", all),
                own(4, 2, "_UIScenePresentationView", all),
                own(5, 3, "AXRemoteElement", all),
                own(6, 4, "UIKeyboardItemContainerView", [0.0, 130.0, 800.0, 68.0]),
                done,
                window,
                keyboard,
            ]}))
            .unwrap()
        };
        // The keyboard's window stays upright.
        let t = build_tree(raw([0.0, 0.0, 200.0, 800.0]), screen, 0);
        assert!(t.nodes.iter().all(|n| !n.unplaced));
        assert_eq!(t.keyboard(), Some(Rect::new(0.0, 200.0, 800.0, 200.0)));
        let done = t.nodes.iter().find(|n| n.name() == "Done").unwrap();
        assert_eq!(done.frame, Some(Rect::new(700.0, 140.0, 38.0, 36.0)));
        // It is below the screen while a hardware keyboard is used.
        let t = build_tree(raw([-226.0, 0.0, 162.0, 800.0]), screen, 0);
        assert_eq!(t.keyboard(), None);
    }

    #[test]
    fn a_page_that_is_still_to_come_is_reported() {
        let all = [0.0, 0.0, 400.0, 800.0];
        let unseen = |classes: &[&str], loaded: bool| {
            let mut nodes = vec![json!({"ref": 2, "parent": 0, "class": "_SFBrowserView",
                "id": format!("BrowserView?IsPageLoaded={loaded}"), "frame": all})];
            nodes.extend((3..).zip(classes).map(
                |(number, class)| json!({"ref": number, "parent": number - 2, "class": class, "frame": all}),
            ));
            let unseen = app(nodes).unseen;
            (unseen
                .iter()
                .filter(|u| u.reason == UnseenReason::OtherProcess))
            .count()
        };
        assert_eq!(
            unseen(&["SFSafariLaunchPlaceholderView", "UINavigationBar"], false),
            1
        );
        assert_eq!(
            unseen(
                &["WKScrollView", "_UITouchPassthroughView", "UIView"],
                false
            ),
            1
        );
        assert_eq!(unseen(&["WKScrollView", "WKContentView"], false), 1);
        let page = [
            "WKScrollView",
            "WKContentView",
            "AXRemoteElement",
            "WKAccessibilityWebPageObject",
            "WebAccessibilityObjectWrapper",
            "WebAccessibilityObjectWrapper",
            "WebAccessibilityObjectWrapper",
        ];
        assert_eq!(unseen(&page[..6], false), 1);
        // Something is there already.
        assert_eq!(unseen(&page, false), 0);
    }

    #[test]
    fn a_page_that_leaves_out_the_bar_above_it_is_put_under_it() {
        // Where the field of a page at `top` is, whose view has its middle at
        // `middle`.
        let user = |web_view: &str, top: f64, middle: f64| {
            let own = |number: u32, class: &str, frame: [f64; 4]| json!({"ref": number, "parent": number - 2, "class": class, "frame": frame});
            let mut view = own(3, "WKContentView", [0.0, 0.0, 400.0, 800.0]);
            view["point"] = json!([200.0, middle]);
            let mut field = own(
                8,
                "WebAccessibilityObjectWrapper",
                [8.0, top + 80.0, 150.0, 20.0],
            );
            field["label"] = "User".into();
            let t = app([
                own(2, web_view, [0.0, 0.0, 400.0, 800.0]),
                view,
                own(4, "AXRemoteElement", [0.0, 0.0, 400.0, 800.0]),
                own(5, "WKAccessibilityWebPageObject", [0.0, top, 400.0, 800.0]),
                own(6, "WebAccessibilityObjectWrapper", [0.0, top, 400.0, 800.0]),
                own(7, "WebAccessibilityObjectWrapper", [0.0, top, 400.0, 600.0]),
                field,
            ]);
            let user = t.nodes.iter().find(|n| n.name() == "User").unwrap();
            assert_eq!(user.unplaced, user.frame.is_none());
            user.frame.map(|f| f.y)
        };
        assert_eq!(user("_SFWebView", 116.0, 416.0), Some(196.0));
        assert_eq!(user("_SFWebView", 0.0, 416.0), Some(196.0));
        // The two disagree on how long the page is.
        assert_eq!(user("_SFWebView", 116.0, 532.0), None);
        assert_eq!(user("_SFWebView", 0.0, 1416.0), None);
        // In an app's own web view the page is right.
        assert_eq!(user("WKWebView", 0.0, 416.0), Some(80.0));
    }

    #[test]
    fn an_app_that_names_nothing_is_reported() {
        let t =
            app([json!({"ref": 2, "parent": 0, "class": "MTKView", "frame": [0, 0, 400, 800]})]);
        assert_eq!(t.unseen[0].reason, UnseenReason::NothingExposed);
    }

    #[test]
    fn an_element_listed_twice_is_kept_once_with_its_contents() {
        let bar = json!({"ref": 2, "parent": 0, "class": "Bar", "label": "Bar"});
        let item =
            |parent: usize| json!({"ref": 3, "parent": parent, "class": "Item", "label": "Item"});
        let t = app([bar.clone(), item(1), bar, item(3)]);
        assert_eq!(t.nodes.len(), 3);
    }

    #[test]
    fn a_web_pages_controls_are_told_by_their_traits() {
        let of = |traits: u64| {
            let raw = RawNode {
                traits,
                ..RawNode::default()
            };
            kind(&raw)
        };
        assert_eq!(of(0x22_0002_0001), Kind::Button);
        assert_eq!(of(0x22_0006_0000), Kind::TextField);
        assert_eq!(of(0x22_0003_0000), Kind::Text);
    }

    #[test]
    fn a_menu_closes_until_a_button_is_where_it_came_from() {
        let window = json!({"ref": 2, "parent": 0, "class": "UIWindow", "type": 2,
            "frame": [0, 0, 400, 800]});
        let at = [279, 66, 44, 36];
        let shown = |classes: &[&str], button: bool| {
            let mut nodes = vec![window.clone()];
            nodes.extend(
                (3..)
                    .zip(classes)
                    .map(|(number, class)| view(number, 1, class, at)),
            );
            if button {
                nodes.push(
                    json!({"ref": 20, "parent": 1, "class": "_UIButtonBarButton",
                    "type": 9, "label": "Sort", "frame": at}),
                );
            }
            app(nodes).closing
        };
        let folds = "UIKit._UIMorphAnimationContainerView";
        for end in ["UIKit.MagicMorphView", "_UIMagicMorphView"] {
            assert!(shown(&[folds, end], false));
            assert!(!shown(&[folds, end], true));
            // It opens.
            assert!(!shown(&[folds, end, "_UIContextMenuContainerView"], false));
        }
        assert!(!shown(&[], false) && !shown(&[folds], false));
    }

    #[test]
    fn a_point_that_is_not_the_middle_is_kept() {
        let picker = |point: [f64; 2]| {
            let picker = json!({"ref": 2, "parent": 0, "class": "UIButton", "type": 9,
                "label": "Priority", "frame": [36, 350, 330, 34], "point": point});
            app([picker]).nodes[1].point
        };
        assert_eq!(picker([201.0, 367.0]), None);
        assert_eq!(picker([331.5, 367.0]), Some(Point { x: 331.5, y: 367.0 }));
    }
}
