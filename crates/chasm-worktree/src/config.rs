//! workmux's configuration as chasm reads it: a project's `.workmux.yaml`
//! merged over the global `workmux/config.yaml`, with workmux's rules.
//!
//! - The project file is the nearest `.workmux.yaml` (else `.workmux.yml`)
//!   from the start directory up to the root of the worktree holding it,
//!   else the main worktree's root. Its directory is where `files` are
//!   taken from, and its path under that worktree's root (`rel_dir`) is
//!   where they go, and where `post_create` runs, in a new worktree.
//! - The global file is `$XDG_CONFIG_HOME/workmux/config.yaml` when that
//!   variable is absolute and the file exists, else
//!   `$HOME/.config/workmux/config.yaml`; `config.yml` stands in for a
//!   missing `config.yaml`.
//! - Scalars come from the project file, else the global one. The lists
//!   `post_create`, `pre_merge`, `pre_remove`, `files.copy` and `files.symlink` from
//!   the project replace the global ones, except that an entry
//!   `<global>` is replaced by the global list. An absent list is not an
//!   empty one: `post_create: []` turns the global hooks off.
//! - With no `pre_remove` at all and a Node lockfile in the config's
//!   directory or a directory just below it, `pre_remove` is workmux's
//!   `node_modules` cleanup script, as is any entry
//!   `<cleanup-node-modules>`. `hook_shell` defaults to `bash -c`.
//!
//! Keys chasm doesn't use are ignored. Every path and the environment
//! (`HOME`, `XDG_CONFIG_HOME`) are passed in, never read from the process.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The project config's file names, in the order they are looked for.
const PROJECT_FILES: [&str; 2] = [".workmux.yaml", ".workmux.yml"];
const GLOBAL_PLACEHOLDER: &str = "<global>";
const CLEANUP_NODE_MODULES_PLACEHOLDER: &str = "<cleanup-node-modules>";
/// workmux's `pre_remove` default for Node projects, verbatim.
#[cfg(unix)]
pub const NODE_MODULES_CLEANUP_SCRIPT: &str = include_str!("cleanup_node_modules.sh");
/// Finish deletion before the hook's kill-on-close job goes away.
#[cfg(windows)]
pub const NODE_MODULES_CLEANUP_SCRIPT: &str =
    "/usr/bin/find . -name node_modules -type d -prune -exec /usr/bin/rm -rf -- {} +";
const NODE_LOCKFILES: [&str; 3] = ["pnpm-lock.yaml", "package-lock.json", "yarn.lock"];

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
    /// As written; [`Config::merge_strategy`] says what it means.
    pub merge_strategy: Option<String>,
}

/// How workmux merges a worktree's branch; chasm lands by fast-forward, after
/// a rebase with `rebase`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeStrategy {
    Merge,
    Rebase,
    Squash,
}

impl MergeStrategy {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim() {
            "merge" => Some(Self::Merge),
            "rebase" => Some(Self::Rebase),
            "squash" => Some(Self::Squash),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::Squash => "squash",
        }
    }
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

/// Files a new worktree gets from the config's directory: glob patterns
/// relative to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Files {
    pub copy: Vec<String>,
    pub symlink: Vec<String>,
}

/// The merged configuration of a project, as one start directory sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub main_branch: Option<String>,
    /// The default base of a new branch; `auto` means the main branch.
    pub base_branch: Option<String>,
    pub worktree_dir: Option<String>,
    pub worktree_naming: Naming,
    pub worktree_prefix: String,
    /// The argv a hook command is appended to.
    pub hook_shell: Vec<String>,
    pub post_create: Vec<String>,
    pub pre_merge: Vec<String>,
    pub pre_remove: Vec<String>,
    pub files: Files,
    /// The window layout a new worktree opens with; see [`crate::panes`].
    pub panes: Option<Vec<Pane>>,
    /// The agent `<agent>` names.
    pub agent: Option<String>,
    /// How `merge` lands a branch; none if neither config says.
    pub merge_strategy: Option<MergeStrategy>,
    /// A `merge_strategy` that names no strategy, left for `merge` to
    /// refuse: a typo there doesn't stop any other command.
    pub merge_strategy_unknown: Option<String>,
    /// The directory holding the project config, or the main worktree's
    /// root when there is none: where `files` are taken from.
    pub config_dir: PathBuf,
    /// `config_dir` relative to the root of the worktree it is in.
    pub rel_dir: PathBuf,
    /// The project config file read, if any.
    pub project_file: Option<PathBuf>,
    /// The global config file read, if any.
    pub global_file: Option<PathBuf>,
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// Where a lookup starts and what bounds it.
pub struct Lookup<'a> {
    /// The directory the project config is looked for from.
    pub start: &'a Path,
    /// The root of the worktree holding `start`; the search stops there.
    pub worktree_root: &'a Path,
    /// The main worktree's root, the fallback.
    pub main_root: &'a Path,
    /// The environment `HOME` and `XDG_CONFIG_HOME` are read from.
    pub env: &'a [(OsString, OsString)],
}

/// Reads and merges the configuration `lookup` names.
pub fn load(lookup: &Lookup<'_>) -> Result<Config, ConfigError> {
    let global_file = global_path(lookup.env);
    let global = match &global_file {
        Some(path) => read(path)?,
        None => RawConfig::default(),
    };
    let found = find_project(lookup.start, lookup.worktree_root)
        .or_else(|| project_path(lookup.main_root).map(|file| (file, PathBuf::new())));
    let (project, project_file, rel_dir) = match found {
        Some((file, rel)) => (read(&file)?, Some(file), rel),
        None => (RawConfig::default(), None, PathBuf::new()),
    };
    let config_dir = match &project_file {
        Some(file) => file.parent().unwrap_or(lookup.main_root).to_path_buf(),
        None => lookup.main_root.to_path_buf(),
    };
    let mut config = merge(global, project, config_dir, rel_dir);
    config.project_file = project_file;
    config.global_file = global_file;
    Ok(config)
}

/// Parses one config file's text.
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

fn read(path: &Path) -> Result<RawConfig, ConfigError> {
    let text = fs::read_to_string(path)
        .map_err(|e| ConfigError(format!("cannot read {}: {e}", path.display())))?;
    parse(&text).map_err(|e| ConfigError(format!("{}: {e}", path.display())))
}

/// Merges `project` over `global` and applies the defaults, for a project
/// config in `config_dir`, at `rel_dir` in its worktree.
pub fn merge(
    global: RawConfig,
    project: RawConfig,
    config_dir: PathBuf,
    rel_dir: PathBuf,
) -> Config {
    let has_lockfile = has_node_lockfile(&config_dir);
    let mut pre_remove = splice(global.pre_remove, project.pre_remove);
    if pre_remove.is_none() && has_lockfile {
        pre_remove = Some(vec![NODE_MODULES_CLEANUP_SCRIPT.to_owned()]);
    }
    let mut pre_remove = pre_remove.unwrap_or_default();
    for hook in &mut pre_remove {
        if hook.trim() == CLEANUP_NODE_MODULES_PLACEHOLDER {
            *hook = NODE_MODULES_CLEANUP_SCRIPT.to_owned();
        }
    }
    let strategy = project.merge_strategy.or(global.merge_strategy);
    Config {
        main_branch: project.main_branch.or(global.main_branch),
        base_branch: project.base_branch.or(global.base_branch),
        worktree_dir: project.worktree_dir.or(global.worktree_dir),
        // workmux takes the project's naming only when it isn't the default.
        worktree_naming: match project.worktree_naming {
            Some(naming) if naming != Naming::Full => naming,
            _ => global.worktree_naming.unwrap_or_default(),
        },
        worktree_prefix: project
            .worktree_prefix
            .or(global.worktree_prefix)
            .unwrap_or_default(),
        hook_shell: project
            .hook_shell
            .or(global.hook_shell)
            .unwrap_or_else(|| vec!["bash".into(), "-c".into()]),
        post_create: splice(global.post_create, project.post_create).unwrap_or_default(),
        pre_merge: splice(global.pre_merge, project.pre_merge).unwrap_or_default(),
        pre_remove,
        files: Files {
            copy: splice(global.files.copy, project.files.copy).unwrap_or_default(),
            symlink: splice(global.files.symlink, project.files.symlink).unwrap_or_default(),
        },
        panes: project.panes.or(global.panes),
        agent: project.agent.or(global.agent),
        merge_strategy: strategy.as_deref().and_then(MergeStrategy::parse),
        merge_strategy_unknown: strategy.filter(|s| MergeStrategy::parse(s).is_none()),
        config_dir,
        rel_dir,
        project_file: None,
        global_file: None,
    }
}

/// The project's list, with each `<global>` replaced by the global list;
/// the global list if the project has none.
fn splice(global: Option<Vec<String>>, project: Option<Vec<String>>) -> Option<Vec<String>> {
    let Some(project) = project else {
        return global;
    };
    let global = global.unwrap_or_default();
    Some(
        project
            .into_iter()
            .flat_map(|item| {
                if item == GLOBAL_PLACEHOLDER {
                    global.clone()
                } else {
                    vec![item]
                }
            })
            .collect(),
    )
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
fn find_project(start: &Path, root: &Path) -> Option<(PathBuf, PathBuf)> {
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

/// Whether `dir` or a directory just below it (not hidden, not
/// `node_modules`) holds a Node lockfile.
fn has_node_lockfile(dir: &Path) -> bool {
    let has = |d: &Path| NODE_LOCKFILES.iter().any(|name| d.join(name).is_file());
    if has(dir) {
        return true;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        !name.starts_with('.')
            && name != "node_modules"
            && entry.file_type().is_ok_and(|t| t.is_dir())
            && has(&entry.path())
    })
}

/// workmux's checks of a pane list.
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

impl Config {
    /// The handle, a worktree's directory name, for `branch`: workmux's
    /// naming and prefix, slugged.
    pub fn handle(&self, branch: &str) -> String {
        let name = match self.worktree_naming {
            Naming::Full => branch,
            Naming::Basename => branch
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(branch),
        };
        slugify(&format!("{}{name}", self.worktree_prefix))
    }

    /// The directory new worktrees go in: `worktree_dir` with `~` and
    /// `{project}` expanded, relative to `main_root`, else
    /// `<main_root>__worktrees` beside it.
    pub fn worktree_base(
        &self,
        main_root: &Path,
        env: &[(OsString, OsString)],
    ) -> Result<PathBuf, ConfigError> {
        let project = main_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(dir) = &self.worktree_dir else {
            let parent = main_root.parent().unwrap_or(main_root);
            return Ok(parent.join(format!("{project}__worktrees")));
        };
        let expanded = dir.replace("{project}", &project);
        if let Some(open) = expanded.find('{')
            && expanded[open..].contains('}')
        {
            return Err(ConfigError(format!(
                "worktree_dir {dir:?} has a placeholder other than {{project}}"
            )));
        }
        let path = if expanded == "~" || expanded.starts_with("~/") {
            let home = env_var(env, "HOME")
                .map(PathBuf::from)
                .ok_or_else(|| ConfigError("worktree_dir uses ~ but HOME isn't set".into()))?;
            home.join(expanded.trim_start_matches('~').trim_start_matches('/'))
        } else {
            PathBuf::from(expanded)
        };
        Ok(normalize(&main_root.join(path)))
    }
}

/// A name as workmux slugs it: transliterated to ASCII, lowercased, and
/// runs of anything but letters and digits joined with `-`.
pub fn slugify(name: &str) -> String {
    slug::slugify(name)
}

/// `path` with `.` and `..` resolved lexically.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(global: &str, project: &str) -> Config {
        merge(
            parse(global).unwrap(),
            parse(project).unwrap(),
            PathBuf::from("/nonexistent"),
            PathBuf::new(),
        )
    }

    #[test]
    fn merge_strategy_comes_from_the_project_else_the_global_config() {
        assert_eq!(merged("", "").merge_strategy, None);
        let global = "merge_strategy: rebase\n";
        assert_eq!(
            merged(global, "").merge_strategy,
            Some(MergeStrategy::Rebase)
        );
        let c = merged(global, "merge_strategy: squash\n");
        assert_eq!(c.merge_strategy, Some(MergeStrategy::Squash));
        // An unknown one loads, and is kept for merge to refuse.
        let c = merged(global, "merge_strategy: fast\n");
        assert_eq!(c.merge_strategy, None);
        assert_eq!(c.merge_strategy_unknown.as_deref(), Some("fast"));
    }

    #[test]
    fn project_lists_replace_global_ones_unless_they_splice_them() {
        let global = "files:\n  symlink: [a, b]\npost_create: [g1]\n";
        let c = merged(global, "files:\n  symlink: [x, \"<global>\", y]\n");
        assert_eq!(c.files.symlink, ["x", "a", "b", "y"]);
        assert_eq!(c.post_create, ["g1"], "absent inherits");
        let c = merged(global, "post_create: []\nfiles:\n  symlink: [z]\n");
        assert!(c.post_create.is_empty(), "empty replaces");
        assert_eq!(c.files.symlink, ["z"]);
        let c = merged("pre_merge: [g]\n", "pre_merge: [p, \"<global>\"]\n");
        assert_eq!(c.pre_merge, ["p", "g"]);
    }

    #[test]
    fn scalars_come_from_the_project_first() {
        let c = merged(
            "hook_shell: [/bin/zsh, -c]\nbase_branch: dev\nworktree_naming: basename\n",
            "base_branch: main\nworktree_naming: full\n",
        );
        assert_eq!(c.hook_shell, ["/bin/zsh", "-c"]);
        assert_eq!(c.base_branch.as_deref(), Some("main"));
        // workmux keeps the global naming when the project's is the default.
        assert_eq!(c.worktree_naming, Naming::Basename);
        assert_eq!(merged("", "").hook_shell, ["bash", "-c"]);
    }

    #[test]
    fn handles_follow_workmux_naming() {
        let c = merged("", "worktree_prefix: wt-\n");
        assert_eq!(c.handle("feature/Auth_OAuth"), "wt-feature-auth-oauth");
        let c = merged("worktree_naming: basename\n", "");
        assert_eq!(c.handle("feature/auth/"), "auth");
        assert_eq!(slugify("--a..b--"), "a-b");
    }

    #[test]
    fn worktree_base_expands_like_workmux() {
        let env = vec![(OsString::from("HOME"), OsString::from("/home/u"))];
        let root = Path::new("/code/proj");
        let base = |dir: &str| {
            let c = merged("", &format!("worktree_dir: '{dir}'\n"));
            c.worktree_base(root, &env)
        };
        assert_eq!(
            merged("", "").worktree_base(root, &env).unwrap(),
            Path::new("/code/proj__worktrees")
        );
        assert_eq!(
            base(".worktrees").unwrap(),
            Path::new("/code/proj/.worktrees")
        );
        assert_eq!(base("../wt/{project}").unwrap(), Path::new("/code/wt/proj"));
        assert_eq!(base("~/wt").unwrap(), Path::new("/home/u/wt"));
        assert!(base("{nope}").is_err());
    }

    #[test]
    fn node_cleanup_is_the_default_pre_remove_and_a_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("web")).unwrap();
        fs::write(dir.path().join("web/pnpm-lock.yaml"), "").unwrap();
        let with = |project: &str| {
            merge(
                RawConfig::default(),
                parse(project).unwrap(),
                dir.path().to_path_buf(),
                PathBuf::new(),
            )
        };
        assert_eq!(with("").pre_remove, [NODE_MODULES_CLEANUP_SCRIPT]);
        assert!(with("pre_remove: []").pre_remove.is_empty());
        assert_eq!(
            with("pre_remove: [x, <cleanup-node-modules>]").pre_remove,
            ["x", NODE_MODULES_CLEANUP_SCRIPT]
        );
    }

    #[test]
    fn invalid_panes_are_refused() {
        assert!(parse("panes:\n  - split: horizontal\n").is_err());
        assert!(parse("panes:\n  - command: a\n  - command: b\n").is_err());
        assert!(parse("hook_shell: []\n").is_err());
        assert_eq!(parse("# nothing\n").unwrap(), RawConfig::default());
    }

    #[test]
    fn lookup_finds_the_nearest_project_file_and_the_xdg_global_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let sub = root.join("apps/web");
        fs::create_dir_all(&sub).unwrap();
        fs::write(root.join(".workmux.yaml"), "post_create: [root]\n").unwrap();
        fs::write(root.join("apps/.workmux.yml"), "post_create: [apps]\n").unwrap();
        let xdg = dir.path().join("xdg");
        fs::create_dir_all(xdg.join("workmux")).unwrap();
        fs::write(xdg.join("workmux/config.yaml"), "hook_shell: [zsh, -c]\n").unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(home.join(".config/workmux")).unwrap();
        fs::write(
            home.join(".config/workmux/config.yaml"),
            "hook_shell: [sh, -c]\n",
        )
        .unwrap();
        let env = |xdg: &Path| {
            vec![
                (OsString::from("HOME"), home.clone().into_os_string()),
                (
                    OsString::from("XDG_CONFIG_HOME"),
                    xdg.as_os_str().to_owned(),
                ),
            ]
        };

        let env1 = env(&xdg);
        let c = load(&Lookup {
            start: &sub,
            worktree_root: &root,
            main_root: &root,
            env: &env1,
        })
        .unwrap();
        assert_eq!(c.post_create, ["apps"]);
        assert_eq!(c.rel_dir, Path::new("apps"));
        assert_eq!(c.config_dir, root.join("apps"));
        assert_eq!(c.hook_shell, ["zsh", "-c"]);

        // A relative XDG_CONFIG_HOME is ignored.
        let env2 = env(Path::new("rel"));
        let c = load(&Lookup {
            start: &root,
            worktree_root: &root,
            main_root: &root,
            env: &env2,
        })
        .unwrap();
        assert_eq!(c.post_create, ["root"]);
        assert_eq!(c.rel_dir, Path::new(""));
        assert_eq!(c.hook_shell, ["sh", "-c"]);
    }
}

pub const PROJECT_FILE: &str = ".chasm.yaml";
#[derive(Debug)]
pub struct Selected {
    pub file: Option<PathBuf>,
    pub dir: PathBuf,
    pub relative: PathBuf,
    pub project: chasm_config::worktree::Project,
}

/// Resolve exactly one file. An invalid or inaccessible file shadows all fallbacks.
pub fn resolve(
    start: &Path,
    checkout: &Path,
    main: &Path,
    defaults: &chasm_config::worktree::Defaults,
) -> Result<Selected, String> {
    let start =
        chasm_core::os::canonicalize(start).map_err(|e| format!("{}: {e}", start.display()))?;
    let checkout = chasm_core::os::canonicalize(checkout).map_err(|e| e.to_string())?;
    if !start.starts_with(&checkout) {
        return Err("starting directory is outside checkout".into());
    }
    for dir in start.ancestors().take_while(|d| d.starts_with(&checkout)) {
        if let Some(selected) = read_native(dir, &checkout, defaults)? {
            return Ok(selected);
        }
    }
    fallback(main, defaults)
}
fn fallback(root: &Path, defaults: &chasm_config::worktree::Defaults) -> Result<Selected, String> {
    if let Some(selected) = read_native(root, root, defaults)? {
        return Ok(selected);
    }
    Ok(Selected {
        file: None,
        dir: root.into(),
        relative: PathBuf::new(),
        project: chasm_config::worktree::parse_project("", defaults)?,
    })
}
fn read_native(
    dir: &Path,
    root: &Path,
    defaults: &chasm_config::worktree::Defaults,
) -> Result<Option<Selected>, String> {
    let file = dir.join(PROJECT_FILE);
    match file.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", file.display())),
        Ok(m) if !m.is_file() => {
            return Err(format!("{}: use a regular project file", file.display()));
        }
        _ => (),
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let project = chasm_config::worktree::parse_project(&text, defaults)
        .map_err(|e| format!("{}:{e}", file.display()))?;
    Ok(Some(Selected {
        file: Some(file),
        dir: dir.into(),
        relative: dir.strip_prefix(root).map_err(|e| e.to_string())?.into(),
        project,
    }))
}

#[test]
fn native_file_is_selected_once_with_main_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main");
    let checkout = tmp.path().join("linked");
    let nested = checkout.join("pkg");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&nested).unwrap();
    let lookup = || resolve(&nested, &checkout, &main, &Default::default());
    assert!(!lookup().unwrap().project.notify_success);
    std::fs::write(main.join(PROJECT_FILE), "ci: {notify_success: true}").unwrap();
    assert!(lookup().unwrap().project.notify_success);
    std::fs::write(checkout.join(PROJECT_FILE), "# defaults").unwrap();
    assert!(!lookup().unwrap().project.notify_success);
    std::fs::write(nested.join(PROJECT_FILE), "ci: {notify_success: yes}").unwrap();
    assert!(lookup().is_err());
}
