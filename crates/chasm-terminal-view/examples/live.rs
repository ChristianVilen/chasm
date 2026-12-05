//! A live terminal in a window: a [`TerminalPane`] attached to a terminal
//! chasmd runs.
//!
//! ```text
//! chasm ctl act create-shell .        # prints the terminal ID
//! cargo run -p chasm-terminal-view --example live -- [--option-as-meta] <terminal-id> [run]
//! ```
//!
//! Uses the current channel (`CHASM_CHANNEL`, `chasm ctl channel`); `run`
//! defaults to 1. Option composes characters unless `--option-as-meta`;
//! ⌘V pastes. The mouse selects (Shift or Option when the program takes the
//! mouse), ⌘C copies, the wheel scrolls back, and ⌘-click opens a link. The
//! window title is the program's; bells and notifications are printed, and
//! clipboard writes go to the system clipboard.

use chasm_core::channel::ChannelPaths;
use chasm_model::{RunSeq, TerminalId};
use chasm_terminal_view::{TerminalFont, TerminalPane, TerminalPaneEvent, bind_keys};
use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, Entity, Focusable, IntoElement, ParentElement,
    QuitMode, Render, Styled, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};

struct Live {
    pane: Entity<TerminalPane>,
    title: String,
}

impl Live {
    fn new(
        paths: ChannelPaths,
        terminal: TerminalId,
        run: RunSeq,
        option_as_meta: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pane = cx.new(|cx| TerminalPane::open(paths, terminal, run, window, cx));
        pane.update(cx, |pane, cx| {
            pane.set_option_as_meta(option_as_meta);
            pane.view().update(cx, |view, cx| {
                view.set_font(
                    TerminalFont {
                        fallbacks: vec![
                            "Symbols Nerd Font Mono".into(),
                            "JetBrainsMono Nerd Font Mono".into(),
                        ],
                        ..TerminalFont::default()
                    },
                    cx,
                );
            });
        });
        cx.subscribe(&pane, |_, _, event, cx| match event {
            TerminalPaneEvent::Clipboard(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                eprintln!("live: copied {} bytes", text.len());
            }
            TerminalPaneEvent::Bell => eprintln!("live: bell"),
            TerminalPaneEvent::Notify { title, body } => eprintln!("live: {title}: {body}"),
        })
        .detach();
        cx.observe(&pane, |_, _, cx| cx.notify()).detach();
        window.focus(&pane.focus_handle(cx), cx);
        Self {
            pane,
            title: String::new(),
        }
    }
}

impl Render for Live {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.pane.read(cx).title(cx) {
            Some(title) if !title.is_empty() => title.to_owned(),
            _ => "chasm terminal".to_owned(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        div()
            .size_full()
            .p_1()
            .bg(rgb(0x1e1e1e))
            .child(self.pane.clone())
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let option_as_meta = args.first().is_some_and(|a| a == "--option-as-meta");
    if option_as_meta {
        args.remove(0);
    }
    let fail = |e: String| -> ! {
        eprintln!("live: {e}");
        std::process::exit(2);
    };
    let (id, run) = match &args[..] {
        [id] => (id, "1"),
        [id, run] => (id, run.as_str()),
        _ => fail("usage: live [--option-as-meta] <terminal-id> [run]".into()),
    };
    let terminal: TerminalId = id.parse().unwrap_or_else(|e| fail(format!("{id:?}: {e}")));
    let run = RunSeq(
        run.parse()
            .unwrap_or_else(|e| fail(format!("run {run:?}: {e}"))),
    );
    let paths = ChannelPaths::current().unwrap_or_else(|e| {
        eprintln!("live: {e}");
        std::process::exit(1);
    });
    eprintln!(
        "live: channel {}, terminal {terminal}, run {run}",
        paths.channel.as_str()
    );
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            bind_keys(cx);
            let bounds = Bounds::centered(None, size(px(760.), px(470.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                cx.new(|cx| Live::new(paths, terminal, run, option_as_meta, window, cx))
            })
            .expect("open window");
            cx.activate(true);
        });
}
