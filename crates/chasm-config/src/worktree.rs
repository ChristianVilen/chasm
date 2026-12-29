//! Shared worktree settings and strict, project-only YAML validation.
use super::{Kind, Node, yaml};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Defaults {
    pub main_branch: Option<String>,
    pub base_branch: Option<String>,
    pub rebase: Option<bool>,
    pub batch_merge: Option<bool>,
    pub copy: Vec<String>,
    pub symlink: Vec<String>,
    pub post_create: Vec<String>,
    pub pre_merge: Vec<String>,
    pub pre_remove: Vec<String>,
    pub panes: Vec<Pane>,
    pub directory: Option<String>,
    pub basename: bool,
    pub prefix: String,
    pub hook_shell: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaneKind {
    Agent,
    Terminal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    Right,
    Down,
}

/// What a pane's terminal runs after the pane's command: the user's login
/// shell in its place. `"$SHELL"` reads the same in POSIX shells and fish.
pub const THEN_SHELL: &str = "\nexec \"$SHELL\" -l";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pane {
    pub kind: PaneKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focus: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zoom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Split>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<usize>,
}

/// What a project's simulators may go without, by the names `devices.keep`
/// takes.
pub const DEVICE_FEATURES: &[&str] = &[
    "app-clips",
    "healthkit",
    "homekit",
    "icloud",
    "push",
    "screen-time",
    "siri",
    "spotlight",
    "storekit",
    "universal-links",
    "wallet",
    "watch",
    "widgets",
];

/// `devices`: how a project's worktrees' simulators are set up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Devices {
    /// `devices.slim`: whether they run without the system services few
    /// apps need. Default `true`.
    pub slim: bool,
    /// `devices.keep`: which of [`DEVICE_FEATURES`] work all the same.
    pub keep: BTreeSet<String>,
    /// `devices.probe`: whether the project's own debug builds are launched
    /// with the library that tells which code made what is on the screen.
    /// Default `true`.
    pub probe: bool,
    /// `devices.exact_lines`: whether `chasm device build` compiles the app
    /// so that each SwiftUI view leads to the line that wrote it. Default
    /// `false`.
    pub exact_lines: bool,
}

impl Default for Devices {
    fn default() -> Self {
        Self {
            slim: true,
            keep: BTreeSet::new(),
            probe: true,
            exact_lines: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct Project {
    pub defaults: Defaults,
    pub notify_success: bool,
    pub devices: Devices,
    pub keys: BTreeSet<String>,
}

fn string(n: &Node) -> Result<String, String> {
    match &n.kind {
        Kind::Scalar { text, plain }
            if !n.is_null()
                && !(*plain
                    && (matches!(text.as_str(), "true" | "false")
                        || text.parse::<f64>().is_ok_and(f64::is_finite))) =>
        {
            Ok(text.clone())
        }
        _ => Err("expected a string, quote literal numbers or booleans".into()),
    }
}
fn nonempty(n: &Node) -> Result<String, String> {
    let text = string(n)?;
    if text.trim().is_empty() || text.contains('\0') {
        return Err("expected a nonempty string without NUL".into());
    }
    Ok(text)
}
fn flag(n: &Node) -> Result<bool, String> {
    if let Kind::Scalar { text, plain: true } = &n.kind
        && let Ok(v) = text.parse()
    {
        return Ok(v);
    }
    Err("expected true or false without quotes".into())
}
fn integer(n: &Node) -> Result<usize, String> {
    if let Kind::Scalar { text, plain: true } = &n.kind
        && let Ok(v) = text.parse()
    {
        return Ok(v);
    }
    Err("expected a nonnegative integer".into())
}
fn sequence(n: &Node) -> Result<&[Node], String> {
    if let Kind::Seq(nodes) = &n.kind {
        Ok(nodes)
    } else {
        Err("expected a list, use [] to clear it".into())
    }
}
fn strings(n: &Node) -> Result<Vec<String>, String> {
    sequence(n)?.iter().map(nonempty).collect()
}
fn pane(n: &Node, i: usize) -> Result<Pane, String> {
    let Kind::Map(fields) = &n.kind else {
        return Err("expected a pane mapping".into());
    };
    let mut names = BTreeSet::new();
    let mut p = Pane {
        kind: PaneKind::Terminal,
        name: None,
        command: None,
        focus: false,
        zoom: false,
        split: None,
        percent: None,
        target: None,
    };
    let mut kind = false;
    for field in fields {
        let k = field.key.as_str();
        if !names.insert(k) {
            return Err(format!("duplicate {k}, keep one value"));
        }
        let v = &field.value;
        if ![
            "kind", "name", "command", "focus", "zoom", "split", "percent", "target",
        ]
        .contains(&k)
        {
            return Err(format!(
                "unknown key {k}, use kind, name, command, focus, zoom, split, percent or target"
            ));
        }
        if v.is_null() {
            continue;
        };
        match k {
            "kind" => {
                kind = true;
                p.kind = match string(v)?.as_str() {
                    "agent" => PaneKind::Agent,
                    "terminal" => PaneKind::Terminal,
                    _ => return Err("kind must be agent or terminal".into()),
                }
            }
            "name" => p.name = Some(nonempty(v)?),
            "command" => p.command = Some(nonempty(v)?),
            "focus" => p.focus = flag(v)?,
            "zoom" => p.zoom = flag(v)?,
            "split" | "target" | "percent" if i == 0 => {
                return Err(format!("only subsequent panes can set {k}"));
            }
            "split" => {
                p.split = Some(match string(v)?.as_str() {
                    "right" => Split::Right,
                    "down" => Split::Down,
                    _ => return Err("split must be right or down".into()),
                })
            }
            "percent" => {
                let value = integer(v)?;
                if !(1..=99).contains(&value) {
                    return Err("percent must be 1–99".into());
                }
                p.percent = Some(value as u8)
            }
            "target" => {
                let target = integer(v)?;
                if target >= i {
                    return Err("target must index an earlier pane from zero".into());
                }
                p.target = Some(target)
            }
            _ => unreachable!(),
        }
    }
    if !kind {
        return Err("set kind to agent or terminal".into());
    }
    if p.kind == PaneKind::Agent && p.command.is_some() {
        return Err("only a terminal accepts command".into());
    }
    Ok(p)
}

fn panes(n: &Node) -> Result<Vec<Pane>, String> {
    let mut out: Vec<Pane> = Vec::new();
    for (i, node) in sequence(n)?.iter().enumerate() {
        let p = pane(node, i).map_err(|e| format!("[{i}] line {}: {e}", node.line))?;
        if out.iter().any(|a| {
            a.kind == PaneKind::Agent && p.kind == PaneKind::Agent
                || a.focus && p.focus
                || a.zoom && p.zoom
        }) {
            return Err(format!(
                "[{i}] use at most one agent, one focus and one zoom"
            ));
        }
        out.push(p);
    }
    Ok(out)
}

fn patterns(n: &Node) -> Result<Vec<String>, String> {
    let patterns = strings(n)?;
    for pattern in &patterns {
        use std::path::{Component, Path};
        if Path::new(pattern).components().any(|c| {
            matches!(
                c,
                Component::Prefix(_) | Component::RootDir | Component::ParentDir
            )
        }) {
            return Err(format!(
                "use a relative pattern inside the config directory, got {pattern:?}"
            ));
        }
        glob::Pattern::new(pattern.trim_end_matches('/'))
            .map_err(|e| format!("fix glob {pattern:?}: {e}"))?;
    }
    Ok(patterns)
}

fn features(n: &Node) -> Result<BTreeSet<String>, String> {
    let names = strings(n)?;
    match names
        .iter()
        .find(|f| !DEVICE_FEATURES.contains(&f.as_str()))
    {
        Some(unknown) => Err(format!(
            "unknown feature {unknown}, use {}",
            DEVICE_FEATURES.join(", ")
        )),
        None => Ok(names.into_iter().collect()),
    }
}

pub(crate) fn set(d: &mut Defaults, path: &str, n: &Node) -> Result<(), String> {
    match path {
        "worktree.main_branch" => d.main_branch = Some(nonempty(n)?),
        "worktree.base_branch" => d.base_branch = Some(nonempty(n)?),
        "worktree.rebase" => d.rebase = Some(flag(n)?),
        "worktree.batch_merge" => d.batch_merge = Some(flag(n)?),
        "worktree.files.copy" => d.copy = patterns(n)?,
        "worktree.files.symlink" => d.symlink = patterns(n)?,
        "worktree.hooks.post_create" => d.post_create = strings(n)?,
        "worktree.hooks.pre_merge" => d.pre_merge = strings(n)?,
        "worktree.hooks.pre_remove" => d.pre_remove = strings(n)?,
        "worktree.panes" => d.panes = panes(n)?,
        "worktree.directory" => d.directory = Some(nonempty(n)?),
        "worktree.prefix" => d.prefix = string(n)?,
        "worktree.naming" => {
            d.basename = match string(n)?.as_str() {
                "basename" => true,
                "full" => false,
                _ => return Err("use full or basename".into()),
            }
        }
        "worktree.hook_shell" => {
            let shell = strings(n)?;
            if shell.is_empty() {
                return Err("provide a shell executable".into());
            }
            d.hook_shell = shell
        }
        _ => return Err("unknown setting".into()),
    }
    Ok(())
}

pub fn parse_project(text: &str, defaults: &Defaults) -> Result<Project, String> {
    let (root, more) = yaml::parse_project(text).map_err(|e| {
        format!(
            "{}: project: {} (check YAML syntax)",
            e.line.unwrap_or(1),
            e.message
        )
    })?;
    if more {
        return Err("1: project: use one YAML document".into());
    }
    let mut project = Project {
        defaults: defaults.clone(),
        ..Project::default()
    };
    if let Some(node) = root.filter(|n| !n.is_null()) {
        project.mapping("", &node)?
    }
    Ok(project)
}
/// The settings a project's file takes under `parent`, or at its top if that
/// is empty.
fn settings(parent: &str) -> &'static [&'static str] {
    match parent {
        "" => &["ci", "devices", "worktree"],
        "ci" => &["notify_success"],
        "devices" => &["slim", "keep", "probe", "exact_lines"],
        "worktree" => &[
            "main_branch",
            "base_branch",
            "rebase",
            "batch_merge",
            "files",
            "hooks",
            "panes",
        ],
        "worktree.files" => &["copy", "symlink"],
        "worktree.hooks" => &["post_create", "pre_merge", "pre_remove"],
        _ => &[],
    }
}

/// Whether `.chasm.yaml` has the setting or section `path`.
pub(crate) fn has(path: &str) -> bool {
    let (parent, key) = path.rsplit_once('.').unwrap_or(("", path));
    settings(parent).contains(&key)
}

impl Project {
    fn mapping(&mut self, parent: &str, node: &Node) -> Result<(), String> {
        let allowed = settings(parent);
        let Kind::Map(fields) = &node.kind else {
            return Err(format!(
                "{}: {}: expected a mapping with {}",
                node.line,
                if parent.is_empty() { "project" } else { parent },
                allowed.join(", ")
            ));
        };
        let mut seen = BTreeSet::new();
        for f in fields {
            let key = if parent.is_empty() {
                f.key.clone()
            } else {
                format!("{parent}.{}", f.key)
            };
            if !seen.insert(&f.key) {
                return Err(format!("{}: {key}: duplicate key, keep one value", f.line));
            }
            if !allowed.contains(&f.key.as_str()) {
                if crate::has(&key) {
                    return Err(format!(
                        "{}: {key}: not a project setting, set it in Chasm's config.yaml",
                        f.line
                    ));
                }
                return Err(format!(
                    "{}: {key}: unknown project setting, use {}",
                    f.line,
                    allowed.join(", ")
                ));
            }
            if f.value.is_null() {
                continue;
            }
            match key.as_str() {
                "worktree" | "ci" | "devices" | "worktree.files" | "worktree.hooks" => {
                    self.mapping(&key, &f.value)?
                }
                _ => {
                    match key.as_str() {
                        "ci.notify_success" => flag(&f.value).map(|v| self.notify_success = v),
                        "devices.slim" => flag(&f.value).map(|v| self.devices.slim = v),
                        "devices.keep" => features(&f.value).map(|v| self.devices.keep = v),
                        "devices.probe" => flag(&f.value).map(|v| self.devices.probe = v),
                        "devices.exact_lines" => {
                            flag(&f.value).map(|v| self.devices.exact_lines = v)
                        }
                        _ => set(&mut self.defaults, &key, &f.value),
                    }
                    .map_err(|e| format!("{}: {key}: {e}", f.value.line))?;
                    self.keys.insert(key);
                }
            }
        }
        Ok(())
    }
}
