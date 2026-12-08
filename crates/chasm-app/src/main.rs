mod actions;
mod changes;
mod chat;
mod chooser;
mod cleanup;
mod dev_control;
mod files;
mod fmt;
mod harness;
mod history;
mod icons;
mod keymap;
mod markdown_demo;
mod new_worktree;
mod notifications;
mod open_in;
mod palette;
mod paths;
mod prefix;
mod remove_worktree;
mod resources;
mod rewind;
mod search;
mod sheet;
mod shell;
mod sidebar;
mod status_bar;
mod style;
mod switcher;
mod sync;
mod tabs;
mod text_size;
mod titlebar;
mod workspace;

use std::path::PathBuf;

use anyhow::{Result, bail};
use chasm_core::channel::ChannelPaths;
use gpui::{App, Bounds, SharedString, WindowBounds, WindowOptions, prelude::*, px, size};

fn main() -> Result<()> {
    chasm_core::crash::install("chasm-app", chasm_build::BUILD_ID);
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
    // The window menu and Mission Control show the title; any channel but
    // stable is named there too.
    let title: SharedString = if paths.channel.as_str() != "stable" {
        format!("Chasm ({})", paths.channel).into()
    } else {
        "Chasm".into()
    };

    let controlled = dev_control::enabled();
    let mut app = gpui_platform::application().with_assets(icons::Assets);
    if controlled {
        // An agent's app: no Dock icon, no menu bar, never the active app.
        app = app.with_windowing(gpui::WindowingRequest::Headless);
    }
    app.run(move |cx: &mut App| {
        // First, so a banner click that launched the app reaches it.
        chasm_ui::notify::init(cx);
        chasm_ui::theme::init(cx);
        if controlled {
            // Prompts drawn in the window, as no native sheet shows on a
            // hidden one; dev control answers them as any view.
            cx.set_prompt_builder(gpui::fallback_prompt_renderer);
        }
        // The theme is dark only, so the title bar and native controls are
        // too.
        cx.set_window_appearance(Some(gpui::WindowAppearance::Dark));
        chasm_ui::menu::init(cx);
        chasm_ui::selectable::init(cx);
        chasm_markup_view::init(cx);
        // App bindings after the editor's, so they win in its context.
        chasm_editor::init(cx);
        chat::composer::init(cx);
        chat::find::init(cx);
        chat::aside::init(cx);
        chat::minimap::init(cx);
        new_worktree::init(cx);
        remove_worktree::init(cx);
        cleanup::init(cx);
        rewind::init(cx);
        changes::init(cx);
        chooser::init(cx);
        history::init(cx);
        history::delete::init(cx);
        tabs::init(cx);
        shell::init(cx);
        chat::attachments::init(paths.clone(), cx);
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
            // The content runs under a title bar that doesn't draw, and
            // the top rows move the window themselves (`titlebar`).
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title),
                appears_transparent: true,
                traffic_light_position: Some(titlebar::traffic_light_position()),
            }),
            app_owns_titlebar_drag: true,
            // Under control, the window never shows on the user's
            // screen and never takes the keyboard; dev control draws
            // it and takes its pictures (`dev_control`).
            focus: !controlled,
            show: !controlled,
            // A controlled window never has the keyboard; with
            // `dev_control::UNTHROTTLED` it draws as often as an
            // active one, for measuring.
            inactive_frame_interval: if dev_control::unthrottled() {
                None
            } else {
                WindowOptions::default().inactive_frame_interval
            },
            ..Default::default()
        };
        let window = cx
            .open_window(options, |window, cx| {
                // Drafts are saved before the window goes.
                window.on_window_should_close(cx, actions::Actions::window_should_close);
                cx.new(|cx| shell::Root::new(paths.clone(), window, cx))
            })
            .expect("open window");
        notifications::Notifier::attach(window, cx);
        if !controlled {
            cx.activate(true);
        } else if let Err(err) = dev_control::start(&paths, window.into(), cx) {
            // Hidden, it would be out of reach.
            eprintln!("chasm-app: no dev control: {err:#}");
            cx.quit();
        }
    });
    Ok(())
}
