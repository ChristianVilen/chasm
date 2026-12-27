//! Which projects are for devices: those that build for iOS. The app offers
//! a device in them.
//!
//! A project is looked through once, a few levels deep and up to
//! [`DIRS`] directories, for what Xcode, XcodeGen, Tuist, Expo or React
//! Native build from. From then on only the times of what was read are
//! compared, and it is looked through again once something else is there.
//!
//! A disk may not answer, so each project is read on a thread of its own
//! ([`Asks`]). What was found of one stands until something else is.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Instant, SystemTime};

use chasm_catalog::Tools;
use chasm_protocol::ProjectId;
use rusqlite::Connection;

use super::core::{Core, State, lock};
use crate::asks::{Asks, limit};

/// How far below a project's directory is looked, as in `apps/mobile/ios`.
const DEPTH: usize = 3;
/// Directories read of a project, those higher up first.
const DIRS: usize = 400;
/// Entries read of a directory.
const ENTRIES: usize = 5000;
/// How much of a file is read.
const FILE: u64 = 16 << 20;
/// Directories with what others made.
const NOT_OURS: [&str; 9] = [
    "Pods",
    "Carthage",
    "node_modules",
    "DerivedData",
    "SourcePackages",
    "vendor",
    "build",
    "target",
    "dist",
];
/// Where Tuist has what the manifests of a project share.
const HELPERS: &str = "ProjectDescriptionHelpers";

/// What is known of the projects.
#[derive(Default)]
pub(super) struct Builds {
    asks: Asks<String, ()>,
    found: Arc<Mutex<HashMap<String, Arc<Look>>>>,
}

impl Builds {
    /// The projects that are for devices, by their IDs.
    pub fn for_devices(&self) -> Vec<ProjectId> {
        let found = lock(&self.found);
        let ids = (found.iter()).filter(|(_, look)| look.is_ios);
        let ids: BTreeSet<&String> = ids.map(|(id, _)| id).collect();
        ids.into_iter().cloned().map(ProjectId).collect()
    }
}

/// A registered project's directory.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Project {
    root: PathBuf,
    git_dir: Option<PathBuf>,
}

/// The projects but for Home, whose directory is all of the user's.
fn projects(db: &Connection) -> rusqlite::Result<Vec<(String, Project)>> {
    db.prepare("SELECT project_id, root, common_git_dir FROM projects WHERE kind <> 'home'")?
        .query_map([], |r| {
            let project = Project {
                root: PathBuf::from(r.get::<_, String>(1)?),
                git_dir: r.get::<_, Option<String>>(2)?.map(PathBuf::from),
            };
            Ok((r.get(0)?, project))
        })?
        .collect()
}

impl Core {
    /// Has the projects looked at when that is due.
    pub(super) fn look_at_projects(self: &Arc<Self>, st: &mut State) {
        if !st.enabled || st.looking || Instant::now() < st.look_at {
            return;
        }
        st.looking = true;
        let core = self.clone();
        thread::spawn(move || {
            core.look_at_each();
            let mut st = core.state();
            st.looking = false;
            st.look_at = Instant::now() + core.t.projects;
        });
    }

    fn look_at_each(self: &Arc<Self>) {
        let projects = projects(&self.db());
        let Ok(projects) = projects else { return };
        lock(&self.builds.found).retain(|id, _| projects.iter().any(|(p, _)| p == id));
        let until = Instant::now() + limit();
        let asked: Vec<_> = (projects.into_iter())
            .map(|(id, project)| {
                // One that is stuck mustn't keep all this.
                let (core, of) = (Arc::downgrade(self), id.clone());
                (self.builds.asks).begin(id, until, move |deadline| {
                    look_at(&core, &of, &project, deadline);
                })
            })
            .collect();
        for asked in asked {
            self.builds.asks.wait(asked);
        }
        // Those that are gone.
        self.changed();
    }
}

/// Looks at `project` and publishes what is new at once: others may take
/// longer.
fn look_at(core: &Weak<Core>, id: &str, project: &Project, deadline: Instant) {
    let found = match core.upgrade() {
        Some(core) => core.builds.found.clone(),
        None => return,
    };
    let last = lock(&found).get(id).cloned();
    if last.as_ref().is_some_and(|last| last.stands(project)) {
        return;
    }
    let Some(look) = Look::at(project, &Tools::inherit(), deadline) else {
        return;
    };
    let news = last.is_some_and(|last| last.is_ios) != look.is_ios;
    lock(&found).insert(id.to_owned(), Arc::new(look));
    if let Some(core) = core.upgrade().filter(|_| news) {
        core.changed();
    }
}

type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// What a project was seen to be, and what that was read from.
struct Look {
    project: Project,
    is_ios: bool,
    dirs: Vec<(PathBuf, Mutex<Stamp>, Dir)>,
    files: Vec<(PathBuf, Stamp)>,
}

impl Look {
    /// `None` if the project's directory can't be read.
    fn at(project: &Project, tools: &Tools, deadline: Instant) -> Option<Self> {
        let mut look = Self {
            project: project.clone(),
            is_ios: false,
            dirs: Vec::new(),
            files: Vec::new(),
        };
        fs::read_dir(&project.root).ok()?;
        look.is_ios = (look.checkouts().iter()).any(|root| look.through(root, tools, deadline));
        Some(look)
    }

    /// The project's main checkout, or the others where it has none, as in
    /// a bare repository.
    fn checkouts(&mut self) -> Vec<PathBuf> {
        let Project { root, git_dir } = &self.project;
        let Some(git_dir) = git_dir.as_ref().filter(|dir| *dir == root) else {
            return vec![root.clone()];
        };
        let linked = git_dir.join("worktrees");
        let stamp = stamp(&linked);
        let names = fs::read_dir(&linked).into_iter().flatten().flatten();
        let mut roots: Vec<PathBuf> = names
            .filter_map(|e| fs::read_to_string(e.path().join("gitdir")).ok())
            .filter_map(|dot_git| Some(Path::new(dot_git.trim()).parent()?.to_owned()))
            .collect();
        roots.sort();
        self.files.push((linked, stamp));
        roots
    }

    /// Whether something in or below `root` builds for iOS.
    fn through(&mut self, root: &Path, tools: &Tools, deadline: Instant) -> bool {
        let ignores = root.join(".gitignore");
        self.files.push((ignores.clone(), stamp(&ignores)));
        let mut level = vec![root.to_owned()];
        for depth in 0..=DEPTH {
            let mut inside = Vec::new();
            for path in level {
                if self.dirs.len() >= DIRS || Instant::now() >= deadline {
                    return false;
                }
                let stamp = stamp(&path);
                let dir = Dir::read(&path, depth == 0);
                inside.extend(dir.inside.iter().map(|name| path.join(name)));
                let marks: Vec<PathBuf> = dir.marks.iter().map(|m| path.join(m)).collect();
                self.dirs.push((path, Mutex::new(stamp), dir));
                for mark in marks {
                    self.files.push((mark.clone(), self::stamp(&mark)));
                    if builds_for_ios(&mark) {
                        return true;
                    }
                }
            }
            if depth < DEPTH && self.project.git_dir.is_some() {
                inside = without_ignored(root, inside, tools, deadline);
            }
            level = inside;
        }
        false
    }

    /// Whether looking again would find the same. A directory in which
    /// only other files came or went is read, and no other.
    fn stands(&self, project: &Project) -> bool {
        let same_dir = |(path, seen, dir): &(PathBuf, Mutex<Stamp>, Dir)| {
            let now = stamp(path);
            let mut seen = lock(seen);
            if *seen == now {
                return true;
            }
            *seen = now;
            let is_root = self.is_root(path);
            Dir::read(path, is_root) == *dir
        };
        self.project == *project
            && self.files.iter().all(|(path, seen)| stamp(path) == *seen)
            && self.dirs.iter().all(same_dir)
    }

    fn is_root(&self, path: &Path) -> bool {
        // Each checkout has its .gitignore among the files.
        let ignores = path.join(".gitignore");
        self.files.iter().any(|(file, _)| *file == ignores)
    }
}

/// What counts of a directory, by name.
#[derive(Debug, Default, PartialEq, Eq)]
struct Dir {
    /// Files that say what is built.
    marks: BTreeSet<PathBuf>,
    /// Directories to look into.
    inside: BTreeSet<PathBuf>,
}

impl Dir {
    fn read(path: &Path, is_root: bool) -> Self {
        let mut dir = Self::default();
        let helpers = path.file_name().is_some_and(|name| name == HELPERS);
        let entries = fs::read_dir(path).into_iter().flatten().flatten();
        for entry in entries.take(ENTRIES) {
            // Not what a link leads to.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let os_name = entry.file_name();
            let name = os_name.to_string_lossy();
            if kind.is_file() {
                let mark = matches!(
                    &*name,
                    "package.json" | "Project.swift" | "project.yml" | "project.yaml"
                );
                if mark || helpers && name.ends_with(".swift") {
                    dir.marks.insert(os_name.into());
                }
            } else if !kind.is_dir() {
                continue;
            } else if name == ".git" && !is_root {
                // A repository of its own.
                return Self::default();
            } else if name.ends_with(".xcodeproj") {
                dir.marks
                    .insert(Path::new(&os_name).join("project.pbxproj"));
            } else if !name.starts_with('.')
                && !name.ends_with(".xcworkspace")
                && !NOT_OURS.contains(&&*name)
            {
                dir.inside.insert(os_name.into());
            }
        }
        dir
    }
}

/// `paths` below `root` without those that its repository ignores.
fn without_ignored(
    root: &Path,
    mut paths: Vec<PathBuf>,
    tools: &Tools,
    deadline: Instant,
) -> Vec<PathBuf> {
    paths.truncate(DIRS);
    if paths.is_empty() {
        return paths;
    }
    let mut git = tools.command(&tools.git);
    git.current_dir(root)
        .args(["-c", "core.quotePath=false", "check-ignore", "--"])
        .args(paths.iter().filter_map(|p| p.strip_prefix(root).ok()));
    let Ok(Some(told)) = chasm_catalog::proc::output_by(&mut git, deadline) else {
        return paths;
    };
    let told = String::from_utf8_lossy(&told.stdout);
    let ignored: BTreeSet<PathBuf> = told.lines().map(|line| root.join(line)).collect();
    paths.retain(|p| !ignored.contains(p));
    paths
}

/// Whether what `file` describes builds for iOS.
fn builds_for_ios(file: &Path) -> bool {
    let mut text = Vec::new();
    let read = fs::File::open(file).and_then(|f| f.take(FILE).read_to_end(&mut text));
    if read.is_err() {
        return false;
    }
    let text = String::from_utf8_lossy(&text);
    match file.extension().and_then(|e| e.to_str()) {
        Some("pbxproj") => xcode(&text),
        Some("json") => package(&text),
        Some("yml" | "yaml") => xcodegen(&text),
        Some("swift") => tuist(&text),
        _ => false,
    }
}

/// An Xcode project's `project.pbxproj`. Its targets say what they are for
/// by their SDK or their platforms, or leave that to files of settings.
fn xcode(text: &str) -> bool {
    let mut any = false;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        let key = key.trim().trim_start_matches('"');
        if key.starts_with("SDKROOT") || key.starts_with("SUPPORTED_PLATFORMS") {
            if value.contains("iphone") {
                return true;
            }
            // `auto` goes by the platforms.
            any |= !value.contains("auto");
        }
    }
    !any && ["IPHONEOS_DEPLOYMENT_TARGET", "TARGETED_DEVICE_FAMILY"]
        .iter()
        .any(|key| text.contains(key))
}

/// A `package.json` that depends on Expo or React Native.
fn package(text: &str) -> bool {
    let Ok(package) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    ["dependencies", "devDependencies"].iter().any(|of| {
        ["expo", "react-native"]
            .iter()
            .any(|name| package[of].get(name).is_some())
    })
}

/// XcodeGen's `project.yml`.
fn xcodegen(text: &str) -> bool {
    use serde_yaml_ng::Value;
    let Ok(spec) = serde_yaml_ng::from_str::<Value>(text) else {
        return false;
    };
    let is_ios = |v: &Value| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("ios"));
    let names_ios = |v: &Value| match v {
        Value::Sequence(several) => several.iter().any(is_ios),
        one => is_ios(one),
    };
    ["targets", "targetTemplates"].iter().any(|of| {
        let targets = spec.get(of).and_then(Value::as_mapping);
        targets.into_iter().flatten().any(|(_, target)| {
            ["platform", "supportedDestinations"]
                .iter()
                .any(|key| target.get(key).is_some_and(names_ios))
        })
    })
}

/// One of Tuist's manifests, or what they share.
fn tuist(text: &str) -> bool {
    let mut code = text.lines().map(|line| {
        let line = line.trim_start();
        line.split_once("//").map_or(line, |(code, _)| code)
    });
    let names = |line: &str| {
        [".iOS", ".iPhone", ".iPad"]
            .iter()
            .any(|n| line.contains(n))
    };
    text.contains("import ProjectDescription") && code.any(names)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const IOS: &str = "\t\t\t\tSDKROOT = iphoneos;\n";
    const MAC: &str = "\t\t\t\tMACOSX_DEPLOYMENT_TARGET = 15.0;\n\t\t\t\tSDKROOT = macosx;\n";

    struct Dirs(tempfile::TempDir);

    impl Dirs {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn with(files: &[(&str, &str)]) -> Self {
            let dirs = Self::new();
            files.iter().for_each(|(path, text)| dirs.write(path, text));
            dirs
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn git(&self, args: &[&str]) {
            let mut git = std::process::Command::new("git");
            let done = git.current_dir(self.0.path()).args(args).output().unwrap();
            assert!(done.status.success(), "{done:?}");
        }

        fn project(&self) -> Project {
            let root = self.0.path().to_owned();
            let git_dir = Some(root.join(".git")).filter(|dir| dir.is_dir());
            Project { root, git_dir }
        }

        fn look(&self) -> Look {
            let deadline = Instant::now() + Duration::from_secs(60);
            Look::at(&self.project(), &Tools::inherit(), deadline).unwrap()
        }
    }

    fn is_ios(files: &[(&str, &str)]) -> bool {
        Dirs::with(files).look().is_ios
    }

    #[test]
    fn an_xcode_project_counts_by_its_targets_wherever_it_is() {
        for dir in ["", "ios/", "apple/", "apps/mobile/ios/"] {
            let file = format!("{dir}App.xcodeproj/project.pbxproj");
            assert!(is_ios(&[(&file, IOS)]), "{dir}");
            assert!(!is_ios(&[(&file, MAC)]), "{dir}");
        }
        assert!(!is_ios(&[("a/b/c/d/App.xcodeproj/project.pbxproj", IOS)]));
        assert!(!is_ios(&[("src/main.rs", IOS), ("README.md", IOS)]));

        let several = "SDKROOT = auto;\nSUPPORTED_PLATFORMS = \"iphoneos iphonesimulator macosx\";";
        assert!(xcode(several));
        assert!(!xcode("SDKROOT = auto;\nSUPPORTED_PLATFORMS = macosx;"));
        // Left over from what it was made from.
        assert!(!xcode(&format!("{MAC}IPHONEOS_DEPLOYMENT_TARGET = 17.0;")));
        // A Mac app beside one for iOS.
        assert!(xcode(&format!("{MAC}{IOS}")));
        // The SDK is in a file of settings.
        assert!(xcode("TARGETED_DEVICE_FAMILY = \"1,2\";"));
        assert!(!xcode("PRODUCT_NAME = Tool;"));
    }

    #[test]
    fn a_project_that_is_yet_to_be_generated_counts() {
        let yml = |platform: &str| format!("name: App\ntargets:\n  App:\n    {platform}\n");
        for platform in [
            "platform: iOS",
            "platform: [macOS, iOS]",
            "platform: auto\n    supportedDestinations: [iOS, macOS]",
        ] {
            assert!(is_ios(&[("project.yml", &yml(platform))]), "{platform}");
        }
        assert!(!is_ios(&[("project.yml", &yml("platform: macOS"))]));
        assert!(!is_ios(&[("project.yml", "ios: true\ntargets: [ios]")]));

        let swift = |of: &str| format!("import ProjectDescription\nlet project = {of}\n");
        assert!(is_ios(&[(
            "Project.swift",
            &swift("[.target(destinations: .iOS)]")
        )]));
        assert!(!is_ios(&[(
            "Project.swift",
            &swift("[.target(destinations: .macOS)] // .iOS")
        )]));
        let shared = "Tuist/ProjectDescriptionHelpers/App.swift";
        assert!(is_ios(&[
            ("Project.swift", &swift("Project.app()")),
            (shared, &swift("Destinations.iOS")),
        ]));
    }

    #[test]
    fn a_package_counts_by_what_it_depends_on() {
        let on = |name: &str| format!(r#"{{"dependencies": {{"{name}": "1.0.0"}}}}"#);
        for name in ["expo", "react-native"] {
            assert!(is_ios(&[("package.json", &on(name))]), "{name}");
            assert!(is_ios(&[("apps/mobile/package.json", &on(name))]), "{name}");
        }
        assert!(!is_ios(&[("package.json", &on("react"))]));
        assert!(!is_ios(&[("package.json", r#"{"name": "expo"}"#)]));
    }

    #[test]
    fn what_isn_t_the_project_s_own_doesn_t_count() {
        let app = |dir: &str| (format!("{dir}/App.xcodeproj/project.pbxproj"), IOS);
        for dir in ["node_modules/lib/ios", "Pods", ".cache/app"] {
            let (path, text) = app(dir);
            assert!(!is_ios(&[(&path, text)]), "{dir}");
        }
        // Another repository, and what this one ignores.
        let (path, text) = app("refs/other");
        let dirs = Dirs::with(&[(&path, text), ("refs/other/.git/HEAD", "")]);
        assert!(!dirs.look().is_ios);
        fs::remove_dir_all(dirs.0.path().join("refs/other/.git")).unwrap();
        assert!(dirs.look().is_ios);
        dirs.git(&["init", "-q"]);
        dirs.write(".gitignore", "refs/\n");
        assert!(!dirs.look().is_ios);
    }

    #[test]
    fn a_bare_repository_is_known_by_its_checkouts() {
        let dirs = Dirs::with(&[("app/App.xcodeproj/project.pbxproj", IOS)]);
        let app = dirs.0.path().join("app/.git");
        dirs.write("bare/worktrees/app/gitdir", &format!("{}\n", app.display()));
        let bare = dirs.0.path().join("bare");
        let project = Project {
            root: bare.clone(),
            git_dir: Some(bare),
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        let look = Look::at(&project, &Tools::inherit(), deadline).unwrap();
        assert!(look.is_ios);
    }

    #[test]
    fn a_big_project_is_read_in_part_and_only_what_changed_again() {
        let dirs = Dirs::new();
        for n in 0..DIRS + 50 {
            dirs.write(&format!("d{n:04}/file"), "");
        }
        let look = dirs.look();
        assert!(!look.is_ios);
        assert_eq!(look.dirs.len(), DIRS);
        let project = dirs.project();
        assert!(look.stands(&project));
        // Files like any other change nothing.
        dirs.write("d0001/another", "");
        dirs.write("another", "");
        assert!(look.stands(&project));
        dirs.write("d0001/App.xcodeproj/project.pbxproj", MAC);
        assert!(!look.stands(&project));

        let look = dirs.look();
        assert!(!look.is_ios && look.stands(&project));
        dirs.write(
            "d0001/App.xcodeproj/project.pbxproj",
            &format!("{MAC}{IOS}"),
        );
        assert!(!look.stands(&project));
        assert!(dirs.look().is_ios);
    }
}
