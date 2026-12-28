//! The example's window and its buttons.

use std::io::Write as _;

use chasm_core::channel::Channel;
use chasm_ui::notify::{self, Content, Tag};
use gpui::{
    App, Bounds, Context, Div, ElementId, Hsla, SharedString, Stateful, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};

pub fn main() {
    let channel = Channel::current().map_or_else(|e| format!("({e})"), |c| c.to_string());
    gpui_platform::application().run(move |cx: &mut App| {
        // First, so a click that launched the app is not missed.
        notify::init(cx);
        let bounds = Bounds::centered(None, size(px(560.), px(400.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let opening = cx.open_window(options, |_, cx| cx.new(|cx| Probe::new(channel, cx)));
        cx.spawn(async move |cx| {
            opening.await.expect("open window");
            cx.update(|cx| cx.activate(true));
        })
        .detach();
    });
}

struct Probe {
    channel: String,
    events: Vec<String>,
}

impl Probe {
    fn new(channel: String, cx: &mut Context<Self>) -> Self {
        let mut probe = Self {
            channel,
            events: Vec::new(),
        };
        let bundle = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        probe.log(format!(
            "started pid {} channel {} exe {bundle}",
            std::process::id(),
            probe.channel
        ));
        let this = cx.entity().downgrade();
        notify::on_click(cx, move |tag, _, cx| {
            this.update(cx, |probe, cx| {
                probe.log(format!(
                    "clicked channel {} session {}",
                    tag.channel(),
                    tag.session()
                ));
                cx.notify();
            })
            .ok();
        });
        probe.refresh(cx);
        probe
    }

    fn log(&mut self, event: String) {
        eprintln!("{event}");
        if let Some(home) = std::env::var_os("HOME") {
            let path = std::path::Path::new(&home).join("Library/Logs/chasm-notify-mac.log");
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                writeln!(file, "{} {event}", std::process::id()).ok();
            }
        }
        self.events.push(event);
    }

    fn opt_in(&mut self, cx: &mut Context<Self>) {
        self.log("opt in requested".into());
        let request = notify::opt_in(cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |probe, cx| {
                probe.log(format!("opt in: {result:?}"));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let read = notify::refresh(cx);
        cx.spawn(async move |this, cx| {
            let status = read.await;
            this.update(cx, |probe, cx| {
                probe.log(format!("status: {status:?}"));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn post(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(tag) = Tag::new(self.channel.clone(), session) else {
            self.log(format!("no tag for channel {}", self.channel));
            return;
        };
        let content = Content {
            title: format!("Probe {session}"),
            subtitle: "chasm · notify probe".into(),
            body: "Approve Bash: echo probe".into(),
            thread: "probe".into(),
        };
        let outcome = notify::post(cx, &tag, &content);
        self.log(format!("post {}: {outcome:?}", tag.encode()));
    }

    fn badge(&mut self, count: usize, cx: &mut Context<Self>) {
        notify::set_badge(cx, count);
        let label = notify::badge_label(cx);
        self.log(format!("badge set {count}, reads back {label:?}"));
    }
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(0x2b2d31))
        .hover(|style| style.bg(rgb(0x3a3d43)))
        .child(label)
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status: SharedString = format!(
            "channel {}  |  status {:?}  |  opted in {}  |  badge {:?}",
            self.channel,
            notify::status(cx),
            notify::opted_in(cx),
            notify::badge_label(cx),
        )
        .into();
        let dim: Hsla = rgb(0x9a9ca3).into();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(rgb(0x1b1c1f))
            .text_color(rgb(0xe6e6e8))
            .text_sm()
            .child(status)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button("opt-in", "Opt in").on_click(cx.listener(|this, _, _, cx| {
                            this.opt_in(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        button("refresh", "Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        button("post-a", "Post A").on_click(cx.listener(|this, _, _, cx| {
                            this.post("session-a", cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        button("post-b", "Post B").on_click(cx.listener(|this, _, _, cx| {
                            this.post("session-b", cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        button("badge-3", "Badge 3").on_click(cx.listener(|this, _, _, cx| {
                            this.badge(3, cx);
                            cx.notify();
                        })),
                    )
                    .child(button("badge-0", "Clear badge").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.badge(0, cx);
                            cx.notify();
                        },
                    ))),
            )
            .child(
                div().flex().flex_col().gap_1().text_color(dim).children(
                    self.events
                        .iter()
                        .rev()
                        .take(14)
                        .map(|event| SharedString::from(event.clone())),
                ),
            )
    }
}
