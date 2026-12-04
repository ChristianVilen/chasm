use anyhow::Result;
use chasm_core::channel::ChannelPaths;
use gpui::{
    App, Bounds, Context, SharedString, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    rgb, size,
};

struct ChannelView {
    lines: Vec<SharedString>,
}

impl Render for ChannelView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .size_full()
            .justify_center()
            .bg(rgb(0x1e1e1e))
            .text_color(rgb(0xe0e0e0))
            .children(self.lines.iter().cloned())
    }
}

fn main() -> Result<()> {
    let paths = ChannelPaths::current()?;
    paths.ensure_runtime_dir()?;
    let lines = vec![
        format!("channel: {}", paths.channel).into(),
        format!("data: {}", paths.data_dir.display()).into(),
        format!("runtime: {}", paths.runtime_dir.display()).into(),
    ];
    let title: SharedString = format!("Chasm ({})", paths.channel).into();

    gpui_platform::application().run(move |cx: &mut App| {
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(640.), px(240.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title),
                ..Default::default()
            }),
            ..Default::default()
        };
        cx.open_window(options, |_, cx| cx.new(|_| ChannelView { lines }))
            .expect("open window");
        cx.activate(true);
    });
    Ok(())
}
