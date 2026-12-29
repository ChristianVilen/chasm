//! Project discovery and the saved scope of a linked checkout.
use chasm_catalog::Tools;
use chasm_config::worktree::{Defaults, Pane};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Files a new worktree gets from the config's directory: glob patterns
/// relative to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Files {
    pub copy: Vec<String>,
    pub symlink: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub main_branch: Option<String>,
    pub base_branch: Option<String>,
    pub rebase: bool,
    pub batch_merge: bool,
    pub worktree_dir: Option<String>,
    pub basename: bool,
    pub worktree_prefix: String,
    pub hook_shell: Vec<String>,
    pub post_create: Vec<String>,
    pub pre_merge: Vec<String>,
    pub pre_remove: Vec<String>,
    pub files: Files,
    pub panes: Vec<Pane>,
    pub config_dir: PathBuf,
    pub rel_dir: PathBuf,
}
impl Selected {
    pub fn config(self) -> Config {
        let d = self.project.defaults;
        Config {
            main_branch: d.main_branch,
            base_branch: d.base_branch,
            rebase: d.rebase.unwrap_or(true),
            batch_merge: d.batch_merge.unwrap_or(false),
            worktree_dir: d.directory,
            basename: d.basename,
            worktree_prefix: d.prefix,
            hook_shell: if d.hook_shell.is_empty() {
                vec!["bash".into(), "-c".into()]
            } else {
                d.hook_shell
            },
            post_create: d.post_create,
            pre_merge: d.pre_merge,
            pre_remove: d.pre_remove,
            files: Files {
                copy: d.copy,
                symlink: d.symlink,
            },
            panes: d.panes,
            config_dir: self.dir,
            rel_dir: self.relative,
        }
    }
}
#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn env_var<'a>(env: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsString> {
    env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v)
}

impl Config {
    /// The handle, a worktree's directory name, for `branch`: the configured
    /// naming and prefix, slugged.
    pub fn handle(&self, branch: &str) -> String {
        let name = match self.basename {
            false => branch,
            true => branch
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
                "worktree.directory {dir:?} has a placeholder other than {{project}}"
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

pub fn metadata(root: &Path) -> Option<PathBuf> {
    let git = root.join(".git");
    if !git.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let link = std::fs::read_to_string(git).ok()?;
    Some(
        root.join(link.trim().strip_prefix("gitdir: ")?)
            .join("chasm-scope"),
    )
}

pub fn scope(root: &Path) -> Result<Option<PathBuf>, String> {
    let Some(path) = metadata(root) else {
        return Ok(None);
    };
    scope_at(root, &path)
}

/// Read the scope at the path returned by [`metadata`].
pub fn scope_at(root: &Path, path: &Path) -> Result<Option<PathBuf>, String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if !m.is_file() => {
            return Err(format!("{}: expected a regular scope file", path.display()));
        }
        _ => {}
    }
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let rel: PathBuf =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            checked(root, &rel)?;
            Ok(Some(rel))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}
pub fn checked(root: &Path, rel: &Path) -> Result<PathBuf, String> {
    let mut dir = root.to_owned();
    for part in rel.components() {
        let Component::Normal(name) = part else {
            return Err("invalid saved project directory".into());
        };
        dir.push(name);
        match dir.symlink_metadata() {
            Ok(m) if !m.is_dir() => {
                return Err(format!(
                    "{}: expected a real directory inside the checkout",
                    dir.display()
                ));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => (),
        }
    }
    Ok(dir)
}
pub fn scoped(root: &Path, rel: &Path, d: &Defaults) -> Result<Selected, String> {
    let dir = checked(root, rel)?;
    if !rel.as_os_str().is_empty()
        && let Some(s) = read_native(&dir, root, d)?
    {
        return Ok(s);
    }
    fallback(root, d)
}
pub fn landing(tools: &Tools, root: &Path) -> Result<Config, String> {
    Ok(scoped(root, &scope(root)?.unwrap_or_default(), &tools.worktree)?.config())
}
/// Existing checkouts keep their saved project even when an agent starts elsewhere.
pub fn current(
    start: &Path,
    checkout: &Path,
    main: &Path,
    d: &Defaults,
) -> Result<Selected, String> {
    if let Some(rel) = scope(checkout)? {
        let selected = scoped(checkout, &rel, d)?;
        if selected.file.is_some() {
            return Ok(selected);
        }
        return fallback(main, d);
    }
    resolve(start, checkout, main, d)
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
        Ok(m) if !m.is_file() || m.len() > 1024 * 1024 => {
            return Err(format!(
                "{}: use a regular project file up to 1 MiB",
                file.display()
            ));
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
