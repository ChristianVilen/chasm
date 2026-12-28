//! Live terminals in a window: [`TerminalPane`]s side by side, each attached
//! to a terminal chasmd runs.
//!
//! ```text
//! chasm ctl act create-shell .        # prints the terminal ID
//! cargo run -p chasm-terminal-view --example live -- [--option-as-meta] <terminal-id>[@run]...
//! cargo run -p chasm-terminal-view --example live -- [--option-as-meta] <terminal-id> <run>
//! ```
//!
//! Uses the current channel (`CHASM_CHANNEL`, `chasm ctl channel`); `run`
//! defaults to 1. The first pane has focus and twice the width; the others
//! size their terminals without focus. Option composes characters unless `--option-as-meta`;
//! ⌘V pastes. The mouse selects (Shift or Option when the program takes the
//! mouse), ⌘C copies, the wheel scrolls back, and ⌘-click opens a link. The
//! window title is the program's; bells and notifications are printed, and
//! clipboard writes go to the system clipboard.

use chasm_core::channel::ChannelPaths;
use chasm_model::{RunSeq, TerminalId};
use chasm_terminal_view::{
    LinkTarget, TerminalFont, TerminalPane, TerminalPaneEvent, TerminalSettings, bind_keys,
};
use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, Entity, Focusable, IntoElement, ParentElement,
    QuitMode, Render, Styled, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};

struct Live {
    panes: Vec<Entity<TerminalPane>>,
    title: String,
}

impl Live {
    fn new(
        paths: ChannelPaths,
        terminals: Vec<(TerminalId, RunSeq)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panes: Vec<_> = (terminals.into_iter())
            .map(|(terminal, run)| Self::pane(paths.clone(), terminal, run, window, cx))
            .collect();
        window.focus(&panes[0].focus_handle(cx), cx);
        Self {
            panes,
            title: String::new(),
        }
    }

    fn pane(
        paths: ChannelPaths,
        terminal: TerminalId,
        run: RunSeq,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalPane> {
        let pane = cx.new(|cx| TerminalPane::open(paths, terminal, run, window, cx));
        pane.update(cx, |pane, cx| {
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
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(text.clone()),
                );
                eprintln!("live: copied {} bytes", text.len());
            }
            TerminalPaneEvent::Bell => eprintln!("live: bell"),
            TerminalPaneEvent::Notify { title, body } => eprintln!("live: {title}: {body}"),
            TerminalPaneEvent::OpenLink {
                target: LinkTarget::Url(uri),
                ..
            } => cx.open_url(uri),
            TerminalPaneEvent::OpenLink { .. } => {}
            TerminalPaneEvent::ContextMenu { .. } => {}
            TerminalPaneEvent::Ran(_) => {}
            TerminalPaneEvent::CopyMissing(missing) => eprintln!("live: copy lacks {missing:?}"),
        })
        .detach();
        cx.observe(&pane, |_, _, cx| cx.notify()).detach();
        pane
    }
}

impl Render for Live {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.panes[0].read(cx).title(cx) {
            Some(title) if !title.is_empty() => title.to_owned(),
            _ => "chasm terminal".to_owned(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        div()
            .size_full()
            .flex()
            .gap_1()
            .p_1()
            .bg(rgb(0x1e1e1e))
            // The focused pane is wider, so the terminals' sizes differ.
            .children((self.panes.iter()).enumerate().map(|(i, pane)| {
                let grow = if i == 0 { 2. } else { 1. };
                (div().flex_basis(px(0.)).flex_grow(grow).h_full()).child(pane.clone())
            }))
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
    if args.is_empty() {
        fail("usage: live [--option-as-meta] <terminal-id>[@run]...".into());
    }
    // `<terminal-id> <run>`, as well as `<terminal-id>[@run]...`.
    if let [id, run] = &args[..]
        && run.parse::<u64>().is_ok()
    {
        args = vec![format!("{id}@{run}")];
    }
    let terminals: Vec<(TerminalId, RunSeq)> = (args.iter())
        .map(|arg| {
            let (id, run) = arg.split_once('@').unwrap_or((arg, "1"));
            let terminal = id.parse().unwrap_or_else(|e| fail(format!("{id:?}: {e}")));
            let run = run
                .parse()
                .unwrap_or_else(|e| fail(format!("run {run:?}: {e}")));
            (terminal, RunSeq(run))
        })
        .collect();
    let paths = ChannelPaths::current().unwrap_or_else(|e| {
        eprintln!("live: {e}");
        std::process::exit(1);
    });
    for (terminal, run) in &terminals {
        eprintln!(
            "live: channel {}, terminal {terminal}, run {run}",
            paths.channel.as_str()
        );
    }
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            bind_keys(cx);
            cx.set_global(TerminalSettings {
                option_as_meta,
                ..TerminalSettings::default()
            });
            cx.bind_keys([gpui::KeyBinding::new(
                "cmd-f",
                chasm_terminal_view::Find,
                Some(chasm_terminal_view::KEY_CONTEXT),
            )]);
            let width = 760. * terminals.len() as f32;
            let bounds = Bounds::centered(None, size(px(width), px(470.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            let opening = cx.open_window(options, |window, cx| {
                cx.new(|cx| Live::new(paths, terminals, window, cx))
            });
            cx.spawn(async move |cx| {
                opening.await.expect("open window");
                cx.update(|cx| cx.activate(true));
            })
            .detach();
        });
}
