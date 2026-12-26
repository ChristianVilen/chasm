//! What a React Native app has on its screen, from the app's own JavaScript.
//!
//! In a development build Metro, which serves the app its code, also passes
//! on a debugger's requests. React keeps where each element was written, and
//! Metro turns that place in its bundle into one in the sources.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_protocol::{DevicePart, DevicePlace, DeviceSource, SourceCertainty};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::debug_info::Root;
use crate::http::{Socket, ask};
use crate::{plain, some};

const STATUS: Duration = Duration::from_millis(1500);
const LIMIT: Duration = Duration::from_secs(8);
const SCRIPT: &str = include_str!("react.js");
/// Calls told of what led to an element.
const CALLERS: usize = 4;

/// Where an app's JavaScript can be asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub port: u16,
    path: String,
}

/// Why a React Native app isn't read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unasked {
    /// It has no connection to Metro, or isn't a React Native app.
    NoMetro,
    /// Asking would end the debugger that someone may have open.
    OneDebugger,
    /// Its React Native has no way to say where views are.
    OldArchitecture,
    /// It didn't answer.
    Failed(String),
}

/// Finds the app `bundle` that runs as `pid` on the simulator named `device`
/// at the Metro it is connected to.
pub fn find(pid: u32, bundle: &str, device: &str) -> Result<Target, Unasked> {
    for port in ports(pid) {
        let status = ask(port, "/status", None, STATUS).unwrap_or_default();
        if !status.starts_with(b"packager-status:running") {
            continue;
        }
        let list = ask(port, "/json/list", None, STATUS)
            .map_err(|e| Unasked::Failed(format!("Metro doesn't list its apps: {e}")))?;
        return target(&list, port, bundle, device);
    }
    Err(Unasked::NoMetro)
}

/// The local ports that a process is connected to.
fn ports(pid: u32) -> Vec<u16> {
    let out = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-iTCP", "-sTCP:ESTABLISHED", "-Fn", "-p"])
        .arg(pid.to_string())
        .output();
    let out = out.map(|o| o.stdout).unwrap_or_default();
    connected(&String::from_utf8_lossy(&out))
}

fn connected(told: &str) -> Vec<u16> {
    let mut ports: Vec<u16> = (told.lines())
        .filter_map(|l| l.strip_prefix('n')?.split_once("->"))
        .filter_map(|(_, to)| to.rsplit_once(':'))
        .filter(|(host, _)| matches!(*host, "127.0.0.1" | "[::1]" | "localhost"))
        .filter_map(|(_, port)| port.parse().ok())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

fn target(list: &[u8], port: u16, bundle: &str, device: &str) -> Result<Target, Unasked> {
    let list: Vec<Value> = serde_json::from_slice(list).unwrap_or_default();
    let is = |app: &Value, key: &str, value: &str| app[key].as_str() == Some(value);
    // Newer runs of an app are listed first.
    let mut ours = (list.iter()).filter(|a| is(a, "appId", bundle) && is(a, "deviceName", device));
    let app = ours.next().ok_or(Unasked::NoMetro)?;
    let can = &app["reactNative"]["capabilities"]["supportsMultipleDebuggers"];
    if can.as_bool() != Some(true) {
        return Err(Unasked::OneDebugger);
    }
    // Only the path counts: the port is the one that was asked.
    let url = app["webSocketDebuggerUrl"].as_str().unwrap_or_default();
    let path = (url.split_once("://")).and_then(|(_, u)| u.find('/').map(|at| &u[at..]));
    let path = path.filter(|p| !p.contains(|c: char| c.is_whitespace() || c.is_control()));
    Ok(Target {
        port,
        path: path.ok_or(Unasked::NoMetro)?.to_owned(),
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Tree {
    why: Option<String>,
    parts: Vec<Element>,
    /// Lines of JavaScript stacks, which elements name by their place here.
    stacks: Vec<String>,
    cut: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Element {
    #[serde(rename = "in")]
    parent: Option<usize>,
    name: String,
    /// It is a native view, and not a component.
    host: bool,
    frame: Option<[f32; 4]>,
    text: Option<String>,
    id: Option<String>,
    /// The component that wrote it: its place in the list, and its name.
    by: Option<usize>,
    owner: Option<String>,
    stack: Option<usize>,
    source: Option<(String, u32, u32)>,
}

/// The parts of the app's screen, and what is to be said of them. Texts
/// pass through `hide` whole, before they are cut.
pub fn read(
    target: &Target,
    worktree: &Path,
    hide: impl Fn(&str) -> String,
) -> Result<(Vec<DevicePart>, Vec<String>), Unasked> {
    let failed = |e: std::io::Error| Unasked::Failed(e.to_string());
    let mut tree = evaluate(target).map_err(failed)?;
    for text in tree.parts.iter_mut().filter_map(|p| p.text.as_mut()) {
        *text = hide(text);
    }
    match tree.why.as_deref() {
        None => {}
        Some("architecture") => return Err(Unasked::OldArchitecture),
        Some(_) => return Err(Unasked::Failed("React isn't there yet".into())),
    }
    let root = Root::new(worktree);
    let mut notes = Vec::new();
    let written = symbolicate(target, &tree.stacks, &root).unwrap_or_else(|e| {
        notes.push(format!(
            "Metro couldn't say where the elements were written: {e}."
        ));
        vec![None; tree.stacks.len()]
    });
    if tree.cut {
        notes.push("The screen has more elements than are told here.".into());
    }
    Ok((parts(&tree, &written, &root), notes))
}

fn evaluate(target: &Target) -> std::io::Result<Tree> {
    let mut socket = Socket::open(target.port, &target.path, LIMIT)?;
    let ask = json!({
        "id": 1,
        "method": "Runtime.evaluate",
        "params": {"expression": SCRIPT, "returnByValue": true},
    });
    socket.send(&ask.to_string())?;
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        let mut answer: Value = serde_json::from_str(&socket.receive()?).unwrap_or_default();
        if answer["id"] != 1 {
            continue;
        }
        let value = answer["result"]["result"]["value"].take();
        let tree = value.as_str().and_then(|v| serde_json::from_str(v).ok());
        return tree.ok_or_else(|| std::io::Error::other("the app's JavaScript failed"));
    }
    Err(std::io::ErrorKind::TimedOut.into())
}

/// `at name (http://…:12:34)` as the name, the file, the line and the
/// column, which counts from 1.
fn frame(line: &str) -> Option<(&str, &str, u32, u32)> {
    let line = line.trim().strip_prefix("at ").unwrap_or(line);
    let (name, place) = match line.rsplit_once(" (") {
        Some((name, place)) => (name, place.strip_suffix(')')?),
        None => ("", line),
    };
    let (place, column) = place.rsplit_once(':')?;
    let (file, line) = place.rsplit_once(':')?;
    Some((name, file, line.parse().ok()?, column.parse().ok()?))
}

/// The places in the project that lines of stacks are.
fn symbolicate(
    target: &Target,
    stacks: &[String],
    root: &Root,
) -> std::io::Result<Vec<Option<DevicePlace>>> {
    let frames: Vec<Value> = (stacks.iter())
        .map(|line| {
            let (name, file, line, column) = frame(line).unwrap_or(("", "", 0, 1));
            json!({
                "methodName": name, "file": file,
                "lineNumber": line, "column": column.saturating_sub(1),
            })
        })
        .collect();
    if frames.is_empty() {
        return Ok(Vec::new());
    }
    let body = json!({"stack": frames}).to_string();
    let answer = ask(target.port, "/symbolicate", Some(&body), LIMIT)?;
    let answer: Value = serde_json::from_slice(&answer).unwrap_or_default();
    let found = answer["stack"]
        .as_array()
        .filter(|f| f.len() == stacks.len());
    let found = found.ok_or_else(|| std::io::Error::other("it answered something else"))?;
    let place = |at: &Value| {
        let file = root.own(Path::new(at["file"].as_str()?))?;
        Some(DevicePlace {
            file,
            line: at["lineNumber"].as_u64().map(|l| l as u32),
            column: at["column"].as_u64().map(|c| c as u32 + 1),
            function: some(at["methodName"].as_str()),
        })
    };
    Ok(found.iter().map(place).collect())
}

fn parts(tree: &Tree, stacks: &[Option<DevicePlace>], root: &Root) -> Vec<DevicePart> {
    let elements = &tree.parts;
    let written: Vec<Option<DevicePlace>> = (elements.iter())
        .map(|e| match (&e.source, e.stack) {
            (Some((file, line, column)), _) => Some(DevicePlace {
                file: root.own(Path::new(file))?,
                line: Some(*line).filter(|l| *l > 0),
                column: Some(*column).filter(|c| *c > 0),
                function: some(e.owner.as_deref()),
            }),
            (None, Some(stack)) => stacks.get(stack).cloned().flatten(),
            _ => None,
        })
        .collect();
    // Elements that aren't after the one they are in would go round.
    let parent = |i: usize| elements[i].parent.filter(|p| *p < i);
    let mut frames: Vec<Option<[f32; 4]>> = elements.iter().map(|e| e.frame).collect();
    for i in (0..elements.len()).rev() {
        // A component is where its views are.
        if let (Some(p), Some(frame)) = (parent(i), frames[i])
            && !elements[p].host
        {
            frames[p] = Some(frames[p].map_or(frame, |f| join(&f, &frame)));
        }
    }
    let ours = ours(elements, &written);
    let known = written.iter().any(Option::is_some);
    let mut parts: Vec<DevicePart> = Vec::new();
    let mut numbers: Vec<Option<u32>> = Vec::new();
    for (i, element) in elements.iter().enumerate() {
        let above = parent(i).and_then(|p| numbers[p]);
        // What a library's component is made of says nothing by itself.
        let inner = !element.host && written[i].is_none();
        let source = source(elements, &written, &ours, i);
        let text = some(element.text.as_deref());
        // React Native lays views of its own around and over the app, such
        // as a clear one over everything to draw its debugging marks in.
        let foreign = known && source.is_none() && text.is_none();
        let skip = inner || foreign;
        let Some(frame) = frames[i].filter(|f| !skip && f[2] > 0. && f[3] > 0.) else {
            numbers.push(above);
            continue;
        };
        let name = element.name.strip_prefix("RCT").unwrap_or(&element.name);
        let identifier = some(element.id.as_deref());
        // `<Text>` and the native view it is are one to people.
        if let Some(p) = above
            && element.host
            && parent(i).is_some_and(|p| !elements[p].host)
            && !parts[p as usize].draws
            && parts[p as usize].name == name
        {
            let part = &mut parts[p as usize];
            part.draws = true;
            part.frame = frame;
            part.text = text;
            part.identifier = identifier.or(part.identifier.take());
            numbers.push(above);
            continue;
        }
        numbers.push(Some(parts.len() as u32));
        parts.push(DevicePart {
            parent: above,
            name: plain(name),
            text,
            identifier,
            frame,
            draws: element.host,
            source,
        });
    }
    parts
}

/// Which elements are of the project's own components: those that something
/// in the project was written by, going by the function's name.
fn ours(elements: &[Element], written: &[Option<DevicePlace>]) -> Vec<bool> {
    let mut ours = vec![false; elements.len()];
    for (element, place) in elements.iter().zip(written) {
        let by = element.by.and_then(|b| Some((b, elements.get(b)?)));
        if let (Some((by, owner)), Some(place)) = (by, place)
            && place.function.as_deref() == Some(owner.name.as_str())
        {
            ours[by] = true;
        }
    }
    ours
}

/// The source of an element: where it was written, or for what a library's
/// component made, where that component was.
fn source(
    elements: &[Element],
    written: &[Option<DevicePlace>],
    ours: &[bool],
    i: usize,
) -> Option<DeviceSource> {
    // Of the component's views the outermost is the component.
    let (mut at, mut views) = (i, usize::from(elements[i].host));
    while written[at].is_none() {
        at = elements[at].parent.filter(|p| *p < at)?;
        views += usize::from(elements[at].host);
    }
    let place = written[at].clone()?;
    let certainty = if at == i || views <= 1 && elements[i].host {
        SourceCertainty::Line
    } else {
        SourceCertainty::Near
    };
    let owners = std::iter::successors(elements[at].by.filter(|b| *b < at), |o| {
        elements[*o].by.filter(|b| b < o)
    });
    let mut callers: Vec<DevicePlace> = Vec::new();
    for called in owners.clone().filter_map(|o| written[o].clone()) {
        // One line can have a list and what the list shows.
        let told = callers.last().unwrap_or(&place);
        if (&told.file, told.line) != (&called.file, called.line) && callers.len() < CALLERS {
            callers.push(called);
        }
    }
    let view = owners.clone().find(|o| ours[*o]).map(|o| &elements[o].name);
    Some(DeviceSource {
        certainty,
        view: some(view.or(elements[at].owner.as_ref()).map(String::as_str)),
        declared: None,
        callers,
        uses: Vec::new(),
        edited: false,
        at: place,
    })
}

/// The view that React Native shows its own in, by its versions.
const SURFACES: [&str; 4] = [
    "RCTSurfaceHostingProxyRootView",
    "RCTSurfaceHostingView",
    "RCTSurfaceView",
    "RCTRootView",
];

/// An app's own parts with those of React in place of the views that React
/// Native made of them.
pub fn within(native: Vec<DevicePart>, react: Vec<DevicePart>) -> Vec<DevicePart> {
    if react.is_empty() {
        return native;
    }
    let mut parts: Vec<DevicePart> = Vec::new();
    // Where each native part went, or that it is one of React Native's.
    let mut numbers: Vec<Option<u32>> = Vec::new();
    let mut react = Some(react);
    for part in native {
        let above = match part.parent {
            None => None,
            Some(p) => match numbers.get(p as usize).copied().flatten() {
                Some(there) => Some(there),
                None => {
                    numbers.push(None);
                    continue;
                }
            },
        };
        let surface = SURFACES.contains(&part.name.as_str());
        let number = parts.len() as u32;
        parts.push(DevicePart {
            parent: above,
            ..part
        });
        numbers.push((!surface).then_some(number));
        if surface {
            append(&mut parts, react.take().unwrap_or_default(), Some(number));
        }
    }
    append(&mut parts, react.unwrap_or_default(), None);
    parts
}

fn append(parts: &mut Vec<DevicePart>, more: Vec<DevicePart>, inside: Option<u32>) {
    let from = parts.len() as u32;
    parts.extend(more.into_iter().map(|part| DevicePart {
        parent: part.parent.map(|p| p + from).or(inside),
        ..part
    }));
}

fn join(a: &[f32; 4], b: &[f32; 4]) -> [f32; 4] {
    let (left, top) = (a[0].min(b[0]), a[1].min(b[1]));
    let right = (a[0] + a[2]).max(b[0] + b[2]);
    let bottom = (a[1] + a[3]).max(b[1] + b[3]);
    [left, top, right - left, bottom - top]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_connections_count() {
        let told = "p1\nf3\nn127.0.0.1:50000->127.0.0.1:8081\nn[::1]:5->[::1]:8082\n\
                    n10.0.0.2:5->1.2.3.4:443\nn*:80\n";
        assert_eq!(connected(told), [8081, 8082]);
    }

    #[test]
    fn an_app_is_told_from_the_same_one_on_another_device() {
        let app = |device: &str, many: bool, path: &str| {
            json!({
                "appId": "a.b", "deviceName": device,
                "webSocketDebuggerUrl": format!("ws://localhost:8081{path}"),
                "reactNative": {"capabilities": {"supportsMultipleDebuggers": many}},
            })
        };
        let list = json!([app("Other", true, "/1"), app("Mine", true, "/2?a=1&b=2")]).to_string();
        let found = target(list.as_bytes(), 9, "a.b", "Mine").unwrap();
        assert_eq!((found.port, found.path.as_str()), (9, "/2?a=1&b=2"));
        assert_eq!(
            target(list.as_bytes(), 9, "a.b", "No"),
            Err(Unasked::NoMetro)
        );
        let list = json!([app("Mine", false, "/1")]).to_string();
        assert_eq!(
            target(list.as_bytes(), 9, "a.b", "Mine"),
            Err(Unasked::OneDebugger)
        );
        assert_eq!(target(b"<html>", 9, "a.b", "Mine"), Err(Unasked::NoMetro));
    }

    #[test]
    fn stack_lines_are_understood() {
        assert_eq!(
            frame("    at App (http://localhost:8081/index.bundle?a=b:12:34)"),
            Some(("App", "http://localhost:8081/index.bundle?a=b", 12, 34))
        );
        assert_eq!(frame("at http://x/y:1:2"), Some(("", "http://x/y", 1, 2)));
        assert_eq!(frame("at App (native)"), None);
        assert_eq!(frame(""), None);
    }

    fn element(parent: Option<usize>, name: &str, host: bool, stack: usize) -> Element {
        Element {
            parent,
            name: name.into(),
            host,
            frame: host.then_some([parent.unwrap_or(0) as f32, 0., 10., 10.]),
            stack: Some(stack),
            ..Element::default()
        }
    }

    #[test]
    fn a_librarys_views_have_the_line_that_used_the_library() {
        let own = |line| {
            Some(DevicePlace {
                file: "App.tsx".into(),
                line: Some(line),
                ..DevicePlace::default()
            })
        };
        let stacks = [own(3), own(5), None];
        let tree = Tree {
            parts: vec![
                element(None, "App", false, 2),
                element(Some(0), "Pressable", false, 0),
                element(Some(1), "RCTView", true, 2),
                element(Some(2), "RCTView", true, 2),
                Element {
                    by: Some(1),
                    ..element(Some(2), "Row", false, 1)
                },
                element(Some(4), "RCTText", true, 2),
            ],
            ..Tree::default()
        };
        let made = parts(&tree, &stacks, &Root::new(Path::new("/w")));
        let told: Vec<_> = (made.iter())
            .map(|p| {
                let source = p.source.as_ref();
                (
                    p.name.as_str(),
                    source.map(|s| (s.at.line.unwrap(), s.certainty)),
                )
            })
            .collect();
        use SourceCertainty::{Line, Near};
        assert_eq!(
            told,
            [
                ("Pressable", Some((3, Line))),
                ("View", Some((3, Line))),
                ("View", Some((3, Near))),
                ("Row", Some((5, Line))),
                ("Text", Some((5, Line))),
            ]
        );
        assert_eq!(made[3].source.as_ref().unwrap().callers[0].line, Some(3));
        // A component is as large as what it shows.
        assert_eq!(made[0].frame, [1., 0., 10., 10.]);
    }

    #[test]
    fn a_component_and_the_view_it_is_are_one() {
        let own = Some(DevicePlace {
            file: "App.tsx".into(),
            line: Some(1),
            function: Some("App".into()),
            ..DevicePlace::default()
        });
        let tree = Tree {
            parts: vec![
                element(None, "App", false, 1),
                Element {
                    by: Some(0),
                    ..element(Some(0), "Text", false, 0)
                },
                Element {
                    text: Some("Hi\u{202e}".into()),
                    ..element(Some(1), "RCTText", true, 1)
                },
            ],
            ..Tree::default()
        };
        let made = parts(&tree, &[own, None], &Root::new(Path::new("/w")));
        assert_eq!(made.len(), 1);
        assert_eq!((made[0].name.as_str(), made[0].draws), ("Text", true));
        assert_eq!(made[0].text.as_deref(), Some("Hi"));
        assert_eq!(
            made[0].source.as_ref().unwrap().view.as_deref(),
            Some("App")
        );
    }

    #[test]
    fn react_natives_own_views_are_not_over_the_apps() {
        let own = Some(DevicePlace {
            file: "App.tsx".into(),
            line: Some(4),
            ..DevicePlace::default()
        });
        let tree = Tree {
            parts: vec![
                element(None, "RCTView", true, 0),
                element(Some(0), "RCTView", true, 1),
                element(Some(0), "DebuggingOverlay", true, 0),
                Element {
                    text: Some("A warning".into()),
                    ..element(Some(0), "RCTText", true, 0)
                },
            ],
            ..Tree::default()
        };
        let named = |stacks: &[Option<DevicePlace>]| -> Vec<String> {
            let made = parts(&tree, stacks, &Root::new(Path::new("/w")));
            made.into_iter().map(|p| p.name).collect()
        };
        assert_eq!(named(&[None, own]), ["View", "Text"]);
        // With no places at all, whose a view is isn't known.
        assert_eq!(named(&[None, None]).len(), 4);
    }

    #[test]
    fn reacts_parts_stand_in_for_the_views_they_are() {
        let part = |name: &str, parent| DevicePart {
            name: name.into(),
            parent,
            ..DevicePart::default()
        };
        let native = vec![
            part("UIWindow", None),
            part("RCTSurfaceHostingProxyRootView", Some(0)),
            part("RCTSurfaceView", Some(1)),
            part("RCTViewComponentView", Some(2)),
            part("UILabel", Some(0)),
        ];
        let react = vec![part("App", None), part("Text", Some(0))];
        let told = |parts: Vec<DevicePart>| -> Vec<(String, Option<u32>)> {
            parts.into_iter().map(|p| (p.name, p.parent)).collect()
        };
        let named = |n: &str, p| (n.to_owned(), p);
        assert_eq!(
            told(within(native.clone(), react.clone())),
            [
                named("UIWindow", None),
                named("RCTSurfaceHostingProxyRootView", Some(0)),
                named("App", Some(1)),
                named("Text", Some(2)),
                named("UILabel", Some(0)),
            ]
        );
        assert_eq!(told(within(native.clone(), Vec::new())).len(), 5);
        assert_eq!(told(within(Vec::new(), react)).len(), 2);
    }
}
