//! Reading `keys`, `popups`, `popup_sizes` and `profiles`: sections whose keys are the
//! user's own names, so they aren't in the table of fixed keys.

use crate::keys::{self, KeyBinding};
use crate::popups::{Dim, Dims, Dir, Paste, Popup, SizeSpec};
use crate::yaml::{Entry, Kind, Node};
use crate::{
    AgentPreset, Diagnostic, GithubAction, Merge, Severity, Source, Written, boolean, scalar,
};
use chasm_model::Harness;

/// A table of `keys`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Table {
    /// After the prefix.
    Prefix,
    Direct,
    Composer,
}

impl Table {
    /// Its key under `keys`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Table::Prefix => "prefix",
            Table::Direct => "direct",
            Table::Composer => "composer",
        }
    }
}

pub(crate) const SECTIONS: [&str; 5] = ["keys", "scripts", "popups", "popup_sizes", "profiles"];

/// The lists of actions under `github`.
pub(crate) const GITHUB_ACTIONS: [&str; 2] = ["github.issue_actions", "github.pr_actions"];

impl Merge<'_> {
    /// Applies a top-level `keys`, `popups`, `popup_sizes` or `profiles`.
    pub(crate) fn section(&mut self, entry: &Entry, label: &str, source: Source) {
        let name = SECTIONS
            .iter()
            .find(|s| **s == entry.key)
            .copied()
            .expect("a section");
        if entry.value.is_null() {
            return;
        }
        let Kind::Map(entries) = &entry.value.kind else {
            self.error(
                entry.value.line,
                label,
                format!("expected a mapping, not {}", entry.value.kind_name()),
            );
            return;
        };
        self.sources.insert(name, source);
        match name {
            "keys" => self.keys(entries, label, source),
            "popups" | "scripts" => self.commands(entries, label, source, entry.key == "scripts"),
            "profiles" => self.profiles(entry.line, entries, label),
            _ => self.popup_sizes(entries, label, source),
        }
    }

    pub(crate) fn error(&mut self, line: u32, key: &str, message: String) {
        self.diagnostics
            .push(Diagnostic::error(Some(line), Some(key.to_owned()), message));
    }

    pub(crate) fn warning(&mut self, line: u32, key: &str, message: String) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            line: Some(line),
            key: Some(key.to_owned()),
            message,
            file: None,
        });
    }

    fn keys(&mut self, entries: &[Entry], label: &str, source: Source) {
        for entry in entries {
            let shown = format!("{label}.{}", entry.key);
            let value = &entry.value;
            match entry.key.as_str() {
                "prefix_key" if value.is_null() => {}
                "prefix_key" => {
                    let result = scalar(value, "a key").and_then(|text| {
                        if text == "none" {
                            return Ok(None);
                        }
                        keys::check_prefix_key(&text).map(|()| Some(text))
                    });
                    match result {
                        Ok(key) => {
                            self.config.keys.prefix_key = key;
                            self.entries.insert("keys.prefix_key".to_owned(), source);
                        }
                        Err(message) => self.error(value.line, &shown, message),
                    }
                }
                "prefix" | "direct" | "composer" => {
                    let Kind::Map(bound) = &value.kind else {
                        if !value.is_null() {
                            self.error(
                                value.line,
                                &shown,
                                format!("expected a mapping, not {}", value.kind_name()),
                            );
                        }
                        continue;
                    };
                    let table = match entry.key.as_str() {
                        "direct" => Table::Direct,
                        "composer" => Table::Composer,
                        _ => Table::Prefix,
                    };
                    for key in bound {
                        self.bind(key, &shown, table, source);
                    }
                }
                _ => self.warning(entry.line, &shown, "unknown key".to_owned()),
            }
        }
    }

    fn bind(&mut self, entry: &Entry, label: &str, table: Table, source: Source) {
        let shown = format!("{label}.{}", entry.key);
        if entry.value.is_null() {
            return;
        }
        let key = match table {
            Table::Direct | Table::Composer => {
                keys::parse_key(&entry.key).map(|_| ()).map_err(|e| {
                    if entry.key.contains(' ') {
                        "a direct key is one key; sequences go under keys.prefix".to_owned()
                    } else {
                        e
                    }
                })
            }
            Table::Prefix => keys::parse_sequence(&entry.key).map(|_| ()),
        };
        let parsed = key
            .and_then(|()| scalar(&entry.value, "a command"))
            .and_then(|text| {
                if table == Table::Composer {
                    keys::parse_composer_binding(&text)
                } else {
                    keys::parse_binding(&text)
                }
            });
        let binding = match parsed {
            Ok(binding) => binding,
            Err(message) => return self.error(entry.value.line, &shown, message),
        };
        let canonical = keys::canonical(&entry.key);
        if cfg!(not(target_os = "macos")) && table != Table::Prefix && canonical == keys::QUIT_KEY {
            return self.error(entry.line, &shown, "reserved for Quit".to_owned());
        }
        if table == Table::Composer
            && binding != KeyBinding::None
            && let Err(message) = keys::check_composer_key(&entry.key)
        {
            return self.error(entry.line, &shown, message);
        }
        if table == Table::Direct && binding != KeyBinding::None {
            self.check_direct(entry, &shown, &canonical, &binding);
        }
        let keys = &mut self.config.keys;
        let (map, lines) = match table {
            Table::Prefix => (&mut keys.prefix, &mut keys.prefix_lines),
            Table::Direct => (&mut keys.direct, &mut keys.direct_lines),
            Table::Composer => (&mut keys.composer, &mut keys.composer_lines),
        };
        // A key written two ways is one key: the later entry replaces it.
        let earlier = map
            .keys()
            .find(|k| keys::canonical(k) == canonical)
            .cloned();
        map.retain(|k, _| keys::canonical(k) != canonical);
        map.insert(entry.key.clone(), binding);
        lines.insert(canonical.clone(), entry.line);
        let written = Written {
            line: entry.value.line,
            label: shown.clone(),
            source,
        };
        if table == Table::Prefix {
            self.drop_overlapped(&canonical, source);
        }
        self.entries
            .insert(format!("keys.{}.{canonical}", table.name()), source);
        let before = self.binding_lines.insert((table, canonical), written);
        if let (Some(spelt), Some(before)) = (earlier, before)
            && spelt != entry.key
            && before.source == source
        {
            self.warning(
                entry.line,
                &shown,
                format!(
                    "is the same key as {} (line {}); this line wins",
                    before.label, before.line
                ),
            );
        }
    }

    /// Drops an earlier layer's keys after the prefix that `canonical`
    /// overlaps: the key a sequence of it starts with, or the sequences
    /// starting with it. A layer replaces the keys of those before it.
    fn drop_overlapped(&mut self, canonical: &str, source: Source) {
        let first = |k: &str| k.split(' ').next().unwrap_or_default().to_owned();
        let overlapped: Vec<String> = (self.config.keys.prefix.keys())
            .filter(|k| {
                let c = keys::canonical(k);
                c != canonical
                    && first(&c) == first(canonical)
                    && !(c.contains(' ') && canonical.contains(' '))
                    && (self.binding_lines.get(&(Table::Prefix, c)))
                        .is_some_and(|w| w.source != source)
            })
            .cloned()
            .collect();
        for key in overlapped {
            let c = keys::canonical(&key);
            self.config.keys.prefix.remove(&key);
            self.config.keys.prefix_lines.remove(&c);
            self.binding_lines.remove(&(Table::Prefix, c));
        }
    }

    /// Warns of a direct key a terminal or the composer would lose.
    fn check_direct(&mut self, entry: &Entry, shown: &str, canonical: &str, binding: &KeyBinding) {
        let line = entry.line;
        if cfg!(target_os = "macos") && keys::PANE_KEYS.contains(&canonical) {
            self.warning(
                line,
                shown,
                "hides the key a terminal or the composer uses itself".to_owned(),
            );
            return;
        }
        let Ok(key) = keys::parse_key(&entry.key) else {
            return;
        };
        let terminals = matches!(binding, KeyBinding::Command(name) if keys::terminal_only(name));
        if terminals || keys::terminal_direct(canonical) {
            return;
        }
        if cfg!(not(target_os = "macos")) {
            self.warning(
                line,
                shown,
                if keys::PANE_KEYS.contains(&canonical) && canonical != "ctrl-shift-c" {
                    "doesn't work while a terminal has focus and overrides an editor shortcut in the composer".to_owned()
                } else {
                    "doesn't work while a terminal has focus, which keeps this key".to_owned()
                },
            );
        } else if key.ctrl && !key.cmd {
            self.warning(
                line,
                shown,
                format!(
                    "doesn't work while a terminal has focus, which keeps ⌃ keys, \
                     and takes {} from the composer; a key with cmd does neither",
                    keys::display_key(&entry.key)
                ),
            );
        } else if key.alt && !key.cmd {
            self.warning(
                line,
                shown,
                "doesn't work while a terminal has focus, which keeps ⌥ keys; \
                 a key with cmd does"
                    .to_owned(),
            );
        }
    }

    /// Drops the bindings that name a popup that isn't there, the direct
    /// keys that are the prefix key, and the sequences whose first key is
    /// bound alone, which they could never follow. Warns of the keys after
    /// the prefix when there is none.
    pub(crate) fn check_bindings(&mut self) {
        let prefix_key = self.config.keys.prefix_key.as_deref().map(keys::canonical);
        for table in [Table::Prefix, Table::Direct] {
            let direct = table == Table::Direct;
            let map = if direct {
                &self.config.keys.direct
            } else {
                &self.config.keys.prefix
            };
            let bad: Vec<(String, Option<String>)> = map
                .iter()
                .filter_map(|(key, binding)| match binding {
                    KeyBinding::Popup { name, .. } if !self.config.popups.contains_key(name) => {
                        Some((key.clone(), Some(format!("no popup named {name:?}"))))
                    }
                    KeyBinding::Script(name) if !self.config.scripts.contains_key(name) => {
                        Some((key.clone(), Some(format!("no script named {name:?}"))))
                    }
                    _ if direct
                        && *binding != KeyBinding::None
                        && prefix_key.as_deref() == Some(keys::canonical(key).as_str()) =>
                    {
                        Some((key.clone(), None))
                    }
                    _ => None,
                })
                .collect();
            for (key, problem) in bad {
                let canonical = keys::canonical(&key);
                let (line, shown) = self
                    .binding_lines
                    .get(&(table, canonical.clone()))
                    .map_or((1, key.clone()), |w| (w.line, w.label.clone()));
                let message = match problem {
                    Some(message) => message,
                    None => "is the prefix key; bind it under keys.prefix, \
                             or change keys.prefix_key"
                        .to_owned(),
                };
                // The key is dropped, so what it would have cost is moot.
                self.diagnostics
                    .retain(|d| d.severity == Severity::Error || d.key.as_deref() != Some(&shown));
                self.error(line, &shown, message);
                let (map, lines) = if direct {
                    (
                        &mut self.config.keys.direct,
                        &mut self.config.keys.direct_lines,
                    )
                } else {
                    (
                        &mut self.config.keys.prefix,
                        &mut self.config.keys.prefix_lines,
                    )
                };
                map.remove(&key);
                lines.remove(&canonical);
            }
        }
        self.check_sequences();
        if self.config.keys.prefix_key.is_none() {
            let unused: Vec<(u32, String)> = (self.config.keys.prefix.keys())
                .filter_map(|key| {
                    self.binding_lines
                        .get(&(Table::Prefix, keys::canonical(key)))
                })
                .map(|w| (w.line, w.label.clone()))
                .collect();
            for (line, label) in unused {
                self.warning(
                    line,
                    &label,
                    "has no effect while prefix_key is none".to_owned(),
                );
            }
        }
    }

    /// Drops each sequence after the prefix whose first key the file
    /// binds alone too: that key runs at once, so the sequence never
    /// could.
    fn check_sequences(&mut self) {
        let prefix = &self.config.keys.prefix;
        let alone = |first: &str| {
            prefix.iter().find(|(k, b)| {
                **b != KeyBinding::None && keys::canonical(k) == keys::canonical(first)
            })
        };
        let bad: Vec<(String, String)> = prefix
            .iter()
            .filter(|(_, b)| **b != KeyBinding::None)
            .filter_map(|(key, _)| {
                let (first, _) = key.split_once(' ')?;
                alone(first).map(|(k, _)| (key.clone(), k.clone()))
            })
            .collect();
        for (key, first) in bad {
            let canonical = keys::canonical(&key);
            let at = |k: &str| self.binding_lines.get(&(Table::Prefix, keys::canonical(k)));
            let (line, shown) = at(&key).map_or((1, key.clone()), |w| (w.line, w.label.clone()));
            let first_line = at(&first).map_or(1, |w| w.line);
            self.error(
                line,
                &shown,
                format!(
                    "never runs: {first} is bound alone (line {first_line}), \
                     so it runs before a key can follow"
                ),
            );
            self.config.keys.prefix.remove(&key);
            self.config.keys.prefix_lines.remove(&canonical);
        }
    }

    /// Applies `agents.presets`; each preset merges over a same-named one
    /// from an earlier layer only as a whole.
    pub(crate) fn presets(&mut self, entry: &Entry, label: &str, source: Source) {
        let Kind::Map(entries) = &entry.value.kind else {
            if !entry.value.is_null() {
                self.error(
                    entry.value.line,
                    label,
                    format!("expected a mapping, not {}", entry.value.kind_name()),
                );
            }
            return;
        };
        for item in entries {
            let shown = format!("{label}.{}", item.key);
            if item.value.is_null() {
                continue;
            }
            let Kind::Map(fields) = &item.value.kind else {
                self.error(
                    item.value.line,
                    &shown,
                    format!("expected a mapping, not {}", item.value.kind_name()),
                );
                continue;
            };
            if !valid_name(&item.key) {
                self.error(
                    item.line,
                    &shown,
                    "a preset's name is letters, digits, - and _".to_owned(),
                );
                continue;
            }
            if let Some(preset) = self.preset(fields, &shown) {
                self.config.agents.presets.insert(item.key.clone(), preset);
                self.entries
                    .insert(format!("agents.presets.{}", item.key), source);
            }
        }
    }

    fn preset(&mut self, fields: &[Entry], label: &str) -> Option<AgentPreset> {
        let mut preset = AgentPreset::default();
        let mut ok = true;
        let mut harness_ok = true;
        for field in fields {
            let shown = format!("{label}.{}", field.key);
            let value = &field.value;
            if value.is_null() {
                continue;
            }
            let result = match field.key.as_str() {
                "harness" => scalar(value, "claude, agy, pi, codex or opencode").and_then(|text| {
                    text.trim()
                        .parse::<Harness>()
                        .map(|h| preset.harness = Some(h))
                        .map_err(|_| {
                            format!("expected claude, agy, pi, codex or opencode, not {text:?}")
                        })
                }),
                "model" => {
                    scalar(value, "a model").map(|t| preset.model = Some(t.trim().to_owned()))
                }
                "effort" => {
                    scalar(value, "an effort").map(|t| preset.effort = Some(t.trim().to_owned()))
                }
                _ => {
                    self.warning(field.line, &shown, "unknown key".to_owned());
                    continue;
                }
            };
            if let Err(message) = result {
                self.error(value.line, &shown, message);
                ok = false;
                harness_ok &= field.key != "harness";
            }
        }
        if !harness_ok {
            return None;
        }
        let harness = preset.harness.unwrap_or(Harness::Claude);
        if let Some(model) = &preset.model
            && let Err(message) = harness.check_model(model)
        {
            self.error(line_of(fields, "model"), &format!("{label}.model"), message);
            ok = false;
        }
        if let Some(effort) = &preset.effort
            && let Err(message) = harness.check_effort(effort)
        {
            self.error(
                line_of(fields, "effort"),
                &format!("{label}.effort"),
                message,
            );
            ok = false;
        }
        ok.then_some(preset)
    }

    /// Applies the lists of [`GITHUB_ACTIONS`] in force. An entry with an
    /// error is left out; the others stay.
    pub(crate) fn resolve_github_actions(&mut self) {
        let lists = std::mem::take(&mut self.github_actions);
        for (path, list) in GITHUB_ACTIONS.into_iter().zip(lists) {
            let Some((node, label, source)) = list else {
                continue;
            };
            let Kind::Seq(items) = &node.kind else {
                continue; // Only lists are kept.
            };
            let actions: Vec<_> = items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| self.github_action(item, &format!("{label}.{}", i + 1)))
                .collect();
            if path == "github.issue_actions" {
                self.config.github.issue_actions = actions;
            } else {
                self.config.github.pr_actions = actions;
            }
            self.entries.insert(path.to_owned(), source);
        }
    }

    fn github_action(&mut self, node: &Node, label: &str) -> Option<GithubAction> {
        let Kind::Map(fields) = &node.kind else {
            self.error(
                node.line,
                label,
                format!("expected a mapping, not {}", node.kind_name()),
            );
            return None;
        };
        let text = |node: &Node, expected: &str| {
            let text = scalar(node, expected)?;
            if text.trim().is_empty() {
                return Err(format!("expected {expected}, not an empty string"));
            }
            Ok(text)
        };
        let mut action = GithubAction {
            name: String::new(),
            prompt: String::new(),
            main: false,
            send: false,
            harness: None,
            model: None,
            effort: None,
        };
        let mut ok = true;
        for field in fields.iter().filter(|f| !f.value.is_null()) {
            let shown = format!("{label}.{}", field.key);
            let value = &field.value;
            let result = match field.key.as_str() {
                "name" => text(value, "a name").map(|t| action.name = t.trim().to_owned()),
                "prompt" => text(value, "a prompt").map(|t| action.prompt = t),
                "where" => text(value, "worktree or main").and_then(|t| {
                    action.main = match t.trim() {
                        "worktree" => false,
                        "main" => true,
                        _ => return Err(format!("expected worktree or main, not {t:?}")),
                    };
                    Ok(())
                }),
                "send" => boolean(value).map(|send| action.send = send),
                "agent" => text(value, "a preset of agents.presets").and_then(|t| {
                    let preset = (self.config.agents.presets.get(t.trim()))
                        .ok_or_else(|| format!("no preset {:?} in agents.presets", t.trim()))?;
                    action.harness = preset.harness;
                    action.model = preset.model.clone();
                    action.effort = preset.effort.clone();
                    Ok(())
                }),
                _ => {
                    self.warning(field.line, &shown, "unknown key".to_owned());
                    continue;
                }
            };
            if let Err(message) = result {
                self.error(value.line, &shown, message);
                ok = false;
            }
        }
        for key in ["name", "prompt"] {
            if !fields.iter().any(|f| f.key == key && !f.value.is_null()) {
                self.error(node.line, label, format!("an action needs a {key}"));
                ok = false;
            }
        }
        ok.then_some(action)
    }

    fn commands(&mut self, entries: &[Entry], label: &str, source: Source, scripts: bool) {
        for entry in entries {
            let shown = format!("{label}.{}", entry.key);
            if entry.value.is_null() {
                continue;
            }
            let Kind::Map(fields) = &entry.value.kind else {
                self.error(
                    entry.value.line,
                    &shown,
                    format!("expected a mapping, not {}", entry.value.kind_name()),
                );
                continue;
            };
            if !valid_name(&entry.key) {
                self.error(
                    entry.line,
                    &shown,
                    format!(
                        "a {}'s name is letters, digits, - and _",
                        if scripts { "script" } else { "popup" }
                    ),
                );
                continue;
            }
            if scripts {
                let mut title = entry.key.clone();
                let mut command = None;
                for field in fields.iter().filter(|f| !f.value.is_null()) {
                    let key = format!("{shown}.{}", field.key);
                    let result = match field.key.as_str() {
                        "command" => crate::command(&field.value).map(|c| command = Some(c)),
                        "title" => scalar(&field.value, "a title").map(|s| {
                            if !s.trim().is_empty() {
                                title = s.trim().into();
                            }
                        }),
                        _ => {
                            self.warning(field.line, &key, "unknown key".into());
                            continue;
                        }
                    };
                    if let Err(message) = result {
                        self.error(field.line, &key, message);
                    }
                }
                if let Some(command) = command {
                    self.config
                        .scripts
                        .insert(entry.key.clone(), crate::Script { title, command });
                    self.entries
                        .insert(format!("scripts.{}", entry.key), source);
                } else if !fields
                    .iter()
                    .any(|f| f.key == "command" && !f.value.is_null())
                {
                    self.error(entry.line, &shown, "a script needs a command".into());
                }
            } else if let Some(popup) = self.popup(fields, &shown, entry.line) {
                self.config.popups.insert(entry.key.clone(), popup);
                self.entries.insert(format!("popups.{}", entry.key), source);
            }
        }
    }

    fn popup(&mut self, fields: &[Entry], label: &str, line: u32) -> Option<Popup> {
        let mut command = None;
        let mut popup = Popup {
            command: String::new(),
            dir: Dir::Pane,
            size: SizeSpec::default(),
            paste: Paste::Paste,
            title: None,
        };
        for field in fields {
            let shown = format!("{label}.{}", field.key);
            let value = &field.value;
            if value.is_null() {
                continue;
            }
            let result: Result<(), String> = match field.key.as_str() {
                "command" => crate::command(value).map(|c| command = Some(c)),
                "dir" => scalar(value, "a directory").and_then(|text| {
                    popup.dir = match text.trim() {
                        "pane" => Dir::Pane,
                        "worktree" => Dir::Worktree,
                        "project" => Dir::Project,
                        "" => return Err("expected a directory, not an empty string".to_owned()),
                        path => Dir::Path(path.to_owned()),
                    };
                    Ok(())
                }),
                "size" => size(value, true).map(|s| popup.size = s),
                "title" => scalar(value, "a title").map(|text| {
                    let text = text.trim();
                    popup.title = (!text.is_empty()).then(|| text.to_owned());
                }),
                "paste" => scalar(value, "paste or typed").and_then(|text| {
                    popup.paste = match text.trim() {
                        "paste" => Paste::Paste,
                        "typed" => Paste::Typed,
                        _ => return Err(format!("expected paste or typed, not {text:?}")),
                    };
                    Ok(())
                }),
                _ => {
                    self.warning(field.line, &shown, "unknown key".to_owned());
                    continue;
                }
            };
            if let Err(message) = result {
                self.error(value.line, &shown, message);
            }
        }
        match command {
            Some(command) => {
                popup.command = command;
                Some(popup)
            }
            None => {
                // A command that doesn't read has its own error.
                if !fields
                    .iter()
                    .any(|f| f.key == "command" && !f.value.is_null())
                {
                    self.error(line, label, "a popup needs a command".to_owned());
                }
                None
            }
        }
    }

    fn popup_sizes(&mut self, entries: &[Entry], label: &str, source: Source) {
        for entry in entries {
            let shown = format!("{label}.{}", entry.key);
            if entry.value.is_null() {
                continue;
            }
            if !valid_name(&entry.key) {
                self.error(
                    entry.line,
                    &shown,
                    "a size's name is letters, digits, - and _".to_owned(),
                );
                continue;
            }
            match size(&entry.value, false) {
                Ok(SizeSpec::Dims(dims)) => {
                    self.config.popup_sizes.insert(entry.key.clone(), dims);
                    self.entries
                        .insert(format!("popup_sizes.{}", entry.key), source);
                }
                Ok(SizeSpec::Preset(_)) => {}
                Err(message) => self.error(entry.value.line, &shown, message),
            }
        }
    }
}

fn line_of(fields: &[Entry], key: &str) -> u32 {
    fields
        .iter()
        .rfind(|f| f.key == key)
        .map_or(0, |f| f.value.line)
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `60%`, `{ width: 120, height: 30% }`, or, if `named`, a preset's name.
pub(crate) fn size(node: &Node, named: bool) -> Result<SizeSpec, String> {
    let expected = "expected a size like 60%, { width: 120, height: 30 } or a preset's name";
    match &node.kind {
        Kind::Scalar { text, .. } => {
            let text = text.trim();
            if named && valid_name(text) && !text.starts_with(|c: char| c.is_ascii_digit()) {
                return Ok(SizeSpec::Preset(text.to_owned()));
            }
            let dim = dim(text)?;
            Ok(SizeSpec::Dims(Dims {
                width: dim,
                height: dim,
            }))
        }
        Kind::Map(entries) => {
            let mut width = None;
            let mut height = None;
            for entry in entries {
                let text = scalar(&entry.value, "a size")?;
                match entry.key.as_str() {
                    "width" => width = Some(dim(text.trim())?),
                    "height" => height = Some(dim(text.trim())?),
                    other => return Err(format!("unknown key {other:?} in a size")),
                }
            }
            match (width, height) {
                (Some(width), Some(height)) => Ok(SizeSpec::Dims(Dims { width, height })),
                _ => Err("a size needs both width and height".to_owned()),
            }
        }
        Kind::Seq(_) => Err(format!("{expected}, not a list")),
    }
}

fn dim(text: &str) -> Result<Dim, String> {
    let bad = || format!("expected a size like 60% or 120 cells, not {text:?}");
    match text.strip_suffix('%') {
        Some(percent) => percent
            .parse::<u8>()
            .ok()
            .filter(|p| (1..=100).contains(p))
            .map(Dim::Percent)
            .ok_or_else(bad),
        None => text
            .parse::<u16>()
            .ok()
            .filter(|n| (1..=1000).contains(n))
            .map(Dim::Cells)
            .ok_or_else(bad),
    }
}
