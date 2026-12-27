//! Running `xcodebuild`, with exact lines if they are asked for and as long
//! as the project compiles with them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::errors::{Error, errors, told};
use crate::overlay::{MODULE, Overlay, arch, hash};
use crate::project::{Container, scheme};
use crate::run::{AsItWas, Ran, Turn, xcodebuild};
use crate::settings;

/// What a build with exact lines exports, by which it is told from others.
const READ_SYMBOL: &str = "chasm_lines_read_1";

/// Times that targets are left out before all of them are.
const TRIES: usize = 3;

/// What is to be built.
#[derive(Clone, Debug)]
pub struct Asked {
    /// The project's directory: what is in it is its own code.
    pub root: PathBuf,
    pub container: Container,
    pub scheme: Option<String>,
    pub configuration: String,
    /// Further arguments for `xcodebuild`.
    pub extra: Vec<String>,
    /// Each view is to lead to its exact line.
    pub lines: bool,
}

/// A target that is built without exact lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Without {
    pub target: String,
    /// The compiler's words.
    pub why: String,
}

#[derive(Clone, Debug)]
pub struct Built {
    pub app: PathBuf,
    /// Its views lead to their exact lines.
    pub lines: bool,
    /// Targets that don't compile with them.
    pub without: Vec<Without>,
    /// Why there are none though they were asked for.
    pub why_not: Option<String>,
}

/// The build failed, and not for the sake of exact lines.
#[derive(Clone, Debug)]
pub struct Failed {
    /// The compiler's errors, or what else is wrong.
    pub why: String,
    pub log: Option<PathBuf>,
}

impl From<String> for Failed {
    fn from(why: String) -> Self {
        Self { why, log: None }
    }
}

/// Why something is built without exact lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Off {
    /// The compiler's words.
    pub why: String,
    /// What the file they are about held. Once it holds something else, it
    /// may compile.
    pub held: Option<String>,
}

impl Off {
    fn new(why: String) -> Self {
        Self {
            held: Self::holds(&why),
            why,
        }
    }

    /// Names the contents of the file that starts an error of the compiler.
    fn holds(why: &str) -> Option<String> {
        let path = Path::new(why.split(':').next()?);
        if !path.is_absolute() {
            return None;
        }
        Some(fs::read_to_string(path).map_or_else(|_| "gone".into(), |t| hash(&[&t])))
    }

    fn stands(&self) -> bool {
        self.held == Self::holds(&self.why)
    }
}

/// What is kept of a project's builds with exact lines.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The project, workspace or package. Once it is gone its builds are
    /// deleted.
    pub path: PathBuf,
    /// The module that the rest was found with. With another one everything
    /// is tried again.
    pub overlay: String,
    /// Targets that don't compile with it.
    pub off: BTreeMap<String, Off>,
    /// The project doesn't compile with it at all.
    pub all_off: Option<Off>,
}

const STATE: &str = "state.json";

impl State {
    /// Where the builds of the project, workspace or package at `path` are.
    pub fn home(builds: &Path, path: &Path) -> PathBuf {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let name: String = (name.chars())
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .take(32)
            .collect();
        builds.join(format!("{name}-{}", hash(&[&path.to_string_lossy()])))
    }

    pub fn read(home: &Path) -> Self {
        let text = fs::read_to_string(home.join(STATE)).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn write(&self, home: &Path) -> Result<(), String> {
        let fresh = home.join(format!(".{STATE}.{}", std::process::id()));
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        (fs::write(&fresh, text).and_then(|()| fs::rename(&fresh, home.join(STATE))))
            .map_err(|e| format!("{}: {e}", home.display()))
    }
}

/// Deletes the builds of projects that are gone.
fn tidy(builds: &Path) {
    for entry in fs::read_dir(builds).into_iter().flatten().flatten() {
        let home = entry.path();
        let state = home.join(STATE);
        // Only what is certain to be a project's builds, of one whose
        // parent is there: a volume that isn't mounted isn't gone.
        let root = state.is_file().then(|| State::read(&home).path);
        if let Some(root) = root.filter(|r| r.is_absolute())
            && !root.exists()
            && root.parent().is_some_and(Path::exists)
        {
            let _ = fs::remove_dir_all(&home);
        }
    }
}

/// Runs `xcodebuild` in a directory with arguments, and writes what it says
/// to a file.
type Run<'a> = dyn FnMut(&Path, &[String], &Path) -> Result<Ran, String> + 'a;

/// Builds `asked` in `builds`, where each project has a directory. `say` is
/// told what is going on, a sentence at a time.
pub fn build(asked: &Asked, builds: &Path, say: &mut dyn FnMut(&str)) -> Result<Built, Failed> {
    tidy(builds);
    let home = State::home(builds, asked.container.path());
    let overlay = asked.lines.then(|| Overlay::ready(&builds.join("module")));
    let turn = Turn::take(&home, say)?;
    let _was = AsItWas::note(&asked.container);
    let mut run = |dir: &Path, args: &[String], log: &Path| xcodebuild(&turn, dir, args, log);
    build_with(asked, &home, overlay, &mut run, say)
}

fn build_with(
    asked: &Asked,
    home: &Path,
    overlay: Option<Result<Overlay, String>>,
    run: &mut Run<'_>,
    say: &mut dyn FnMut(&str),
) -> Result<Built, Failed> {
    fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let mut state = State::read(home);
    asked.container.path().clone_into(&mut state.path);
    let mut asked = asked.clone();
    if asked.scheme.is_none() {
        let mut args = asked.container.args();
        args.extend(["-list".into(), "-json".into()]);
        let log = home.join("list.log");
        let listed = run(asked.container.dir(), &args, &log)?;
        if !listed.ok {
            return Err(failed(&listed, log));
        }
        asked.scheme = Some(scheme(&listed.log)?);
    }
    let mut why_not = None;
    let overlay = match overlay {
        None => None,
        Some(Ok(overlay)) => {
            if state.overlay != overlay.key {
                state.overlay.clone_from(&overlay.key);
                state.off.clear();
                state.all_off = None;
            }
            state.off.retain(|_, off| off.stands());
            state.all_off.take_if(|off| !off.stands());
            why_not = state.all_off.as_ref().map(|off| off.why.clone());
            state.all_off.is_none().then_some(overlay)
        }
        Some(Err(why)) => {
            why_not = Some(format!("Chasm's module for them can't be made: {why}"));
            None
        }
    };
    state.write(home)?;
    let build = Build {
        asked: &asked,
        home,
    };
    let mut built = match overlay {
        Some(overlay) => build.with_lines(&overlay, &mut state, run, say)?,
        None => build.plain(run)?,
    };
    built.why_not = built.why_not.or(why_not);
    state.write(home)?;
    Ok(built)
}

struct Build<'a> {
    asked: &'a Asked,
    home: &'a Path,
}

impl Build<'_> {
    fn plain(&self, run: &mut Run<'_>) -> Result<Built, Failed> {
        let ran = self.run("plain", None, run)?;
        if !ran.ok {
            return Err(self.failed("plain", &ran));
        }
        Ok(Built {
            app: self.app("plain", None, run)?,
            lines: false,
            without: Vec::new(),
            why_not: None,
        })
    }

    fn with_lines(
        &self,
        overlay: &Overlay,
        state: &mut State,
        run: &mut Run<'_>,
        say: &mut dyn FnMut(&str),
    ) -> Result<Built, Failed> {
        let theirs = self.their_settings();
        let theirs_text = theirs.as_deref().map(fs::read_to_string);
        let theirs_text = theirs_text.and_then(Result::ok).unwrap_or_default();
        let mut found: BTreeMap<String, Off> = BTreeMap::new();
        for _ in 0..TRIES {
            let off = state.off.keys().chain(found.keys()).cloned().collect();
            let text = settings::text(&self.asked.root, overlay, &off, theirs.as_deref());
            let settings = self.settings(&text, &theirs_text)?;
            let ran = self.run("lines", Some(&settings), run)?;
            if ran.ok {
                let app = self.app("lines", Some(&settings), run)?;
                state.off.append(&mut found);
                let without: Vec<Without> = (state.off.iter())
                    .map(|(target, off)| Without {
                        target: target.clone(),
                        why: off.why.clone(),
                    })
                    .collect();
                let lines = has_lines(&app);
                let none = "none of the project's own code was compiled with them. The \
                            configuration may be one that optimises, or OTHER_SWIFT_FLAGS may be \
                            set without $(inherited)";
                return Ok(Built {
                    app,
                    lines,
                    without,
                    why_not: (!lines).then(|| none.to_owned()),
                });
            }
            let new: Vec<(String, Off)> = failed_targets(&ran.log)
                .into_iter()
                .filter(|t| !off.contains(t))
                .map(|t| {
                    let off = Off::new(error_of(&ran.log, &t));
                    (t, off)
                })
                .collect();
            if new.is_empty() {
                let errors = errors(&ran.log);
                let ours = |e: &Error| e.mentions(MODULE) || e.mentions("_ChasmTagged");
                if errors.iter().any(|e| !e.only_output) && !errors.iter().any(ours) {
                    // It fails in the same place without the module.
                    return Err(self.failed("lines", &ran));
                }
                break;
            }
            let names: Vec<&str> = new.iter().map(|(t, _)| t.as_str()).collect();
            say(&format!(
                "{} didn't compile with exact lines. Trying without them there.",
                names.join(", ")
            ));
            found.extend(new);
        }
        say("The build failed with exact lines. Trying a plain one.");
        let mut built = self.plain(run)?;
        let why = found.into_values().next();
        let off = why.unwrap_or_else(|| Off::new("it fails to link".into()));
        built.why_not = Some(off.why.clone());
        state.all_off = Some(off);
        Ok(built)
    }

    fn run(&self, kind: &str, settings: Option<&Path>, run: &mut Run<'_>) -> Result<Ran, Failed> {
        let args = self.args(kind, settings, &["build"]);
        Ok(run(self.asked.container.dir(), &args, &self.log(kind))?)
    }

    /// The arguments that have `xcodebuild` do `what` with a kind of build.
    fn args(&self, kind: &str, settings: Option<&Path>, what: &[&str]) -> Vec<String> {
        let asked = self.asked;
        let derived = self.home.join(kind);
        let path = |p: PathBuf| p.display().to_string();
        let mut args: Vec<String> = what.iter().map(|w| (*w).to_owned()).collect();
        args.extend(asked.container.args());
        args.extend([
            "-scheme".to_owned(),
            asked.scheme.clone().unwrap_or_default(),
            "-configuration".to_owned(),
            asked.configuration.clone(),
            "-derivedDataPath".to_owned(),
            path(derived),
            // Both kinds of build use the same checkouts.
            "-clonedSourcePackagesDirPath".to_owned(),
            path(self.home.join("packages")),
        ]);
        let mut extra = asked.extra.clone();
        let has = |extra: &[String], name: &str| extra.iter().any(|a| a.starts_with(name));
        if !has(&extra, "-destination") && !has(&extra, "-sdk") {
            args.extend([
                "-destination".into(),
                "generic/platform=iOS Simulator".into(),
            ]);
        }
        if !has(&extra, "ARCHS=") {
            args.push(format!("ARCHS={}", arch()));
        }
        if let Some(settings) = settings {
            // Ours includes theirs.
            if let Some(at) = extra.iter().position(|a| a == "-xcconfig") {
                extra.drain(at..(at + 2).min(extra.len()));
            }
            args.extend(["-xcconfig".into(), settings.display().to_string()]);
        }
        args.extend(extra);
        args
    }

    /// Writes the settings to a file. Xcode goes on with what it read before
    /// from a file of the same name, so other settings get another name.
    fn settings(&self, text: &str, theirs: &str) -> Result<PathBuf, String> {
        let name = format!("lines-{}.xcconfig", hash(&[text, theirs]));
        for entry in fs::read_dir(self.home).into_iter().flatten().flatten() {
            let old = entry.file_name();
            let old = old.to_string_lossy();
            if old.starts_with("lines-") && old.ends_with(".xcconfig") && *old != name {
                let _ = fs::remove_file(entry.path());
            }
        }
        let path = self.home.join(name);
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    fn log(&self, kind: &str) -> PathBuf {
        self.home.join(format!("{kind}.log"))
    }

    /// The settings file that the user names among the arguments.
    fn their_settings(&self) -> Option<PathBuf> {
        let extra = &self.asked.extra;
        let at = extra.iter().position(|a| a == "-xcconfig")?;
        std::path::absolute(extra.get(at + 1)?).ok()
    }

    fn failed(&self, kind: &str, ran: &Ran) -> Failed {
        failed(ran, self.log(kind))
    }

    /// The app that was built, as the project's settings name it: others can
    /// lie beside it from before.
    fn app(
        &self,
        kind: &str,
        settings: Option<&Path>,
        run: &mut Run<'_>,
    ) -> Result<PathBuf, Failed> {
        let args = self.args(kind, settings, &["-showBuildSettings", "-json"]);
        let log = self.home.join(format!("{kind}-settings.log"));
        let told = run(self.asked.container.dir(), &args, &log)?;
        let scheme = self.asked.scheme.as_deref().unwrap_or_default();
        let mut apps = settings::apps(&told.log)
            .filter(|_| told.ok)
            .ok_or(Failed {
                why: "xcodebuild doesn't tell where the app is that it built".into(),
                log: Some(log),
            })?;
        if apps.len() > 1 {
            // The one of the scheme's name.
            let named = |p: &PathBuf| p.file_stem().is_some_and(|n| n.to_string_lossy() == scheme);
            if let Some(at) = apps.iter().position(named) {
                apps = vec![apps.swap_remove(at)];
            }
        }
        match &apps[..] {
            [] => {
                Err(format!("the scheme {scheme} built, but makes no app for the simulator").into())
            }
            [app] if app.is_dir() => Ok(app.clone()),
            [app] => {
                Err(format!("the scheme {scheme} built, but left no {}", app.display()).into())
            }
            several => {
                let paths: Vec<String> = several.iter().map(|p| p.display().to_string()).collect();
                Err(format!("several apps were built:\n{}", paths.join("\n")).into())
            }
        }
    }
}

/// What to say of a build that failed, which wrote `log`.
fn failed(ran: &Ran, log: PathBuf) -> Failed {
    let mut why = told(&errors(&ran.log));
    if why.is_empty() {
        let last: Vec<&str> = ran.log.trim_end().lines().rev().take(8).collect();
        why = last.into_iter().rev().collect::<Vec<_>>().join("\n");
    }
    Failed {
        why,
        log: Some(log),
    }
}

/// The files with an app's own code.
fn code(app: &Path) -> Vec<PathBuf> {
    let files = |dir: &Path| {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.path()).collect::<Vec<_>>()
    };
    let is_code = |p: &PathBuf| p.is_file() && p.extension().is_none_or(|e| e == "dylib");
    let mut code: Vec<PathBuf> = files(app).into_iter().filter(is_code).collect();
    for framework in files(&app.join("Frameworks")) {
        let file = framework.join(framework.file_stem().unwrap_or_default());
        code.extend(Some(file).filter(is_code));
    }
    code.sort();
    code
}

/// Whether some of an app's code was compiled with the module.
fn has_lines(app: &Path) -> bool {
    let symbol = READ_SYMBOL.as_bytes();
    let holds = |bytes: Vec<u8>| bytes.windows(symbol.len()).any(|w| w == symbol);
    code(app).iter().any(|p| fs::read(p).is_ok_and(holds))
}

/// The targets of the commands that failed.
fn failed_targets(log: &str) -> BTreeSet<String> {
    let failed = log.rsplit_once("The following build commands failed:");
    let failed = failed.map_or("", |(_, rest)| rest);
    (failed.lines())
        .filter_map(|l| {
            let (_, rest) = l.split_once("(in target '")?;
            Some(rest.split_once('\'')?.0.to_owned())
        })
        .collect()
}

/// The error in the code of `target` that says most: one about a tag, else
/// the first.
fn error_of(log: &str, target: &str) -> String {
    let mark = format!("(in target '{target}'");
    let commands: Vec<&str> = log.lines().filter(|l| l.contains(&mark)).collect();
    let errors: Vec<String> = errors(log).into_iter().map(|e| e.head).collect();
    let of_target = |e: &&String| {
        let file = e.split(':').next().unwrap_or_default().replace(' ', "\\ ");
        file.starts_with('/') && commands.iter().any(|c| c.contains(&file))
    };
    let own: Vec<&String> = errors.iter().filter(of_target).collect();
    let tag = own.iter().find(|e| e.contains("_ChasmTagged"));
    let first = tag.or(own.first()).copied().or(errors.first()).cloned();
    first.unwrap_or_else(|| "the compiler gave no reason".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: &str = "/w/Env/A.swift:3:5: error: cannot convert\n   |  `- error: cannot convert\n\
        The following build commands failed:\n\
        \tSwiftCompile normal arm64 /w/Env/A.swift (in target 'Env' from project 'Env')\n(1 failure)\n";
    const BOTH: &str = "/w/App.swift:1:1: error: one\n/w/En v/A.swift:2:1: error: vague\n\
        /w/En v/A.swift:3:5: error: cannot convert _ChasmTagged<Text>\n\
        \tSwiftCompile normal arm64 /w/App.swift (in target 'App' from project 'App')\n\
        \tSwiftCompile normal arm64 /w/En\\ v/A.swift (in target 'Env' from project 'Env')\n";
    const LINK: &str = "ld: error: Undefined symbol of ChasmLines\n\
        The following build commands failed:\n\tBuilding project App\n";

    struct Bench {
        /// What the project calls its app.
        product: &'static str,
        dir: tempfile::TempDir,
        ran: Vec<Vec<String>>,
        said: Vec<String>,
    }

    impl Bench {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("root/App.xcodeproj")).unwrap();
            Self {
                product: "App",
                dir,
                ran: Vec::new(),
                said: Vec::new(),
            }
        }

        fn home(&self) -> PathBuf {
            self.dir.path().join("home")
        }

        /// Builds with an `xcodebuild` that fails with what `fails` says of
        /// the kind of build and its settings.
        fn build(
            &mut self,
            lines: bool,
            fails: impl Fn(&str, &str) -> Option<&'static str>,
        ) -> Result<Built, Failed> {
            let root = self.dir.path().join("root");
            let asked = Asked {
                container: Container::find(&root).unwrap(),
                root,
                scheme: Some("App".into()),
                configuration: "Debug".into(),
                extra: Vec::new(),
                lines,
            };
            let overlay = Overlay {
                dir: "/overlay".into(),
                key: "1".into(),
            };
            let home = self.home();
            let ran = &mut self.ran;
            let product = format!("{}.app", self.product);
            let mut run = |_: &Path, args: &[String], _: &Path| {
                let after = |name: &str| {
                    let at = args.iter().position(|a| a == name)?;
                    Some(PathBuf::from(&args[at + 1]))
                };
                let derived = after("-derivedDataPath").unwrap();
                let products = derived.join("Build/Products/Debug-iphonesimulator");
                if args[0] == "-showBuildSettings" {
                    let target = |kind: &str, platform: &str, name: &str| {
                        serde_json::json!({"action": "build", "target": "App", "buildSettings": {
                            "PRODUCT_TYPE": format!("com.apple.product-type.{kind}"),
                            "PLATFORM_NAME": platform, "TARGET_BUILD_DIR": products,
                            "FULL_PRODUCT_NAME": name,
                        }})
                    };
                    let all = [
                        target("framework", "iphonesimulator", "Kit.framework"),
                        target("application", "watchsimulator", "Watch.app"),
                        target("application", "iphonesimulator", &product),
                    ];
                    let log = format!(
                        "2026-12-24 xcodebuild[1:2] a note\n{}",
                        serde_json::json!(all)
                    );
                    return Ok(Ran { ok: true, log });
                }
                ran.push(args.to_vec());
                let settings = after("-xcconfig").map(|s| fs::read_to_string(s).unwrap());
                let kind = derived.file_name().unwrap().to_str().unwrap();
                let log = fails(kind, &settings.unwrap_or_default());
                if log.is_none() {
                    let app = products.join(&product);
                    fs::create_dir_all(&app).unwrap();
                    // An earlier build of another configuration.
                    let other = derived.join("Build/Products/Release-iphonesimulator/App.app");
                    fs::create_dir_all(other).unwrap();
                    let code = if kind == "lines" { READ_SYMBOL } else { "" };
                    fs::write(app.join("App"), code).unwrap();
                }
                Ok(Ran {
                    ok: log.is_none(),
                    log: log.unwrap_or_default().into(),
                })
            };
            let said = &mut self.said;
            let mut say = |s: &str| said.push(s.to_owned());
            let overlay = lines.then_some(Ok(overlay));
            build_with(&asked, &home, overlay, &mut run, &mut say)
        }
    }

    #[test]
    fn a_plain_build_knows_nothing_of_the_module() {
        let mut bench = Bench::new();
        let built = bench.build(false, |_, _| None).unwrap();
        assert!(!built.lines && built.why_not.is_none());
        assert!(!bench.ran[0].iter().any(|a| a == "-xcconfig"));
    }

    #[test]
    fn an_app_left_from_before_its_name_changed_isnt_taken() {
        let mut bench = Bench::new();
        let built = bench.build(false, |_, _| None).unwrap();
        assert!(built.app.ends_with("App.app"));
        bench.product = "App Dev";
        let built = bench.build(false, |_, _| None).unwrap();
        assert!(built.app.ends_with("App Dev.app"), "{built:?}");
    }

    #[test]
    fn a_target_that_fails_with_the_module_goes_without() {
        let mut bench = Bench::new();
        let fails = |_: &str, s: &str| (!s.contains("CHASM_LINES_OFF_Env")).then_some(ENV);
        let built = bench.build(true, fails).unwrap();
        assert!(built.lines);
        assert!(built.app.ends_with("Debug-iphonesimulator/App.app"));
        let why = "/w/Env/A.swift:3:5: error: cannot convert".to_owned();
        let target = "Env".to_owned();
        assert_eq!(built.without, [Without { target, why }]);
        assert_eq!((bench.ran.len(), bench.said.len()), (2, 1));
        // The next build knows.
        bench.build(true, fails).unwrap();
        assert_eq!(bench.ran.len(), 3);
    }

    #[test]
    fn a_target_is_tried_again_once_its_file_changed() {
        let mut bench = Bench::new();
        let file = bench.dir.path().join("A.swift");
        fs::write(&file, "one").unwrap();
        let why = format!("{}:3:5: error: cannot convert", file.display());
        let mut off = Off::new(why.clone());
        assert!(off.stands());
        let key = "1".to_owned();
        let state = |off: &Off| State {
            overlay: key.clone(),
            all_off: Some(off.clone()),
            ..State::default()
        };
        fs::create_dir_all(bench.home()).unwrap();
        state(&off).write(&bench.home()).unwrap();
        let built = bench.build(true, |_, _| None).unwrap();
        assert_eq!((built.lines, built.why_not), (false, Some(why)));
        fs::write(&file, "two").unwrap();
        assert!(!off.stands());
        assert!(bench.build(true, |_, _| None).unwrap().lines);
        // An error that is about no file stands.
        off = Off::new("it fails to link".into());
        assert!(off.stands());
    }

    #[test]
    fn each_target_is_told_its_own_error() {
        assert_eq!(
            error_of(BOTH, "Env"),
            "/w/En v/A.swift:3:5: error: cannot convert _ChasmTagged<Text>"
        );
        assert_eq!(error_of(BOTH, "App"), "/w/App.swift:1:1: error: one");
    }

    #[test]
    fn an_error_of_the_users_is_told_as_theirs() {
        let mut bench = Bench::new();
        let failed = bench.build(true, |_, _| Some(ENV)).unwrap_err();
        assert_eq!(
            failed.why,
            "/w/Env/A.swift:3:5: error: cannot convert\n   |  `- error: cannot convert"
        );
        assert_eq!(bench.ran.len(), 2);
        // It isn't held against the target.
        assert_eq!(State::read(&bench.home()).off, BTreeMap::new());
    }

    #[test]
    fn what_fails_only_with_the_module_is_built_without() {
        let mut bench = Bench::new();
        let fails = |kind: &str, _: &str| (kind == "lines").then_some(LINK);
        let built = bench.build(true, fails).unwrap();
        assert!(!built.lines && built.why_not.is_some());
        assert_eq!(bench.ran.len(), 2);
        let built = bench.build(true, fails).unwrap();
        assert!(built.why_not.is_some());
        assert_eq!(bench.ran.len(), 3);
    }

    #[test]
    fn output_that_names_no_error_isnt_held_against_the_project() {
        const SCRIPT: &str = "PhaseScriptExecution Check /d/S.sh (in target 'App' from project 'App')\n\
            unexpected flags\nCommand PhaseScriptExecution failed with a nonzero exit code\n\
            The following build commands failed:\n\
            \tPhaseScriptExecution Check /d/S.sh (in target 'App' from project 'App')\n";
        let mut bench = Bench::new();
        let fails = |kind: &str, _: &str| (kind == "lines").then_some(SCRIPT);
        let built = bench.build(true, fails).unwrap();
        assert!(!built.lines && built.why_not.is_some());
    }

    #[test]
    fn builds_of_a_project_that_is_gone_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let home = State::home(dir.path(), &root);
        fs::create_dir_all(&home).unwrap();
        let state = State {
            path: root.clone(),
            ..State::default()
        };
        state.write(&home).unwrap();
        fs::create_dir(dir.path().join("module")).unwrap();
        fs::create_dir(&root).unwrap();
        tidy(dir.path());
        assert!(home.exists());
        fs::remove_dir(&root).unwrap();
        tidy(dir.path());
        assert!(!home.exists() && dir.path().join("module").exists());
    }
}
