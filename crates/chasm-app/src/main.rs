mod actions;
mod chat;
mod chooser;
mod icons;
mod markdown_demo;
mod new_worktree;
mod notifications;
mod prefix;
mod shell;
mod sidebar;
mod style;
mod sync;
mod tabs;
mod workspace;

use std::path::PathBuf;

use anyhow::{Result, bail};
use chasm_core::channel::ChannelPaths;
use gpui::{App, Bounds, SharedString, WindowBounds, WindowOptions, prelude::*, px, size};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next(), args.next()) {
        (None, _, _) => run_shell(),
        (Some(flag), Some(path), None) if flag == "--markdown-demo" => {
            markdown_demo::run(&PathBuf::from(path))
        }
        _ => bail!("usage: chasm-app [--markdown-demo <file>]"),
    }
}

fn run_shell() -> Result<()> {
    let paths = ChannelPaths::current()?;
    paths.ensure_runtime_dir()?;
    let title: SharedString = format!("Chasm ({})", paths.channel).into();

    gpui_platform::application()
        .with_assets(icons::Assets)
        .run(move |cx: &mut App| {
            // First, so a banner click that launched the app reaches it.
            chasm_ui::notify::init(cx);
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            chasm_markup_view::init(cx);
            // App bindings after the editor's, so they win in its context.
            chasm_editor::init(cx);
            chat::composer::init(cx);
            new_worktree::init(cx);
            chooser::init(cx);
            tabs::init(cx);
            shell::init(cx);
            sync::SyncHub::init(paths.clone(), cx);
            actions::Actions::init(cx);
            notifications::Notifier::init(&paths, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(title),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let window = cx
                .open_window(options, |window, cx| {
                    // Drafts are saved before the window goes.
                    window.on_window_should_close(cx, actions::Actions::window_should_close);
                    cx.new(|cx| shell::Shell::new(paths, window, cx))
                })
                .expect("open window");
            notifications::Notifier::attach(window, cx);
            cx.activate(true);
        });
    Ok(())
}
