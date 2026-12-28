//! `chasm-app --markdown-demo <file>`: one markdown file rendered in GitHub's
//! markdown style, for checking the renderer by eye.

use std::path::Path;

use crate::titlebar;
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
    drag: titlebar::Drag,
}

impl Render for MarkdownDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = MarkupStyle::github(theme::is_dark(cx));
        let body = div()
            .id("markdown-demo")
            .size_full()
            .overflow_y_scroll()
            .bg(style.background)
            .p_8()
            .child(chasm_markup_view::render(&self.doc, &style, "body", None));
        let controls = titlebar::Controls::for_window(window, cx);
        if !controls.is_client() {
            return titlebar::frame(body.into_any_element(), window);
        }
        let close = |window: &mut Window, _: &mut App| window.remove_window();
        let bar = div()
            .relative()
            .flex_none()
            .h(px(titlebar::ROW_HEIGHT))
            .flex()
            .bg(crate::style::bg())
            .child(self.drag.area("markdown-title").flex_1().h_full())
            .children(controls.render(close))
            .children(controls.render_trailing(close));
        let page = self
            .drag
            .follow(div())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(body.flex_1().min_h_0())
            .into_any_element();
        titlebar::frame(page, window)
    }
}

pub fn run(path: &Path) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let doc = markup::github::parse(&text);
    let title: SharedString = format!("Chasm markdown demo: {}", path.display()).into();

    let open = move |cx: &mut App| -> gpui::Task<Result<()>> {
        theme::init(cx);
        theme::set_theme_config(
            chasm_config::ThemeSetting::System,
            chasm_config::ThemeId::GitHubLight,
            chasm_config::ThemeId::GitHubDark,
            cx,
        );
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
            #[cfg(target_os = "linux")]
            app_id: Some(chasm_core::channel::APP_ID.into()),
            #[cfg(target_os = "linux")]
            icon: crate::linux::window_icon(),
            #[cfg(target_os = "linux")]
            window_decorations: Some(crate::linux::window_decorations("")),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title),
                #[cfg(target_os = "windows")]
                appears_transparent: titlebar::hide_native_title_bar(""),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opening = cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                cx.observe_window_appearance(window, |_, window, cx| {
                    theme::sync_window(window, cx);
                })
                .detach();
                MarkdownDemo {
                    doc,
                    drag: titlebar::Drag::default(),
                }
            })
        });
        cx.spawn(async move |_| opening.await.map(|_| ()))
    };
    #[cfg(target_os = "linux")]
    return crate::linux::run(crate::icons::Assets, open);
    #[cfg(not(target_os = "linux"))]
    {
        gpui_platform::application()
            .with_assets(chasm_ui::assets::Assets)
            .run(move |cx| {
                let opening = open(cx);
                cx.spawn(async move |cx| {
                    opening.await.expect("open window");
                    cx.update(|cx| cx.activate(true));
                })
                .detach();
            });
        Ok(())
    }
}
