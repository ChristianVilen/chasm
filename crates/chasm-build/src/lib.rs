//! The build ID shared by chasm's binaries.
//!
//! [`BUILD_ID`] is fixed at compile time: `CHASM_BUILD_ID` from the build's
//! environment when set, as a release build sets it for every bundled
//! binary at once; otherwise the package version and a hash of the
//! workspace sources, so binaries built from the same sources agree and
//! any change to them gives a new ID. It is independent of the shim
//! protocol version.

#[cfg(test)]
mod id;

pub const BUILD_ID: &str = env!("CHASM_BUILD_ID");

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::id::{inputs, source_hash};

    fn workspace(lib: &str, test: &str) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let write = |path: &str, contents: &str| {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        };
        write("Cargo.toml", "[workspace]\n");
        write("Cargo.lock", "");
        write("crates/a/Cargo.toml", "[package]\nversion = \"0.1.0\"\n");
        write("crates/a/src/lib.rs", lib);
        write("crates/a/tests/t.rs", test);
        tmp
    }

    fn hash(dir: &Path) -> u64 {
        source_hash(dir, &inputs(dir).unwrap()).unwrap()
    }

    #[test]
    fn same_version_different_sources_differ() {
        let (a, same, other, retested) = (
            workspace("fn a() {}", "#[test] fn t() {}"),
            workspace("fn a() {}", "#[test] fn t() {}"),
            workspace("fn b() {}", "#[test] fn t() {}"),
            workspace("fn a() {}", "#[test] fn u() {}"),
        );
        fs::write(same.path().join("crates/a/src/.lib.rs.swp"), "editor state").unwrap();
        assert_eq!(
            hash(a.path()),
            hash(same.path()),
            "hidden files aren't inputs"
        );
        assert_ne!(hash(a.path()), hash(other.path()));
        assert_eq!(hash(a.path()), hash(retested.path()), "tests aren't inputs");
    }
}
