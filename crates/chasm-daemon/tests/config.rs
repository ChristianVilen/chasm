//! The config file against a real chasmd: what the app is published as it
//! is saved, by rename or in place, broken and fixed.

mod support;

use std::fs;

use chasm_client::View;
use chasm_config::Severity;
use chasm_protocol::{AppConfig, Topic};
use support::app::App;
use support::live::Live;

/// The config the app holds, once it has a `Workspace` snapshot.
fn config(app: &App, handle: chasm_client::TopicHandle) -> Option<AppConfig> {
    match &app.store.get(handle)?.view {
        View::Workspace(view) => view.config.clone(),
        _ => None,
    }
}

fn wait_for(
    app: &mut App,
    handle: chasm_client::TopicHandle,
    what: &str,
    cond: impl Fn(&AppConfig) -> bool,
) -> AppConfig {
    app.wait(what, |app| config(app, handle).is_some_and(|c| cond(&c)));
    config(app, handle).unwrap()
}

#[test]
fn saves_are_published_and_a_broken_one_keeps_the_last_good_config() {
    let live = Live::with_config(
        &[],
        &[],
        "editor: zed\nui: { text_size: 16 }\nterminal: { cursor_blink: true }\n\
         sidebar: { outside_processes: all }\n",
    );
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::Workspace {});
    let first = wait_for(&mut app, handle, "the config", |c| {
        c.editor.as_deref() == Some("zed")
    });
    assert!(first.diagnostics.is_empty(), "{first:?}");
    assert_eq!(first.path, live.env.config_path().display().to_string());
    assert_eq!(first.text_size, 16);
    assert!(first.cursor_blink);
    assert_eq!(first.outside_processes, chasm_config::OutsideProcesses::All);

    // A save by rename with a bad value: the rest applies.
    live.env
        .write_config("editor: code\nretention: { keep: soon }\n");
    let bad = wait_for(&mut app, handle, "the bad value", |c| {
        c.editor.as_deref() == Some("code")
    });
    assert_eq!(bad.diagnostics.len(), 1, "{bad:?}");
    assert_eq!(bad.diagnostics[0].key.as_deref(), Some("retention.keep"));
    assert_eq!(bad.diagnostics[0].line, Some(2));

    // A save in place that isn't YAML: the last config stays in force.
    fs::write(live.env.config_path(), "editor: [vim\n").unwrap();
    let broken = wait_for(&mut app, handle, "the syntax error", |c| {
        c.diagnostics.iter().any(|d| d.key.is_none())
    });
    assert_eq!(broken.editor.as_deref(), Some("code"));
    assert_eq!(broken.diagnostics[0].severity, Severity::Error);

    // Fixed, with a typo: a warning.
    live.env.write_config("editr: vim\n");
    let fixed = wait_for(&mut app, handle, "the fixed file", |c| c.editor.is_none());
    assert_eq!(fixed.diagnostics.len(), 1, "{fixed:?}");
    assert_eq!(fixed.diagnostics[0].severity, Severity::Warning);

    // Removed: every default, no problems.
    fs::remove_file(live.env.config_path()).unwrap();
    let removed = wait_for(&mut app, handle, "the removed file", |c| {
        c.diagnostics.is_empty()
    });
    assert_eq!(removed.text_size, chasm_config::Ui::DEFAULT_TEXT_SIZE);
}

// Other platforms take every family as installed.
#[cfg(target_os = "macos")]
#[test]
fn the_terminal_font_is_published_with_its_missing_families() {
    let live = Live::with_config(&[], &[], "editor: zed\n");
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::Workspace {});
    wait_for(&mut app, handle, "the config", |c| {
        c.editor.as_deref() == Some("zed")
    });
    live.env.write_config(
        "terminal:\n  font_family: [No Such Chasm Font, menlo]\n  font_size: 15\n  line_height: 1.25\n",
    );
    let font = wait_for(&mut app, handle, "the terminal font", |c| {
        c.terminal_font.size == 15.
    });
    assert_eq!(font.terminal_font.family, ["Menlo"]);
    assert_eq!(font.terminal_font.line_height, 1.25);
    assert_eq!(font.diagnostics.len(), 1, "{font:?}");
    let warning = &font.diagnostics[0];
    assert_eq!(warning.severity, Severity::Warning);
    assert_eq!(warning.line, Some(2));
    assert_eq!(
        warning.message,
        "font family \"No Such Chasm Font\" is not installed; using \"Menlo\""
    );
}

#[test]
fn a_broken_file_at_startup_leaves_the_defaults() {
    let live = Live::with_config(&[], &[], "editor: 'unterminated\n");
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::Workspace {});
    let config = wait_for(&mut app, handle, "the config", |c| {
        !c.diagnostics.is_empty()
    });
    assert_eq!(config.editor, None);
    assert_eq!(config.diagnostics[0].severity, Severity::Error);
}
