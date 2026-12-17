use super::*;
use chasm_core::{
    daemon::chasmd_bin,
    os::{binary, home_dir},
};
use std::{
    env,
    path::{Path, PathBuf},
};

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        if rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_err() {
            return false;
        }
    }
    meta.is_file()
}

fn find(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(binary(name)))
        .find(|p| executable(p))
}

pub fn installation() -> Vec<Finding> {
    let mut rows = vec![
        row(
            Installation,
            "build",
            "Build",
            Pass,
            env!("CARGO_PKG_VERSION"),
        )
        .detail(format!("{} · {}", chasm_build::BUILD_ID, env::consts::OS)),
    ];
    rows.push(match find("chasm") {
        Some(path) => row(
            Installation,
            "cli",
            "CLI on PATH",
            Pass,
            "Found in this process",
        )
        .detail(path.display()),
        None => row(
            Installation,
            "cli",
            "CLI on PATH",
            Warning,
            "Missing from this process",
        )
        .reason(Reason::Missing)
        .help(
            "Shell commands may need the full path.",
            "Add the Chasm bin directory to your shell PATH.",
            Action::Recheck,
        ),
    });
    rows.push(
        match chasmd_bin().map(|p| {
            if p.parent() == Some(Path::new(""))
                && let Some(name) = p.to_str()
            {
                find(name).unwrap_or(p)
            } else {
                p
            }
        }) {
            Ok(p) if executable(&p) => {
                row(Installation, "chasmd", "Daemon executable", Pass, "Found").detail(p.display())
            }
            result => row(
                Installation,
                "chasmd",
                "Daemon executable",
                Error,
                "Missing or not executable",
            )
            .evidence(match result {
                Ok(p) => p.display().to_string(),
                Err(e) => e.to_string(),
            })
            .reason(Reason::Missing)
            .help(
                "Chasm may be unable to start its daemon.",
                "Check CHASMD_BIN or reinstall Chasm with its matching chasmd.",
                Action::Recheck,
            ),
        },
    );
    rows
}

pub fn tools() -> Vec<Finding> {
    [
        (
            "git",
            Error,
            "Git worktrees require git.",
            "Install git and check the daemon PATH.",
        ),
        (
            "gh",
            Warning,
            "GitHub pull request status may be unavailable.",
            "Install gh on the daemon PATH for GitHub integration.",
        ),
        (
            "fd",
            Warning,
            "The bundled file picker needs fd.",
            "Install fd or fdfind on the popup PATH.",
        ),
        (
            "fzf",
            Warning,
            "The bundled file picker needs fzf.",
            "Install fzf with --freeze-right support on the popup PATH.",
        ),
    ]
    .into_iter()
    .map(|(name, severity, effect, fix)| {
        let found = find(name).or_else(|| if name == "fd" { find("fdfind") } else { None });
        match found {
            Some(p) => row(
                Tools,
                name,
                name,
                Pass,
                if name == "fd" && p.ends_with(binary("fdfind")) {
                    "Found fdfind in this process"
                } else {
                    "Found in this process"
                },
            )
            .detail(p.display()),
            None => row(
                Tools,
                name,
                name,
                severity,
                "Missing from this process PATH",
            )
            .reason(Reason::Missing)
            .help(effect, fix, Action::Recheck),
        }
        .evidence("Daemon and popup environments may differ. Only command presence was checked.")
    })
    .collect()
}

pub fn config(paths: &ChannelPaths) -> Vec<Finding> {
    let (Some(home), Some(path)) = (home_dir(), chasm_config::path_from_process()) else {
        return vec![
            row(
                Configuration,
                "config",
                "Config file",
                Error,
                "Home unavailable",
            )
            .reason(Reason::Unavailable)
            .help(
                "Cannot locate config.yaml.",
                "Check the home directory environment.",
                Action::Recheck,
            ),
        ];
    };
    let absent = match path.metadata() {
        Ok(meta) if !meta.is_file() => {
            return vec![
                row(
                    Configuration,
                    "config",
                    "Config file",
                    Error,
                    "Expected a regular file",
                )
                .reason(Reason::Invalid)
                .evidence(path.display())
                .help(
                    "Settings cannot be read safely.",
                    "Point CHASM_CONFIG at a regular YAML file.",
                    Action::Recheck,
                ),
            ];
        }
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        _ => false,
    };
    let parsed = chasm_config::load(&path, paths.channel.as_str(), &home);
    let mut rows = vec![
        if parsed.config.is_none() {
            row(
                Configuration,
                "config",
                "Config file",
                Info,
                "Not applied · see validation",
            )
        } else if absent {
            row(
                Configuration,
                "config",
                "Config file",
                Info,
                "No file · defaults",
            )
        } else {
            row(Configuration, "config", "Config file", Pass, "Read")
        }
        .evidence(path.display()),
    ];
    if parsed.diagnostics.is_empty() {
        rows.push(row(
            Configuration,
            "validation",
            "Validation",
            Pass,
            "No diagnostics",
        ))
    }
    let mut occurrences = std::collections::BTreeMap::new();
    for d in parsed.diagnostics {
        let error = d.severity == chasm_config::Severity::Error;
        let mut r = row(
            Configuration,
            "validation",
            "Validation",
            if error { Error } else { Warning },
            if error {
                "Configuration error"
            } else {
                "Configuration warning"
            },
        )
        .reason(Reason::Invalid)
        .detail(&d.message)
        .help(
            if error {
                "The file or affected setting cannot be applied."
            } else {
                "Settings may be ignored or use fallback values."
            },
            "Review the highlighted setting in config.yaml and recheck.",
            Action::OpenConfig,
        );
        let key = format!("validation:{:?}:{:?}", d.key, d.line);
        let index = occurrences.entry(key.clone()).or_insert(0);
        r.id = format!("{key}:{index}");
        *index += 1;
        r.safe.line = d.line;
        if let Some(line) = d.line {
            r.label = format!("Validation · line {line}");
        }
        rows.push(r);
    }
    if let Some(c) = parsed.config {
        rows.push(
            row(
                Configuration,
                "defined",
                "Configured profiles",
                Pass,
                if c.profiles.is_some() {
                    "Defined"
                } else {
                    "Implicit default"
                },
            )
            .count(chasm_config::profile_ids(c.profiles.as_deref()).len()),
        );
    }
    rows
}

pub fn notifications(paths: &ChannelPaths) -> Vec<Finding> {
    let enabled = paths.data_dir.join("app-banners-enabled").try_exists();
    let mut rows = vec![match enabled {
        Ok(true) => row(Notifications, "banners", "Banner opt-in", Pass, "On"),
        Ok(false) => row(Notifications, "banners", "Banner opt-in", Info, "Off")
            .reason(Reason::Disabled)
            .help(
                "Desktop banners are off. Requests still appear in Chasm.",
                "Use Turn on notification banners in the command palette if wanted.",
                Action::Recheck,
            ),
        Err(ref e) => row(
            Notifications,
            "banners",
            "Banner opt-in",
            Warning,
            "Cannot read preference",
        )
        .reason(Reason::Unavailable)
        .evidence(e)
        .help(
            "Banner opt-in is unknown.",
            "Check access to the channel data directory.",
            Action::Recheck,
        ),
    }];
    rows.push(match enabled {
        Ok(true) => prerequisite(),
        Ok(false) => row(
            Notifications,
            "platform",
            "Platform prerequisite",
            Skipped,
            "Banners off",
        )
        .reason(Reason::Disabled),
        Err(_) => row(
            Notifications,
            "platform",
            "Platform prerequisite",
            Skipped,
            "Opt-in unknown",
        )
        .reason(Reason::Unavailable),
    });
    rows
}
fn prerequisite() -> Finding {
    #[cfg(target_os = "linux")]
    let (available, label, fix) = (
        env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|s| !s.is_empty())
            || env::var_os("XDG_RUNTIME_DIR").is_some_and(|p| Path::new(&p).join("bus").exists()),
        "Session bus address",
        "Check the desktop D-Bus session and notification service.",
    );
    #[cfg(target_os = "macos")]
    let (available, label, fix) = (
        chasm_core::executable()
            .ok()
            .and_then(|p| chasm_core::channel::bundle_of(&p))
            .is_some(),
        "App bundle",
        "Open the installed app and check Notifications in System Settings.",
    );
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let (available, label, fix) = (false, "Platform", "Use Chasm on Linux or macOS.");
    if available {
        row(
            Notifications,
            "platform",
            label,
            Info,
            "Detected · delivery and permission unchecked",
        )
    } else {
        row(
            Notifications,
            "platform",
            label,
            Warning,
            "Not detected in this process",
        )
        .reason(Reason::Unavailable)
        .help(
            "Desktop banners may not arrive. The app environment can differ.",
            fix,
            Action::Recheck,
        )
    }
}

#[cfg(target_os = "macos")]
pub fn launch(paths: &ChannelPaths) -> Vec<Finding> {
    let Some(home) = home_dir() else {
        return vec![
            row(
                Installation,
                "launch",
                "LaunchAgent",
                Skipped,
                "No home directory",
            )
            .reason(Reason::Unavailable),
        ];
    };
    let plist = home.join("Library/LaunchAgents").join(format!(
        "{}.plist",
        chasm_core::daemon::launch_agent_label(paths)
    ));
    vec![match plist.try_exists() {
        Ok(true) => row(
            Installation,
            "launch",
            "LaunchAgent",
            Info,
            "Plist present · load state unchecked",
        )
        .detail(plist.display()),
        Ok(false) => row(
            Installation,
            "launch",
            "LaunchAgent",
            Info,
            "Optional · no plist",
        )
        .reason(Reason::Missing)
        .help(
            "The daemon can start when Chasm opens.",
            "For login startup use chasm ctl launch-agent install.",
            Action::Recheck,
        ),
        Err(e) => row(
            Installation,
            "launch",
            "LaunchAgent",
            Skipped,
            "Cannot inspect plist",
        )
        .reason(Reason::Unavailable)
        .evidence(e),
    }]
}
