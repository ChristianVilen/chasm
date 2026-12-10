//! Opens a worktree, or a file, in the user's editor, or reveals a worktree
//! in Finder.
//!
//! The editor is, in order:
//!
//! 1. `editor` in Chasm's config file, a command taken as given, the
//!    directory appended;
//! 2. the first of `VISUAL` and `EDITOR` that names an editor Chasm knows,
//!    a GUI or a terminal one; flags that make a GUI editor wait for the
//!    file to close are dropped;
//! 3. the first of Zed, Cursor, VS Code and Sublime Text whose app bundle
//!    is installed: its command (`zed`, `cursor`, `code`, `subl`) found on
//!    `PATH` or in the usual install directories, which an app opened from
//!    Finder doesn't have on its `PATH`, else the bundle, opened with
//!    `open -a`. A command without its app may be a stub that only says
//!    the app is missing.
//!
//! A terminal editor ([`TERMINAL_EDITORS`]) opens in a new terminal tab of
//! the worktree, which is a shell once the editor quits; any other runs as
//! a process of its own.
//!
//! Commands are split into words as a shell would, without running one, so
//! the path is always a single argument.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::paths::{expand_tilde, home_dir};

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

/// Commands that edit in the terminal they run in, by file name.
const TERMINAL_EDITORS: &[&str] = &[
    "vi",
    "vim",
    "nvim",
    "lvim",
    "hx",
    "helix",
    "kak",
    "nano",
    "pico",
    "micro",
    "emacs",
    "emacsclient",
    "mg",
    "ne",
    "joe",
    "jed",
    "amp",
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
    fn from_process(configured: Option<String>) -> Self {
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

/// How the editor opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opener {
    /// A process of its own, with a window of its own.
    App(Launch),
    /// In a terminal tab.
    Terminal(Launch),
}

/// Terminal editors that open `+line path` at a line, and those that open
/// `path:line`.
const PLUS_LINE_EDITORS: &[&str] = &[
    "vi",
    "vim",
    "nvim",
    "lvim",
    "kak",
    "nano",
    "pico",
    "micro",
    "emacs",
    "emacsclient",
    "mg",
    "ne",
    "joe",
    "jed",
];
const COLON_LINE_TERMINAL_EDITORS: &[&str] = &["hx", "helix"];

/// Editors that open `path:line` at a line, and those that need `-g`
/// before it, by command name.
const LINE_EDITORS: &[&str] = &["zed", "zed-preview", "zeditor", "subl", "sublime_text"];
const LINE_EDITORS_GOTO: &[&str] = &["code", "code-insiders", "codium", "cursor", "windsurf"];

impl Launch {
    /// The command opening `path`, at `line` if the editor is one that
    /// takes a line.
    pub fn command(&self, path: &Path, line: Option<u32>) -> Command {
        let mut command = Command::new(&self.program);
        command.args(self.words(path, line).iter().skip(1));
        command
    }

    /// The command opening `path` as one line for a shell, at `line` if
    /// the editor takes one.
    pub fn shell_line(&self, path: &Path, line: Option<u32>) -> String {
        let words = self.words(path, line);
        shlex::try_join(words.iter().map(String::as_str)).unwrap_or_else(|_| words.join(" "))
    }

    /// The program, its arguments and what opens `path` at `line`.
    fn words(&self, path: &Path, line: Option<u32>) -> Vec<String> {
        let mut words = vec![self.program.to_string_lossy().into_owned()];
        words.extend(self.args.iter().cloned());
        let name = self.program.file_name().and_then(|n| n.to_str());
        let path = path.to_string_lossy().into_owned();
        match (line, name) {
            (Some(line), Some(name))
                if LINE_EDITORS.contains(&name) || COLON_LINE_TERMINAL_EDITORS.contains(&name) =>
            {
                words.push(format!("{path}:{line}"));
            }
            (Some(line), Some(name)) if LINE_EDITORS_GOTO.contains(&name) => {
                words.extend(["-g".to_owned(), format!("{path}:{line}")]);
            }
            (Some(line), Some(name)) if PLUS_LINE_EDITORS.contains(&name) => {
                words.extend([format!("+{line}"), path]);
            }
            _ => words.push(path),
        }
        words
    }
}

/// The terminal command opening `path` in `launch`, which leaves an
/// interactive shell once the editor quits.
pub fn terminal_command(launch: &Launch, path: &Path, line: Option<u32>) -> String {
    format!(
        "{}; exec \"${{SHELL:-/bin/sh}}\" -l",
        launch.shell_line(path, line)
    )
}

/// Picks the editor; the error says why none was.
pub fn resolve(env: &EditorEnv, probe: &impl Probe) -> Result<Opener, String> {
    if let Some(explicit) = &env.configured {
        let words = shlex::split(explicit)
            .ok_or_else(|| format!("The config's editor can't be read: {explicit}"))?;
        let (program, args) = words
            .split_first()
            .ok_or_else(|| "The config's editor is empty".to_owned())?;
        let found = probe
            .executable(program)
            .ok_or_else(|| format!("The config's editor {program} wasn't found"))?;
        let launch = Launch {
            program: found,
            args: args.to_vec(),
        };
        return Ok(match in_terminal(program, args) {
            true => Opener::Terminal(launch),
            false => Opener::App(launch),
        });
    }
    for var in [&env.visual, &env.editor].into_iter().flatten() {
        if let Some(opener) = known_editor(var, probe) {
            return Ok(opener);
        }
    }
    for (command, app) in DEFAULTS {
        let Some(bundle) = probe.app(app) else {
            continue;
        };
        return Ok(Opener::App(match probe.executable(command) {
            Some(program) => Launch {
                program,
                args: Vec::new(),
            },
            None => Launch {
                program: "/usr/bin/open".into(),
                args: vec!["-a".into(), bundle.to_string_lossy().into_owned()],
            },
        }));
    }
    Err("No editor found: set editor in Chasm's config.yaml, or install Zed or VS Code".to_owned())
}

/// Whether `program` with `args` edits in its terminal: a terminal editor,
/// unless it is `emacsclient` asked for a frame of its own. Other editors'
/// `-c`, as Vim's startup command, keeps them in the terminal.
fn in_terminal(program: &str, args: &[String]) -> bool {
    let Some(name) = Path::new(program).file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let new_frame = || (args.iter()).any(|a| matches!(a.as_str(), "-c" | "--create-frame"));
    TERMINAL_EDITORS.contains(&name) && !(name == "emacsclient" && new_frame())
}

/// `command` from `VISUAL` or `EDITOR`, if it is an editor Chasm knows that
/// is installed; a GUI one without the flags that make it wait.
fn known_editor(command: &str, probe: &impl Probe) -> Option<Opener> {
    let words = shlex::split(command)?;
    let (program, args) = words.split_first()?;
    let name = Path::new(program).file_name()?.to_str()?;
    if in_terminal(program, args) {
        return Some(Opener::Terminal(Launch {
            program: probe.executable(program)?,
            args: args.to_vec(),
        }));
    }
    if !GUI_EDITORS.contains(&name) {
        return None;
    }
    let program = probe.executable(program)?;
    let args = args
        .iter()
        .filter(|a| !matches!(a.as_str(), "-w" | "--wait" | "-f" | "--nofork"))
        .cloned()
        .collect();
    Some(Opener::App(Launch { program, args }))
}

/// The file system and the app's environment.
pub struct System {
    path: Vec<PathBuf>,
    home: Option<PathBuf>,
}

impl System {
    pub fn new() -> Self {
        let home = home_dir();
        let mut path: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        path.extend(
            EXTRA_DIRS
                .iter()
                .filter_map(|d| expand_tilde(d, home.as_deref())),
        );
        // A relative entry would depend on the app's working directory.
        path.retain(|d| d.is_absolute());
        Self { path, home }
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
            let path = expand_tilde(name, self.home.as_deref())?;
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
            .filter_map(|dir| expand_tilde(dir, self.home.as_deref()))
            .map(|dir| dir.join(format!("{name}.app")))
            .find(|p| p.is_dir())
    }
}

/// How long a launch has to fail; an editor still running by then has
/// opened, and keeps running while its window is open.
const LAUNCH_WAIT: Duration = Duration::from_secs(5);

/// The editor [`resolve`] picks from `configured`, the config file's
/// `editor`, and the app's environment.
pub fn choose(configured: Option<String>) -> Result<Opener, String> {
    resolve(&EditorEnv::from_process(configured), &System::new())
}

/// Opens `path`, a directory or a file, with `launch`, at `line` if the
/// editor takes one. Blocks for up to [`LAUNCH_WAIT`], so run it on a
/// thread of its own; the error names the command that failed.
pub fn launch(launch: &Launch, path: &Path, line: Option<u32>) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} doesn't exist", path.display()));
    }
    let name = launch.shell_line(path, line);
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

    fn launch(program: &str, args: &[&str]) -> Launch {
        Launch {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        }
    }

    fn app(program: &str, args: &[&str]) -> Result<Opener, String> {
        Ok(Opener::App(launch(program, args)))
    }

    fn terminal(program: &str, args: &[&str]) -> Result<Opener, String> {
        Ok(Opener::Terminal(launch(program, args)))
    }

    #[test]
    fn the_configured_editor_wins_and_is_taken_as_given() {
        let probe = fake(&[("myedit", "/bin/myedit"), ("zed", "/bin/zed")]);
        let e = env(Some("myedit --new-window --wait"), Some("zed"), None);
        assert_eq!(
            resolve(&e, &probe),
            app("/bin/myedit", &["--new-window", "--wait"])
        );
        // A broken setting is an error, not a fallback.
        assert!(resolve(&env(Some("nope"), Some("zed"), None), &probe).is_err());
        assert!(resolve(&env(Some("'unclosed"), None, None), &probe).is_err());
    }

    #[test]
    fn a_configured_terminal_editor_opens_in_a_terminal() {
        let probe = fake(&[
            ("nvim", "/opt/bin/nvim"),
            ("emacsclient", "/bin/emacsclient"),
        ]);
        let e = env(Some("nvim -p"), None, None);
        assert_eq!(resolve(&e, &probe), terminal("/opt/bin/nvim", &["-p"]));
        // An Emacs asked for a frame of its own has a window.
        let e = env(Some("emacsclient -c"), None, None);
        assert_eq!(resolve(&e, &probe), app("/bin/emacsclient", &["-c"]));
        // Vim's `-c` runs a command at startup, in the terminal.
        let e = env(Some("nvim -c 'set nowrap'"), None, None);
        assert_eq!(
            resolve(&e, &probe),
            terminal("/opt/bin/nvim", &["-c", "set nowrap"])
        );
    }

    #[test]
    fn visual_then_editor_names_the_editor_gui_or_terminal() {
        let probe = Fake {
            apps: vec!["Zed"],
            ..fake(&[
                ("nvim", "/opt/homebrew/bin/nvim"),
                ("code", "/opt/bin/code"),
                ("zed", "/bin/zed"),
            ])
        };
        // A terminal editor opens in a terminal.
        let e = env(None, Some("nvim"), Some("code"));
        assert_eq!(resolve(&e, &probe), terminal("/opt/homebrew/bin/nvim", &[]));
        let e = env(None, None, Some("nvim"));
        assert_eq!(resolve(&e, &probe), terminal("/opt/homebrew/bin/nvim", &[]));
        // A command Chasm doesn't know gives way to the next, and a GUI
        // editor loses its wait flag.
        let e = env(None, Some("my-wrapper"), Some("code --wait -n"));
        assert_eq!(resolve(&e, &probe), app("/opt/bin/code", &["-n"]));
        // An editor that isn't installed is passed over, for the defaults.
        let e = env(None, Some("subl -w"), Some("hx"));
        assert_eq!(resolve(&e, &probe), app("/bin/zed", &[]));
    }

    #[test]
    fn a_quoted_path_is_one_word() {
        let path = "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code";
        let probe = fake(&[("code", path)]);
        let e = env(None, Some(&format!("'{path}' --wait")), None);
        assert_eq!(resolve(&e, &probe), app(path, &[]));
    }

    #[test]
    fn a_default_needs_its_app_installed() {
        // A command on PATH without its app, such as a shim, is passed
        // over.
        let probe = Fake {
            apps: vec!["Visual Studio Code"],
            ..fake(&[("cursor", "/home/u/.local/bin/cursor")])
        };
        assert_eq!(
            resolve(&EditorEnv::default(), &probe),
            app(
                "/usr/bin/open",
                &["-a", "/Applications/Visual Studio Code.app"]
            )
        );
        // An installed app opens through its command when there is one.
        let probe = Fake {
            apps: vec!["Cursor", "Visual Studio Code"],
            ..fake(&[("cursor", "/bin/cursor"), ("code", "/bin/code")])
        };
        assert_eq!(
            resolve(&EditorEnv::default(), &probe),
            app("/bin/cursor", &[])
        );
        let shim_only = fake(&[("cursor", "/home/u/.local/bin/cursor")]);
        assert!(resolve(&EditorEnv::default(), &shim_only).is_err());
    }

    #[test]
    fn a_terminal_editor_opens_at_the_line_and_leaves_a_shell() {
        let line = |program: &str, l| launch(program, &[]).shell_line(Path::new("/c/a b.yaml"), l);
        assert_eq!(line("/bin/nvim", Some(7)), "/bin/nvim +7 '/c/a b.yaml'");
        assert_eq!(line("/bin/hx", Some(7)), "/bin/hx '/c/a b.yaml:7'");
        assert_eq!(line("/bin/nvim", None), "/bin/nvim '/c/a b.yaml'");
        assert_eq!(
            terminal_command(&launch("/bin/nvim", &["-p"]), Path::new("/w/repo"), None),
            "/bin/nvim -p /w/repo; exec \"${SHELL:-/bin/sh}\" -l"
        );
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
        assert_eq!(args("/bin/mate", Some(7)), ["/c/config.yaml"]);
        assert_eq!(args("/bin/zed", None), ["/c/config.yaml"]);
    }
}
