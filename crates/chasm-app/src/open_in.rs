//! Opens a worktree, or a file, in the user's editor, or reveals a worktree
//! in Finder.
//!
//! The editor is, in order:
//!
//! 1. `editor` in Chasm's config file, a command taken as given, the
//!    directory appended;
//! 2. `VISUAL`, then `EDITOR`, if it names a GUI editor Chasm knows, as a
//!    terminal editor would have no window to open in; flags that make the
//!    command wait for the file to close are dropped;
//! 3. the first of `zed`, `cursor`, `code` and `subl` found on `PATH` or in
//!    the usual install directories, which an app opened from Finder
//!    doesn't have on its `PATH`;
//! 4. the first of their app bundles installed, opened with `open -a`.
//!
//! Commands are split into words as a shell would, without running one, so
//! the path is always a single argument.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Editors Chasm opens when nothing names one, with their app bundles.
const DEFAULTS: &[(&str, &str)] = &[
    ("zed", "Zed"),
    ("cursor", "Cursor"),
    ("code", "Visual Studio Code"),
    ("subl", "Sublime Text"),
];

/// Commands that open a window of their own, by file name.
const GUI_EDITORS: &[&str] = &[
    "zed",
    "zed-preview",
    "zeditor",
    "code",
    "code-insiders",
    "codium",
    "cursor",
    "windsurf",
    "subl",
    "sublime_text",
    "mate",
    "bbedit",
    "nova",
    "fleet",
    "idea",
    "goland",
    "pycharm",
    "rustrover",
    "webstorm",
    "clion",
    "rubymine",
    "phpstorm",
    "rider",
    "gvim",
    "mvim",
    "neovide",
    "lapce",
];

/// Directories searched for an editor's command besides `PATH`.
const EXTRA_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "~/.local/bin"];

/// Where app bundles are installed.
const APP_DIRS: &[&str] = &["/Applications", "~/Applications"];

/// The environment the editor is picked from.
#[derive(Clone, Debug, Default)]
pub struct EditorEnv {
    /// The config file's `editor`.
    pub configured: Option<String>,
    pub visual: Option<String>,
    pub editor: Option<String>,
}

impl EditorEnv {
    /// `configured` and this process's `VISUAL` and `EDITOR`.
    pub fn from_process(configured: Option<String>) -> Self {
        let var = |name| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        Self {
            configured,
            visual: var("VISUAL"),
            editor: var("EDITOR"),
        }
    }
}

/// Finds commands and app bundles.
pub trait Probe {
    /// The executable `name` names: itself if it has a slash, else the
    /// first on the search path.
    fn executable(&self, name: &str) -> Option<PathBuf>;
    /// The installed app bundle named `name` (without `.app`).
    fn app(&self, name: &str) -> Option<PathBuf>;
}

/// A command to run, before the directory it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Editors that open `path:line` at a line, and those that need `-g`
/// before it, by command name.
const LINE_EDITORS: &[&str] = &["zed", "zed-preview", "zeditor", "subl", "sublime_text"];
const LINE_EDITORS_GOTO: &[&str] = &["code", "code-insiders", "codium", "cursor", "windsurf"];

impl Launch {
    /// The command opening `path`, at `line` if the editor is one that
    /// takes a line.
    pub fn command(&self, path: &Path, line: Option<u32>) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        let name = self.program.file_name().and_then(|n| n.to_str());
        match (line, name) {
            (Some(line), Some(name)) if LINE_EDITORS.contains(&name) => {
                command.arg(format!("{}:{line}", path.display()));
            }
            (Some(line), Some(name)) if LINE_EDITORS_GOTO.contains(&name) => {
                command.arg("-g").arg(format!("{}:{line}", path.display()));
            }
            _ => {
                command.arg(path);
            }
        }
        command
    }
}

/// Picks the editor; the error says why none was.
pub fn resolve(env: &EditorEnv, probe: &impl Probe) -> Result<Launch, String> {
    if let Some(explicit) = &env.configured {
        let words = shlex::split(explicit)
            .ok_or_else(|| format!("The config's editor can't be read: {explicit}"))?;
        let (program, args) = words
            .split_first()
            .ok_or_else(|| "The config's editor is empty".to_owned())?;
        let program = probe
            .executable(program)
            .ok_or_else(|| format!("The config's editor {program} wasn't found"))?;
        return Ok(Launch {
            program,
            args: args.to_vec(),
        });
    }
    for var in [&env.visual, &env.editor].into_iter().flatten() {
        if let Some(launch) = gui_editor(var, probe) {
            return Ok(launch);
        }
    }
    for (command, _) in DEFAULTS {
        if let Some(program) = probe.executable(command) {
            return Ok(Launch {
                program,
                args: Vec::new(),
            });
        }
    }
    for (_, app) in DEFAULTS {
        if let Some(bundle) = probe.app(app) {
            return Ok(Launch {
                program: "/usr/bin/open".into(),
                args: vec!["-a".into(), bundle.to_string_lossy().into_owned()],
            });
        }
    }
    Err("No editor found: set editor in Chasm's config.yaml, or install Zed or VS Code".to_owned())
}

/// `command` from `VISUAL` or `EDITOR`, if it is a GUI editor that is
/// installed, without the flags that make it wait.
fn gui_editor(command: &str, probe: &impl Probe) -> Option<Launch> {
    let words = shlex::split(command)?;
    let (program, args) = words.split_first()?;
    let name = Path::new(program).file_name()?.to_str()?;
    if !GUI_EDITORS.contains(&name) {
        return None;
    }
    let program = probe.executable(program)?;
    let args = args
        .iter()
        .filter(|a| !matches!(a.as_str(), "-w" | "--wait" | "-f" | "--nofork"))
        .cloned()
        .collect();
    Some(Launch { program, args })
}

/// The file system and the app's environment.
pub struct System {
    path: Vec<PathBuf>,
    home: Option<PathBuf>,
}

impl System {
    pub fn new() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut path: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        path.extend(EXTRA_DIRS.iter().filter_map(|d| expand(d, home.as_deref())));
        // A relative entry would depend on the app's working directory.
        path.retain(|d| d.is_absolute());
        Self { path, home }
    }
}

/// `dir` with a leading `~/` taken from `home`; none without a home.
fn expand(dir: &str, home: Option<&Path>) -> Option<PathBuf> {
    match (dir.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => Some(home.join(rest)),
        (Some(_), None) => None,
        (None, _) => Some(PathBuf::from(dir)),
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

impl Probe for System {
    fn executable(&self, name: &str) -> Option<PathBuf> {
        if name.contains('/') {
            let path = expand(name, self.home.as_deref())?;
            return is_executable(&path).then_some(path);
        }
        self.path
            .iter()
            .map(|dir| dir.join(name))
            .find(|p| is_executable(p))
    }

    fn app(&self, name: &str) -> Option<PathBuf> {
        APP_DIRS
            .iter()
            .filter_map(|dir| expand(dir, self.home.as_deref()))
            .map(|dir| dir.join(format!("{name}.app")))
            .find(|p| p.is_dir())
    }
}

/// How long a launch has to fail; an editor still running by then has
/// opened, and keeps running while its window is open.
const LAUNCH_WAIT: Duration = Duration::from_secs(5);

/// Opens `path`, a directory or a file, in the editor [`resolve`] picks
/// from `configured`, the config file's `editor`, and the app's
/// environment, at `line` if the editor takes one.
/// Blocks for up to [`LAUNCH_WAIT`], so run it on a thread of its own; the
/// error says what went wrong.
pub fn open_in_editor(
    path: &Path,
    line: Option<u32>,
    configured: Option<String>,
) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} doesn't exist", path.display()));
    }
    let launch = resolve(&EditorEnv::from_process(configured), &System::new())?;
    let name = launch.program.display().to_string();
    // Its output has no reader: an editor's window can outlive the app.
    let mut child = launch
        .command(path, line)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{name} didn't start: {e}"))?;
    let deadline = Instant::now() + LAUNCH_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{name} failed ({status})")),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                // Reaped when it exits.
                std::thread::spawn(move || child.wait());
                return Ok(());
            }
            Err(e) => return Err(format!("{name}: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Commands by name and installed apps.
    #[derive(Default)]
    struct Fake {
        commands: HashMap<&'static str, &'static str>,
        apps: Vec<&'static str>,
    }

    impl Probe for Fake {
        fn executable(&self, name: &str) -> Option<PathBuf> {
            if name.contains('/') {
                return self
                    .commands
                    .values()
                    .any(|p| *p == name)
                    .then(|| name.into());
            }
            self.commands.get(name).map(PathBuf::from)
        }

        fn app(&self, name: &str) -> Option<PathBuf> {
            self.apps
                .contains(&name)
                .then(|| format!("/Applications/{name}.app").into())
        }
    }

    fn fake(commands: &[(&'static str, &'static str)]) -> Fake {
        Fake {
            commands: commands.iter().copied().collect(),
            apps: Vec::new(),
        }
    }

    fn env(configured: Option<&str>, visual: Option<&str>, editor: Option<&str>) -> EditorEnv {
        EditorEnv {
            configured: configured.map(Into::into),
            visual: visual.map(Into::into),
            editor: editor.map(Into::into),
        }
    }

    fn launch(program: &str, args: &[&str]) -> Result<Launch, String> {
        Ok(Launch {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        })
    }

    #[test]
    fn the_configured_editor_wins_and_is_taken_as_given() {
        let probe = fake(&[("myedit", "/bin/myedit"), ("zed", "/bin/zed")]);
        let e = env(Some("myedit --new-window --wait"), Some("zed"), None);
        assert_eq!(
            resolve(&e, &probe),
            launch("/bin/myedit", &["--new-window", "--wait"])
        );
        // A broken setting is an error, not a fallback.
        assert!(resolve(&env(Some("nope"), Some("zed"), None), &probe).is_err());
        assert!(resolve(&env(Some("'unclosed"), None, None), &probe).is_err());
    }

    #[test]
    fn visual_and_editor_count_only_as_gui_editors() {
        let probe = fake(&[
            ("vim", "/usr/bin/vim"),
            ("code", "/opt/bin/code"),
            ("zed", "/bin/zed"),
        ]);
        // A terminal editor in VISUAL gives way to a GUI one in EDITOR,
        // without its wait flag.
        let e = env(None, Some("vim"), Some("code --wait -n"));
        assert_eq!(resolve(&e, &probe), launch("/opt/bin/code", &["-n"]));
        // Neither: the defaults, in order.
        let e = env(None, Some("vim"), Some("nvim"));
        assert_eq!(resolve(&e, &probe), launch("/bin/zed", &[]));
        // A GUI editor that isn't installed is passed over.
        let e = env(None, Some("subl -w"), None);
        assert_eq!(resolve(&e, &probe), launch("/bin/zed", &[]));
    }

    #[test]
    fn a_quoted_path_is_one_word() {
        let path = "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code";
        let probe = fake(&[("code", path)]);
        let e = env(None, Some(&format!("'{path}' --wait")), None);
        assert_eq!(resolve(&e, &probe), launch(path, &[]));
    }

    #[test]
    fn app_bundles_open_when_no_command_is_found() {
        let probe = Fake {
            apps: vec!["Visual Studio Code"],
            ..Fake::default()
        };
        assert_eq!(
            resolve(&EditorEnv::default(), &probe),
            launch(
                "/usr/bin/open",
                &["-a", "/Applications/Visual Studio Code.app"]
            )
        );
        assert!(resolve(&EditorEnv::default(), &Fake::default()).is_err());
    }

    #[test]
    fn the_directory_is_a_single_argument() {
        let command = Launch {
            program: "/bin/zed".into(),
            args: vec!["-n".into()],
        }
        .command(Path::new("/tmp/a b/$(rm -rf x)"), None);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["-n", "/tmp/a b/$(rm -rf x)"]);
    }

    #[test]
    fn a_line_goes_to_the_editors_that_take_one() {
        let args = |program: &str, line| {
            let command = Launch {
                program: program.into(),
                args: Vec::new(),
            }
            .command(Path::new("/c/config.yaml"), line);
            command
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(args("/bin/zed", Some(7)), ["/c/config.yaml:7"]);
        assert_eq!(args("/bin/code", Some(7)), ["-g", "/c/config.yaml:7"]);
        // An editor that takes no line gets the file alone.
        assert_eq!(args("/bin/nano", Some(7)), ["/c/config.yaml"]);
        assert_eq!(args("/bin/zed", None), ["/c/config.yaml"]);
    }
}
