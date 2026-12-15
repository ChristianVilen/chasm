mod actions;
#[cfg(target_os = "linux")]
mod browser_engine;
mod changes;
mod chat;
mod chooser;
mod cleanup;
mod close_project;
mod dev_control;
mod file_actions;
mod files;
mod fmt;
mod harness;
mod history;
mod history_hit;
mod icons;
mod image_stage;
mod keymap;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod markdown_demo;
mod notifications;
mod open_in;
mod palette;
mod paths;
mod prefix;
mod relaunch;
mod remove_worktree;
mod resources;
mod search;
mod settings;
mod sheet;
mod shell;
mod sidebar;
mod status_bar;
mod style;
mod subagents;
mod switcher;
mod sync;
mod tabs;
mod text_size;
mod titlebar;
mod toast;
mod tooltip;
mod updates;
mod visits;
mod workspace;

use std::path::PathBuf;

use anyhow::{Result, bail};
use chasm_core::channel::ChannelPaths;
use gpui::{App, Bounds, SharedString, WindowBounds, WindowOptions, prelude::*, px, size};

/// Environment variables a coding agent's tools set, as
/// scripts/agent-visible-guard lists them.
const AGENT_ENV: [&str; 5] = [
    "CLAUDECODE",
    "AI_AGENT",
    "CODEX_THREAD_ID",
    "CODEX_CI",
    "PI_CODING_AGENT",
];

/// Whether a coding agent, which the user hasn't opted in with
/// CHASM_DEMO_VISIBLE=1, would show a window on the user's screen.
fn agent_window_refused(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    var("CHASM_DEMO_VISIBLE").is_none_or(|v| v != "1")
        && AGENT_ENV
            .iter()
            .any(|name| var(name).is_some_and(|v| !v.is_empty()))
}

fn main() -> Result<()> {
    chasm_core::startup("chasm-app", chasm_build::BUILD_ID);
    // Windowless, for installing the page helper and checking it works.
    #[cfg(target_os = "linux")]
    {
        let only = |flag: &str| std::env::args_os().skip(1).eq([flag]);
        if only("--print-webkit-helper") {
            println!("{}", browser_engine::built_helper()?.display());
            return Ok(());
        }
        if only("--print-webkit-helper-sha256") {
            println!("{}", browser_engine::built_helper_sha256()?);
            return Ok(());
        }
        if only("--check-browser") {
            return browser_engine::check();
        }
    }
    // Only the shell supports hidden dev control. The markdown viewer
    // always opens a desktop window.
    let controlled = dev_control::enabled() && std::env::args_os().len() == 1;
    if !controlled && agent_window_refused(|name| std::env::var_os(name)) {
        bail!(
            "refusing to show a window on the user's screen from a coding agent; \
             drive an offscreen app with `scripts/demo-app up --control`, and the user \
             opts in to a visible one with CHASM_DEMO_VISIBLE=1"
        );
    }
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
    chasm_core::fds::raise_limit_logged("chasm-app");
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
    let open_shell = move |cx: &mut App| -> Result<_> {
        // First, so a banner click that launched the app reaches it.
        chasm_ui::notify::init(cx);
        chasm_ui::theme::init(cx);
        cx.set_global(chasm_ui::spin::WindowShown(crate::dev_control::shown));
        cx.set_global(chasm_ui::inline_text::UrlOpener(dev_control::open_url));
        if controlled {
            // Prompts drawn in the window, as no native sheet shows on a
            // hidden one; dev control answers them as any view.
            cx.set_prompt_builder(gpui::fallback_prompt_renderer);
        }
        // The theme is dark only, so the title bar and native controls are
        // too.
        cx.set_window_appearance(Some(gpui::WindowAppearance::Dark));
        chasm_markup_view::init(cx);
        // Every key binding: the editor's first, so the app's win in its
        // context.
        shell::init(cx);
        chat::attachments::init(paths.clone(), cx);
        sync::SyncHub::init(paths.clone(), cx);
        actions::Actions::init(cx);
        updates::Updates::init(&paths.data_dir, cx);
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
            #[cfg(target_os = "linux")]
            app_id: Some(linux::APP_ID.into()),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title),
                appears_transparent: cfg!(target_os = "macos"),
                #[cfg(target_os = "macos")]
                traffic_light_position: Some(titlebar::traffic_light_position()),
                #[cfg(not(target_os = "macos"))]
                traffic_light_position: None,
            }),
            #[cfg(target_os = "macos")]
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
        let window = cx.open_window(options, |window, cx| {
            #[cfg(target_os = "macos")]
            macos::trim_occluded_drawables(window, cx);
            // Drafts are saved before the window goes.
            window.on_window_should_close(cx, actions::Actions::window_should_close);
            cx.new(|cx| shell::Root::new(paths.clone(), window, cx))
        })?;
        notifications::Notifier::attach(window, cx);
        Ok((paths, window.into()))
    };

    #[cfg(all(target_os = "linux", feature = "demo-capture"))]
    if controlled {
        return dev_control::run_headless(move |cx| {
            let (paths, window) = open_shell(cx)?;
            dev_control::start(&paths, window, cx)
        });
    }

    #[cfg(target_os = "linux")]
    if !controlled {
        return linux::run(icons::Assets, move |cx| open_shell(cx).map(|_| ()));
    }

    let mut app = gpui_platform::application().with_assets(icons::Assets);
    if controlled {
        // An agent's app: no Dock icon, no menu bar, never the active app.
        app = app.with_windowing(gpui::WindowingRequest::Headless);
    }
    app.run(move |cx| {
        let (paths, window) = open_shell(cx).expect("open window");
        if !controlled {
            cx.activate(true);
        } else if let Err(err) = dev_control::start(&paths, window, cx) {
            // Hidden, it would be out of reach.
            eprintln!("chasm-app: no dev control: {err:#}");
            cx.quit();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::agent_window_refused;
    use std::ffi::OsString;

    fn refused(env: &[(&str, &str)]) -> bool {
        agent_window_refused(|name| {
            env.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        })
    }

    #[test]
    fn an_agent_needs_the_users_opt_in_for_a_window() {
        assert!(!refused(&[]));
        assert!(refused(&[("CLAUDECODE", "1")]));
        assert!(refused(&[("PI_CODING_AGENT", "true")]));
        assert!(refused(&[
            ("CODEX_THREAD_ID", "t"),
            ("CHASM_DEMO_VISIBLE", "0")
        ]));
        assert!(!refused(&[("CLAUDECODE", "1"), ("CHASM_DEMO_VISIBLE", "1")]));
    }
}
