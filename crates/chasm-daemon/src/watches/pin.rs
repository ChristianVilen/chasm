//! The programs a watch's sources run: resolved and pinned by path and
//! contents when a revision is made, and checked against those pins before
//! the watch starts or an agent resumes it ([`repin`]); the user resuming
//! it in the app takes their contents as they are now. The runner checks
//! them again before each lookup.
//!
//! A bare program name is looked up on the `PATH` of the environment the
//! profile's lookups run with ([`super::runner::lookup_env`]); an absolute
//! path is taken as it is. The pinned path keeps its symlinks, so a program
//! upgraded behind the same path no longer matches its pin. Only the
//! program itself is pinned: a script an interpreter or shell is given can
//! change unseen.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use chasm_protocol::{WatchExecutable, WatchSpec};

/// Whether `program` names one by itself: no directory, relative or not.
pub(crate) fn is_bare(program: &str) -> bool {
    let mut parts = Path::new(program).components();
    matches!(parts.next(), Some(std::path::Component::Normal(_)))
        && parts.next().is_none()
        && !program.contains('/')
}

/// Pins `program`, absolute or a bare name on `env`'s `PATH`. The error
/// says why it can't, for the revision's problems.
pub(crate) fn resolve(
    program: &str,
    env: &BTreeMap<String, String>,
) -> Result<WatchExecutable, String> {
    let path = if Path::new(program).is_absolute() {
        if !crate::launch::is_executable(Path::new(program)) {
            return Err(format!("{program} is not an executable"));
        }
        program.to_owned()
    } else {
        crate::harness::find_bin(program, None, env)
            .map_err(|_| format!("no {program} on the profile's PATH"))?
    };
    let sha256 = hash(Path::new(&path)).map_err(|e| format!("cannot read {path}: {e}"))?;
    Ok(WatchExecutable { path, sha256 })
}

/// The hex SHA-256 of the regular file at `path`.
pub(crate) fn hash(path: &Path) -> std::io::Result<String> {
    if !path.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    super::runner::sha256_file(path)
}

/// `spec`'s programs pinned again at the paths they were pinned at, with
/// their contents as they are now. The error says why one can't be: it is
/// missing, no longer an executable or unreadable.
pub(crate) fn repin(spec: &WatchSpec) -> Result<Vec<Option<WatchExecutable>>, String> {
    let sources = &spec.proposal.sources;
    if spec.executables.len() != sources.len() {
        return Err("its programs don't match its sources".into());
    }
    // Sources often share a program: each is read once.
    let mut hashes: HashMap<&str, Result<String, String>> = HashMap::new();
    let mut pins = Vec::with_capacity(sources.len());
    for (source, exe) in sources.iter().zip(&spec.executables) {
        let Some(exe) = exe else {
            return Err(format!("{}'s program wasn't found", source.source));
        };
        let path = Path::new(&exe.path);
        if !path.is_absolute() || !crate::launch::is_executable(path) {
            return Err(format!("{} is no longer an executable", exe.path));
        }
        let sha256 = hashes
            .entry(&exe.path)
            .or_insert_with(|| hash(path).map_err(|e| format!("cannot read {}: {e}", exe.path)))
            .clone()?;
        pins.push(Some(WatchExecutable {
            path: exe.path.clone(),
            sha256,
        }));
    }
    Ok(pins)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub(crate) fn program(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn a_bare_name_resolves_on_the_path_and_an_absolute_one_as_is() {
        let dir = tempfile::tempdir().unwrap();
        let abs = program(dir.path(), "feed", "#!/bin/sh\necho 1\n");
        let env = BTreeMap::from([("PATH".to_owned(), dir.path().display().to_string())]);
        let by_name = resolve("feed", &env).unwrap();
        assert_eq!(by_name.path, abs);
        assert_eq!(by_name.sha256.len(), 64);
        assert_eq!(resolve(&abs, &BTreeMap::new()).unwrap(), by_name);
        assert_eq!(
            resolve("nope", &env).unwrap_err(),
            "no nope on the profile's PATH"
        );
        std::fs::write(dir.path().join("plain"), "x").unwrap();
        let plain = dir.path().join("plain").display().to_string();
        assert!(
            resolve(&plain, &env)
                .unwrap_err()
                .contains("not an executable")
        );
    }

    #[test]
    fn only_bare_names_are_looked_up() {
        assert!(is_bare("feed"));
        for not in [
            "",
            ".",
            "..",
            "./feed",
            "bin/feed",
            "/usr/bin/feed",
            "../feed",
        ] {
            assert!(!is_bare(not), "{not}");
        }
    }
}
