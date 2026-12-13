//! A browser note's layout in the transcript: a quiet line under the
//! comment's bubble that says how much went with it, and opens to list what
//! the agent received.

use chasm_ui::selectable::Select;
use gpui::{AnyElement, ClickEvent, Context, SharedString, div, prelude::*};
use serde_json::Value;

use super::ChatView;
use super::model::RowKey;
use super::output::CopyOf;
use super::rows::{Disclosure, Well, plain};
use super::ui;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// A length or coordinate as the page gave it, to a tenth of a pixel.
fn number(value: &Value) -> String {
    match value.as_f64() {
        Some(n) => ((n * 10.).round() / 10.).to_string(),
        None => "?".to_owned(),
    }
}

/// `bounds` (x, y, width, height) as a size at a position.
fn placed(bounds: &Value) -> String {
    let at = |i: usize| number(&bounds[i]);
    format!("{} × {} at {}, {}", at(2), at(3), at(0), at(1))
}

/// A computed style's name as CSS writes it: `fontSize` as `font-size`.
fn property(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 1);
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// What the line says of `layout`: the region's size and how many elements
/// are listed.
pub(crate) fn summary(layout: &str) -> String {
    let value: Value = serde_json::from_str(layout).unwrap_or_default();
    let size = |i: usize| value["region"][i].as_f64().map(|n| n.round().to_string());
    let elements = match value["elements"].as_array().map_or(0, Vec::len) {
        1 => "1 element".to_owned(),
        n => format!("{n} elements"),
    };
    match (size(2), size(3)) {
        (Some(w), Some(h)) => format!("{w} × {h} · {elements}"),
        _ => elements,
    }
}

/// `layout` for reading.
#[derive(Debug, PartialEq)]
pub(super) struct Listing {
    /// The marked region and the viewport it is in.
    region: String,
    /// Each element's selector, and its box and styles.
    elements: Vec<(String, String)>,
}

pub(super) fn listing(layout: &str) -> Listing {
    let value: Value = serde_json::from_str(layout).unwrap_or_default();
    let text = |value: &Value| match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let element = |element: &Value| {
        let fields = element.as_object()?;
        let mut details = vec![placed(&element["bounds"])];
        details.extend(fields.get("display").map(text));
        // By name, whichever order the page's JSON came in.
        let mut styles: Vec<String> = (fields.iter())
            .filter(|(key, _)| !matches!(key.as_str(), "selector" | "bounds" | "display"))
            .map(|(key, value)| format!("{} {}", property(key), text(value)))
            .collect();
        styles.sort();
        details.extend(styles);
        let selector = element["selector"].as_str().unwrap_or("element");
        Some((selector.to_owned(), details.join(" · ")))
    };
    Listing {
        region: format!(
            "region {} in a {} × {} viewport",
            placed(&value["region"]),
            number(&value["viewport"][0]),
            number(&value["viewport"][1]),
        ),
        elements: (value["elements"].as_array().into_iter().flatten())
            .filter_map(element)
            .collect(),
    }
}

impl ChatView {
    /// The line under a browser note on row `key`, for the `layout` sent
    /// with it. Open, it lists the layout in paragraphs from `select` on.
    pub(super) fn layout_line(
        &mut self,
        key: &RowKey,
        layout: &str,
        select: Select,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.disclosed.contains(&(key.clone(), Disclosure::Layout));
        let toggled = key.clone();
        let header = div()
            .id("layout")
            .debug_selector(|| "layout-line".to_owned())
            .self_end()
            .max_w_full()
            .min_h(style::height::H20)
            .flex()
            .items_center()
            .gap(style::space::S6)
            .ty(style::ty::CAPTION)
            .text_color(style::muted())
            .cursor_pointer()
            .hover(|s| s.text_color(style::text()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.dragged(cx) {
                    this.toggle_disclosure(toggled.clone(), Disclosure::Layout, cx)
                }
            }))
            .child(icon(Icon::Region, style::icon::I12).text_color(style::faint()))
            .child(div().flex_none().whitespace_nowrap().child("Layout data"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(style::faint())
                    .child(SharedString::from(summary(layout))),
            )
            .child(ui::chevron(open, style::icon::I12));
        let mut line = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .child(header);
        if open {
            line = line.child(self.layout_panel(key, layout, select, cx));
        }
        line.into_any_element()
    }

    /// What an open layout line shows: whom it went to and a copy of the
    /// JSON, over the listing.
    fn layout_panel(
        &mut self,
        key: &RowKey,
        layout: &str,
        select: Select,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let of = match key {
            RowKey::Item(_, id) => Some(CopyOf::Layout(id.clone())),
            _ => None,
        };
        let copied = of.as_ref().is_some_and(|of| self.copying(of).is_some());
        let source = layout.to_owned();
        let copy = ui::text_button(
            "copy-layout",
            if copied { "Copied" } else { "Copy JSON" },
            true,
        )
        .when_some(of, |button, of| {
            button.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.copied(of.clone(), source.clone(), cx)
            }))
        });
        let header = div()
            .flex()
            .items_center()
            .h(style::height::H26)
            .pl(style::space::S10)
            .pr(style::space::S4)
            .bg(style::panel())
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child("Sent to the agent with the crop"),
            )
            .child(copy);
        let listing = listing(layout);
        let at = |n: usize| Select {
            key: (select.key.0, select.key.1 + n),
            ..select.clone()
        };
        let body = div()
            .border_t_1()
            .border_color(style::border())
            .bg(style::well())
            .pt(style::space::S8)
            .pb(style::space::S9)
            .pl(style::space::S10)
            .pr(style::space::S12)
            .flex()
            .flex_col()
            .gap(style::space::S8)
            .ty(style::ty::CAPTION.code())
            .text_color(style::muted())
            .child(plain(listing.region).selectable(Some(at(0))))
            .children((listing.elements.into_iter().enumerate()).map(
                |(i, (selector, details))| {
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_color(style::text2())
                                .child(plain(selector).selectable(Some(at(1 + i * 2)))),
                        )
                        // Wrapped styles stay under their own start.
                        .child(
                            div()
                                .pl(style::space::S14)
                                .child(plain(details).selectable(Some(at(2 + i * 2)))),
                        )
                },
            ));
        div()
            .debug_selector(|| "layout-panel".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R8)
            .overflow_hidden()
            .child(header)
            .child(self.capped(key, Well::Layout, body, false, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{
        find::tests::frames,
        tests::{live, mount_split, reply as row, serve_live, serve_timeline},
    };
    use chasm_model::{ItemBody, ItemStatus};
    use gpui::{Modifiers, TestAppContext};

    const LAYOUT: &str = r#"{"viewport":[692.0,926.0],"region":[76.1,68.7,297.1,250.5],"elements":[{"selector":"ul > li:nth-child(1)","bounds":[110,173.44,472,71],"display":"flex","padding":"16px 0px","fontSize":"16px","direction":"row"},{"bounds":[0,0,1,1]}]}"#;

    #[test]
    fn the_line_counts_what_the_panel_lists() {
        assert_eq!(summary(LAYOUT), "297 × 251 · 2 elements");
        assert_eq!(summary(r#"{"elements":[{}]}"#), "1 element");
        let listing = listing(LAYOUT);
        assert_eq!(
            listing.region,
            "region 297.1 × 250.5 at 76.1, 68.7 in a 692 × 926 viewport"
        );
        let elements = [
            (
                "ul > li:nth-child(1)",
                "472 × 71 at 110, 173.4 · flex · direction row · font-size 16px · padding 16px 0px",
            ),
            ("element", "1 × 1 at 0, 0"),
        ];
        assert_eq!(
            listing.elements,
            elements.map(|(selector, details)| (selector.to_owned(), details.to_owned()))
        );
    }

    #[gpui::test]
    fn a_note_shows_its_comment_and_keeps_the_layout_a_click_away(cx: &mut TestAppContext) {
        cx.update(chasm_ui::selectable::init);
        let (_, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, "draft"))).collect(), 0);
        let mut note = row(1, "", ItemStatus::Complete);
        note.item.body = ItemBody::UserMessage {
            text: chasm_model::browser_note::prompt("Tighten this row", LAYOUT),
            attachments: vec![],
            action: None,
            source: None,
        };
        serve_timeline(cx, 1, vec![note]);
        for n in 2..=3 {
            serve_timeline(cx, n, vec![]);
        }
        frames(cx);
        // The bubble holds the comment's one line, not the layout's many.
        let line = cx.debug_bounds("layout-line").unwrap();
        let bubble = cx.debug_bounds("prompt-bubble").unwrap();
        assert!(bubble.size.height < line.size.height * 3.);
        assert!(line.top() >= bubble.bottom());
        assert!(cx.debug_bounds("layout-panel").is_none());
        cx.simulate_click(line.center(), Modifiers::none());
        frames(cx);
        let panel = cx.debug_bounds("layout-panel").unwrap();
        // The transcript keeps its end in view, so the line moved up.
        let line = cx.debug_bounds("layout-line").unwrap();
        assert!(panel.top() >= line.bottom());
        cx.simulate_click(line.center(), Modifiers::none());
        frames(cx);
        assert!(cx.debug_bounds("layout-panel").is_none());
    }
}
