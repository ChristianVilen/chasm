//! Reading `keys`, `popups` and `popup_sizes`: sections whose keys are the
//! user's own names, so they aren't in the table of fixed keys.

use crate::keys::{self, KeyBinding};
use crate::popups::{Dim, Dims, Dir, Paste, Popup, SizeSpec};
use crate::yaml::{Entry, Kind, Node};
use crate::{Diagnostic, Merge, Severity, Source, scalar};

pub(crate) const SECTIONS: [&str; 3] = ["keys", "popups", "popup_sizes"];

impl Merge<'_> {
    /// Applies a top-level `keys`, `popups` or `popup_sizes`.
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
            "keys" => self.keys(entries, label),
            "popups" => self.popups(entries, label),
            _ => self.popup_sizes(entries, label),
        }
    }

    fn error(&mut self, line: u32, key: &str, message: String) {
        self.diagnostics
            .push(Diagnostic::error(Some(line), Some(key.to_owned()), message));
    }

    pub(crate) fn warning(&mut self, line: u32, key: &str, message: String) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            line: Some(line),
            key: Some(key.to_owned()),
            message,
        });
    }

    fn keys(&mut self, entries: &[Entry], label: &str) {
        for entry in entries {
            let shown = format!("{label}.{}", entry.key);
            let value = &entry.value;
            match entry.key.as_str() {
                "prefix_key" if value.is_null() => {}
                "prefix_key" => {
                    let result = scalar(value, "a key")
                        .and_then(|text| keys::check_prefix_key(&text).map(|()| text));
                    match result {
                        Ok(text) => self.config.keys.prefix_key = text,
                        Err(message) => self.error(value.line, &shown, message),
                    }
                }
                "prefix" | "direct" => {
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
                    let direct = entry.key == "direct";
                    for key in bound {
                        self.bind(key, &shown, direct);
                    }
                }
                _ => self.warning(entry.line, &shown, "unknown key".to_owned()),
            }
        }
    }

    fn bind(&mut self, entry: &Entry, label: &str, direct: bool) {
        let shown = format!("{label}.{}", entry.key);
        if entry.value.is_null() {
            return;
        }
        let parsed = keys::parse_key(&entry.key)
            .and_then(|_| scalar(&entry.value, "a command"))
            .and_then(|text| keys::parse_binding(&text));
        let binding = match parsed {
            Ok(binding) => binding,
            Err(message) => return self.error(entry.value.line, &shown, message),
        };
        let canonical = keys::canonical(&entry.key);
        if direct && binding != KeyBinding::None {
            if keys::PANE_KEYS.contains(&canonical.as_str()) {
                self.warning(
                    entry.line,
                    &shown,
                    "hides the key a terminal or the composer uses itself".to_owned(),
                );
            } else if let Some((_, name)) = keys::DEFAULT_DIRECT
                .iter()
                .find(|(k, _)| keys::canonical(k) == canonical)
            {
                self.warning(
                    entry.line,
                    &shown,
                    format!("replaces the built-in binding to {name}"),
                );
            }
        }
        let map = if direct {
            &mut self.config.keys.direct
        } else {
            &mut self.config.keys.prefix
        };
        // A key written two ways is one key: the later entry replaces it.
        map.retain(|k, _| keys::canonical(k) != canonical);
        map.insert(entry.key.clone(), binding);
        self.binding_lines
            .insert((direct, canonical), (entry.value.line, shown));
    }

    /// Drops the bindings that name a popup that isn't there.
    pub(crate) fn check_bindings(&mut self) {
        for direct in [false, true] {
            let map = if direct {
                &self.config.keys.direct
            } else {
                &self.config.keys.prefix
            };
            let missing: Vec<(String, String)> = map
                .iter()
                .filter_map(|(key, binding)| match binding {
                    KeyBinding::Popup { name, .. } if !self.config.popups.contains_key(name) => {
                        Some((key.clone(), name.clone()))
                    }
                    _ => None,
                })
                .collect();
            for (key, name) in missing {
                let (line, shown) = self
                    .binding_lines
                    .get(&(direct, keys::canonical(&key)))
                    .cloned()
                    .unwrap_or((1, key.clone()));
                self.error(line, &shown, format!("no popup named {name:?}"));
                let map = if direct {
                    &mut self.config.keys.direct
                } else {
                    &mut self.config.keys.prefix
                };
                map.remove(&key);
            }
        }
    }

    fn popups(&mut self, entries: &[Entry], label: &str) {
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
                    "a popup's name is letters, digits, - and _".to_owned(),
                );
                continue;
            }
            if let Some(popup) = self.popup(fields, &shown, entry.line) {
                self.config.popups.insert(entry.key.clone(), popup);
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
                if !fields.iter().any(|f| f.key == "command") {
                    self.error(line, label, "a popup needs a command".to_owned());
                }
                None
            }
        }
    }

    fn popup_sizes(&mut self, entries: &[Entry], label: &str) {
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
                }
                Ok(SizeSpec::Preset(_)) => {}
                Err(message) => self.error(entry.value.line, &shown, message),
            }
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `60%`, `{ width: 120, height: 30% }`, or, if `named`, a preset's name.
fn size(node: &Node, named: bool) -> Result<SizeSpec, String> {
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
