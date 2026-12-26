//! What a build says of itself: which source files are in it, and whether it
//! is one of the project's own debug builds.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use object::macho;
use object::read::macho::{FatArch, MachHeader, Nlist};

/// Directories of a project with other people's code.
const VENDORED: [&str; 7] = [
    "Pods",
    "Carthage",
    "node_modules",
    "DerivedData",
    "SourcePackages",
    ".build",
    "vendor",
];

/// Why an app isn't launched with the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unfit {
    /// No source file of the worktree is in it.
    NotOurs,
    /// It is optimised, as a release build is.
    Optimised,
    /// The build's debug info isn't on this Mac anymore.
    NoDebugInfo,
    /// It can't be read.
    Unreadable(String),
}

/// A source file as it was compiled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Compiled {
    pub source: PathBuf,
    pub object: PathBuf,
    /// When its object file was made, if that is known.
    pub built: Option<SystemTime>,
}

/// Where the project's own code is: in the worktree, and not vendored.
#[derive(Clone, Debug)]
pub(crate) struct Root {
    /// The worktree, as given and without links. Builds may name either.
    paths: Vec<PathBuf>,
}

impl Root {
    pub fn new(worktree: &Path) -> Self {
        let mut paths = vec![worktree.to_owned()];
        if let Ok(real) = fs::canonicalize(worktree)
            && real != worktree
        {
            // macOS names /private/tmp and /tmp by turns.
            paths.push(real);
        }
        let private = Path::new("/private");
        for at in 0..paths.len() {
            if let Ok(rest) = paths[at].strip_prefix(private) {
                paths.push(Path::new("/").join(rest));
            }
        }
        Self { paths }
    }

    /// `file` relative to the worktree with `/` between names, if it is the
    /// project's own.
    pub fn own(&self, file: &Path) -> Option<String> {
        let inside = self.paths.iter().find_map(|r| file.strip_prefix(r).ok())?;
        let mut names = Vec::new();
        for part in inside.components() {
            match part {
                Component::Normal(name) => names.push(name.to_str()?),
                Component::CurDir => {}
                _ => return None,
            }
        }
        let vendored = names.iter().any(|n| VENDORED.contains(n));
        (!vendored && !names.is_empty()).then(|| names.join("/"))
    }

    pub fn path(&self) -> &Path {
        &self.paths[0]
    }
}

/// The source files that were compiled into the Mach-O file `bytes`, from
/// its debug map.
fn compiled(bytes: &[u8]) -> Result<Vec<Compiled>, String> {
    let error = |e: object::Error| e.to_string();
    let magic: [u8; 4] = (bytes.get(..4).and_then(|m| m.try_into().ok())).ok_or("it is empty")?;
    if u32::from_be_bytes(magic) == macho::FAT_MAGIC {
        let arches = object::read::macho::MachOFatFile32::parse(bytes).map_err(error)?;
        let mut all = Vec::new();
        // Each has the same sources.
        if let Some(arch) = arches.arches().first() {
            all = compiled(arch.data(bytes).map_err(error)?)?;
        }
        return Ok(all);
    }
    let header = macho::MachHeader64::<object::Endianness>::parse(bytes, 0).map_err(error)?;
    let endian = header.endian().map_err(error)?;
    let mut commands = header.load_commands(endian, bytes, 0).map_err(error)?;
    let mut all = Vec::new();
    while let Some(command) = commands.next().map_err(error)? {
        let Some(symtab) = command.symtab().map_err(error)? else {
            continue;
        };
        let symbols = symtab
            .symbols::<macho::MachHeader64<object::Endianness>, _>(endian, bytes)
            .map_err(error)?;
        let (mut directory, mut source) = (PathBuf::new(), PathBuf::new());
        for symbol in symbols.iter() {
            let name = || {
                let name = symbol.name(endian, symbols.strings()).ok()?;
                std::str::from_utf8(name).ok().filter(|n| !n.is_empty())
            };
            match symbol.stab() {
                Some(macho::N_SO) => match name() {
                    Some(name) if name.ends_with('/') => directory = name.into(),
                    Some(name) => source = directory.join(name),
                    None => source = PathBuf::new(),
                },
                Some(macho::N_OSO) if source != Path::new("") => {
                    let Some(object) = name() else { continue };
                    let object = PathBuf::from(object);
                    // The linker can be told to leave the time out.
                    let built = match symbol.n_value(endian) {
                        0 => fs::metadata(&object).and_then(|m| m.modified()).ok(),
                        time => Some(UNIX_EPOCH + Duration::from_secs(time)),
                    };
                    all.push(Compiled {
                        source: source.clone(),
                        object,
                        built,
                    });
                }
                _ => {}
            }
        }
    }
    Ok(all)
}

/// The files of an app that can have the project's code: its executable, or
/// the library that debug builds put it in, and its frameworks.
fn code_files(app: &Path) -> Vec<PathBuf> {
    let name = app.file_stem().unwrap_or_default().to_string_lossy();
    let mut files = Vec::new();
    // The executable's name may differ from the app's.
    let names = |dir: &Path| {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.path()).collect::<Vec<_>>()
    };
    let is_code = |p: &Path| {
        let text = p.file_name().unwrap_or_default().to_string_lossy();
        text.ends_with(".debug.dylib") || (p.extension().is_none() && p.is_file())
    };
    files.extend(names(app).into_iter().filter(|p| is_code(p)));
    for framework in names(&app.join("Frameworks")) {
        if framework.extension().is_some_and(|e| e == "framework") {
            files.push(framework.join(framework.file_stem().unwrap_or_default()));
        }
    }
    // The likeliest first.
    files.sort_by_key(|p| {
        let text = p.file_name().unwrap_or_default().to_string_lossy();
        (!text.ends_with(".debug.dylib"), !text.starts_with(&*name))
    });
    files
}

/// The sources in the file at `path`; none if it has no debug map.
pub(crate) fn sources(path: &Path) -> Result<Vec<Compiled>, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    compiled(&bytes)
}

/// Whether `app`, an app bundle, is a debug build of the project in
/// `worktree`. Only such an app may be launched with the library.
pub fn vet(app: &Path, worktree: &Path) -> Result<(), Unfit> {
    let root = Root::new(worktree);
    let files = code_files(app);
    let mut why = None;
    for file in &files {
        match sources(file) {
            Ok(all) => {
                let mut ours = (all.iter()).filter(|c| root.own(&c.source).is_some());
                let Some(first) = ours.next() else { continue };
                return debug_build(&first.object, &first.source);
            }
            Err(e) => why = Some(e),
        }
    }
    match why {
        Some(why) if files.len() == 1 => Err(Unfit::Unreadable(why)),
        _ if files.is_empty() => Err(Unfit::Unreadable("it has no executable".into())),
        _ => Err(Unfit::NotOurs),
    }
}

/// Whether an object file was compiled without optimisation. Compilers note
/// it where they do optimise.
fn debug_build(object: &Path, source: &Path) -> Result<(), Unfit> {
    // One in an archive is named `archive.a(member.o)`.
    let text = object.to_string_lossy();
    let file = match text.split_once(".a(") {
        Some((archive, _)) => PathBuf::from(format!("{archive}.a")),
        None => object.to_owned(),
    };
    if !file.exists() {
        return Err(Unfit::NoDebugInfo);
    }
    let out = Command::new("/usr/bin/xcrun")
        .args(["dwarfdump", "--debug-info", "--recurse-depth=0"])
        .arg(&file)
        .output()
        .map_err(|e| Unfit::Unreadable(format!("cannot run dwarfdump: {e}")))?;
    let told = String::from_utf8_lossy(&out.stdout);
    match is_optimised(&told, &source.to_string_lossy()) {
        None => Err(Unfit::NoDebugInfo),
        Some(true) => Err(Unfit::Optimised),
        Some(false) => Ok(()),
    }
}

/// What dwarfdump says of the unit of `source`; `None` if there is none.
fn is_optimised(told: &str, source: &str) -> Option<bool> {
    let mut units = told.split("DW_TAG_compile_unit").skip(1);
    let name = source.rsplit('/').next().unwrap_or(source);
    let unit = units.find(|u| {
        let named = u.lines().find(|l| l.contains("DW_AT_name"));
        named.is_some_and(|l| l.contains(name))
    })?;
    Some((unit.lines()).any(|l| l.contains("DW_AT_APPLE_optimized") && l.contains("true")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_worktrees_own_code_is_the_projects() {
        let root = Root::new(Path::new("/private/tmp/nowhere/app"));
        let own = |file: &str| root.own(Path::new(file));
        assert_eq!(
            own("/private/tmp/nowhere/app/A/B.swift").unwrap(),
            "A/B.swift"
        );
        assert_eq!(own("/tmp/nowhere/app/A.swift").unwrap(), "A.swift");
        assert_eq!(own("/tmp/nowhere/app/ios/Pods/X/A.m"), None);
        assert_eq!(own("/tmp/nowhere/app/../other/A.m"), None);
        assert_eq!(own("/tmp/nowhere/apple/A.swift"), None);
        assert_eq!(own("/tmp/nowhere/app"), None);
    }

    #[test]
    fn an_optimised_build_is_told_by_the_unit_of_the_source() {
        let told = "0x0c: DW_TAG_compile_unit\n  DW_AT_name (\"/w/A.swift\")\n\
                    0x65: DW_TAG_compile_unit\n  DW_AT_name (\"UIKit\")\n  DW_AT_APPLE_optimized (true)\n";
        assert_eq!(is_optimised(told, "/w/A.swift"), Some(false));
        assert_eq!(is_optimised(told, "/w/UIKit"), Some(true));
        assert_eq!(is_optimised(told, "/w/B.swift"), None);
    }

    #[test]
    fn what_isnt_an_app_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("A.app");
        fs::create_dir(&app).unwrap();
        assert!(matches!(vet(&app, dir.path()), Err(Unfit::Unreadable(_))));
        fs::write(app.join("A"), "text").unwrap();
        assert!(matches!(vet(&app, dir.path()), Err(Unfit::Unreadable(_))));
    }
}
