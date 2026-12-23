//! A status bar item's picture outside the app: in words, for whoever can't
//! see the bar, and as the line of JSON a program would print for it.

use chasm_model::status_bar::{Align, Art, GraphStyle, Paint, Picture, Piece, Shape};
use serde_json::{Map, Value, json};

/// The picture as a program prints it, always with all three parts.
/// [`chasm_model::status_bar::read`] gives the same picture back.
pub fn line(picture: &Picture) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("values".into(), json!(picture.values));
    out.insert("bar".into(), pieces(&picture.bar));
    out.insert("card".into(), pieces(&picture.card));
    out
}

fn pieces(pieces: &[Piece]) -> Value {
    pieces.iter().map(piece).collect()
}

fn piece(piece: &Piece) -> Value {
    let mut out = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            out.insert(key.to_owned(), value);
        }
    };
    let number = |n: Option<f32>| n.map(number);
    let yes = |on: bool| on.then_some(Value::Bool(true));
    let mut color = piece.color.map(paint);
    match &piece.shape {
        Shape::Text {
            text,
            bold,
            size,
            width,
            align,
        } => {
            put("text", Some(json!(text)));
            put("bold", yes(*bold));
            put("size", number(*size));
            put("width", number(*width));
            // It says where in `width` the text sits, and nothing without.
            put(
                "align",
                width.map(|_| {
                    json!(match align {
                        Align::Start => "left",
                        Align::Center => "center",
                        Align::End => "right",
                    })
                }),
            );
        }
        Shape::Icon {
            icon,
            size,
            original,
            spin,
        } => {
            let icon = match icon {
                Art::Named { name } => name,
                Art::Drawn { svg } => svg,
            };
            put("icon", Some(json!(icon)));
            put("size", number(*size));
            put("spin", number(*spin));
            if *original {
                color = Some(json!("original"));
            }
        }
        Shape::Svg { svg, height } => {
            put("svg", Some(json!(svg)));
            put("height", number(*height));
        }
        Shape::Dot { size } => {
            put("dot", Some(color.take().unwrap_or(Value::Bool(true))));
            put("size", number(*size));
        }
        Shape::Graph {
            points,
            style,
            min,
            max,
            width,
            height,
        } => {
            let points: Vec<_> = points.iter().map(|p| number(*p)).collect();
            put("graph", Some(json!(points)));
            put(
                "style",
                match style {
                    GraphStyle::Area => None,
                    GraphStyle::Line => Some(json!("line")),
                    GraphStyle::Bars => Some(json!("bars")),
                },
            );
            put("min", number(*min));
            put("max", number(*max));
            put("width", number(*width));
            put("height", number(*height));
        }
        Shape::Meter {
            value,
            width,
            height,
        } => {
            put("meter", number(Some(*value)));
            put("width", number(*width));
            put("height", number(*height));
        }
        Shape::Ring { value, size } => {
            put("ring", number(Some(*value)));
            put("size", number(*size));
        }
        Shape::Cells {
            cells,
            rows,
            size,
            gap,
            round,
        } => {
            put("cells", Some(json!(cells)));
            put("rows", (*rows > 1).then(|| json!(rows)));
            put("size", number(*size));
            put("gap", number(*gap));
            put("round", number(*round));
        }
        Shape::Row {
            pieces,
            gap,
            width,
            spread,
        } => {
            put("row", Some(self::pieces(pieces)));
            put("gap", number(*gap));
            put("width", number(*width));
            put("spread", yes(*spread));
        }
        Shape::Column { pieces, gap } => {
            put("column", Some(self::pieces(pieces)));
            put("gap", number(*gap));
        }
        Shape::Stack { pieces } => put("stack", Some(self::pieces(pieces))),
    }
    put("color", color);
    put("id", piece.id.as_ref().map(|id| json!(id)));
    put("label", piece.label.as_ref().map(|label| json!(label)));
    put("pulse", number(piece.pulse));
    // Text and nothing else is written as such.
    match (out.len(), out.get("text")) {
        (1, Some(text)) => text.clone(),
        _ => Value::Object(out),
    }
}

fn paint(paint: Paint) -> Value {
    match paint.to {
        Some(to) => json!([paint.color, to]),
        None => json!(paint.color),
    }
}

/// `n` as it was written: 0.6, not 0.6000000238418579.
fn number(n: f32) -> Value {
    match n.fract() == 0. && n.abs() < 1e9 {
        true => json!(n as i64),
        false => json!(n.to_string().parse::<f64>().unwrap_or(f64::from(n))),
    }
}

/// What is drawn, piece by piece: `green dot, "buildbox", "81%" in orange`.
pub fn described(pieces: &[Piece]) -> String {
    let all: Vec<_> = pieces.iter().map(describe).collect();
    all.join(", ")
}

fn describe(piece: &Piece) -> String {
    let color = piece.color.map(|paint| match paint.to {
        Some(to) => format!("{} to {to}", paint.color),
        None => paint.color.to_string(),
    });
    let mut out = match &piece.shape {
        Shape::Text { text, bold, .. } => {
            let bold = if *bold { "bold " } else { "" };
            format!("{bold}{text:?}")
        }
        Shape::Icon {
            icon,
            original,
            spin,
            ..
        } => {
            let mut icon = match icon {
                Art::Named { name } => format!("{name} icon"),
                Art::Drawn { .. } => "SVG icon".to_owned(),
            };
            if *original {
                icon += " in its own colours";
            }
            if spin.is_some() {
                icon += ", turning";
            }
            icon
        }
        Shape::Svg { .. } => "SVG drawing".to_owned(),
        Shape::Dot { .. } => match &color {
            Some(color) => format!("{color} dot"),
            None => "grey dot".to_owned(),
        },
        Shape::Graph { points, max, .. } => {
            let last = points.iter().rev().find_map(|p| *p);
            let last = last.map_or(String::new(), |n| format!(", now {}", number(n)));
            let max = max.map_or(String::new(), |n| format!(" of {}", number(n)));
            format!("graph of {}{last}{max}", count(points.len(), "point"))
        }
        Shape::Meter { value, .. } => format!("meter at {}%", percent(*value)),
        Shape::Ring { value, .. } => format!("ring at {}%", percent(*value)),
        Shape::Cells { cells, rows, .. } => format!(
            "{} in {}",
            count(cells.len(), "cell"),
            count(*rows as usize, "row")
        ),
        Shape::Row { pieces, .. } => format!("row ({})", described(pieces)),
        Shape::Column { pieces, .. } => format!("column ({})", described(pieces)),
        Shape::Stack { pieces } => format!("stack ({})", described(pieces)),
    };
    if let Some(color) = color.filter(|_| !matches!(piece.shape, Shape::Dot { .. })) {
        out += &format!(" in {color}");
    }
    if piece.pulse.is_some() {
        out += ", pulsing";
    }
    if let Some(label) = &piece.label {
        out += &format!(", read out as {label:?}");
    }
    if let Some(id) = &piece.id {
        out += &format!(" [click: {id}]");
    }
    out
}

fn percent(share: f32) -> i64 {
    (share * 100.).round() as i64
}

fn count(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {what}{s}")
}

/// The IDs that can be clicked, in the order drawn, each once.
pub fn ids(picture: &Picture) -> Vec<&str> {
    fn gather<'a>(pieces: &'a [Piece], out: &mut Vec<&'a str>) {
        for piece in pieces {
            if let Some(id) = piece.id.as_deref().filter(|id| !out.contains(id)) {
                out.push(id);
            }
            if let Shape::Row { pieces, .. }
            | Shape::Column { pieces, .. }
            | Shape::Stack { pieces } = &piece.shape
            {
                gather(pieces, out);
            }
        }
    }
    let mut out = Vec::new();
    gather(&picture.bar, &mut out);
    gather(&picture.card, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use chasm_model::status_bar::read;

    use super::*;

    fn picture(line: &str) -> Picture {
        let reading = read(line, &|name| Err(format!("no file {name}"))).unwrap();
        assert_eq!(reading.warnings, Vec::<String>::new(), "{line}");
        reading.picture
    }

    const EVERYTHING: &str = r##"{"bar": [{"dot": "green"}, {"dot": true, "size": 6}, "buildbox", 7,
        {"text": "81%", "color": ["orange", "red/40"], "bold": true, "size": 9, "width": 30},
        {"text": "a", "width": 30, "align": "center"}, {"icon": "memory", "spin": 3},
        {"icon": "<svg/>", "color": "original", "size": 11}, {"svg": "<svg/>", "height": 18},
        {"graph": [1, null, 2.6], "style": "bars", "min": -1, "max": 100, "width": 40, "height": 12},
        {"graph": [4], "style": "line"}, {"meter": 0.63, "width": 20, "height": 3}, {"ring": 0.6, "size": 12},
        {"cells": ["green", null, "#123456/50"], "rows": 2, "size": 3, "gap": 1, "round": 1},
        {"stack": [{"ring": 1}, {"text": "7", "label": "seven"}]}],
        "card": [{"row": ["CPU", {"text": "Wake", "id": "wake"}], "spread": true, "gap": 4, "width": 200},
        {"column": [{"text": "x", "id": "wake"}, {"dot": "red", "id": "dot", "pulse": 2}], "gap": 2}],
        "values": {"cpu": 81.5, "up": true, "os": "linux"}}"##;

    #[test]
    fn a_picture_is_written_as_the_line_that_draws_it() {
        let first = picture(EVERYTHING);
        let written = Value::Object(line(&first)).to_string();
        assert_eq!(picture(&written), first, "{written}");
        assert!(written.contains(r#""meter":0.63"#), "{written}");
        assert!(written.contains(r#""buildbox","7""#), "{written}");
        assert_eq!(
            Value::Object(line(&Picture::default())),
            json!({ "values": {}, "bar": [], "card": [] })
        );
    }

    #[test]
    fn a_picture_is_told_in_words() {
        let picture = picture(EVERYTHING);
        assert_eq!(
            described(&picture.bar),
            "green dot, grey dot, \"buildbox\", \"7\", bold \"81%\" in orange to red/40, \"a\", \
             memory icon, turning, SVG icon in its own colours, SVG drawing, \
             graph of 3 points, now 2.6 of 100, graph of 1 point, now 4, meter at 63%, \
             ring at 60%, 3 cells in 2 rows, \
             stack (ring at 100%, \"7\", read out as \"seven\")"
        );
        assert_eq!(
            described(&picture.card),
            "row (\"CPU\", \"Wake\" [click: wake]), \
             column (\"x\" [click: wake], red dot, pulsing [click: dot])"
        );
        assert_eq!(ids(&picture), ["wake", "dot"]);
    }
}
