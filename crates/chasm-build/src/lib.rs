//! The build ID shared by chasm's binaries.
//!
//! [`BUILD_ID`] is fixed at compile time: `CHASM_BUILD_ID` from the build's
//! environment when set, as a release build sets it for every bundled
//! binary at once; otherwise the package version and a hash of the
//! workspace sources, so binaries built from the same sources agree and
//! any change to them gives a new ID. It is independent of the shim
//! protocol version. [`BUILD_SEQ`] orders builds. [`RELEASE`] marks a
//! published release, whose build ID is its version.

#[cfg(test)]
mod id;
#[cfg(feature = "windows-icon")]
mod windows_icon;

#[cfg(feature = "windows-icon")]
pub use windows_icon::embed_windows_icon;

pub const BUILD_ID: &str = env!("CHASM_BUILD_ID");

/// The build's place in release order: `CHASM_BUILD_SEQ` from the build's
/// environment, the release ordinal, when set; otherwise the Unix time of
/// the build in seconds. A chasmd never lets an older build replace it.
pub const BUILD_SEQ: u64 = parse_seq(env!("CHASM_BUILD_SEQ"));

/// Whether this is a release build (`CHASM_RELEASE=1` at build time), whose
/// [`BUILD_ID`] is its version, `X.Y.Z`, alone. Only release builds check
/// for updates on their own.
pub const RELEASE: bool = parse_seq(env!("CHASM_RELEASE")) == 1;

/// The version part of [`BUILD_ID`]: all of a release build's, the part
/// before `+` of a source build's (`0.2.0+<hash>`). The scripts that pin
/// the build ID for checks leave something that isn't a version.
pub fn version() -> &'static str {
    BUILD_ID
        .split_once('+')
        .map_or(BUILD_ID, |(version, _)| version)
}

const fn parse_seq(s: &str) -> u64 {
    let bytes = s.as_bytes();
    let mut n: u64 = 0;
    let mut i = 0;
    while i < bytes.len() {
        n = n * 10 + (bytes[i] - b'0') as u64;
        i += 1;
    }
    n
}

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

    /// The build script hashes this workspace when the build ID isn't
    /// given, which the checks' builds always give it.
    #[test]
    fn this_workspace_hashes() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let found = inputs(workspace).unwrap();
        assert!(found.contains(&workspace.join("crates/chasm-build/src")));
        source_hash(workspace, &found).unwrap();
    }
}
