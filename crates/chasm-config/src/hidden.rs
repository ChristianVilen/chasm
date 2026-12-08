//! `history.hidden_sources`: logs and run directories that name harness
//! sessions other tools started, which History and search leave out.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use chasm_model::Harness;

use crate::yaml::{Kind, Node};
use crate::{expand_home, scalar};

/// One source of sessions to hide: a JSON Lines file (`path`), each line
/// an object naming one session by its harness and the harness's own
/// session ID, or a directory (`dir`) of `*.json` files, each one such
/// object, as a tool keeps for the runs still going. Lines and files that
/// aren't such an object, or whose harness chasm doesn't know, are skipped.
/// A file or directory that doesn't exist hides nothing, and what a
/// source named stays hidden after its line or file is gone.
///
/// ```yaml
/// history:
///   hidden_sources:
///     - path: ~/.local/state/my-tool/runs.jsonl
///       id_field: session_id
///       harness: claude
///     - dir: ~/.local/state/my-tool/running
///       id_field: session_id
///       harness: claude
///     - path: ~/.local/state/other-tool/calls.jsonl
///       id_field: thread_id
///       harness_field: backend
///       harness_values: { codex_cli: codex, claude_cli: claude }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HiddenSource {
    /// `path` or `dir`: the log or directory, an absolute path or one
    /// under `~/`.
    pub path: PathBuf,
    /// Whether `path` is a directory of JSON files (`dir`) rather than a
    /// JSON Lines log (`path`).
    pub dir: bool,
    /// `id_field`: the top-level string field holding the session ID.
    pub id_field: String,
    pub harness: HarnessOf,
}

/// Which harness a line's session is of.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HarnessOf {
    /// `harness`: every line's: `claude`, `codex`, `agy` or `pi`.
    Fixed(Harness),
    /// `harness_field`: the top-level string field naming it, and
    /// `harness_values`, what each of that field's values stands for. Without
    /// `harness_values` the field holds chasm's own names.
    Field {
        field: String,
        values: BTreeMap<String, Harness>,
    },
}

impl HiddenSource {
    /// consult-llm's, in `$XDG_STATE_HOME/consult-llm/sessions`
    /// (`~/.local/state` when that variable isn't an absolute path): its
    /// call log `history.jsonl`, a line per finished call, and `active/`,
    /// a file per call still running. Each's `thread_id` is the session ID
    /// of the harness its `backend` ran.
    pub fn consult_llm(var: impl Fn(&str) -> Option<OsString>, home: &Path) -> [Self; 2] {
        let sessions = var("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(".local/state"))
            .join("consult-llm/sessions");
        let values = [
            ("claude_cli", Harness::Claude),
            ("codex_cli", Harness::Codex),
            ("agy", Harness::Agy),
            ("pi_cli", Harness::Pi),
        ];
        let source = |path: PathBuf, dir| Self {
            path,
            dir,
            id_field: "thread_id".to_owned(),
            harness: HarnessOf::Field {
                field: "backend".to_owned(),
                values: values.map(|(k, h)| (k.to_owned(), h)).into(),
            },
        };
        [
            source(sessions.join("history.jsonl"), false),
            source(sessions.join("active"), true),
        ]
    }

    /// The session a line of the log, or a file of the directory, names, if it names one.
    pub fn session_of(&self, line: &serde_json::Value) -> Option<(Harness, String)> {
        let text = |field: &str| line.get(field).and_then(|v| v.as_str());
        let harness = match &self.harness {
            HarnessOf::Fixed(h) => *h,
            HarnessOf::Field { field, values } => {
                let value = text(field)?;
                match values.is_empty() {
                    true => Harness::parse(value)?,
                    false => *values.get(value)?,
                }
            }
        };
        let id = text(&self.id_field).filter(|id| !id.is_empty())?;
        Some((harness, id.to_owned()))
    }

    /// How the file would spell it, on one line.
    pub fn render(&self) -> String {
        let mut out = format!(
            "{{{}: {}, id_field: {}",
            if self.dir { "dir" } else { "path" },
            self.path.display(),
            self.id_field
        );
        match &self.harness {
            HarnessOf::Fixed(h) => out.push_str(&format!(", harness: {}", h.as_str())),
            HarnessOf::Field { field, values } => {
                out.push_str(&format!(", harness_field: {field}"));
                if !values.is_empty() {
                    let values: Vec<_> = values
                        .iter()
                        .map(|(k, h)| format!("{k}: {}", h.as_str()))
                        .collect();
                    out.push_str(&format!(", harness_values: {{{}}}", values.join(", ")));
                }
            }
        }
        out.push('}');
        out
    }
}

fn harness(node: &Node) -> Result<Harness, String> {
    let text = scalar(node, "a harness")?;
    Harness::parse(text.trim()).ok_or_else(|| {
        let names: Vec<_> = Harness::ALL.iter().map(|h| h.as_str()).collect();
        format!("expected one of {}, not {text:?}", names.join(", "))
    })
}

fn field(node: &Node, what: &str) -> Result<String, String> {
    let text = scalar(node, what)?;
    match text.trim().is_empty() {
        true => Err(format!("expected {what}, not an empty string")),
        false => Ok(text.trim().to_owned()),
    }
}

/// A list of [`HiddenSource`]s.
pub(crate) fn hidden_sources(node: &Node, home: &Path) -> Result<Vec<HiddenSource>, String> {
    let Kind::Seq(items) = &node.kind else {
        return Err(format!("expected a list of logs, not {}", node.kind_name()));
    };
    items
        .iter()
        .enumerate()
        .map(|(at, item)| source(item, home).map_err(|e| format!("entry {}: {e}", at + 1)))
        .collect()
}

fn source(node: &Node, home: &Path) -> Result<HiddenSource, String> {
    let Kind::Map(entries) = &node.kind else {
        return Err(format!(
            "expected a mapping with path or dir and id_field, not {}",
            node.kind_name()
        ));
    };
    let (mut path, mut id_field, mut fixed, mut by_field, mut values) =
        (None::<(PathBuf, bool)>, None, None, None, None);
    for e in entries {
        let v = &e.value;
        match e.key.as_str() {
            key @ ("path" | "dir") => {
                if path.is_some() {
                    return Err("expected one path or dir".to_owned());
                }
                let text = field(v, "a path")?;
                let p = expand_home(&text, home);
                if !p.is_absolute() {
                    return Err(format!("expected an absolute path, not {text:?}"));
                }
                path = Some((p, key == "dir"));
            }
            "id_field" => id_field = Some(field(v, "a field name")?),
            "harness" => fixed = Some(harness(v)?),
            "harness_field" => by_field = Some(field(v, "a field name")?),
            "harness_values" => {
                let Kind::Map(map) = &v.kind else {
                    return Err(format!(
                        "harness_values: expected a mapping, not {}",
                        v.kind_name()
                    ));
                };
                let map = map
                    .iter()
                    .map(|e| Ok((e.key.clone(), harness(&e.value)?)))
                    .collect::<Result<BTreeMap<_, _>, String>>()?;
                if map.is_empty() {
                    return Err("harness_values: expected at least one value".to_owned());
                }
                values = Some(map);
            }
            other => return Err(format!("unknown key {other:?}")),
        }
    }
    let (path, dir) = path.ok_or("path or dir is missing")?;
    let id_field = id_field.ok_or("id_field is missing")?;
    let harness = match (fixed, by_field, values) {
        (Some(h), None, None) => HarnessOf::Fixed(h),
        (None, Some(field), values) => HarnessOf::Field {
            field,
            values: values.unwrap_or_default(),
        },
        (None, None, _) => return Err("expected harness or harness_field".to_owned()),
        (Some(_), _, _) => {
            return Err("harness can't be set with harness_field or harness_values".to_owned());
        }
    };
    Ok(HiddenSource {
        path,
        dir,
        id_field,
        harness,
    })
}
