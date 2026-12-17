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
    find_path(Path::new(&binary(name)))
}

fn find_path(name: &Path) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| executable(p))
}

pub(super) fn app_installation(caller: Option<&Path>) -> Vec<Finding> {
    let Some(caller) = caller else {
        return vec![
            row(
                Installation,
                "app",
                "Desktop app",
                Skipped,
                "Caller location unknown",
            )
            .reason(Reason::Unavailable),
        ];
    };
    let app = caller.with_file_name(binary("chasm-app"));
    let mut rows = vec![
        if executable(&app) {
            row(
                Installation,
                "app",
                "Desktop app",
                Pass,
                "Executable in caller directory",
            )
        } else {
            row(
                Installation,
                "app",
                "Desktop app",
                Warning,
                "No executable beside caller",
            )
            .reason(Reason::Missing)
            .help(
                "The app may be installed elsewhere.",
                "Check that the app and CLI were installed together.",
                Action::Recheck,
            )
        }
        .evidence(app.display()),
    ];
    if cfg!(target_os = "macos") {
        rows.push(match chasm_core::channel::bundle_of(caller) {
            Some(bundle) if bundle.join("Contents/Info.plist").is_file() => row(
                Installation,
                "bundle",
                "App bundle",
                Pass,
                "Bundle metadata present",
            ),
            Some(_) => row(
                Installation,
                "bundle",
                "App bundle",
                Warning,
                "Bundle metadata missing",
            )
            .reason(Reason::Missing),
            None => row(
                Installation,
                "bundle",
                "App bundle",
                Info,
                "Caller outside bundle",
            ),
        });
    }
    rows
}

pub fn app() -> Vec<Finding> {
    let caller = chasm_core::executable()
        .and_then(chasm_core::os::canonicalize)
        .ok();
    app_installation(caller.as_deref())
}

pub fn build(label: &'static str) -> Finding {
    row(
        Installation,
        "build",
        label,
        Pass,
        env!("CARGO_PKG_VERSION"),
    )
    .evidence(format!("{} · {}", chasm_build::BUILD_ID, env::consts::OS))
}

pub fn cli() -> Vec<Finding> {
    vec![match find("chasm") {
        Some(path) => row(
            Installation,
            "cli",
            "CLI on PATH",
            Pass,
            "Found · version unchecked",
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
    }]
}

pub fn daemon_executable() -> Vec<Finding> {
    vec![match chasmd_bin().map_err(|e| e.to_string()).and_then(|p| {
        if p.parent() == Some(Path::new("")) {
            find_path(&p).ok_or_else(|| p.display().to_string())
        } else if executable(&p) {
            Ok(p)
        } else {
            Err(p.display().to_string())
        }
    }) {
        Ok(p) => {
            row(Installation, "chasmd", "Daemon executable", Pass, "Found").detail(p.display())
        }
        Err(e) => row(
            Installation,
            "chasmd",
            "Daemon executable",
            Error,
            "Missing or not executable",
        )
        .evidence(e)
        .reason(Reason::Missing)
        .help(
            "Chasm may be unable to start its daemon.",
            "Check CHASMD_BIN or reinstall Chasm with its matching chasmd.",
            Action::Recheck,
        ),
    }]
}

pub const TOOLS: &[(&str, Severity, &str, &str)] = &[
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
];

pub fn tool(index: usize) -> Vec<Finding> {
    let (name, severity, effect, fix) = TOOLS[index];
    let found = find(name).or_else(|| if name == "fd" { find("fdfind") } else { None });
    vec![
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
        .evidence("Daemon and popup environments may differ. Only command presence was checked."),
    ]
}

pub fn config(paths: &ChannelPaths) -> Vec<Finding> {
    let (Some(home), Some(path)) = (home_dir(), chasm_config::path_from_process()) else {
        return vec![
            row(
                Configuration,
                "config",
                "Caller config",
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
    use std::io::{ErrorKind, Read};
    let failure = |value| {
        vec![
            row(Configuration, "config", "Caller config", Error, value)
                .reason(Reason::Invalid)
                .help(
                    "Caller settings could not be validated.",
                    "Check CHASM_CONFIG, file size and read permissions.",
                    Action::Recheck,
                ),
        ]
    };
    const MAX_BYTES: u64 = 1024 * 1024;
    let mut text = String::new();
    let absent = match path.metadata() {
        Ok(meta) if !meta.is_file() => return failure("Expected a regular file"),
        Ok(meta) if meta.len() > MAX_BYTES => return failure("File exceeds 1 MiB check limit"),
        Ok(_) => {
            let Ok(file) = std::fs::File::open(&path) else {
                return failure("Cannot open file");
            };
            if file.take(MAX_BYTES + 1).read_to_string(&mut text).is_err() {
                return failure("Cannot read UTF-8 file");
            }
            if text.len() as u64 > MAX_BYTES {
                return failure("File exceeds 1 MiB check limit");
            }
            false
        }
        Err(e) if e.kind() == ErrorKind::NotFound => true,
        Err(_) => return failure("Cannot inspect file"),
    };
    if !chasm_config::within_diagnostic_limits(&text) {
        return vec![
            row(
                Configuration,
                "config",
                "Caller config",
                Warning,
                "YAML exceeds check limits",
            )
            .reason(Reason::Unavailable)
            .help(
                "Caller validation skipped.",
                "Check YAML nesting and alias expansion.",
                Action::Recheck,
            ),
        ];
    }
    let parsed = chasm_config::parse(&text, paths.channel.as_str(), &home);
    let mut rows = vec![
        if parsed.config.is_none() {
            row(
                Configuration,
                "config",
                "Caller config",
                Info,
                "Not applied · see validation",
            )
        } else if absent {
            row(
                Configuration,
                "config",
                "Caller config",
                Info,
                "No file · defaults",
            )
        } else {
            row(Configuration, "config", "Caller config", Pass, "Read")
        }
        .evidence(path.display()),
    ];
    if parsed.diagnostics.is_empty() {
        rows.push(row(
            Configuration,
            "validation",
            "Caller validation",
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
            "Caller validation",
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
            r.label = format!("Caller validation · line {line}");
        }
        rows.push(r);
    }
    if let Some(c) = parsed.config {
        rows.push(
            row(
                Configuration,
                "defined",
                "Caller profiles",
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
