//! Paints recorded frames (see the `record` example): the specimen screen,
//! focused, with its deltas applied, and a strip of small screens in each
//! cursor shape. No sockets or input.
//!
//! `cargo run -p chasm-terminal-view --example replay`

use chasm_shim_protocol::{Frame, Screen};
use chasm_terminal_view::{TerminalElement, TerminalFont, TerminalView};
use gpui::{
    App, AppContext, Bounds, Context, Entity, Focusable, IntoElement, ParentElement, QuitMode,
    Render, Styled, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};

fn frames(jsonl: &str) -> Vec<Frame> {
    jsonl
        .lines()
        .map(|line| serde_json::from_str(line).expect("fixture frame"))
        .collect()
}

/// The screens after each frame.
fn screens(frames: &[Frame]) -> Vec<Screen> {
    let mut screen = Screen::from_full(&frames[0]).expect("starts with a full frame");
    let mut out = vec![screen.clone()];
    for frame in &frames[1..] {
        screen.apply(frame).expect("frames follow each other");
        out.push(screen.clone());
    }
    out
}

fn font() -> TerminalFont {
    TerminalFont {
        fallbacks: vec![
            "Symbols Nerd Font Mono".into(),
            "JetBrainsMono Nerd Font Mono".into(),
        ],
        ..TerminalFont::default()
    }
}

struct Replay {
    specimen: Entity<TerminalView>,
    /// Screens in the block, underline and beam shapes, the block one also
    /// unfocused, and a block on inverse text.
    cursors: Vec<(&'static str, Entity<TerminalView>, bool)>,
}

impl Replay {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let specimen_frames = frames(include_str!("../fixtures/specimen.jsonl"));
        let specimen = cx.new(|cx| {
            let mut view = TerminalView::new(
                Screen::from_full(&specimen_frames[0]).expect("full frame"),
                cx,
            );
            view.set_font(font(), cx);
            for frame in &specimen_frames[1..] {
                view.apply_frame(frame, cx)
                    .expect("frames follow each other");
            }
            view
        });
        window.focus(&specimen.focus_handle(cx), cx);
        let cursor_screens = screens(&frames(include_str!("../fixtures/cursors.jsonl")));
        let view = |screen: &Screen, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut view = TerminalView::new(screen.clone(), cx);
                view.set_font(font(), cx);
                view
            })
        };
        let cursors = vec![
            ("block", view(&cursor_screens[0], cx), true),
            ("underline", view(&cursor_screens[1], cx), true),
            ("beam", view(&cursor_screens[2], cx), true),
            ("unfocused", view(&cursor_screens[0], cx), false),
            ("on inverse", view(&cursor_screens[3], cx), true),
        ];
        Self { specimen, cursors }
    }
}

impl Render for Replay {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let label = |text: &'static str| div().text_color(rgb(0x9a9a9a)).text_sm().child(text);
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(rgb(0x111111))
            .child(div().flex_1().min_h_0().child(self.specimen.clone()))
            .child(div().flex().gap_4().children(self.cursors.iter().map(
                |(name, view, focused)| {
                    div().flex().flex_col().child(label(name)).child(
                        div()
                            .w(px(90.))
                            .h(px(20.))
                            .child(TerminalElement::new(view.clone(), *focused)),
                    )
                },
            )))
    }
}

fn main() {
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(760.), px(470.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            let opening =
                cx.open_window(options, |window, cx| cx.new(|cx| Replay::new(window, cx)));
            cx.spawn(async move |cx| {
                opening.await.expect("open window");
                cx.update(|cx| cx.activate(true));
            })
            .detach();
        });
}
