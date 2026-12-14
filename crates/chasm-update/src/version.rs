//! The running build's version, and whether a release replaces it.

use semver::{BuildMetadata, Version};

/// A build as the updater compares it: its version and build sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// The version without build metadata: a source build's `0.2.0+<hash>`
    /// is `0.2.0`.
    pub version: Version,
    pub build_seq: u64,
}

impl Build {
    /// This process's build. `None` when its build ID names no version, as
    /// the build IDs the check scripts pin don't.
    pub fn running() -> Option<Self> {
        Self::parse(chasm_build::BUILD_ID, chasm_build::BUILD_SEQ)
    }

    pub fn parse(build_id: &str, build_seq: u64) -> Option<Self> {
        Some(Self {
            version: parse_version(build_id)?,
            build_seq,
        })
    }

    /// Whether a release of `version` built at `build_seq` replaces this
    /// build: it needs both a higher version and a later build, so the
    /// installed build may always replace a running chasmd of this one.
    pub fn is_replaced_by(&self, version: &Version, build_seq: u64) -> bool {
        *version > self.version && build_seq > self.build_seq
    }
}

/// The version a build ID names (`0.2.0`, `0.2.0+<hash>`), without build
/// metadata, which semver ignores for precedence.
pub fn parse_version(build_id: &str) -> Option<Version> {
    let mut version = Version::parse(build_id).ok()?;
    version.build = BuildMetadata::EMPTY;
    Some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn build_ids_name_their_version() {
        assert_eq!(parse_version("0.2.0"), Some(v("0.2.0")));
        assert_eq!(
            parse_version("0.2.0+00ff00ff00ff00ff"),
            Some(v("0.2.0")),
            "a source build's hash is dropped"
        );
        assert_eq!(parse_version("0.3.0-rc.1"), Some(v("0.3.0-rc.1")));
        for id in ["check", "upgrade-test-2", "", "1.2"] {
            assert_eq!(parse_version(id), None, "{id}");
        }
    }

    #[test]
    fn a_release_needs_a_higher_version_and_a_later_build() {
        let running = Build::parse("0.2.0+abcdef", 100).unwrap();
        assert!(running.is_replaced_by(&v("0.2.1"), 101));
        assert!(!running.is_replaced_by(&v("0.2.0"), 101), "same version");
        assert!(!running.is_replaced_by(&v("0.2.1"), 100), "same build");
        assert!(!running.is_replaced_by(&v("0.2.1"), 99), "older build");
        assert!(!running.is_replaced_by(&v("0.1.9"), 200), "older version");
        assert!(
            !running.is_replaced_by(&v("0.2.0-rc.1"), 200),
            "a prerelease precedes its release"
        );
        assert!(running.is_replaced_by(&v("0.3.0-rc.1"), 200));
    }
}
