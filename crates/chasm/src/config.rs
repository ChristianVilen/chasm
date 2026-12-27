//! `chasm config`: where the config file is, what it sets for this channel,
//! and its problems. The file is read here, as chasmd reads it, so none of
//! this needs chasmd; chasm never writes it (chasmd rewrites only
//! `agents.default_mode`).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use chasm_config::{Parsed, Source};
use chasm_core::channel::ChannelPaths;
use chasm_worktree::{config as native, workmux};
use clap::Subcommand;

#[derive(Subcommand)]
pub enum ConfigCmd {
    /// Print the config file's path
    Path,
    /// Print the file's problems; exits 1 if any is an error
    Check {
        #[arg(long)]
        project: bool,
    },
    /// Print each setting in force on this channel and where it comes from
    Show {
        #[arg(long)]
        project: bool,
    },
    /// Preview a migration to native project settings
    Import {
        #[command(subcommand)]
        source: Import,
    },
    /// Open the file in $VISUAL or $EDITOR, then check it
    Edit,
}

#[derive(Subcommand)]
pub enum Import {
    /// Translate Workmux settings without running commands
    Workmux {
        /// Create a missing .chasm.yaml beside the source
        #[arg(long)]
        write: bool,
    },
}

struct File {
    path: PathBuf,
    home: PathBuf,
}

impl File {
    fn locate() -> Result<Self> {
        let home = chasm_core::os::home_dir().context(if cfg!(windows) {
            "USERPROFILE is not set"
        } else {
            "HOME is not set"
        })?;
        Ok(Self {
            path: chasm_config::path(|name| std::env::var_os(name), &home),
            home,
        })
    }

    fn load(&self, paths: &ChannelPaths) -> Parsed {
        chasm_config::load(&self.path, paths.channel.as_str(), &self.home)
    }
}

/// `devices.enabled`, as this channel's config file sets it. A server has no
/// devices, whatever it sets.
pub fn devices_on() -> bool {
    if chasm_core::remote::headless() == Some(true) {
        return false;
    }
    let read = || {
        let config = File::locate()?.load(&ChannelPaths::current()?).config;
        Ok::<_, anyhow::Error>(config.is_some_and(|c| c.devices.enabled))
    };
    read().unwrap_or(false)
}

/// The preset `name` of `agents.presets`, as this channel's config file
/// sets it. Says why when there is none: the problems of its entry, else
/// the presets there are.
pub fn agent_preset(paths: &ChannelPaths, name: &str) -> Result<chasm_config::AgentPreset> {
    let (shown, parsed) = read(paths)?;
    let config = parsed.config.as_ref().expect("read checks it");
    if let Some(preset) = config.agents.presets.get(name) {
        return Ok(preset.clone());
    }
    let key = format!("agents.presets.{name}");
    let channel = format!("channels.{}.", paths.channel);
    let mut message = format!("no agent preset {name:?} in {shown}");
    for d in &parsed.diagnostics {
        let here = |k: &str| {
            let k = k.strip_prefix(&channel).unwrap_or(k);
            k == key
                || k.strip_prefix(&key)
                    .is_some_and(|rest| rest.starts_with('.'))
        };
        if d.key.as_deref().is_some_and(here) {
            message += &format!("\n{}", d.render(&shown));
        }
    }
    let names: Vec<_> = config.agents.presets.keys().map(String::as_str).collect();
    if !names.is_empty() {
        message += &format!("\npresets: {}", names.join(", "));
    }
    bail!("{message}")
}

/// `agents.presets`, as this channel's config file sets them.
pub fn agent_presets(paths: &ChannelPaths) -> Result<Vec<(String, chasm_config::AgentPreset)>> {
    let (_, parsed) = read(paths)?;
    let presets = parsed.config.map(|c| c.agents.presets).unwrap_or_default();
    Ok(presets.into_iter().collect())
}

/// The IDs of this channel's profiles.
pub fn profiles(paths: &ChannelPaths) -> Result<Vec<String>> {
    let (_, parsed) = read(paths)?;
    let profiles = parsed.config.and_then(|c| c.profiles);
    Ok(chasm_config::profile_ids(profiles.as_deref())
        .into_iter()
        .collect())
}

/// `agents.default_harness`, as this channel's config file sets it.
pub fn default_harness(paths: &ChannelPaths) -> Result<Option<chasm_model::Harness>> {
    let (_, parsed) = read(paths)?;
    Ok(parsed.config.and_then(|c| c.agents.default_harness))
}

/// The config file's path as shown, and the file as this channel reads
/// it, which has a config; else an error listing its problems.
fn read(paths: &ChannelPaths) -> Result<(String, Parsed)> {
    let file = File::locate()?;
    let parsed = file.load(paths);
    let shown = file.path.display().to_string();
    if parsed.config.is_none() {
        let problems: Vec<_> = parsed
            .diagnostics
            .iter()
            .map(|d| d.render(&shown))
            .collect();
        bail!("{shown} can't be read:\n{}", problems.join("\n"));
    }
    Ok((shown, parsed))
}

/// Runs `cmd`; returns whether it succeeded.
pub fn run(paths: &ChannelPaths, cmd: ConfigCmd) -> Result<bool> {
    let file = File::locate()?;
    match cmd {
        ConfigCmd::Path => {
            println!("{}", file.path.display());
            Ok(true)
        }
        ConfigCmd::Import {
            source: Import::Workmux { write },
        } => import_workmux(write),
        ConfigCmd::Check { project } => {
            let ok = check(paths, &file);
            if project && ok {
                let _ = selected(&defaults(paths)?)?;
            }
            Ok(ok)
        }
        ConfigCmd::Show { project } => show(paths, &file, project),
        ConfigCmd::Edit => {
            edit(&file.path)?;
            Ok(check(paths, &file))
        }
    }
}

/// Prints the file's problems, then warns of the channel's rows owned by a
/// profile it doesn't have; returns whether none is an error.
fn check(paths: &ChannelPaths, file: &File) -> bool {
    let parsed = file.load(paths);
    let path = &file.path;
    let shown = path.display().to_string();
    for diagnostic in &parsed.diagnostics {
        println!("{}", diagnostic.render(&shown));
    }
    if parsed.diagnostics.is_empty() {
        if path.exists() {
            println!("{shown}: ok");
        } else {
            println!("{shown}: no such file; every setting has its default");
        }
    }
    if let Some(config) = &parsed.config {
        owners(paths, config);
    }
    !parsed.has_errors()
}

/// Warns of the channel's rows owned by a profile `config` doesn't have,
/// as chasmd counts them; says nothing when chasmd can't be asked.
fn owners(paths: &ChannelPaths, config: &chasm_config::Config) {
    use chasm_client::ctl::{self, Request, Response};
    let profiles = chasm_config::profile_ids(config.profiles.as_deref());
    let request = Request::UnknownProfiles {
        profiles: profiles.into_iter().collect(),
    };
    if let Ok(Response::UnknownProfiles(unknown)) = ctl::request(paths, &request)
        && !unknown.is_empty()
    {
        println!("warning: {unknown}");
    }
}

fn show(paths: &ChannelPaths, file: &File, project: bool) -> Result<bool> {
    let parsed = file.load(paths);
    let shown = file.path.display().to_string();
    for diagnostic in &parsed.diagnostics {
        eprintln!("{}", diagnostic.render(&shown));
    }
    let Some(config) = &parsed.config else {
        bail!("{shown} can't be read; chasmd keeps the settings it read last");
    };
    let mut config = config.clone();
    let mut keys = std::collections::BTreeSet::new();
    let mut origin = String::new();
    let mut only = Vec::new();
    if project {
        let selection = selected(&config.worktree.defaults)?;
        config.worktree.defaults = selection.project.defaults;
        keys = selection.project.keys;
        if let Some(path) = selection.file {
            origin = path.display().to_string()
        }
        let devices = selection.project.devices;
        let keep: Vec<_> = devices.keep.into_iter().collect();
        only = vec![(
            "ci.notify_success",
            selection.project.notify_success.to_string(),
        )];
        // While devices are off, only what the project sets.
        only.extend(
            [
                ("devices.slim", devices.slim.to_string()),
                ("devices.keep", format!("[{}]", keep.join(", "))),
                ("devices.probe", devices.probe.to_string()),
                ("devices.exact_lines", devices.exact_lines.to_string()),
            ]
            .into_iter()
            .filter(|(key, _)| config.devices.enabled || keys.contains(*key)),
        );
    }
    let mut rows = chasm_config::show(&config, &parsed);
    rows.extend(only.into_iter().map(|(key, value)| chasm_config::Shown {
        key: key.into(),
        value,
        source: Source::Default,
    }));
    // A value such as a block scalar's command stays on its row.
    for row in &mut rows {
        if row.value.contains(char::is_control) {
            row.value = row.value.chars().flat_map(char::escape_default).collect();
        }
    }
    let key_width = rows.iter().map(|r| r.key.len()).max().unwrap_or(0);
    let value_width = rows.iter().map(|r| r.value.len()).max().unwrap_or(0);
    for row in rows {
        let source = match row.source {
            _ if keys.contains(row.key.as_str()) => origin.clone(),
            Source::Channel => format!("channels.{}", paths.channel),
            source => source.to_string(),
        };
        println!(
            "{:key_width$}  {:value_width$}  # {source}",
            row.key, row.value
        );
    }
    Ok(!parsed.has_errors())
}

/// Opens `path` in the user's editor, creating its directory but not the
/// file.
fn edit(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "vi".to_owned());
    // Through the shell, so an editor with arguments works.
    let status = Command::new("/bin/sh")
        .args(["-c", &format!("{editor} \"$1\""), "sh"])
        .arg(path)
        .status()
        .with_context(|| format!("cannot run {editor}"))?;
    if !status.success() {
        bail!("{editor} exited with {status}");
    }
    Ok(())
}

/// The worktree defaults this channel's config file sets.
pub fn defaults(paths: &ChannelPaths) -> Result<chasm_config::worktree::Defaults> {
    Ok(read(paths)?.1.config.unwrap().worktree.defaults)
}

fn checkout() -> Result<(PathBuf, PathBuf, PathBuf)> {
    let cwd = chasm_core::os::canonicalize(".")?;
    let catalog = chasm_catalog::Catalog::load(&chasm_catalog::Tools::inherit(), &cwd)?;
    let root = catalog
        .checkout_at(&cwd)
        .context("outside checkout")?
        .path
        .clone();
    Ok((cwd, root, catalog.project.root))
}

fn legacy(cwd: &Path, root: &Path, main: &Path) -> Option<PathBuf> {
    workmux::find_project(cwd, root)
        .map(|p| p.0)
        .or_else(|| workmux::project_path(main))
}

pub fn import_hint() {
    eprintln!("Workmux settings are inactive. Preview with chasm config import workmux.");
}

fn selected(d: &chasm_config::worktree::Defaults) -> Result<native::Selected> {
    let (cwd, root, main) = checkout()?;
    let selection = native::current(&cwd, &root, &main, d).map_err(anyhow::Error::msg)?;
    if selection.file.is_none() && legacy(&cwd, &root, &main).is_some() {
        import_hint();
    }
    Ok(selection)
}

/// The root of the checkout here, and how its project has its devices set up.
pub fn devices_here(paths: &ChannelPaths) -> Result<(PathBuf, chasm_config::worktree::Devices)> {
    let (_, root, _) = checkout()?;
    Ok((root, selected(&defaults(paths)?)?.project.devices))
}

fn import_workmux(write: bool) -> Result<bool> {
    use std::fs;
    use std::io::Write;
    let (cwd, root, main) = checkout()?;
    let mut agent = None;
    let mut blocked = false;
    println!(
        "No automatic node_modules cleanup. Check referenced scripts for legacy variables. Hooks and pane commands can run without approval."
    );
    if let Some(path) = workmux::global_path(&chasm_catalog::Tools::inherit().env) {
        let text = fs::read_to_string(&path)?;
        agent = workmux::parse(&text)?.agent;
        let global = workmux::convert(&text, None).map_err(anyhow::Error::msg)?;
        println!(
            "Personal config.yaml suggestions from {}\n{}",
            path.display(),
            global.suggested_defaults
        );
        for issue in global.unresolved {
            println!("Global unresolved: {issue}");
            blocked |= !issue.starts_with("unsupported setting");
        }
    }
    let Some(path) = legacy(&cwd, &root, &main) else {
        if write {
            bail!("no project Workmux file")
        }
        return Ok(true);
    };
    let dest = path.with_file_name(native::PROJECT_FILE);
    let result = workmux::convert(&fs::read_to_string(&path)?, agent.as_deref())
        .map_err(anyhow::Error::msg)?;
    if !result.personal.is_empty() {
        println!("Personal config.yaml suggestion\n{}", result.personal)
    }
    println!(
        "{} -> {}\n{}",
        path.display(),
        dest.display(),
        result.project
    );
    for issue in result.unresolved {
        println!("Unresolved: {issue}");
        blocked = true
    }
    if write {
        if blocked {
            bail!("resolve the reported settings before writing")
        }
        fs::File::create_new(&dest)
            .with_context(|| format!("cannot create {}", dest.display()))?
            .write_all(result.project.as_bytes())?;
    }
    Ok(true)
}
