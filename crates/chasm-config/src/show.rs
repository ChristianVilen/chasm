//! The rows `chasm config show` lists for `agents.presets`, the actions of
//! `github`, `keys`, `popups`, `popup_sizes` and `profiles`: one per setting, under the path
//! the file would set it at.

use std::path::Path;

use crate::keys::{KeyBinding, canonical};
use crate::popups::{Dir, Paste, show_dims, show_size};
use crate::{Config, Parsed, Shown, Source};

/// Appends the rows of the sections keyed by the user's own names.
pub(crate) fn sections(config: &Config, parsed: &Parsed, rows: &mut Vec<Shown>) {
    let entry = |path: &str| parsed.entries.get(path).copied().unwrap_or(Source::Default);
    let mut row = |key: String, value: String, source: Source| {
        rows.push(Shown { key, value, source });
    };

    for (name, preset) in &config.agents.presets {
        let source = entry(&format!("agents.presets.{name}"));
        let key = |field: &str| format!("agents.presets.{name}.{field}");
        let harness = preset.harness.map_or("(claude)", |h| h.as_str());
        row(key("harness"), harness.to_owned(), source);
        let or_default = |v: &Option<String>| v.clone().unwrap_or("(the harness's)".to_owned());
        row(key("model"), or_default(&preset.model), source);
        row(key("effort"), or_default(&preset.effort), source);
    }

    let github = [
        ("github.issue_actions", &config.github.issue_actions),
        ("github.pr_actions", &config.github.pr_actions),
    ];
    for (list, actions) in github {
        let source = entry(list);
        for (i, action) in actions.iter().enumerate() {
            let key = |field: &str| format!("{list}.{}.{field}", i + 1);
            row(key("name"), action.name.clone(), source);
            row(key("prompt"), action.prompt.clone(), source);
            let place = if action.main { "main" } else { "worktree" };
            row(key("where"), place.to_owned(), source);
            row(key("send"), action.send.to_string(), source);
            // What `agent` chose; the file names the preset.
            let preset = [
                ("harness", action.harness.map(|h| h.as_str())),
                ("model", action.model.as_deref()),
                ("effort", action.effort.as_deref()),
            ];
            for (field, value) in preset {
                if let Some(value) = value {
                    row(key(field), value.to_owned(), source);
                }
            }
        }
    }

    let keys = &config.keys;
    let prefix_key = keys.prefix_key.clone().unwrap_or("none".to_owned());
    row(
        "keys.prefix_key".to_owned(),
        prefix_key,
        entry("keys.prefix_key"),
    );
    let tables = [
        ("prefix", keys.prefix_bindings(), &keys.prefix),
        ("direct", keys.direct_bindings(), &keys.direct),
        ("composer", keys.composer_bindings(), &keys.composer),
    ];
    for (table, bound, set) in tables {
        // What is in force, then the file's keys that unbind one.
        let mut bindings = bound;
        if table != "prefix" || keys.prefix_key.is_some() {
            bindings.extend(
                (set.iter())
                    .filter(|(_, b)| **b == KeyBinding::None)
                    .map(|(k, b)| (k.clone(), b.clone())),
            );
        }
        bindings.sort_by(|a, b| a.0.cmp(&b.0));
        for (key, binding) in bindings {
            let source = match set.contains_key(&key) {
                true => entry(&format!("keys.{table}.{}", canonical(&key))),
                false => Source::Default,
            };
            row(
                format!("keys.{table}.{key}"),
                binding_text(&binding),
                source,
            );
        }
    }

    for (name, script) in &config.scripts {
        let source = entry(&format!("scripts.{name}"));
        row(
            format!("scripts.{name}.command"),
            script.command.clone(),
            source,
        );
        row(
            format!("scripts.{name}.title"),
            script.title.clone(),
            source,
        );
    }
    for (name, popup) in &config.popups {
        let source = entry(&format!("popups.{name}"));
        let key = |field: &str| format!("popups.{name}.{field}");
        row(key("command"), popup.command.clone(), source);
        let dir = match &popup.dir {
            Dir::Pane => "pane",
            Dir::Worktree => "worktree",
            Dir::Project => "project",
            Dir::Path(path) => path,
        };
        row(key("dir"), dir.to_owned(), source);
        row(key("size"), show_size(&popup.size), source);
        let paste = match popup.paste {
            Paste::Paste => "paste",
            Paste::Typed => "typed",
        };
        row(key("paste"), paste.to_owned(), source);
        let title = popup.title.clone().unwrap_or("(its name)".to_owned());
        row(key("title"), title, source);
    }

    for (name, dims) in &config.popup_sizes {
        let source = entry(&format!("popup_sizes.{name}"));
        row(format!("popup_sizes.{name}"), show_dims(*dims), source);
    }

    // A layer's `profiles` is the whole set.
    let source = parsed.source("profiles");
    let Some(profiles) = &config.profiles else {
        let implicit = format!(
            "(none set, so one {} profile with your normal environment)",
            crate::profiles::IMPLICIT
        );
        row("profiles".to_owned(), implicit, source);
        return;
    };
    if profiles.is_empty() {
        row("profiles".to_owned(), "(none)".to_owned(), source);
    }
    for p in profiles {
        let key = |field: &str| format!("profiles.{}.{field}", p.id);
        let path = |p: &Path| p.display().to_string();
        let roots: Vec<_> = p.roots.iter().map(|r| path(r)).collect();
        // A value may be a credential, so only the names are shown.
        let env: Vec<_> = p.env.keys().map(String::as_str).collect();
        let gh = p
            .gh_config_dir
            .as_deref()
            .map_or("(gh's own)".to_owned(), path);
        for (field, value) in [
            ("label", p.label.clone()),
            ("color", p.color.clone()),
            ("roots", format!("[{}]", roots.join(", "))),
            ("claude_dir", path(&p.claude_dir)),
            ("pi_dir", path(&p.pi_dir)),
            ("codex_dir", path(&p.codex_dir)),
            ("gh_config_dir", gh),
            ("env", format!("[{}]", env.join(", "))),
            ("codex", p.codex.to_string()),
            ("agy", p.agy.to_string()),
            ("opencode", p.opencode.to_string()),
            ("default", p.default.to_string()),
        ] {
            row(key(field), value, source);
        }
    }
}

/// A binding as the file writes it.
fn binding_text(binding: &KeyBinding) -> String {
    match binding {
        KeyBinding::Command(name) => name.clone(),
        KeyBinding::Script(name) => format!("script {name}"),
        KeyBinding::Popup { name, args } if args.is_empty() => format!("popup {name}"),
        KeyBinding::Popup { name, args } => format!("popup {name} {args}"),
        KeyBinding::None => "none".to_owned(),
    }
}
