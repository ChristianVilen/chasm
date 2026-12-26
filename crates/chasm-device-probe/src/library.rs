//! The library that is loaded into an app, and how.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chasm_run::session_dir::write_ephemeral;

/// The libraries' files, and the name of their version.
type Embedded = ([(&'static str, &'static [u8]); 2], &'static str);

#[cfg(has_probe)]
const EMBEDDED: Option<Embedded> = Some((
    [
        (
            PROBE,
            include_bytes!(concat!(env!("OUT_DIR"), "/libChasmProbe.dylib")),
        ),
        (
            "libChasmProbeSwiftUI.dylib",
            include_bytes!(concat!(env!("OUT_DIR"), "/libChasmProbeSwiftUI.dylib")),
        ),
    ],
    env!("CHASM_PROBE_BUILD"),
));
#[cfg(not(has_probe))]
const EMBEDDED: Option<Embedded> = None;

const PROBE: &str = "libChasmProbe.dylib";
/// Where the library makes the app's socket.
const ENV_DIR: &str = "CHASM_PROBE_DIR";
const INSERT: &str = "DYLD_INSERT_LIBRARIES";

/// The library's functions that others are called through (`probe.m`). They
/// are on the stack of whatever goes wrong in what they call.
pub const HOOKS: [&str; 6] = [
    "initWithFrame",
    "initWithCoder",
    "instantiate",
    "quietSignpostEnabled",
    "quietSignpostID",
    "quietLogEnabled",
];

/// The library's path, put in a directory of its own under `dir` if it isn't
/// there yet.
pub fn library(dir: &Path) -> Result<PathBuf, String> {
    let Some((files, build)) = EMBEDDED else {
        return Err("this Chasm was built without it".into());
    };
    let home = dir.join(build);
    let installed = || {
        fs::create_dir_all(&home)?;
        for (name, bytes) in files {
            write(&home, name, bytes)?;
        }
        Ok(home.join(PROBE))
    };
    installed().map_err(|e: io::Error| format!("{}: {e}", home.display()))
}

/// Writes a file unless it is there as it should be. It is replaced as a
/// whole: an app may have the old one loaded.
fn write(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    if fs::read(dir.join(name)).is_ok_and(|there| there == bytes) {
        return Ok(());
    }
    write_ephemeral(dir, name, bytes)
}

/// `env` for launching an app with `library`, which makes its socket in
/// `sockets`. Libraries that `env` asks for stay.
pub fn launch_env(
    env: &BTreeMap<String, String>,
    library: &Path,
    sockets: &Path,
) -> BTreeMap<String, String> {
    let mut env = env.clone();
    let library = library.display().to_string();
    env.entry(INSERT.into())
        .and_modify(|asked| *asked = format!("{asked}:{library}"))
        .or_insert(library);
    env.insert(ENV_DIR.into(), sockets.display().to_string());
    // Classes used first in the child would end it otherwise.
    env.entry("OBJC_DISABLE_INITIALIZE_FORK_SAFETY".into())
        .or_insert_with(|| "YES".into());
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_own_libraries_and_settings_stay() {
        let asked = BTreeMap::from([
            (INSERT.to_owned(), "/a.dylib".to_owned()),
            ("X".to_owned(), "1".to_owned()),
        ]);
        let env = launch_env(&asked, Path::new("/p/lib.dylib"), Path::new("/s"));
        assert_eq!(env[INSERT], "/a.dylib:/p/lib.dylib");
        assert_eq!((env["X"].as_str(), env[ENV_DIR].as_str()), ("1", "/s"));
    }

    /// Every function that replaces another one has to be in the list.
    #[test]
    fn the_hooks_are_the_librarys() {
        let source = include_str!("library/probe.m");
        let hooked = source.lines().filter_map(|line| {
            let line = line.trim();
            let hook = line.strip_prefix("hook(")?.split("(IMP)").nth(1);
            Some(hook?.split(',').next()?.to_owned())
        });
        let interposed = source.lines().filter_map(|line| {
            let theirs = line.trim().strip_prefix("{(const void *)")?;
            Some(theirs.split(',').next()?.to_owned())
        });
        let found: Vec<_> = hooked.chain(interposed).collect();
        assert_eq!(found, HOOKS);
    }

    #[test]
    fn installs_at_once_dont_disturb_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = vec![7; 1 << 20];
        for _ in 0..20 {
            let start = std::sync::Barrier::new(8);
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        start.wait();
                        write(dir.path(), "lib", &bytes).unwrap();
                        assert!(fs::read(dir.path().join("lib")).unwrap() == bytes);
                    });
                }
            });
            fs::remove_file(dir.path().join("lib")).unwrap();
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    #[cfg(has_probe)]
    fn a_damaged_library_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = library(dir.path()).unwrap();
        let whole = fs::read(&path).unwrap();
        fs::write(&path, "damaged").unwrap();
        assert_eq!(library(dir.path()).unwrap(), path);
        assert_eq!(fs::read(&path).unwrap(), whole);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
    }
}
