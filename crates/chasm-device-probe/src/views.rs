//! What was read of an app as parts with their source.

use std::collections::HashMap;
use std::path::Path;

use chasm_protocol::{DevicePart, DevicePlace, DeviceSource, SourceCertainty};

use crate::code::{Code, Declared, short};
use crate::debug_info::{Compiled, Root, sources};
use crate::nib::{Nibs, Origin, readable};
use crate::read::{Node, Raw, Tag, View};
use crate::symbols::{Look, Spot, Symbols, atos};
use crate::tags::{self, Lines};
use crate::{plain, some};

/// Calls told of what led to a view.
pub(crate) const CALLERS: usize = 4;

/// What a device says is on its screen, for what the app's own views don't
/// tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub frame: [f32; 4],
    /// What it is, such as `Button`.
    pub kind: String,
    pub text: Option<String>,
    pub identifier: Option<String>,
}

/// Finds sources, and keeps what it looked up for the next time.
pub struct Resolver {
    symbols: Symbols,
    look: Box<Look>,
    /// The source files of images, by their UUIDs.
    compiled: HashMap<String, Vec<Compiled>>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::with(Box::new(atos))
    }
}

impl Resolver {
    fn with(look: Box<Look>) -> Self {
        Self {
            symbols: Symbols::default(),
            look,
            compiled: HashMap::new(),
        }
    }

    /// The parts of a screen, and what is to be said of them. `shown` stands
    /// in where SwiftUI's views can't be read.
    pub fn resolve(
        &mut self,
        worktree: &Path,
        raw: &Raw,
        shown: &[Shown],
    ) -> (Vec<DevicePart>, Vec<String>) {
        let root = Root::new(worktree);
        let mut calls: HashMap<usize, Vec<u64>> = HashMap::new();
        for call in raw.views.iter().flat_map(|v| &v.from) {
            if let [image, offset] = call[..] {
                calls.entry(image as usize).or_default().push(offset);
            }
        }
        let mut compiled = Vec::new();
        for image in &raw.images {
            if let Some(offsets) = calls.get(&image.image) {
                (self.symbols).learn(&*self.look, &image.path, &image.uuid, offsets);
            }
        }
        // An app with SwiftUI alone calls no UIKit, so its images aren't
        // told with calls. All of the app's are looked at.
        for image in &raw.images {
            let known = (self.compiled.entry(image.uuid.clone()))
                .or_insert_with(|| sources(Path::new(&image.path)).unwrap_or_default());
            compiled.extend(known.iter().cloned());
        }
        let code = Code::read(&root, &compiled);
        let nibs = if raw.views.iter().any(|v| v.nib.is_some()) {
            Nibs::find(&root).origins(&raw.views)
        } else {
            HashMap::new()
        };
        let screen = Screen {
            symbols: &self.symbols,
            root: &root,
            raw,
            code,
            nibs,
            parts: Vec::new(),
            of_view: HashMap::new(),
            lines: HashMap::new(),
            shown,
        };
        screen.resolve()
    }
}

struct Screen<'a> {
    symbols: &'a Symbols,
    root: &'a Root,
    raw: &'a Raw,
    code: Code,
    nibs: HashMap<u32, Origin>,
    parts: Vec<DevicePart>,
    /// A view's part.
    of_view: HashMap<u32, u32>,
    /// The exact lines in a hosting view.
    lines: HashMap<u32, Lines>,
    shown: &'a [Shown],
}

/// The app's SwiftUI view whose `body` made something.
#[derive(Clone, Debug)]
struct Body {
    name: String,
    /// It can only be this one.
    sure: bool,
}

impl Screen<'_> {
    fn resolve(mut self) -> (Vec<DevicePart>, Vec<String>) {
        let mut inner: HashMap<Option<u32>, Vec<&View>> = HashMap::new();
        for view in &self.raw.views {
            inner.entry(view.parent).or_default().push(view);
        }
        let mut nodes: HashMap<u32, Vec<&Node>> = HashMap::new();
        for node in &self.raw.nodes {
            nodes.entry(node.host).or_default().push(node);
        }
        let mut tags: HashMap<u32, Vec<&Tag>> = HashMap::new();
        for tag in &self.raw.tags {
            tags.entry(tag.host).or_default().push(tag);
        }
        // Each with the SwiftUI view that it is in.
        let mut left: Vec<(&View, Option<Body>)> = Vec::new();
        left.extend(
            inner
                .get(&None)
                .into_iter()
                .flatten()
                .rev()
                .map(|v| (*v, None)),
        );
        // Whether SwiftUI names views of the app's, and where any is from. The
        // system's own bars are SwiftUI in other apps too.
        let (mut swiftui, mut placed) = (false, false);
        while let Some((view, body)) = left.pop() {
            let part = self.view(view, body.as_ref());
            let mut within = vec![(view.frame, body)];
            let start = self.parts.len();
            if let Some(nodes) = nodes.get(&view.view) {
                self.nodes(view, part, nodes, &mut within);
            } else if self.raw.unread.contains(&view.view) {
                self.stand_in(view, part, within[0].1.as_ref());
            }
            if let Some(tags) = tags.get(&view.view) {
                self.tagged(view, part, start, tags);
            }
            let nodes = nodes.get(&view.view).into_iter().flatten();
            swiftui |= nodes.into_iter().any(|n| !n.apps.is_empty());
            placed |= self.parts[start..].iter().any(|p| p.source.is_some());
            for child in inner.get(&Some(view.view)).into_iter().flatten().rev() {
                // What a SwiftUI view shows with UIKit has its place.
                let body = (within.iter().rev())
                    .find(|(frame, _)| holds(frame, &child.frame))
                    .unwrap_or(&within[0]);
                left.push((child, body.1.clone()));
            }
        }
        for part in &mut self.parts {
            if let Some(source) = &mut part.source {
                source.edited = self.code.edited(&source.at.file);
            }
        }
        let mut notes = Vec::new();
        if self.raw.cut {
            notes.push("The screen has more views than are told here.".to_owned());
        }
        if self.raw.untold {
            notes.push("Exact lines couldn't be read from the app this time.".to_owned());
        }
        // With exact lines nothing there is a guess.
        let unread = self.raw.unread.iter();
        if unread.filter(|v| !tags.contains_key(v)).count() > 0 {
            notes.push(format!(
                "SwiftUI wouldn't say what is in a part of this screen, so sources there are \
                 guesses. {EXACT_LINES}"
            ));
        } else if swiftui && !placed && !self.raw.untold {
            // As under an `if` with a transition at the root of a window.
            notes.push(format!(
                "SwiftUI didn't say which of the app's views are on this screen. {EXACT_LINES}"
            ));
        }
        (self.parts, notes)
    }

    // UIKit

    fn view(&mut self, view: &View, body: Option<&Body>) -> u32 {
        let parent = view.parent.and_then(|p| self.of_view.get(&p)).copied();
        let source = self.source(view, parent, body);
        let number = self.parts.len() as u32;
        self.of_view.insert(view.view, number);
        self.parts.push(DevicePart {
            parent,
            name: plain(short(&readable(&view.class))),
            text: some(view.text.as_deref()),
            identifier: some(view.id.as_deref()),
            frame: view.seen.unwrap_or(view.frame),
            draws: view.draws,
            source,
        });
        number
    }

    fn source(
        &mut self,
        view: &View,
        parent: Option<u32>,
        body: Option<&Body>,
    ) -> Option<DeviceSource> {
        // The app's own class that it is, or that has it.
        let owner = view.own.first().or(view.owner.as_ref());
        let name = owner.map(|o| short(&readable(o)).to_owned());
        let declared = name.as_deref().and_then(|n| self.code.declared(n));
        let declared = declared.filter(|d| !d.one_of_several);
        let around = parent.and_then(|p| self.parts[p as usize].source.clone());
        let mut source = DeviceSource {
            at: DevicePlace::default(),
            certainty: SourceCertainty::Near,
            view: name.as_deref().map(plain),
            declared: declared.as_ref().map(|d| d.at.clone()),
            callers: Vec::new(),
            uses: Vec::new(),
            edited: false,
        };
        let calls = self.calls(view);
        let from_nib = self.nibs.get(&view.view).cloned();
        if let Some(origin) = from_nib {
            source.callers = calls.places;
            source.callers.truncate(CALLERS);
            (source.at, source.certainty) = match origin {
                Origin::Element(at) => (at, SourceCertainty::Line),
                Origin::Inside(at) => (at, SourceCertainty::Near),
                Origin::File(at) => (at, SourceCertainty::File),
            };
            return Some(source);
        }
        let exact = calls.direct;
        let mut places = calls.places.into_iter();
        let made = places.next();
        source.callers = places.take(CALLERS).collect();
        if exact && let Some(at) = made {
            source.at = at;
            source.certainty = SourceCertainty::Line;
            return Some(source);
        }
        if view.root || !view.own.is_empty() {
            // The view of a controller, or one of the app's classes that
            // something else made.
            if let Some(declared) = declared {
                source.at = declared.at;
                source.certainty = SourceCertainty::File;
                source.declared = None;
                return Some(source);
            }
        }
        if let Some(source) = self.line_around(view) {
            return Some(source);
        }
        if let Some(body) = body {
            return self.in_body(body);
        }
        if let Some(mut around) = around {
            // A part of something made there.
            around.certainty = around.certainty.min(SourceCertainty::Near);
            around.uses.clear();
            return Some(around);
        }
        source.at = made?;
        Some(source)
    }

    /// The project's code that led to a view, innermost first.
    fn calls(&self, view: &View) -> Calls {
        let own: Vec<String> = (view.own.iter())
            .map(|c| short(&readable(c)).to_owned())
            .collect();
        let mut calls = Calls {
            places: Vec::new(),
            direct: view.direct,
        };
        for call in &view.from {
            let [image, offset] = call[..] else { continue };
            let image = self.raw.images.iter().find(|i| i.image == image as usize);
            let spot = image.and_then(|i| self.symbols.get(&i.uuid, offset));
            let Some(spot) = spot else { continue };
            let Some(at) = self.place(spot) else {
                // Someone else's code in the app, which was asked for it.
                if calls.places.is_empty() && spot.file.is_some() {
                    calls.direct = false;
                }
                continue;
            };
            if calls.places.is_empty() && own.iter().any(|c| is_init(&spot.function, c)) {
                continue;
            }
            if calls.places.last() != Some(&at) {
                calls.places.push(at);
            }
        }
        calls
    }

    fn place(&self, spot: &Spot) -> Option<DevicePlace> {
        if matches!(spot.function.as_str(), "main" | "$main") || spot.function.contains(".$main") {
            return None;
        }
        Some(DevicePlace {
            file: self.root.own(spot.file.as_deref()?)?,
            line: Some(spot.line),
            column: None,
            function: some(Some(&spot.function)),
        })
    }

    // SwiftUI

    /// Something that the `body` of a view of the app's made.
    fn in_body(&mut self, body: &Body) -> Option<DeviceSource> {
        let Declared { at, body: line, .. } = self.code.declared(&body.name)?;
        let elsewhere = line.is_some_and(|l| Some(l) != at.line);
        let declared = elsewhere.then(|| at.clone());
        Some(DeviceSource {
            at: DevicePlace {
                line: line.or(at.line),
                column: None,
                ..at
            },
            certainty: if body.sure {
                SourceCertainty::File
            } else {
                SourceCertainty::Guess
            },
            view: Some(plain(short(&body.name))),
            declared,
            callers: Vec::new(),
            uses: self.code.uses(&body.name),
            edited: false,
        })
    }

    /// Adds the SwiftUI views of `host`, and to `within` where each is and
    /// what made it.
    fn nodes(
        &mut self,
        host: &View,
        host_part: u32,
        nodes: &[&Node],
        within: &mut Vec<([f32; 4], Option<Body>)>,
    ) {
        let mut inner: HashMap<Option<u32>, Vec<usize>> = HashMap::new();
        let mut numbered: HashMap<u32, &Node> = HashMap::new();
        for (i, node) in nodes.iter().enumerate() {
            inner.entry(node.parent).or_default().push(i);
            numbered.insert(node.node, node);
        }
        let scrolled: Vec<&View> = (self.raw.views.iter())
            .filter(|v| {
                readable(&v.class) == "SwiftUI.PlatformGroupContainer" && self.in_host(v, host)
            })
            .collect();
        let seen = host.seen.unwrap_or(host.frame);
        let start = Around {
            part: host_part,
            body: within[0].1.clone(),
            shift: Some([0., 0.]),
            clip: seen,
            written: None,
        };
        let mut left: Vec<(usize, Around)> = Vec::new();
        for i in inner.get(&None).into_iter().flatten() {
            left.push((*i, start.clone()));
        }
        while let Some((i, mut around)) = left.pop() {
            let node = nodes[i];
            let above = node.parent.and_then(|p| numbered.get(&p));
            let followed = (around.written.take()).and_then(|w| self.follow(&w, node));
            (around.body, around.written) = match followed {
                Some((None, next)) => (around.body, next),
                Some((made, _)) => (made, None),
                None => (self.body(node, above.copied(), around.body), None),
            };
            if above.is_some_and(|a| head_is_scroll(&a.kind)) {
                // Places in what scrolls are from its own corner.
                let size = node.frame.map(|f| [f[2], f[3]]);
                let content = scrolled.iter().find(|v| {
                    size.is_some_and(|s| near(s[0], v.frame[2]) && near(s[1], v.frame[3]))
                });
                around.shift = content.zip(node.frame).map(|(c, f)| {
                    around.clip = meet(&around.clip, &self.scroll_view(c));
                    [c.frame[0] - f[0], c.frame[1] - f[1]]
                });
            }
            let frame = node.frame.zip(around.shift).map(|(f, by)| {
                let there = [f[0] + by[0], f[1] + by[1], f[2], f[3]];
                (there, meet(&there, &around.clip))
            });
            if let Some((whole, frame)) = frame {
                within.push((whole, around.body.clone()));
                let first = |i: usize| inner.get(&Some(nodes[i].node)).map_or(&[][..], |v| v);
                if frame[2] > 0.
                    && frame[3] > 0.
                    && let Some(name) = shown_name(node, nodes, &first, i)
                {
                    let source = around.body.clone().and_then(|b| self.in_body(&b));
                    let source = source.or_else(|| self.of_host(host_part));
                    let part = self.parts.len() as u32;
                    self.parts.push(DevicePart {
                        parent: Some(around.part),
                        draws: !HOLDERS.contains(&name),
                        name: plain(name),
                        frame,
                        source,
                        ..DevicePart::default()
                    });
                    self.label(part as usize, &whole);
                    around.part = part;
                }
            }
            let children = inner.get(&Some(node.node)).map_or(&[][..], |c| c);
            let kinds: Vec<&str> = children.iter().map(|c| head(&nodes[*c].kind)).collect();
            let listed = listed(&node.kind, &kinds);
            for (at, child) in children.iter().enumerate() {
                let written = match &listed {
                    Some(listed) => Some(listed[at].to_owned()),
                    None => around.written.clone().filter(|_| children.len() == 1),
                };
                let around = around.clone();
                left.push((*child, Around { written, ..around }));
            }
        }
    }

    /// The line that made the hosting view, for what is of no view of the
    /// app's.
    fn of_host(&self, host: u32) -> Option<DeviceSource> {
        let mut source = self.parts[host as usize].source.clone()?;
        source.certainty = source.certainty.min(SourceCertainty::Near);
        Some(source)
    }

    fn in_host(&self, view: &View, host: &View) -> bool {
        self.above(view).any(|v| v.view == host.view)
    }

    fn above(&self, view: &View) -> impl Iterator<Item = &View> {
        let by_number = |n: u32| self.raw.views.iter().find(|v| v.view == n);
        std::iter::successors(view.parent.and_then(by_number), move |v| {
            by_number(v.parent.filter(|p| *p < v.view)?)
        })
    }

    /// What is seen of the view that `content` scrolls in.
    fn scroll_view(&self, content: &View) -> [f32; 4] {
        let view = self.above(content).next().unwrap_or(content);
        view.seen.unwrap_or(view.frame)
    }

    /// Whose `body` made `node`, which was written as the type `written`:
    /// the view of the app's that this is, or none if it was written where
    /// what it is in was, and then what is in it as far as that is known.
    /// `None` if the type doesn't lead to the node.
    fn follow(&mut self, written: &str, node: &Node) -> Option<(Option<Body>, Option<String>)> {
        let kind = head(&node.kind);
        let mut written = written;
        loop {
            let name = head(written);
            if self.has_body(name) {
                let name = name.to_owned();
                return Some((Some(Body { name, sure: true }), None));
            }
            if name == kind {
                return Some((None, None));
            }
            if name != MODIFIED {
                return None;
            }
            // SwiftUI tells the modifier, if at all, with the content in it.
            let mut both = arguments(written);
            let (content, modifier) = (both.next()?, both.next()?);
            if head(modifier) == kind {
                return Some((None, Some(content.to_owned())));
            }
            written = content;
        }
    }

    /// Whose `body` made `node`, which is in `above`, itself made by
    /// `outer`. SwiftUI leaves views out that have no state, so this goes by
    /// which of the app's views are in the types.
    fn body(&mut self, node: &Node, above: Option<&Node>, outer: Option<Body>) -> Option<Body> {
        let kind = head(&node.kind);
        if node.apps.iter().any(|a| a == kind) && self.has_body(kind) {
            return Some(Body {
                name: kind.to_owned(),
                sure: true,
            });
        }
        let Some(above) = above else { return outer };
        let mut left: Vec<&String> = (above.apps.iter())
            .filter(|a| !node.apps.contains(a) && head(&above.kind) != a.as_str())
            .collect();
        left.retain(|a| self.has_body(a));
        // A modifier's type names what it adds. What is in it can as well be
        // what it was put on, and is for one that shows its view elsewhere.
        let modifier = short(head(&above.kind));
        if modifier.starts_with("NavigationDestination") {
            return outer;
        }
        if modifier.ends_with("Modifier") && !left.is_empty() {
            return outer.map(|b| Body { sure: false, ..b });
        }
        // One that the type above lists by its own name isn't in another.
        let listed = arguments(&above.kind).any(|a| head(a) == kind);
        match left.as_slice() {
            [] => outer,
            _ if listed => outer,
            [one] => Some(Body {
                name: (*one).clone(),
                sure: true,
            }),
            // Several of them are listed: the one that writes such a view, if
            // that is one. SwiftUI's own means are written by none.
            _ => {
                let mut writes = (left.iter()).filter(|a| self.code.body_has(a, short(kind)));
                match (writes.next(), writes.next()) {
                    (Some(one), None) => Some(Body {
                        name: (*one).clone(),
                        sure: false,
                    }),
                    _ => outer,
                }
            }
        }
    }

    /// Puts the exact lines of `host` with its parts from `start` on.
    fn tagged(&mut self, host: &View, part: u32, start: usize, tags: &[&Tag]) {
        let clip = host.seen.unwrap_or(host.frame);
        let (root, code) = (self.root, &mut self.code);
        let lines = tags::put(&mut self.parts, start, part, &clip, tags, root, code);
        self.lines.insert(host.view, lines);
        for at in start..self.parts.len() {
            if self.parts[at].text.is_none() {
                let frame = self.parts[at].frame;
                self.label(at, &frame);
            }
        }
    }

    /// The exact line of the SwiftUI view that a view of UIKit's is part of.
    fn line_around(&self, view: &View) -> Option<DeviceSource> {
        let hosts = self.above(view).filter_map(|v| self.lines.get(&v.view));
        hosts.into_iter().find_map(|l| l.around(&view.frame))
    }

    fn has_body(&mut self, name: &str) -> bool {
        self.code.declared(name).is_some_and(|d| d.body.is_some())
    }

    /// Gives a part the text that the device tells there, and the line that
    /// has the text if there is one.
    fn label(&mut self, part: usize, whole: &[f32; 4]) {
        let it = &self.parts[part];
        if !matches!(
            it.name.as_str(),
            "Text" | "Image" | "TextField" | "Button" | "Toggle"
        ) {
            return;
        }
        let there = (self.shown.iter()).find(|s| {
            (0..4).all(|i| (s.frame[i] - whole[i]).abs() <= 1.5)
                && (s.text.is_some() || s.identifier.is_some())
        });
        let Some(there) = there else { return };
        self.name(part, &there.clone());
    }

    fn name(&mut self, part: usize, shown: &Shown) {
        let text = some(shown.text.as_deref());
        let part = &mut self.parts[part];
        part.identifier = part.identifier.take().or(some(shown.identifier.as_deref()));
        let Some(source) = &mut part.source else {
            part.text = text;
            return;
        };
        let written = [&text, &part.identifier].into_iter().flatten();
        let written = written
            .filter(|_| source.certainty < SourceCertainty::Near)
            .find_map(|t| self.code.written(&source.at.file, t));
        if let Some(at) = written {
            let declared = std::mem::replace(&mut source.at, at);
            source.declared.get_or_insert(declared);
            source.certainty = SourceCertainty::Guess;
        }
        part.text = text;
    }

    /// Parts for what the device tells is in a view that can't be read.
    fn stand_in(&mut self, host: &View, host_part: u32, body: Option<&Body>) {
        let clip = host.seen.unwrap_or(host.frame);
        let mut shown: Vec<_> = (self.shown.iter())
            .map(|s| (s, meet(&s.frame, &clip)))
            .filter(|(_, f)| f[2] > 0. && f[3] > 0.)
            .collect();
        // What is over what isn't told, so the smaller ones are.
        shown.sort_by(|(_, a), (_, b)| (b[2] * b[3]).total_cmp(&(a[2] * a[3])));
        for (there, frame) in shown {
            let guess = body.map(|b| Body {
                sure: false,
                ..b.clone()
            });
            let source = guess.and_then(|b| self.in_body(&b));
            let source = source.or_else(|| self.of_host(host_part));
            self.parts.push(DevicePart {
                parent: Some(host_part),
                name: plain(&there.kind),
                frame,
                draws: true,
                source,
                ..DevicePart::default()
            });
            self.name(self.parts.len() - 1, there);
        }
    }
}

/// How an app gets exact lines for its SwiftUI views, as notes say it.
pub const EXACT_LINES: &str = "For exact lines, set `devices.exact_lines: true` in .chasm.yaml, \
                               then build with `chasm device build` and install that.";

struct Calls {
    places: Vec<DevicePlace>,
    direct: bool,
}

#[derive(Clone)]
struct Around {
    part: u32,
    body: Option<Body>,
    /// From SwiftUI's places to the screen's, if known.
    shift: Option<[f32; 2]>,
    clip: [f32; 4],
    /// The type that what comes next was written as, if known.
    written: Option<String>,
}

/// SwiftUI views that only hold or place others.
pub(crate) const HOLDERS: [&str; 21] = [
    "Spacer",
    "HStack",
    "VStack",
    "ZStack",
    "LazyVStack",
    "LazyHStack",
    "LazyVGrid",
    "LazyHGrid",
    "Grid",
    "GridRow",
    "Group",
    "Form",
    "List",
    "Section",
    "ScrollView",
    "GeometryReader",
    "NavigationStack",
    "NavigationSplitView",
    "NavigationView",
    "TabView",
    "LabeledContent",
];

/// A framed node's name for people: its type, or what its wrappers hold.
/// `None` for those that are only SwiftUI's own means.
fn shown_name<'a>(
    node: &'a Node,
    nodes: &[&'a Node],
    inner: &impl Fn(usize) -> &'a [usize],
    at: usize,
) -> Option<&'a str> {
    let kind = head(&node.kind);
    let name = short(kind);
    if node.apps.iter().any(|a| a == kind) {
        return Some(name);
    }
    if PLAIN.contains(&name) || HOLDERS.contains(&name) {
        return Some(name);
    }
    if name.contains("BackgroundShapeModifier") || name.contains("BackgroundStyleModifier") {
        return Some("Background");
    }
    if name == "_ShapeView" || name == "_StrokedShape" {
        return Some("Shape");
    }
    // Which of the two is told only by what is in it.
    let mut left: Vec<usize> = inner(at).to_vec();
    for kind in std::iter::once(&node.kind).chain(std::iter::from_fn(|| {
        let next = left.pop()?;
        if nodes[next].frame.is_none() {
            left.extend(inner(next));
        }
        Some(&nodes[next].kind)
    })) {
        let is = |word: &str| kind.contains(word);
        if name == "ModifiedContent" && is("StyledTextContentView") {
            return Some("Text");
        }
        if name == "ModifiedContent" && is("Image.Resolved") {
            return Some("Image");
        }
    }
    None
}

/// SwiftUI views by the names people write.
const PLAIN: [&str; 26] = [
    "Text",
    "Image",
    "Button",
    "TextField",
    "SecureField",
    "TextEditor",
    "Toggle",
    "Slider",
    "Stepper",
    "Picker",
    "DatePicker",
    "ColorPicker",
    "ProgressView",
    "Gauge",
    "Label",
    "Link",
    "Menu",
    "NavigationLink",
    "Divider",
    "Color",
    "LinearGradient",
    "Canvas",
    "Map",
    "Chart",
    "AsyncImage",
    "Rectangle",
];

/// `A.B` of `A.B<C, D>`.
fn head(kind: &str) -> &str {
    kind.split('<').next().unwrap_or(kind).trim()
}

fn head_is_scroll(kind: &str) -> bool {
    short(head(kind)) == "SystemScrollView"
}

/// The outermost types in `<…>`, and those of a tuple there.
fn arguments(kind: &str) -> impl Iterator<Item = &str> {
    let mut inside = (kind.find('<')).map_or("", |at| kind[at + 1..].trim_end_matches('>'));
    // `HStack<TupleView<(A, B)>>` lists A and B.
    while let Some(rest) = ["SwiftUI.TupleView<(", "SwiftUI.TupleContent<Pack{"]
        .iter()
        .find_map(|t| inside.strip_prefix(t))
    {
        inside = rest;
    }
    let mut depth = 0i32;
    inside
        .split(move |c| {
            match c {
                '<' | '(' | '{' => depth += 1,
                '>' | ')' | '}' => depth -= 1,
                _ => {}
            }
            c == ',' && depth <= 0
        })
        .map(|one| one.trim().trim_end_matches([')', '}']))
}

const MODIFIED: &str = "SwiftUI.ModifiedContent";

/// The types that the children of a container were written as, by its own.
/// SwiftUI tells the last child first. `None` where some may be missing or be
/// several, or if they aren't what the container lists.
fn listed<'a>(container: &'a str, children: &[&str]) -> Option<Vec<&'a str>> {
    if !matches!(short(head(container)), "HStack" | "VStack" | "ZStack") {
        return None;
    }
    let mut written: Vec<&str> = arguments(container).collect();
    written.reverse();
    let fits = |(written, child): (&&str, &&str)| {
        let mut content = *written;
        while head(content) == MODIFIED {
            content = arguments(content).next().unwrap_or_default();
        }
        let name = head(content);
        let one = !matches!(
            short(name),
            "ForEach"
                | "Group"
                | "Section"
                | "TupleView"
                | "TupleContent"
                | "Optional"
                | "EmptyView"
                | "_ConditionalContent"
        );
        // These are always told by their names.
        let known = matches!(
            short(child),
            "Text" | "Image" | "Spacer" | "HStack" | "VStack"
        );
        one && (!known || name == *child || !name.starts_with("SwiftUI."))
    };
    let same = written.len() == children.len() && written.iter().zip(children).all(fits);
    same.then_some(written)
}

/// Whether a function makes an object of class `class`.
fn is_init(function: &str, class: &str) -> bool {
    let objc = function.strip_prefix("-[").and_then(|f| f.split_once(' '));
    if let Some((of, method)) = objc {
        return of == class && method.starts_with("init");
    }
    let function = function.strip_prefix("@objc ").unwrap_or(function);
    let method = function.rsplit_once(&format!("{class}.")).map(|(_, m)| m);
    method.is_some_and(|m| m.starts_with("init(") || m.starts_with("__allocating_init("))
}

pub(crate) fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1.
}

/// Whether a frame has another in it, or is it.
pub(crate) fn holds(outer: &[f32; 4], inner: &[f32; 4]) -> bool {
    outer[0] <= inner[0] + 1.
        && outer[1] <= inner[1] + 1.
        && outer[0] + outer[2] >= inner[0] + inner[2] - 1.
        && outer[1] + outer[3] >= inner[1] + inner[3] - 1.
}

/// What two frames share.
pub(crate) fn meet(a: &[f32; 4], b: &[f32; 4]) -> [f32; 4] {
    let (left, top) = (a[0].max(b[0]), a[1].max(b[1]));
    let right = (a[0] + a[2]).min(b[0] + b[2]);
    let bottom = (a[1] + a[3]).min(b[1] + b[3]);
    [left, top, (right - left).max(0.), (bottom - top).max(0.)]
}

#[cfg(test)]
mod tests {
    use std::fs;

    use SourceCertainty::{File, Guess, Line, Near};

    use super::*;
    use crate::read::Image;

    const LIST: &str = "import UIKit\n\
        final class ListController: UIViewController {\n\
        \x20 let title = UILabel()\n\
        \x20 func cell() { dequeue() }\n\
        }\n\
        final class Cell: UITableViewCell {\n\
        }\n";
    const ROWS: &str = "import SwiftUI\n\
        struct Page: View {\n\
        \x20 var body: some View { ScrollView { Row() } }\n\
        }\n\
        struct Row: View {\n\
        \x20 var body: some View { HStack { Text(\"Open\"); Badge() } }\n\
        }\n\
        struct Badge: View {\n\
        \x20 var body: some View { Text(\"1\") }\n\
        }\n";

    /// What stands for a function and its line at an offset.
    fn look(_: &str, offsets: &[u64]) -> Vec<Spot> {
        let spot = |offset: &u64| {
            let function = match offset {
                60.. => "Cell.init(style:reuseIdentifier:)",
                50.. => "main",
                _ => "ListController.go()",
            };
            Spot {
                function: function.into(),
                file: Some("/gone".into()),
                line: *offset as u32 % 10,
            }
        };
        offsets.iter().map(spot).collect()
    }

    /// The parts of `raw`, with their sources.
    fn resolve(raw: Raw, shown: &[Shown]) -> Vec<DevicePart> {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("App")).unwrap();
        let mut compiled = Vec::new();
        for (name, text) in [("App/List.swift", LIST), ("App/Rows.swift", ROWS)] {
            fs::write(dir.path().join(name), text).unwrap();
            compiled.push(Compiled {
                source: dir.path().join(name),
                object: "gone.o".into(),
                built: None,
            });
        }
        let root = dir.path().to_owned();
        let mut resolver = Resolver::with(Box::new(move |path, offsets| {
            let mut spots = look(path, offsets);
            for spot in &mut spots {
                spot.file = Some(root.join("App/List.swift"));
            }
            spots
        }));
        resolver.compiled.insert("U".into(), compiled);
        let raw = Raw {
            images: vec![Image {
                image: 0,
                path: "/gone".into(),
                uuid: "U".into(),
            }],
            ..raw
        };
        resolver.resolve(dir.path(), &raw, shown).0
    }

    fn told(part: &DevicePart) -> (SourceCertainty, String) {
        let source = part.source.as_ref().unwrap();
        (source.certainty, source.at.to_string())
    }

    fn view(view: u32, class: &str, from: &[&[u64]], direct: bool) -> View {
        View {
            view,
            parent: view.checked_sub(1),
            class: class.into(),
            frame: [0., 0., 100., 100.],
            from: from.iter().map(|f| f.to_vec()).collect(),
            direct,
            ..View::default()
        }
    }

    #[test]
    fn a_view_has_its_line_or_that_of_what_it_is_in() {
        let list = "App/List.swift".to_owned();
        let root = View {
            root: true,
            owner: Some("App.ListController".into()),
            ..view(1, "UIView", &[], false)
        };
        let cell = View {
            own: vec!["App.Cell".into()],
            ..view(3, "App.Cell", &[&[0, 66], &[], &[0, 4]], true)
        };
        let raw = Raw {
            views: vec![
                view(0, "UIWindow", &[&[0, 51]], false),
                root,
                view(2, "UILabel", &[&[0, 3], &[0, 4], &[0, 51]], true),
                cell,
                // UIKit made it when something unrelated was called.
                view(4, "_UIBackground", &[&[0, 1]], false),
            ],
            ..Raw::default()
        };
        let parts = resolve(raw, &[]);
        assert_eq!(parts[0].source, None);
        assert_eq!(told(&parts[1]), (File, format!("{list}:2")));
        assert_eq!(told(&parts[2]), (Line, format!("{list}:3")));
        let callers = &parts[2].source.as_ref().unwrap().callers;
        assert_eq!(callers.len(), 1);
        assert_eq!(callers[0].line, Some(4));
        assert_eq!(told(&parts[3]), (Line, format!("{list}:4")));
        let source = parts[3].source.as_ref().unwrap();
        assert_eq!(source.view.as_deref(), Some("Cell"));
        assert_eq!(source.declared.as_ref().unwrap().line, Some(6));
        assert_eq!(told(&parts[4]), (Near, format!("{list}:4")));
    }

    fn node(node: u32, parent: Option<u32>, kind: &str, apps: &[&str]) -> Node {
        Node {
            node,
            parent,
            kind: kind.into(),
            apps: apps.iter().map(|a| (*a).to_owned()).collect(),
            ..Node::default()
        }
    }

    fn placed(node: Node, frame: [f32; 4]) -> Node {
        Node {
            frame: Some(frame),
            ..node
        }
    }

    fn hosting() -> View {
        view(0, "_TtGC7SwiftUI14_UIHostingViewV3App4Page_", &[], false)
    }

    #[test]
    fn swiftui_views_have_the_view_whose_body_made_them() {
        // Row and Badge have no state, so SwiftUI leaves them out.
        let stack = "SwiftUI.HStack<SwiftUI.TupleView<(SwiftUI.Text, App.Badge)>>";
        let raw = Raw {
            views: vec![hosting()],
            nodes: vec![
                node(0, None, "App.Page", &["App.Page"]),
                node(1, Some(0), "SwiftUI.ScrollView<App.Row>", &["App.Row"]),
                placed(node(2, Some(1), stack, &["App.Badge"]), [0., 0., 90., 20.]),
                placed(node(3, Some(2), "SwiftUI._Badge", &[]), [50., 0., 40., 20.]),
                placed(node(4, Some(3), "SwiftUI.Text", &[]), [50., 0., 40., 20.]),
                placed(node(5, Some(2), "SwiftUI.Text", &[]), [0., 0., 50., 20.]),
            ],
            ..Raw::default()
        };
        let shown = [Shown {
            frame: [0., 0., 50., 20.],
            kind: "Text".into(),
            text: Some("Open".into()),
            identifier: None,
        }];
        let parts = resolve(raw, &shown);
        let names: Vec<_> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["_UIHostingView", "HStack", "Text", "Text"]);
        let rows = |line| format!("App/Rows.swift:{line}");
        assert_eq!(told(&parts[1]), (File, rows(6)));
        // The text that the device tells is written once in that file.
        assert_eq!(told(&parts[2]), (Guess, rows(6)));
        assert_eq!(parts[2].text.as_deref(), Some("Open"));
        assert_eq!(told(&parts[3]), (File, rows(9)));
        let source = parts[3].source.as_ref().unwrap();
        assert_eq!(source.view.as_deref(), Some("Badge"));
        assert_eq!(source.uses.len(), 1);
        assert_eq!(source.uses[0].to_string(), rows(6));
    }

    /// The views whose `body` made the texts of a page with these nodes in it.
    fn made(nodes: Vec<Node>) -> Vec<(SourceCertainty, String)> {
        let page = node(0, None, "App.Page", &["App.Page"]);
        let at = [0., 0., 10., 10.];
        let raw = Raw {
            views: vec![hosting()],
            nodes: std::iter::once(page)
                .chain(nodes.into_iter().map(|n| placed(n, at)))
                .collect(),
            ..Raw::default()
        };
        let parts = resolve(raw, &[]).into_iter().filter(|p| p.name == "Text");
        parts
            .map(|p| p.source.unwrap())
            .map(|s| (s.certainty, s.view.unwrap()))
            .collect()
    }

    #[test]
    fn views_beside_one_of_the_apps_arent_its() {
        let page = || (File, "Page".to_owned());
        let badge = || (File, "Badge".to_owned());
        // Badge comes down to a text as well, told before the one beside it.
        let stack = "SwiftUI.HStack<SwiftUI.TupleView<(SwiftUI.Text, App.Badge)>>";
        let texts = made(vec![
            node(1, Some(0), stack, &["App.Badge"]),
            node(2, Some(1), "SwiftUI.Text", &[]),
            node(3, Some(1), "SwiftUI.Text", &[]),
        ]);
        assert_eq!(texts, [page(), badge()]);
        // Modified ones are told by their modifiers.
        let stack = "SwiftUI.HStack<SwiftUI.TupleView<(\
            SwiftUI.ModifiedContent<SwiftUI.ModifiedContent<SwiftUI.Text, SwiftUI._Turn>, \
            SwiftUI._Pad>, SwiftUI.ModifiedContent<App.Badge, SwiftUI._Pad>)>>";
        let texts = made(vec![
            node(1, Some(0), stack, &["App.Badge"]),
            node(2, Some(1), "SwiftUI._Pad", &[]),
            node(3, Some(2), "SwiftUI.Text", &[]),
            node(4, Some(1), "SwiftUI._Pad", &[]),
            node(5, Some(4), "SwiftUI.Text", &[]),
        ]);
        assert_eq!(texts, [page(), badge()]);
    }

    #[test]
    fn what_a_modifier_is_on_isnt_of_the_view_it_names() {
        let within = |modifier: &str| {
            made(vec![
                node(1, Some(0), modifier, &["App.Badge"]),
                node(2, Some(1), "SwiftUI.Text", &[]),
            ])
        };
        let goes = "SwiftUI.NavigationDestinationModifier<App.Item, App.Badge>";
        assert_eq!(within(goes), [(File, "Page".to_owned())]);
        let over = "SwiftUI._OverlayModifier<App.Badge>";
        assert_eq!(within(over), [(Guess, "Page".to_owned())]);
    }

    #[test]
    fn what_scrolls_is_told_where_it_is_and_only_what_is_seen() {
        let container = "_TtCC7SwiftUI17HostingScrollView22PlatformGroupContainer";
        let scroll = View {
            frame: [0., 10., 100., 50.],
            ..view(1, "SwiftUI.HostingScrollView", &[], false)
        };
        let content = View {
            frame: [0., -20., 100., 300.],
            ..view(2, container, &[], false)
        };
        let inner = "SwiftUI.ModifiedContent<A, B>";
        let raw = Raw {
            views: vec![hosting(), scroll, content],
            nodes: vec![
                node(0, None, "SwiftUI.SystemScrollView<A>", &[]),
                placed(node(1, Some(0), inner, &[]), [0., 0., 100., 300.]),
                placed(node(2, Some(1), "SwiftUI.Text", &[]), [0., 20., 100., 20.]),
                placed(node(3, Some(1), "SwiftUI.Text", &[]), [0., 90., 100., 20.]),
            ],
            ..Raw::default()
        };
        let parts = resolve(raw, &[]);
        let texts: Vec<_> = parts.iter().filter(|p| p.name == "Text").collect();
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].frame, [0., 10., 100., 10.]);
    }

    #[test]
    fn where_swiftui_says_nothing_the_device_does() {
        let page = node(0, None, "App.Page", &["App.Page"]);
        let mut unread = hosting();
        unread.view = 1;
        unread.parent = Some(0);
        let raw = Raw {
            views: vec![hosting(), unread],
            nodes: vec![
                page,
                placed(node(1, Some(0), "SwiftUI.X", &[]), [0., 0., 100., 100.]),
            ],
            unread: vec![1],
            ..Raw::default()
        };
        let shown = [
            Shown {
                frame: [5., 5., 20., 20.],
                kind: "Button".into(),
                text: Some("Go".into()),
                identifier: Some("go".into()),
            },
            Shown {
                frame: [0., 0., 100., 100.],
                kind: "Toolbar".into(),
                ..Shown::default()
            },
        ];
        let parts = resolve(raw, &shown);
        let button = parts.last().unwrap();
        assert_eq!(button.name, "Button");
        assert_eq!(button.identifier.as_deref(), Some("go"));
        assert_eq!(told(button), (Guess, "App/Rows.swift:3".to_owned()));
    }

    #[test]
    fn views_that_swiftui_doesnt_tell_lead_to_exact_lines() {
        let notes = |nodes| {
            let raw = Raw {
                views: vec![hosting()],
                nodes,
                ..Raw::default()
            };
            let mut resolver = Resolver::default();
            resolver.resolve(Path::new("/nowhere"), &raw, &[]).1
        };
        let either = "SwiftUI._ConditionalContent<App.Home, App.SignIn>";
        let dark = notes(vec![
            node(0, None, either, &["App.Home", "App.SignIn"]),
            node(1, Some(0), "SwiftUI.PlaceholderContentView<X>", &[]),
        ]);
        assert!(dark[0].contains("devices.exact_lines"), "{dark:?}");
        // A bar of the system's.
        assert!(notes(vec![node(0, None, "SwiftUI.Bar", &[])]).is_empty());
    }

    #[test]
    fn types_in_a_type_are_told_apart() {
        let list = |kind| arguments(kind).collect::<Vec<_>>();
        assert_eq!(
            list("SwiftUI.HStack<SwiftUI.TupleView<(A<B, C>, D)>>")[..1],
            ["A<B, C>"]
        );
        assert_eq!(head(list("X<A<B, C>, D>")[1]), "D");
        assert_eq!(list("X"), [""]);
        assert!(is_init("-[Cell initWithFrame:]", "Cell"));
        assert!(is_init("@objc Cell.init(frame:)", "Cell"));
        assert!(is_init("Cell.__allocating_init(frame:)", "Cell"));
        assert!(!is_init("Cell.initials()", "Cell"));
        assert!(!is_init("-[Other initWithFrame:]", "Cell"));
    }
}
