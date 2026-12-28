//! What a note on a part of the screen carries for the agent: the data that
//! goes with its crop ([`chasm_model::browser_note::Kind::Device`]).

use chasm_protocol::{DeviceInspection, DevicePart};
use serde::Serialize;

/// Space around the part in its crop, in points, to tell where it is.
const AROUND: f32 = 24.;
/// Parts listed: the one chosen and what it is in.
const LISTED: usize = 12;
/// Uses and callers listed of each.
const PLACES: usize = 6;

#[derive(Serialize)]
struct Data<'a> {
    // The first key says what kind of note it is.
    device: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    app: Option<&'a str>,
    screen: [i32; 2],
    region: [f32; 4],
    elements: Vec<Element<'a>>,
}

#[derive(Serialize)]
struct Element<'a> {
    element: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    identifier: Option<&'a str>,
    frame: [f32; 4],
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    certainty: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    view: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    declared: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    callers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    may_be_used_at: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    edited_since_build: bool,
}

fn tenths(frame: [f32; 4]) -> [f32; 4] {
    frame.map(|v| (v * 10.).round() / 10.)
}

/// What a part is in, nearest first: those of the project's code, one for
/// each place in it.
pub(super) fn around(screen: &DeviceInspection, part: usize) -> Vec<usize> {
    let place = |i: usize| screen.parts[i].source.as_ref().map(|s| &s.at);
    let mut last = place(part);
    let mut around = Vec::new();
    for i in screen.within(part).skip(1) {
        let here = place(i);
        if here.is_some() && here != last {
            around.push(i);
            last = here;
        }
    }
    around
}

/// The part's crop, in points.
pub(super) fn region(screen: &DeviceInspection, part: usize) -> [f32; 4] {
    let [left, top, width, height] = screen.parts[part].frame;
    let [wide, tall] = screen.size.map(|v| v as f32);
    let (l, t) = ((left - AROUND).max(0.), (top - AROUND).max(0.));
    let right = (left + width + AROUND).min(wide);
    let bottom = (top + height + AROUND).min(tall);
    tenths([l, t, (right - l).max(0.), (bottom - t).max(0.)])
}

fn element(part: &DevicePart) -> Element<'_> {
    let source = part.source.as_ref();
    let places = |of: &[chasm_protocol::DevicePlace]| {
        of.iter().take(PLACES).map(ToString::to_string).collect()
    };
    Element {
        element: &part.name,
        text: part.text.as_deref(),
        identifier: part.identifier.as_deref(),
        frame: tenths(part.frame),
        source: source.map(|s| s.at.to_string()),
        certainty: source.map(|s| s.certainty.words()),
        view: source.and_then(|s| s.view.as_deref()),
        declared: (source.and_then(|s| s.declared.as_ref())).map(ToString::to_string),
        callers: source.map_or_else(Vec::new, |s| places(&s.callers)),
        may_be_used_at: source.map_or_else(Vec::new, |s| places(&s.uses)),
        edited_since_build: source.is_some_and(|s| s.edited),
    }
}

/// The data of a note on `part`, one line of JSON.
pub(super) fn data(device: &str, screen: &DeviceInspection, part: usize) -> String {
    let parts = std::iter::once(part).chain(around(screen, part));
    let data = Data {
        device,
        app: screen.app.as_deref(),
        screen: screen.size,
        region: region(screen, part),
        elements: (parts.take(LISTED))
            .map(|i| element(&screen.parts[i]))
            .collect(),
    };
    serde_json::to_string(&data).unwrap_or_default()
}
