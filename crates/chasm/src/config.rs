//! `chasm config`: where the config file is, what it sets for this channel,
//! and its problems. The file is read here, as chasmd reads it, so none of
//! this needs chasmd; chasm never writes it (chasmd rewrites only
//! `agents.default_mode`).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use chasm_config::{Parsed, Source};
use chasm_core::channel::ChannelPaths;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum ConfigCmd {
    /// Print the config file's path
    Path,
    /// Print the file's problems; exits 1 if any is an error
    Check,
    /// Print each setting in force on this channel and where it comes from
    Show,
    /// Open the file in $VISUAL or $EDITOR, then check it
    Edit,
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
        ConfigCmd::Check => Ok(check(paths, &file)),
        ConfigCmd::Show => show(paths, &file),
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

fn show(paths: &ChannelPaths, file: &File) -> Result<bool> {
    let parsed = file.load(paths);
    let shown = file.path.display().to_string();
    for diagnostic in &parsed.diagnostics {
        eprintln!("{}", diagnostic.render(&shown));
    }
    let Some(config) = &parsed.config else {
        bail!("{shown} can't be read; chasmd keeps the settings it read last");
    };
    let mut rows = chasm_config::show(config, &parsed);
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
