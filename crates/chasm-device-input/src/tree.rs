//! The UI tree: what is on the device's screen, as named, typed elements.

use std::fmt;

use crate::geometry::{Point, Rect, Screen};

/// Names one element for as long as its app and the device's helper run.
///
/// The number alone isn't safe to act on: apps reuse views, so after a scroll
/// the same view can show another row. The fingerprint of what the element was
/// when read tells the two apart. It has a text form, `e12-9f3a01`, that
/// carries both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ElementRef {
    pub number: u32,
    pub fingerprint: Fingerprint,
}

/// 24 bits of a hash of an element's class, identifier and label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fingerprint(u32);

impl Fingerprint {
    pub fn of(class: &str, identifier: Option<&str>, label: Option<&str>) -> Self {
        // FNV-1a, whose result, unlike the standard hasher's, is the same in
        // every build, so a ref can be stored.
        let mut hash: u32 = 0x811c_9dc5;
        let mut feed = |byte: u8| hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
        for field in [Some(class), identifier, label] {
            feed(u8::from(field.is_some()));
            field.unwrap_or_default().bytes().for_each(&mut feed);
            feed(0xff);
        }
        Self((hash >> 24) ^ (hash & 0x00ff_ffff))
    }
}

impl fmt::Display for ElementRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{}-{:06x}", self.number, self.fingerprint.0)
    }
}

/// What an element is, for the kinds worth telling apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Application,
    Window,
    Alert,
    Sheet,
    Button,
    Link,
    Text,
    Image,
    TextField,
    SearchField,
    TextView,
    Switch,
    Slider,
    Picker,
    SegmentedControl,
    Tab,
    NavigationBar,
    Toolbar,
    Table,
    Cell,
    Collection,
    ScrollView,
    Keyboard,
    Key,
    WebView,
    Spinner,
    Progress,
    Other,
}

impl Kind {
    /// Whether text can be typed into it.
    pub fn is_text_input(self) -> bool {
        matches!(self, Kind::TextField | Kind::SearchField | Kind::TextView)
    }

    /// Whether it holds one line, where Return acts instead of adding a line.
    pub fn is_one_line(self) -> bool {
        matches!(self, Kind::TextField | Kind::SearchField)
    }
}

/// One element of a [`UiTree`].
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub element: ElementRef,
    /// The index in [`UiTree::nodes`] of the closest enclosing element.
    pub parent: Option<usize>,
    pub kind: Kind,
    /// The class of the view behind it.
    pub class: String,
    pub identifier: Option<String>,
    pub label: Option<String>,
    /// What it holds. Always `None` for a [secure](Self::secure) field.
    pub value: Option<String>,
    pub placeholder: Option<String>,
    pub frame: Option<Rect>,
    /// The part of the frame that is on the screen, not clipped by an
    /// enclosing scroll view and not [behind](Self::behind) anything.
    pub visible: Option<Rect>,
    /// Where the app wants it to be touched, if that isn't its middle: a
    /// picker that is a whole row of a form opens only at its value.
    pub point: Option<Point>,
    /// What the app opened over it, such as `a sheet ("New item")`, if that
    /// leaves nothing of it to see or to touch.
    pub behind: Option<String>,
    /// Which of the app's own screen, a sheet, a popover, a menu and so on it
    /// is in, by a number of its own. Bars lie only over what is in theirs.
    pub layer: Option<usize>,
    /// Another process draws it and where that is on the screen isn't known,
    /// so it has no frame, and `visible` is all it may be in.
    pub unplaced: bool,
    /// A password field. Its text is never read, and text typed into it must
    /// not be recorded.
    pub secure: bool,
    /// How many characters a secure field holds.
    pub secret_len: Option<usize>,
    /// It has the keyboard's input.
    pub editing: bool,
    pub selected: bool,
    pub disabled: bool,
}

impl Node {
    pub fn is_on_screen(&self) -> bool {
        self.visible.is_some()
    }

    /// Whether it is part of a web page, and not a view of the app.
    pub fn is_web_content(&self) -> bool {
        self.class.starts_with("WebAccessibility")
    }

    /// The best name for it in a message.
    pub fn name(&self) -> &str {
        self.label
            .as_deref()
            .or(self.identifier.as_deref())
            .unwrap_or(&self.class)
    }
}

/// Part of the screen whose content the tree can't show.
#[derive(Clone, Debug, PartialEq)]
pub struct Unseen {
    /// The closest element that is in the tree.
    pub element: Option<ElementRef>,
    pub frame: Option<Rect>,
    pub reason: UnseenReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnseenReason {
    /// Another process draws it, such as a web page or an extension, and that
    /// process didn't answer.
    OtherProcess,
    /// The app names nothing at all: a game, a canvas, or an app that exposes
    /// nothing to accessibility.
    NothingExposed,
}

/// What is on the screen at one moment, parents before children.
#[derive(Clone, Debug, PartialEq)]
pub struct UiTree {
    /// The process shown in front, which is the system's while one of its
    /// alerts is up.
    pub process: i32,
    pub screen: Screen,
    pub nodes: Vec<Node>,
    pub unseen: Vec<Unseen>,
    /// The app has more elements than one read returns.
    pub truncated: bool,
    /// A menu folds back into the button it came from, which with its
    /// neighbours isn't in the tree until it has.
    pub closing: bool,
}

/// What takes the keys that are pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Focus {
    /// The process in front, or 0 while there is none.
    pub process: i32,
    pub taker: Taker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taker {
    /// Nothing that says so. An app's own view that takes keys, such as one
    /// for a passcode, says nothing either.
    Nothing,
    Field,
    SecureField,
    /// Something that isn't a text field.
    Other,
}

/// Which elements a tree has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// Only those at least partly visible on the screen.
    #[default]
    OnScreen,
    /// Also those scrolled out of view or outside the screen.
    Everything,
}

impl UiTree {
    pub fn get(&self, number: u32) -> Option<&Node> {
        self.nodes.iter().find(|n| n.element.number == number)
    }

    /// The text input that has the keyboard.
    pub fn focused(&self) -> Option<&Node> {
        self.nodes.iter().find(|n| n.editing)
    }

    /// The area of the on-screen keyboard with the bars above and below its
    /// keys, or `None` while it isn't shown.
    pub fn keyboard(&self) -> Option<Rect> {
        self.keyboard_window().map(|(_, area)| area)
    }

    /// The window that has the keyboard, or what is in its place, and the
    /// [keyboard's area](Self::keyboard).
    pub(crate) fn keyboard_window(&self) -> Option<(usize, Rect)> {
        let keys = self
            .nodes
            .iter()
            .position(|n| n.kind == Kind::Keyboard && n.is_on_screen())?;
        let top_of = |mut at: usize| {
            // One that belongs to another process is in a window of the app.
            while self.nodes[at].kind != Kind::Window
                && let Some(parent) = self.nodes[at].parent.filter(|p| *p != 0)
            {
                at = parent;
            }
            at
        };
        let window = top_of(keys);
        let screen = self.screen.size();
        let mut area = self.nodes[keys].visible?;
        for (at, node) in self.nodes.iter().enumerate() {
            let Some(part) = node.visible else { continue };
            // The window itself covers the screen, and so may a view in it.
            if part.height >= screen.height * 0.9 || top_of(at) != window {
                continue;
            }
            area = area.union(&part);
        }
        Some((window, area))
    }

    /// Whether the app has laid itself out for another screen than this one,
    /// as it does for up to a second while the device turns or folds.
    ///
    /// Only its windows tell. After a folding iPhone opens, the application's
    /// own frame stays that of the other orientation, and the system's shell
    /// has windows for both screens at any time.
    pub(crate) fn is_between_screens(&self) -> bool {
        let screen = self.screen.size();
        let mut windows = self
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Window)
            .filter_map(|n| n.frame)
            .peekable();
        windows.peek().is_some()
            && windows.all(|w| w.width > screen.width + 1.0 || w.height > screen.height + 1.0)
    }

    /// The tree limited to `scope`.
    pub fn scoped(self, scope: Scope) -> UiTree {
        match scope {
            Scope::Everything => self,
            Scope::OnScreen => self.retain(Node::is_on_screen),
        }
    }

    /// Drops the elements `keep` refuses, moving their children to the closest
    /// enclosing element that stays.
    pub(crate) fn retain(mut self, keep: impl Fn(&Node) -> bool) -> UiTree {
        // For each old index, where the element or its closest kept ancestor
        // ends up.
        let mut moved: Vec<Option<usize>> = Vec::with_capacity(self.nodes.len());
        let mut nodes: Vec<Node> = Vec::new();
        for mut node in self.nodes {
            let parent = node.parent.and_then(|p| moved[p]);
            if keep(&node) {
                node.parent = parent;
                moved.push(Some(nodes.len()));
                nodes.push(node);
            } else {
                moved.push(parent);
            }
        }
        self.nodes = nodes;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{node, tree};

    #[test]
    fn a_fingerprint_depends_on_which_field_holds_the_text() {
        let id = Fingerprint::of("UILabel", Some("a"), None);
        let label = Fingerprint::of("UILabel", None, Some("a"));
        let empty = Fingerprint::of("UILabel", Some("a"), Some(""));
        assert!(id != label && id != empty && label != empty);
    }

    #[test]
    fn the_keyboards_area_has_the_bar_above_its_keys() {
        let at = |number, kind, parent, area: Rect| {
            let mut n = node(number, kind, "part");
            n.parent = parent;
            n.frame = Some(area);
            n.visible = Some(area);
            n
        };
        let screen = crate::testing::screen().size();
        let whole = Rect::new(0.0, 0.0, screen.width, screen.height);
        let half = screen.height / 2.0;
        let nodes = [
            at(1, Kind::Application, None, whole),
            at(2, Kind::Window, Some(0), whole),
            at(3, Kind::Button, Some(1), Rect::new(0.0, 10.0, 50.0, 20.0)),
            at(4, Kind::Window, Some(0), whole),
            at(
                5,
                Kind::Other,
                Some(3),
                Rect::new(0.0, half - 44.0, 300.0, 44.0),
            ),
            at(
                6,
                Kind::Keyboard,
                Some(3),
                Rect::new(0.0, half, 300.0, 200.0),
            ),
        ];
        let area = Rect::new(0.0, half - 44.0, 300.0, 244.0);
        assert_eq!(tree(nodes.clone()).keyboard(), Some(area));
        assert_eq!(tree(nodes[..5].to_vec()).keyboard(), None);
    }

    #[test]
    fn dropping_an_element_hands_its_children_to_its_parent() {
        let mut hidden = node(2, Kind::Other, "middle");
        hidden.visible = None;
        hidden.parent = Some(0);
        let mut leaf = node(3, Kind::Button, "leaf");
        leaf.parent = Some(1);
        let kept = tree([node(1, Kind::Window, "top"), hidden, leaf]).scoped(Scope::OnScreen);
        let names: Vec<_> = kept.nodes.iter().map(|n| (n.name(), n.parent)).collect();
        assert_eq!(names, [("top", None), ("leaf", Some(0))]);
    }
}
