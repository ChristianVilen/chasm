//! `chasm device build`.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};
use chasm_core::channel::ChannelPaths;
use chasm_device_build::{Asked, Built, Container, Failed};

#[derive(clap::Args)]
pub struct Args {
    /// Defaults to the only one there is
    #[arg(long)]
    scheme: Option<String>,
    /// The .xcodeproj. Defaults to what is in the current directory: a
    /// workspace, a project or a Swift package. If there is none, to the
    /// only one a little below, as in ios/.
    #[arg(long, value_name = "PATH", conflicts_with = "workspace")]
    project: Option<PathBuf>,
    /// The .xcworkspace
    #[arg(long, value_name = "PATH")]
    workspace: Option<PathBuf>,
    /// The build configuration. One that optimises has no exact lines.
    #[arg(long, value_name = "NAME", default_value = "Debug")]
    configuration: String,
    /// Build without exact lines, whatever `.chasm.yaml` says
    #[arg(long)]
    plain: bool,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
    /// Further arguments for xcodebuild, after --
    #[arg(last = true)]
    extra: Vec<String>,
}

pub fn run(paths: &ChannelPaths, args: Args) -> Result<ExitCode> {
    if !crate::config::devices_on() {
        bail!(super::turned_off());
    }
    if !cfg!(target_os = "macos") {
        bail!("building for the iOS Simulator needs a Mac with Xcode");
    }
    let (root, devices) = crate::config::devices_here(paths)?;
    let here = std::env::current_dir()?;
    let named = match (args.workspace, args.project) {
        (Some(path), _) => Some(Container::Workspace(std::path::absolute(path)?)),
        (_, Some(path)) => Some(Container::Project(std::path::absolute(path)?)),
        _ => None,
    };
    let container = match named {
        Some(named) => named.there(&here).map_err(|e| anyhow!(e))?,
        None => {
            let found = Container::find(&here).map_err(|e| anyhow!(e))?;
            if found.dir() != here {
                let below = found.path().strip_prefix(&here);
                eprintln!("Building {}", below.unwrap_or(found.path()).display());
            }
            found
        }
    };
    let asked = Asked {
        root,
        container,
        scheme: args.scheme,
        configuration: args.configuration,
        extra: args.extra,
        lines: devices.exact_lines && !args.plain,
    };
    let builds = builds(paths)?;
    // The path alone goes to stdout, for `chasm device install "$(…)"`.
    let mut say = |text: &str| eprintln!("{text}");
    match chasm_device_build::build(&asked, &builds, &mut say) {
        Ok(built) if args.json => println!("{}", json(&built)),
        Ok(built) => {
            println!("{}", built.app.display());
            if let Some(note) = note(&built) {
                eprintln!("{note}");
            }
        }
        Err(Failed { why, log }) => {
            eprintln!(
                "{}\n{why}",
                if log.is_some() {
                    "The build failed."
                } else {
                    "That didn't work."
                }
            );
            if let Some(log) = log {
                eprintln!("All of it is in {}", log.display());
            }
            return Ok(ExitCode::FAILURE);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Where Chasm's builds of projects are.
fn builds(paths: &ChannelPaths) -> Result<PathBuf> {
    let home = chasm_core::os::home_dir().context("there is no home directory")?;
    let channel = paths.channel.as_str();
    Ok(home
        .join("Library/Caches/chasm")
        .join(channel)
        .join("device-builds"))
}

fn json(built: &Built) -> serde_json::Value {
    serde_json::json!({
        "app": built.app,
        "exact_lines": built.lines,
        "without": built.without,
        "why_not": built.why_not,
    })
}

/// What to say of exact lines: nothing if they weren't asked for.
fn note(built: &Built) -> Option<String> {
    if let Some(why) = &built.why_not {
        return Some(format!("Built without exact lines for SwiftUI: {why}"));
    }
    if !built.lines {
        return None;
    }
    let mut note = "Built with exact lines for SwiftUI.".to_owned();
    for w in &built.without {
        note.push_str(&format!(
            "\n{} is without them, since it doesn't compile with them: {}",
            w.target, w.why
        ));
    }
    Some(note)
}

#[cfg(test)]
mod tests {
    use chasm_device_build::Without;

    use super::*;

    #[test]
    fn what_is_without_exact_lines_is_said() {
        let mut built = Built {
            app: "/a/App.app".into(),
            lines: false,
            without: Vec::new(),
            why_not: None,
        };
        assert_eq!(note(&built), None);
        built.lines = true;
        built.without.push(Without {
            target: "Env".into(),
            why: "A.swift:1:2: error: no".into(),
        });
        let told = note(&built).unwrap();
        assert!(told.contains("Env is without them") && told.contains("A.swift:1:2"));
        built.why_not = Some("it fails to link".into());
        assert!(
            note(&built)
                .unwrap()
                .starts_with("Built without exact lines")
        );
    }
}
