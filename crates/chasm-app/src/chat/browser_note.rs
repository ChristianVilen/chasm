//! The layout of a note on a web page or a device, and a marked-up image's
//! callouts, in the transcript: a quiet line under the comment's bubble that
//! says how much went with it, and opens to list what the agent received.

use chasm_model::browser_note::Kind;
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

/// What the line says of `layout`: for a page the region's size and how
/// many elements are listed, for a device the view and its source.
pub(crate) fn summary(layout: &str) -> String {
    let value: Value = serde_json::from_str(layout).unwrap_or_default();
    if Kind::of(layout) == Kind::Device {
        let first = &value["elements"][0];
        let name = first["element"].as_str().unwrap_or("view");
        return match first["source"].as_str() {
            Some(source) => {
                format!("{name} · {}", crate::paths::basename(source))
            }
            None => name.to_owned(),
        };
    }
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
    if Kind::of(layout) == Kind::Device {
        return device_listing(&value);
    }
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

fn device_listing(value: &Value) -> Listing {
    let element = |element: &Value| {
        let field = |key: &str| element[key].as_str().map(str::to_owned);
        let mut details = vec![placed(&element["frame"])];
        details.extend(field("text").map(|t| format!("“{t}”")));
        details.extend(
            field("source").map(|source| match element["certainty"].as_str() {
                Some(certainty) => format!("{source} ({certainty})"),
                None => source,
            }),
        );
        (
            field("element").unwrap_or_else(|| "view".to_owned()),
            details.join(" · "),
        )
    };
    Listing {
        region: format!(
            "{} on a {} × {} screen",
            placed(&value["region"]),
            number(&value["screen"][0]),
            number(&value["screen"][1]),
        ),
        elements: (value["elements"].as_array().into_iter().flatten())
            .map(element)
            .collect(),
    }
}

/// The paragraphs an open [`ChatView::layout_line`] lists `layout` in.
pub(super) fn paragraphs(layout: &str) -> usize {
    1 + 2 * listing(layout).elements.len()
}

impl ChatView {
    /// The line under a note on row `key`, for the `layout` sent
    /// with the prompt's image number `image`, which it names if
    /// `numbered`. Open, it lists the layout in paragraphs from `select`
    /// on.
    pub(super) fn layout_line(
        &mut self,
        key: &RowKey,
        image: usize,
        numbered: bool,
        layout: &str,
        select: Select,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let disclosure = Disclosure::Layout(image);
        let open = self.disclosed.contains(&(key.clone(), disclosure));
        let toggled = key.clone();
        let summary = match numbered {
            true => format!("image {image} · {}", summary(layout)),
            false => summary(layout),
        };
        let header = div()
            .id(("layout", image))
            .debug_selector(move || match numbered {
                true => format!("layout-line-{image}"),
                false => "layout-line".to_owned(),
            })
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
                    this.toggle_disclosure(toggled.clone(), disclosure, cx)
                }
            }))
            .child(icon(Icon::Region, style::icon::I12).text_color(style::faint()))
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .child(match Kind::of(layout) {
                        Kind::Page => "Layout data",
                        Kind::Device => "Device view",
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(style::faint())
                    .child(SharedString::from(summary)),
            )
            .child(ui::chevron(open, style::icon::I12));
        // Its own ID keeps the panel's controls apart from another crop's.
        let mut line = div()
            .id(("layout-note", image))
            .w_full()
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .child(header);
        if open {
            line = line.child(self.layout_panel(key, image, layout, select, cx));
        }
        line.into_any_element()
    }

    /// What an open layout line shows: whom it went to and a copy of the
    /// JSON, over the listing.
    fn layout_panel(
        &mut self,
        key: &RowKey,
        image: usize,
        layout: &str,
        select: Select,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let of = match key {
            RowKey::Item(_, id) => Some(CopyOf::Layout(id.clone(), image)),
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
            .child(self.capped(key, Well::Layout(image), body, false, cx))
    }
}

impl ChatView {
    /// The line under a prompt on row `key` for the `callouts` drawn on
    /// its image number `image`, which it names if `numbered`. Open, it
    /// lists them, one paragraph each from `select` on.
    pub(super) fn callouts_line(
        &mut self,
        key: &RowKey,
        image: usize,
        numbered: bool,
        callouts: &[String],
        select: Select,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let disclosure = Disclosure::Callouts(image);
        let open = self.disclosed.contains(&(key.clone(), disclosure));
        let toggled = key.clone();
        let count = match callouts.len() {
            1 => "1 callout".to_owned(),
            n => format!("{n} callouts"),
        };
        let summary = match numbered {
            true => format!("image {image} · {count}"),
            false => count,
        };
        let header = div()
            .id(("callouts", image))
            .debug_selector(move || match numbered {
                true => format!("callouts-line-{image}"),
                false => "callouts-line".to_owned(),
            })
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
                    this.toggle_disclosure(toggled.clone(), disclosure, cx)
                }
            }))
            .child(icon(Icon::Pencil, style::icon::I12).text_color(style::faint()))
            .child(div().flex_none().whitespace_nowrap().child("Markup"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(style::faint())
                    .child(SharedString::from(summary)),
            )
            .child(ui::chevron(open, style::icon::I12));
        let mut line = div()
            .id(("callouts-note", image))
            .w_full()
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .child(header);
        if open {
            let at = |n: usize| Select {
                key: (select.key.0, select.key.1 + n),
                ..select.clone()
            };
            let body = div()
                .bg(style::well())
                .pt(style::space::S8)
                .pb(style::space::S9)
                .pl(style::space::S10)
                .pr(style::space::S12)
                .flex()
                .flex_col()
                .gap(style::space::S8)
                .ty(style::ty::CAPTION)
                .text_color(style::text2())
                .children(callouts.iter().enumerate().map(|(i, text)| {
                    div()
                        .flex()
                        .gap(style::space::S6)
                        .child(
                            div()
                                .flex_none()
                                .text_color(style::faint())
                                .child(SharedString::from(format!("{}.", i + 1))),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .child(plain(text.clone()).selectable(Some(at(i)))),
                        )
                }));
            let panel = div()
                .debug_selector(|| "callouts-panel".to_owned())
                .w_full()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(style::height::H26)
                        .pl(style::space::S10)
                        .pr(style::space::S4)
                        .bg(style::panel())
                        .border_b_1()
                        .border_color(style::border())
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child("Sent to the agent with the image, numbered as drawn"),
                )
                .child(self.capped(key, Well::Callouts(image), body, false, cx));
            line = line.child(panel);
        }
        line.into_any_element()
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

    #[test]
    fn a_device_note_names_the_view_and_its_source() {
        let layout = r#"{"device":"iPhone 17","screen":[402,874],"region":[16,116.04,370,20],"elements":[{"element":"UILabel","text":"Hello","frame":[16,116.04,370,20],"source":"App/List.swift:4","certainty":"exact line"},{"element":"UIStackView","frame":[16,116,370,724]}]}"#;
        assert_eq!(summary(layout), "UILabel · List.swift:4");
        let listing = listing(layout);
        assert_eq!(listing.region, "370 × 20 at 16, 116 on a 402 × 874 screen");
        let elements = [
            (
                "UILabel",
                "370 × 20 at 16, 116 · “Hello” · App/List.swift:4 (exact line)",
            ),
            ("UIStackView", "370 × 724 at 16, 116"),
        ];
        assert_eq!(
            listing.elements,
            elements.map(|(name, details)| (name.to_owned(), details.to_owned()))
        );
    }

    fn crop(layout: &str) -> chasm_model::Attachment {
        chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 2,
            height: 2,
            bytes: 4,
            name: Some("browser-note.png".into()),
            layout: Some(layout.to_owned()),
            callouts: None,
        }
    }

    /// A chat whose one prompt is `text` with `attachments`.
    fn mount_prompt(
        cx: &mut TestAppContext,
        text: String,
        attachments: Vec<chasm_model::Attachment>,
    ) -> &mut gpui::VisualTestContext {
        cx.update(chasm_ui::selectable::init);
        let (_, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, "draft"))).collect(), 0);
        let mut note = row(1, "", ItemStatus::Complete);
        note.item.body = ItemBody::UserMessage {
            text,
            attachments,
            action: None,
            source: None,
            steers: None,
        };
        serve_timeline(cx, 1, vec![note]);
        for n in 2..=3 {
            serve_timeline(cx, n, vec![]);
        }
        frames(cx);
        cx
    }

    /// The bubble shows only the comment, and the layout opens and closes
    /// from the line under it.
    fn shows_comment_and_layout_line(cx: &mut gpui::VisualTestContext) {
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

    #[gpui::test]
    fn a_note_shows_its_comment_and_keeps_the_layout_a_click_away(cx: &mut TestAppContext) {
        let cx = mount_prompt(cx, "Tighten this row".into(), vec![crop(LAYOUT)]);
        shows_comment_and_layout_line(cx);
    }

    #[gpui::test]
    fn a_note_sent_with_its_layout_in_its_text_shows_the_same(cx: &mut TestAppContext) {
        let text = chasm_model::browser_note::wire("Tighten this row", &[crop(LAYOUT)]);
        let cx = mount_prompt(cx, text.into_owned(), vec![]);
        shows_comment_and_layout_line(cx);
    }

    #[gpui::test]
    fn each_crop_of_a_prompt_opens_its_own_layout(cx: &mut TestAppContext) {
        let other = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;
        let cx = mount_prompt(cx, "Both".into(), vec![crop(LAYOUT), crop(other)]);
        assert!(cx.debug_bounds("layout-line").is_none());
        let second = cx.debug_bounds("layout-line-2").unwrap();
        cx.simulate_click(second.center(), Modifiers::none());
        frames(cx);
        // Only the second opens, and the first's line stays above it.
        let panel = cx.debug_bounds("layout-panel").unwrap();
        let first = cx.debug_bounds("layout-line-1").unwrap();
        let second = cx.debug_bounds("layout-line-2").unwrap();
        assert!(first.bottom() <= second.top());
        assert!(panel.top() >= second.bottom());
    }

    fn marked(callouts: &[&str]) -> chasm_model::Attachment {
        chasm_model::Attachment::Image {
            blob: "b".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 2,
            height: 2,
            bytes: 4,
            name: Some("shot.png".into()),
            layout: None,
            callouts: Some(callouts.iter().map(|c| (*c).to_owned()).collect()),
        }
    }

    /// The bubble shows only the words typed; the callouts open from the
    /// line under it.
    fn shows_text_and_callouts_line(cx: &mut gpui::VisualTestContext) {
        let line = cx.debug_bounds("callouts-line").unwrap();
        let bubble = cx.debug_bounds("prompt-bubble").unwrap();
        assert!(bubble.size.height < line.size.height * 3.);
        assert!(line.top() >= bubble.bottom());
        assert!(cx.debug_bounds("callouts-panel").is_none());
        cx.simulate_click(line.center(), Modifiers::none());
        frames(cx);
        let panel = cx.debug_bounds("callouts-panel").unwrap();
        let line = cx.debug_bounds("callouts-line").unwrap();
        assert!(panel.top() >= line.bottom());
    }

    #[gpui::test]
    fn a_marked_up_image_keeps_its_callouts_a_click_away(cx: &mut TestAppContext) {
        let image = marked(&["save here", "wrong\ncolour"]);
        let cx = mount_prompt(cx, "Fix these".into(), vec![image]);
        shows_text_and_callouts_line(cx);
    }

    #[gpui::test]
    fn callouts_sent_in_the_text_show_the_same(cx: &mut TestAppContext) {
        let image = marked(&["save here", "wrong\ncolour"]);
        let text = chasm_model::browser_note::wire("Fix these", std::slice::from_ref(&image));
        assert!(text.contains("Marked-up image (image 1)"));
        let cx = mount_prompt(cx, text.into_owned(), vec![]);
        shows_text_and_callouts_line(cx);
    }
}
