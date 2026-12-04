//! `chasm-app --markdown-demo <file>`: one markdown file rendered in GitHub's
//! markdown style, for checking the renderer by eye.

use std::path::Path;

use anyhow::{Context as _, Result};
use chasm_markup_view::MarkupStyle;
use chasm_ui::theme;
use gpui::{
    App, Bounds, Context, SharedString, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};
use markup::Document;

struct MarkdownDemo {
    doc: Document,
}

impl Render for MarkdownDemo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = MarkupStyle::github(theme::get(cx).dark);
        div()
            .id("markdown-demo")
            .size_full()
            .overflow_y_scroll()
            .bg(style.background)
            .p_8()
            .child(chasm_markup_view::render(&self.doc, &style, "body", None))
    }
}

pub fn run(path: &Path) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let doc = markup::github::parse(&text);
    let title: SharedString = format!("Chasm markdown demo: {}", path.display()).into();

    gpui_platform::application()
        .with_assets(chasm_ui::assets::Assets)
        .run(move |cx: &mut App| {
            theme::init(cx);
            chasm_markup_view::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(900.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(title),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                cx.new(|cx| {
                    cx.observe_window_appearance(window, |_, window, cx| {
                        theme::sync_window(window, cx);
                    })
                    .detach();
                    MarkdownDemo { doc }
                })
            })
            .expect("open window");
            cx.activate(true);
        });
    Ok(())
}
