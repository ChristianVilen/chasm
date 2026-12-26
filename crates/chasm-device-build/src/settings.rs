//! The build settings that bring the module into the project's own code.
//!
//! They are one file for all targets, so what holds for one is said by the
//! names of settings, which are looked up through the target's own: its
//! directory (`SRCROOT`, also of a package's targets), its name and how it is
//! optimised. A name that isn't defined is empty, and adds nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::overlay::{MODULE, Overlay};

/// Directories of a project with other people's code or build output.
pub(crate) const NOT_OURS: [&str; 8] = [
    "Pods",
    "Carthage",
    "node_modules",
    "DerivedData",
    "SourcePackages",
    ".build",
    "vendor",
    "build",
];
/// How deep projects and packages are looked for.
const DEPTH: usize = 8;

/// As Xcode's `c99extidentifier` has it.
pub(crate) fn identifier(name: &str) -> String {
    let word = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            c
        } else {
            '_'
        }
    };
    let made: String = name.chars().map(word).collect();
    if made.starts_with(|c: char| c.is_ascii_digit()) {
        return format!("_{}", &made[1..]);
    }
    made
}

/// The directories under `root` that hold an Xcode project or a package.
pub(crate) fn directories(root: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    let mut left = vec![(root.to_owned(), 0)];
    while let Some((dir, depth)) = left.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if name == "Package.swift" || (is_dir && name.ends_with(".xcodeproj")) {
                found.insert(dir.clone());
            } else if is_dir
                && depth < DEPTH
                && !name.starts_with('.')
                && !name.ends_with(".xcworkspace")
                && !NOT_OURS.contains(&&*name)
            {
                left.push((entry.path(), depth + 1));
            }
        }
    }
    found
}

/// The names `path` goes by. macOS has /tmp and /private/tmp by turns.
fn names(path: &Path) -> BTreeSet<PathBuf> {
    let mut names = BTreeSet::from([path.to_owned()]);
    names.extend(fs::canonicalize(path));
    for name in names.clone() {
        if let Ok(rest) = name.strip_prefix("/private") {
            names.insert(Path::new("/").join(rest));
        }
    }
    names
}

/// The text of the settings file. `off` are targets that are to be left
/// alone, and `theirs` a settings file the user asks for as well.
pub(crate) fn text(
    root: &Path,
    overlay: &Overlay,
    off: &BTreeSet<String>,
    theirs: Option<&Path>,
) -> String {
    let mut text = String::new();
    let mut line = |l: String| {
        text.push_str(&l);
        text.push('\n');
    };
    if let Some(theirs) = theirs {
        line(format!("#include \"{}\"", theirs.display()));
    }
    let dirs: BTreeSet<PathBuf> = directories(root).iter().flat_map(|d| names(d)).collect();
    for dir in dirs {
        let name = identifier(&dir.to_string_lossy());
        line(format!(
            "CHASM_LINES_IN_{name} = $(CHASM_LINES_AT_$(SWIFT_OPTIMIZATION_LEVEL:c99extidentifier))"
        ));
    }
    for target in off {
        // Makes the name below one that isn't defined.
        line(format!("CHASM_LINES_OFF_{} = _off", identifier(target)));
    }
    let dir = overlay.dir.display();
    // A target that goes without still finds the module, for what it imports
    // from the others.
    line(format!(
        "CHASM_LINES_AT__Onone = -I \"{dir}\" $(CHASM_LINES_USE$(CHASM_LINES_OFF_$(TARGET_NAME:c99extidentifier)))"
    ));
    line(format!(
        "CHASM_LINES_USE = -Xfrontend -testable-import-module -Xfrontend {MODULE}"
    ));
    // Not with `:default=`, which makes one argument of all of a value.
    let theirs_too = |name: &str| format!("{name}[sdk=iphonesimulator*] = $(inherited)");
    line(format!(
        "{} $(CHASM_LINES_IN_$(SRCROOT:c99extidentifier))",
        theirs_too("OTHER_SWIFT_FLAGS")
    ));
    line(format!("{} \"{dir}\"", theirs_too("LIBRARY_SEARCH_PATHS")));
    text
}

/// The apps for the simulator that a scheme makes, of what `xcodebuild
/// -showBuildSettings -json` told, or `None` if that can't be read.
pub(crate) fn apps(told: &str) -> Option<Vec<PathBuf>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Target {
        build_settings: BTreeMap<String, String>,
    }
    // Notes of its own can come first and last.
    let starts = told.match_indices('[').map(|(at, _)| &told[at..]);
    let targets: Vec<Target> = starts
        .filter_map(|text| {
            let mut read = serde_json::Deserializer::from_str(text).into_iter();
            read.next()?.ok()
        })
        .next()?;
    let mut apps = Vec::new();
    for target in targets {
        let of = |name: &str| target.build_settings.get(name).map(String::as_str);
        let is_app = of("PRODUCT_TYPE") == Some("com.apple.product-type.application")
            && of("PLATFORM_NAME") == Some("iphonesimulator");
        if let (true, Some(dir), Some(name)) =
            (is_app, of("TARGET_BUILD_DIR"), of("FULL_PRODUCT_NAME"))
        {
            let app = Path::new(dir).join(name);
            if !apps.contains(&app) {
                apps.push(app);
            }
        }
    }
    Some(apps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_projects_own_directories_get_the_module() {
        let dir = tempfile::tempdir().unwrap();
        for made in [
            "App.xcodeproj/project.xcworkspace",
            "Packages/Env",
            "Pods/Pods.xcodeproj",
            "x/SourcePackages/checkouts/Nuke",
        ] {
            fs::create_dir_all(dir.path().join(made)).unwrap();
        }
        for package in ["Packages/Env", "x/SourcePackages/checkouts/Nuke"] {
            fs::write(dir.path().join(package).join("Package.swift"), "").unwrap();
        }
        let found = directories(dir.path());
        let own = [dir.path().to_owned(), dir.path().join("Packages/Env")];
        assert_eq!(found, BTreeSet::from(own));
    }

    #[test]
    fn a_scheme_without_an_app_is_told_from_an_answer_that_cant_be_read() {
        let note = "12:00 xcodebuild[1:2] [MT] No platforms.\n";
        assert_eq!(apps(&format!("{note}[\n\n]\n")), Some(Vec::new()));
        assert_eq!(apps(note), None);
    }

    #[test]
    fn a_target_can_be_left_out_and_the_users_settings_stay() {
        let overlay = Overlay {
            dir: "/o v".into(),
            key: "k".into(),
        };
        let off = BTreeSet::from(["My App-Kit".to_owned()]);
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Package.swift"), "").unwrap();
        let text = text(
            dir.path(),
            &overlay,
            &off,
            Some(Path::new("/their.xcconfig")),
        );
        assert!(text.starts_with("#include \"/their.xcconfig\"\n"));
        assert!(text.contains("CHASM_LINES_OFF_My_App_Kit = _off\n"));
        assert!(text.contains("-I \"/o v\" $(CHASM_LINES_USE$("));
        for setting in ["OTHER_SWIFT_FLAGS", "LIBRARY_SEARCH_PATHS"] {
            let line = text.lines().find(|l| l.starts_with(setting)).unwrap();
            assert!(
                line.contains("[sdk=iphonesimulator*] = $(inherited) "),
                "{line}"
            );
        }
    }
}
