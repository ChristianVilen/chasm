//! The programs a watch's sources run.
//!
//! A bare program name is looked up on the `PATH` of the environment the
//! profile's lookups run with ([`super::runner::lookup_env`]); an absolute
//! path is taken as it is. Adding a watch looks its programs up to refuse
//! one that isn't there, and each check looks them up again, so a program
//! upgraded or moved along the `PATH` just runs.

use std::collections::BTreeMap;
use std::path::Path;

/// Whether `program` names one by itself: no directory, relative or not.
pub(crate) fn is_bare(program: &str) -> bool {
    let mut parts = Path::new(program).components();
    matches!(parts.next(), Some(std::path::Component::Normal(_)))
        && parts.next().is_none()
        && !program.contains('/')
}

/// The path of `program`, absolute or a bare name on `env`'s `PATH`. The
/// error says why there is none.
pub(crate) fn find(program: &str, env: &BTreeMap<String, String>) -> Result<String, String> {
    if Path::new(program).is_absolute() {
        if !crate::launch::is_executable(Path::new(program)) {
            return Err(format!("{program} is not an executable"));
        }
        return Ok(program.to_owned());
    }
    crate::harness::find_bin(program, None, env)
        .map_err(|_| format!("no {program} on the profile's PATH"))
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub(crate) fn program(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }
}
