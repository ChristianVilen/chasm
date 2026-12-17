//! Workmux source data for explicit conversion.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The project config's file names, in the order they are looked for.
const PROJECT_FILES: [&str; 2] = [".workmux.yaml", ".workmux.yml"];
const GLOBAL_PLACEHOLDER: &str = "<global>";
const CLEANUP_NODE_MODULES_PLACEHOLDER: &str = "<cleanup-node-modules>";
/// One config file as written. Every field is optional so an absent key
/// and an empty one stay apart through the merge.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawConfig {
    pub main_branch: Option<String>,
    pub base_branch: Option<String>,
    pub worktree_dir: Option<String>,
    pub worktree_naming: Option<Naming>,
    pub worktree_prefix: Option<String>,
    pub hook_shell: Option<Vec<String>>,
    pub post_create: Option<Vec<String>>,
    pub pre_merge: Option<Vec<String>>,
    pub pre_remove: Option<Vec<String>>,
    #[serde(default)]
    pub files: RawFiles,
    pub panes: Option<Vec<Pane>>,
    pub agent: Option<String>,
    pub merge_strategy: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawFiles {
    pub copy: Option<Vec<String>>,
    pub symlink: Option<Vec<String>>,
}

/// How a worktree's handle is derived from its branch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Naming {
    /// The whole branch name.
    #[default]
    Full,
    /// The part after the last `/`.
    Basename,
}

/// A pane of workmux's window layout, as written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pane {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What it runs; `<agent>` names the configured agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focus: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Split>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percentage: Option<u8>,
    /// The earlier pane it splits, by index; the one before it otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zoom: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    Horizontal,
    Vertical,
    Stacked,
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

pub fn parse(text: &str) -> Result<RawConfig, ConfigError> {
    // An empty or all-comment file is an empty config.
    if serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text)
        .map_err(|e| ConfigError(e.to_string()))?
        .is_null()
    {
        return Ok(RawConfig::default());
    }
    let raw: RawConfig = serde_yaml_ng::from_str(text).map_err(|e| ConfigError(e.to_string()))?;
    if let Some(panes) = &raw.panes {
        validate_panes(panes)?;
    }
    if let Some(shell) = &raw.hook_shell
        && shell.first().is_none_or(|s| s.trim().is_empty())
    {
        return Err(ConfigError(
            "'hook_shell' must start with an executable".into(),
        ));
    }
    Ok(raw)
}

fn env_var<'a>(env: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsString> {
    env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v)
}

/// The active global configuration file, in lookup precedence order.
pub fn global_path(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    let in_dir = |dir: PathBuf| {
        ["config.yaml", "config.yml"]
            .iter()
            .map(|name| dir.join("workmux").join(name))
            .find(|p| p.is_file())
    };
    let xdg = env_var(env, "XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    if let Some(found) = xdg.and_then(in_dir) {
        return Some(found);
    }
    env_var(env, "HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .and_then(|home| in_dir(home.join(".config")))
}

/// The active project file directly in this directory.
pub fn project_path(dir: &Path) -> Option<PathBuf> {
    PROJECT_FILES
        .iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file())
}

/// The nearest project config from `start` up to `root`, and its
/// directory relative to `root`.
pub fn find_project(start: &Path, root: &Path) -> Option<(PathBuf, PathBuf)> {
    let rel = start.strip_prefix(root).ok()?;
    let mut dir = start.to_path_buf();
    let mut rel = rel.to_path_buf();
    loop {
        if let Some(file) = project_path(&dir) {
            return Some((file, rel));
        }
        if dir == root || !dir.pop() {
            return None;
        }
        rel.pop();
    }
}

fn validate_panes(panes: &[Pane]) -> Result<(), ConfigError> {
    let err = |i: usize, what: &str| Err(ConfigError(format!("pane {i}: {what}")));
    let mut zoomed = 0;
    for (i, pane) in panes.iter().enumerate() {
        if i == 0 && (pane.split.is_some() || pane.size.is_some() || pane.percentage.is_some()) {
            return err(i, "the first pane can't have split, size or percentage");
        }
        if i > 0 && pane.split.is_none() {
            return err(i, "every pane after the first needs a split");
        }
        if pane.size.is_some() && pane.percentage.is_some() {
            return err(i, "size and percentage can't both be set");
        }
        if pane.percentage.is_some_and(|p| !(1..=100).contains(&p)) {
            return err(i, "percentage must be 1 to 100");
        }
        if pane.split == Some(Split::Stacked) && (pane.size.is_some() || pane.percentage.is_some())
        {
            return err(i, "a stacked pane has no size");
        }
        if pane.target.is_some_and(|t| t >= i) {
            return err(i, "target must be an earlier pane");
        }
        zoomed += usize::from(pane.zoom);
    }
    if zoomed > 1 {
        return Err(ConfigError("at most one pane can be zoomed".into()));
    }
    Ok(())
}

#[derive(Default, Debug)]
pub struct Conversion {
    pub suggested_defaults: String,
    pub project: String,
    pub personal: String,
    pub unresolved: Vec<String>,
}

fn rewrite(command: &str, issues: &mut Vec<String>) -> String {
    let legacy = |text: &str| text.contains("WM_") || text.contains("WORKMUX_");
    if !legacy(command) {
        return command.to_owned();
    }
    if command.contains("<<") || command.contains('`') {
        issues.push("check shell quoting and heredocs manually".into());
        return command.to_owned();
    }
    let mut out = String::new();
    let mut chars = command.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '\'' | '"' if quote.is_none() => quote = Some(c),
            _ if quote == Some(c) => quote = None,
            _ if quote == Some('\'') => (),
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push(next)
                }
            }
            '$' => {
                let braced = chars.next_if_eq(&'{').is_some();
                if braced {
                    out.push('{')
                }
                let mut name = String::new();
                while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    name.push(c)
                }
                if braced && chars.peek() != Some(&'}') {
                    out.push_str(&name);
                    continue;
                }
                out.push_str(match name.as_str() {
                    "WORKMUX_HANDLE" | "WM_HANDLE" => "CHASM_HANDLE",
                    "WM_WORKTREE_PATH" => "CHASM_WORKTREE",
                    "WM_PROJECT_ROOT" => "CHASM_PROJECT_ROOT",
                    "WM_CONFIG_DIR" => "CHASM_CONFIG_DIR",
                    "WM_BRANCH" => "CHASM_BRANCH",
                    "WM_TARGET_BRANCH" => "CHASM_TARGET_BRANCH",
                    _ => &name,
                })
            }
            _ => (),
        }
    }
    if legacy(&out) || quote.is_some() || command.contains("$(") {
        issues.push("ambiguous shell expansion, check Workmux variables".into())
    }
    out
}
/// Whether `command` starts the agent: `<agent>`, `claude` or `agent`'s
/// program, as its first word.
fn runs_agent(command: &str, agent: Option<&str>) -> bool {
    let first = command.split_whitespace().next().unwrap_or_default();
    first == "<agent>"
        || first == "claude"
        || agent
            .and_then(|a| a.split_whitespace().next())
            .is_some_and(|a| first == a)
}

pub(crate) fn translate_panes(
    panes: &[Pane],
    agent: Option<&str>,
    issues: &mut Vec<String>,
) -> Vec<chasm_config::worktree::Pane> {
    use chasm_config::worktree as native;
    let mut seen = false;
    panes
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if p.size.is_some() || p.split == Some(Split::Stacked) || p.percentage == Some(100) {
                issues.push(format!("panes[{i}]: unsupported geometry"));
            }
            let cmd = p.command.as_deref().map(str::trim).unwrap_or_default();
            let (kind, command) = if runs_agent(cmd, agent) {
                if seen {
                    issues.push(format!("panes[{i}]: choose one agent"));
                    (native::PaneKind::Terminal, None)
                } else {
                    seen = true;
                    (native::PaneKind::Agent, None)
                }
            } else {
                (
                    native::PaneKind::Terminal,
                    (!cmd.is_empty()).then(|| rewrite(cmd, issues)),
                )
            };
            native::Pane {
                kind,
                command,
                name: p.name.clone(),
                focus: p.focus,
                zoom: p.zoom,
                split: p.split.map(|s| {
                    if s == Split::Horizontal {
                        native::Split::Right
                    } else {
                        native::Split::Down
                    }
                }),
                percent: p.percentage,
                target: p.target,
            }
        })
        .collect()
}

/// Translate only the given file. A global agent name can identify a pane,
/// but no command or value from another file is copied into this project.
pub fn convert(text: &str, agent: Option<&str>) -> Result<Conversion, String> {
    use serde_json::{Value, json};
    let raw = parse(text).map_err(|e| e.to_string())?;
    let mut out = Conversion::default();
    let mut project = json!({});
    let mut personal = json!({});
    let source: Value = serde_yaml_ng::from_str(text).map_err(|e| e.to_string())?;
    let mut unsupported = |path: &str, obj: &Value, known: &[&str]| {
        if let Some(fields) = obj.as_object() {
            for field in fields.keys().filter(|k| !known.contains(&k.as_str())) {
                out.unresolved
                    .push(format!("unsupported setting {path}.{field}"));
            }
        }
    };
    unsupported("files", &source["files"], &["copy", "symlink"]);
    if let Some(panes) = source["panes"].as_array() {
        for (i, pane) in panes.iter().enumerate() {
            unsupported(
                &format!("panes[{i}]"),
                pane,
                &[
                    "command",
                    "name",
                    "split",
                    "size",
                    "percentage",
                    "focus",
                    "target",
                    "zoom",
                ],
            );
        }
    }
    if let Some(fields) = source.as_object() {
        for key in fields.keys() {
            if !matches!(
                key.as_str(),
                "main_branch"
                    | "base_branch"
                    | "worktree_dir"
                    | "worktree_prefix"
                    | "worktree_naming"
                    | "hook_shell"
                    | "merge_strategy"
                    | "files"
                    | "agent"
                    | "panes"
                    | "post_create"
                    | "pre_merge"
                    | "pre_remove"
            ) {
                out.unresolved.push(format!("unsupported setting {key}"))
            }
        }
    }
    for (key, value) in [
        ("main_branch", raw.main_branch),
        ("base_branch", raw.base_branch),
    ] {
        if let Some(v) = value {
            project[key] = json!(v)
        }
    }
    for (from, to) in [
        ("worktree_dir", "directory"),
        ("worktree_naming", "naming"),
        ("worktree_prefix", "prefix"),
        ("hook_shell", "hook_shell"),
    ] {
        if !source[from].is_null() {
            personal[to] = source[from].clone()
        }
    }
    if raw
        .hook_shell
        .as_ref()
        .is_some_and(|s| s != &["bash", "-c"])
    {
        out.unresolved
            .push("custom hook_shell dependency, configure your personal shell first".into())
    }
    match raw.merge_strategy.as_deref() {
        Some("rebase") => project["rebase"] = json!(true),
        Some(other) => out.unresolved.push(format!(
            "merge_strategy {other}: choose rebase behavior manually"
        )),
        None => (),
    }
    for (key, values) in [
        ("copy", raw.files.copy),
        ("symlink", raw.files.symlink),
        ("post_create", raw.post_create),
        ("pre_merge", raw.pre_merge),
        ("pre_remove", raw.pre_remove),
    ] {
        if let Some(mut list) = values {
            let file = matches!(key, "copy" | "symlink");
            for s in &mut list {
                if matches!(
                    s.trim(),
                    GLOBAL_PLACEHOLDER | CLEANUP_NODE_MODULES_PLACEHOLDER
                ) {
                    out.unresolved.push(format!("{key}: resolve {s} manually"))
                }
                if !file {
                    *s = rewrite(s, &mut out.unresolved)
                }
            }
            project[if file { "files" } else { "hooks" }][key] = json!(list);
        }
    }
    if let Some(panes) = raw.panes {
        project["panes"] = json!(translate_panes(
            &panes,
            raw.agent.as_deref().or(agent),
            &mut out.unresolved
        ));
    }
    let yaml = |tree: Value| {
        serde_yaml_ng::to_string(&json!({"worktree":tree})).map_err(|e| e.to_string())
    };
    let mut defaults = project.clone();
    defaults
        .as_object_mut()
        .unwrap()
        .extend(personal.as_object().unwrap().clone());
    out.suggested_defaults = yaml(defaults)?;
    out.project = yaml(project)?;
    if personal != json!({}) {
        out.personal = yaml(personal)?
    }
    if let Err(e) = chasm_config::worktree::parse_project(&out.project, &Default::default()) {
        out.unresolved.push(e)
    }
    Ok(out)
}

#[test]
fn conversion_preserves_shell_literals_and_flags_ambiguous_commands() {
    let mut issues = vec![];
    assert_eq!(
        rewrite(
            "echo '$WM_HANDLE $WM_HANDLE' \"$WM_HANDLE\" ${WM_BRANCH}",
            &mut issues
        ),
        "echo '$WM_HANDLE $WM_HANDLE' \"$CHASM_HANDLE\" ${CHASM_BRANCH}"
    );
    assert!(!issues.is_empty());
    let literal = "cat <<'EOF'\n$WM_HANDLE\nEOF";
    issues.clear();
    assert_eq!(rewrite(literal, &mut issues), literal);
    assert!(!issues.is_empty());
    for text in [
        "panes: [{command: claude}, {command: claude, split: horizontal}]",
        "files: {copy: [<global>]}",
        "pre_remove: [<cleanup-node-modules>]",
        "hook_shell: [zsh, -c]",
        "panes: [{command: claude}, {split: stacked}]",
    ] {
        assert!(
            !convert(text, None).unwrap().unresolved.is_empty(),
            "{text}"
        );
    }
}
