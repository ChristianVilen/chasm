//! Views from storyboards and xibs, as elements of the files these were
//! compiled from.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use chasm_protocol::DevicePlace;
use roxmltree::{Document, Node};

use crate::code::short;
use crate::debug_info::Root;
use crate::read::View;

/// Entries of the worktree looked at to find a file.
const LOOKED_AT: usize = 200_000;
const MAX_FILE: u64 = 8 << 20;

/// What is known of a view from a nib.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The element that it is.
    Element(DevicePlace),
    /// Its element is in this one.
    Inside(DevicePlace),
    /// The file alone.
    File(DevicePlace),
}

/// The storyboards and xibs of a worktree: their names in it and their text.
pub(crate) struct Nibs(Vec<(String, String)>);

impl Nibs {
    pub fn find(root: &Root) -> Self {
        let (mut found, mut left) = (Vec::new(), LOOKED_AT);
        let mut directories = vec![root.path().to_owned()];
        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
                left = left.saturating_sub(1);
                if left == 0 {
                    return Self(found);
                }
                let (path, name) = (entry.path(), entry.file_name());
                let hidden = name.to_string_lossy().starts_with('.');
                let (Some(own), Ok(kind)) = (root.own(&path), entry.file_type()) else {
                    continue;
                };
                if kind.is_dir() && !hidden {
                    directories.push(path);
                } else if kind.is_file()
                    && (own.ends_with(".storyboard") || own.ends_with(".xib"))
                    && entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE)
                {
                    found.extend(fs::read_to_string(path).ok().map(|text| (own, text)));
                }
            }
        }
        found.sort();
        Self(found)
    }

    /// Where those of `views` that came from a nib are, by their numbers.
    pub fn origins(&self, views: &[View]) -> HashMap<u32, Origin> {
        let mut loads: HashMap<u32, Vec<&View>> = HashMap::new();
        for view in views {
            if let Some((load, ..)) = &view.nib {
                loads.entry(*load).or_default().push(view);
            }
        }
        let mut origins = HashMap::new();
        for load in loads.values() {
            self.load(load, &mut origins);
        }
        origins
    }

    /// One loading of a nib.
    fn load(&self, views: &[&View], origins: &mut HashMap<u32, Origin>) {
        let Some((_, resource, directory, strings)) = &views[0].nib else {
            return;
        };
        let base = |path: &str| Path::new(path).file_stem()?.to_str().map(str::to_owned);
        let board = [directory, strings].into_iter().find_map(|path| {
            let path = path.trim_end_matches('/');
            path.ends_with(".storyboardc").then(|| base(path))?
        });
        let name = match &board {
            Some(board) => format!("{board}.storyboard"),
            None if !resource.is_empty() => format!("{resource}.xib"),
            None => return,
        };
        let named = |file: &&(String, String)| file.0.rsplit('/').next() == Some(name.as_str());
        let files: Vec<_> = self.0.iter().filter(named).collect();
        // Two of one name differ by what is in them.
        let documents: Vec<_> = (files.iter())
            .filter_map(|(file, text)| Some((file, Document::parse(text).ok()?)))
            .collect();
        let tops: Vec<&View> = (views.iter().copied())
            .filter(|v| !views.iter().any(|o| Some(o.view) == v.parent))
            .collect();
        for (file, document) in &documents {
            let mut found = Vec::new();
            for top in &tops {
                if let Some(element) = top_element(document, resource, board.is_some(), top) {
                    found.push((*top, element));
                }
            }
            if found.is_empty() {
                continue;
            }
            for (top, element) in found {
                let mut place = Matching {
                    file,
                    document,
                    views,
                    origins,
                };
                place.element(top, element);
            }
            break;
        }
        if let [(file, _)] = documents.as_slice() {
            for view in views {
                (origins.entry(view.view)).or_insert_with(|| {
                    Origin::File(DevicePlace {
                        file: (*file).clone(),
                        ..DevicePlace::default()
                    })
                });
            }
        }
    }
}

fn top_element<'a>(
    document: &'a Document<'a>,
    resource: &str,
    board: bool,
    top: &View,
) -> Option<Node<'a, 'a>> {
    let mut elements = document.descendants().filter(Node::is_element);
    if let Some((_, id)) = resource.split_once("-view-").filter(|_| board) {
        return elements.find(|e| e.attribute("id") == Some(id));
    }
    if let Some(reuse) = top.reuse.as_deref() {
        let cell = |e: &Node| e.attribute("reuseIdentifier") == Some(reuse);
        if let Some(cell) = elements.clone().find(cell) {
            return Some(cell);
        }
    }
    if board {
        return None;
    }
    let objects = elements.find(|e| e.has_tag_name("objects"))?;
    let mut fitting = (objects.children()).filter(|e| is_view(e) && fits(e, top));
    let first = fitting.next()?;
    fitting.next().is_none().then_some(first)
}

struct Matching<'a, 'o> {
    file: &'a str,
    document: &'a Document<'a>,
    views: &'a [&'a View],
    origins: &'o mut HashMap<u32, Origin>,
}

impl Matching<'_, '_> {
    fn at(&self, element: Node) -> DevicePlace {
        let at = self.document.text_pos_at(element.range().start);
        DevicePlace {
            file: self.file.to_owned(),
            line: Some(at.row),
            column: Some(at.col),
            function: None,
        }
    }

    /// `view` is `element`; finds which its subviews are.
    fn element(&mut self, view: &View, element: Node) {
        let at = self.at(element);
        self.origins.insert(view.view, Origin::Element(at.clone()));
        let inner: Vec<&View> = (self.views.iter().copied())
            .filter(|v| v.parent == Some(view.view))
            .collect();
        let elements: Vec<Node> = (element.children())
            .filter(|e| e.has_tag_name("subviews"))
            .flat_map(|e| e.children())
            .chain(element.children().filter(|e| e.has_attribute("key")))
            .filter(is_view)
            .collect();
        // Those of UIKit's own among them, such as a cell's separator, are
        // no element.
        let fitting: Vec<&View> = (inner.iter().copied())
            .filter(|v| elements.iter().any(|e| fits(e, v)))
            .collect();
        let in_order = fitting.len() == elements.len()
            && fitting.iter().zip(&elements).all(|(v, e)| fits(e, v));
        for view in inner {
            let place = fitting.iter().position(|v| v.view == view.view);
            let found = match place {
                Some(n) if in_order => Some(elements[n]),
                Some(_) => self.named(view, &elements).or_else(|| {
                    // Hidden views aren't told, so counts can differ.
                    let mut same = elements.iter().filter(|e| fits(e, view));
                    let one = same.next().filter(|_| same.next().is_none())?;
                    let alone = fitting.iter().filter(|v| fits(one, v)).count() == 1;
                    alone.then_some(*one)
                }),
                None => None,
            };
            match found {
                Some(element) => self.element(view, element),
                None => self.inside(view, &at),
            }
        }
    }

    fn inside(&mut self, view: &View, at: &DevicePlace) {
        (self.origins).insert(view.view, Origin::Inside(at.clone()));
        let inner: Vec<&View> = (self.views.iter().copied())
            .filter(|v| v.parent == Some(view.view))
            .collect();
        for view in inner {
            self.inside(view, at);
        }
    }

    /// The element that an outlet or an identifier names.
    fn named<'n>(&self, view: &View, elements: &[Node<'n, 'n>]) -> Option<Node<'n, 'n>> {
        let property = view.property.as_deref().map(|p| p.trim_start_matches('_'));
        let is_it = |e: &&Node| {
            let outlet = (self.document.descendants()).any(|o| {
                o.has_tag_name("outlet")
                    && property.is_some()
                    && o.attribute("property") == property
                    && o.attribute("destination") == e.attribute("id")
            });
            let identified = view.id.is_some()
                && (e.children()).any(|a| {
                    a.has_tag_name("accessibility")
                        && a.attribute("identifier") == view.id.as_deref()
                });
            fits(e, view) && (outlet || identified)
        };
        elements.iter().find(is_it).copied()
    }
}

/// Whether an element can be a view, and not one's font or colour.
fn is_view(element: &Node) -> bool {
    let tag = element.tag_name().name();
    element.is_element()
        && element.has_attribute("id")
        && !tag.ends_with("Constraint")
        && !tag.ends_with("Guide")
        && !matches!(
            tag,
            "placeholder" | "barButtonItem" | "navigationItem" | "tabBarItem"
        )
        && !tag.contains("GestureRecognizer")
        && !tag.ends_with("Controller")
}

fn fits(element: &Node, view: &View) -> bool {
    if let Some(custom) = element.attribute("customClass") {
        return (view.own.iter()).any(|c| short(&readable(c)) == custom) || view.class == custom;
    }
    let tag = element.tag_name().name();
    let class = readable(&view.class);
    let kind = match tag {
        "containerView" => "UIView".to_owned(),
        "wkWebView" => "WKWebView".to_owned(),
        "mapView" => "MKMapView".to_owned(),
        _ => {
            let mut letters = tag.chars();
            let first = letters.next().map(|c| c.to_ascii_uppercase());
            format!("UI{}{}", first.unwrap_or_default(), letters.as_str())
        }
    };
    view.own.is_empty() && class == kind
}

/// A class's name as it is written: `App.Row` for `_TtC3App3Row`, and the
/// first type's of a generic one.
pub(crate) fn readable(class: &str) -> String {
    let Some(mangled) = class.strip_prefix("_Tt") else {
        return class.to_owned();
    };
    let kinds = mangled
        .find(|c: char| !"CVOG".contains(c))
        .unwrap_or(mangled.len());
    let depth = mangled[..kinds].chars().filter(|c| *c != 'G').count();
    let mut rest = &mangled[kinds..];
    let mut names: Vec<&str> = Vec::new();
    // A generic type in another names the other's types in between.
    let nested = mangled[..kinds].trim_start_matches('G').contains('G');
    while names.len() <= depth || nested {
        // Where a private type is private to.
        rest = rest.strip_prefix('P').unwrap_or(rest);
        let Some(start) = rest.find(|c: char| c.is_ascii_digit()) else {
            break;
        };
        if start > 0 && !nested {
            break;
        }
        rest = &rest[start..];
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let Ok(length) = rest[..digits].parse::<usize>() else {
            break;
        };
        let Some(name) = rest.get(digits..digits + length) else {
            break;
        };
        rest = &rest[digits + length..];
        // `33_` and a hash, or `10$` and an address.
        if !(name.starts_with('$') || name.starts_with('_') && length == 33) {
            names.push(name);
        }
    }
    match names.as_slice() {
        [] => class.to_owned(),
        [module, .., last] => format!("{module}.{last}"),
        [one] => (*one).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_names_are_read() {
        for (class, name) in [
            ("UILabel", "UILabel"),
            ("App.Row", "App.Row"),
            (
                "_TtC3AppP33_0123456789ABCDEF0123456789ABCDEF3Row",
                "App.Row",
            ),
            (
                "_TtCC7SwiftUI17HostingScrollView22PlatformGroupContainer",
                "SwiftUI.PlatformGroupContainer",
            ),
            (
                "_TtGC7SwiftUI14_UIHostingViewGVS_15ModifiedContentVS_7AnyView__",
                "SwiftUI._UIHostingView",
            ),
            (
                "_TtCGC7SwiftUI32NavigationStackHostingControllerVS_7AnyView_P10$1ca7f575c11HostingView",
                "SwiftUI.HostingView",
            ),
            ("_Tt", "_Tt"),
            ("_TtC9999", "_TtC9999"),
        ] {
            assert_eq!(readable(class), name);
        }
    }

    const CARD: &str = r#"<document><objects>
<placeholder id="-1"/>
<view id="a" customClass="Card">
<subviews>
<label id="b"/>
<label id="c"/>
<button id="d"/>
</subviews>
<connections><outlet property="title" destination="c"/></connections>
</view></objects></document>"#;

    fn view(view: u32, parent: Option<u32>, class: &str) -> View {
        View {
            view,
            parent,
            class: class.into(),
            nib: Some((0, "Card".into(), String::new(), String::new())),
            ..View::default()
        }
    }

    fn origins(views: &[View]) -> HashMap<u32, Origin> {
        Nibs(vec![("ui/Card.xib".into(), CARD.into())]).origins(views)
    }

    fn line(origin: &Origin) -> (char, Option<u32>) {
        match origin {
            Origin::Element(at) => ('e', at.line),
            Origin::Inside(at) => ('i', at.line),
            Origin::File(at) => ('f', at.line),
        }
    }

    fn card() -> View {
        View {
            own: vec!["App.Card".into()],
            ..view(1, Some(0), "App.Card")
        }
    }

    #[test]
    fn views_are_matched_in_order() {
        let found = origins(&[
            card(),
            view(2, Some(1), "UILabel"),
            view(3, Some(1), "UILabel"),
            view(4, Some(1), "UIButton"),
            view(5, Some(1), "_UIOwn"),
        ]);
        let lines: Vec<_> = (1..6).map(|n| line(&found[&n])).collect();
        let e = |n| ('e', Some(n));
        assert_eq!(lines, [e(3), e(5), e(6), e(7), ('i', Some(3))]);
    }

    #[test]
    fn with_one_hidden_only_the_certain_are_told() {
        let titled = View {
            property: Some("title".into()),
            ..view(2, Some(1), "UILabel")
        };
        let found = origins(&[card(), titled, view(4, Some(1), "UIButton")]);
        assert_eq!(line(&found[&2]), ('e', Some(6)));
        assert_eq!(line(&found[&4]), ('e', Some(7)));
        let found = origins(&[card(), view(2, Some(1), "UILabel")]);
        assert_eq!(line(&found[&2]), ('i', Some(3)));
    }

    #[test]
    fn what_matches_nothing_still_has_its_file() {
        let found = origins(&[view(1, Some(0), "UITextField")]);
        assert_eq!(line(&found[&1]), ('f', None));
    }
}
