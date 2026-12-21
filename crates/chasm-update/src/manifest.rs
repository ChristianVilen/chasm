//! `manifest.json`, the signed description of one release: its version,
//! build sequence, and the name, SHA-256 and size of each archive and of
//! the changelog.
//!
//! ```json
//! {
//!   "schema": 1,
//!   "version": "0.2.0",
//!   "build_seq": 1797198914,
//!   "date": "2026-12-20",
//!   "protocol": 102,
//!   "assets": {
//!     "macos-aarch64": {"name": "chasm-0.2.0-macos-aarch64.tar.gz", "sha256": "…", "size": 123}
//!   },
//!   "changelog": {"name": "CHANGELOG.md", "sha256": "…", "size": 456}
//! }
//! ```
//!
//! Asset names are single path components: their URLs are built from the
//! feed's base, so a manifest can't point a download elsewhere. Unknown
//! fields are ignored, leaving room for later ones.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub const MANIFEST: &str = "manifest.json";
pub const SIGNATURE: &str = "manifest.json.sig";
pub const SCHEMA: u32 = 1;

/// The largest manifest and signature the updater reads.
pub const MAX_MANIFEST: u64 = 64 * 1024;
pub const MAX_SIGNATURE: u64 = 16 * 1024;
/// The largest changelog and archive a manifest may describe.
pub const MAX_CHANGELOG: u64 = 4 * 1024 * 1024;
pub const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;

/// The platforms chasm publishes archives for, as manifest asset keys.
pub const PLATFORMS: [&str; 3] = ["macos-aarch64", "linux-x86_64", "windows-x86_64"];

/// The Linux server-only archives, as manifest asset keys: `chasm`,
/// `chasmd` and `chasm-shim`, installed on remote servers over SSH. No
/// build updates itself from them, so [`platform`] never names one.
pub const HEADLESS_PLATFORMS: [&str; 2] = ["linux-x86_64-headless", "linux-aarch64-headless"];

/// This build's asset key, `None` on a platform chasm doesn't publish for.
pub fn platform() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-aarch64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x86_64")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x86_64")
    } else {
        None
    }
}

/// The archive name for a platform's build of `version`.
pub fn archive_name(version: &Version, platform: &str) -> String {
    format!("chasm-{version}-{platform}.tar.gz")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub version: Version,
    pub build_seq: u64,
    /// The release date, `YYYY-MM-DD`.
    pub date: String,
    /// The chasmd protocol the release speaks.
    pub protocol: u16,
    pub assets: BTreeMap<String, Asset>,
    pub changelog: Asset,
}

/// A file of the release, next to the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    /// Lowercase hex.
    pub sha256: String,
    pub size: u64,
}

impl Manifest {
    /// Parses and validates a manifest. Only parse bytes whose signature
    /// has been verified.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|e| Error::Verification(format!("invalid {MANIFEST}: {e}")))?;
        manifest.validate().map_err(Error::Verification)?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!(
                "{MANIFEST} has schema {}, this chasm reads {SCHEMA}",
                self.schema
            ));
        }
        if !self.version.build.is_empty() {
            return Err(format!(
                "release version {} has build metadata",
                self.version
            ));
        }
        if !is_date(&self.date) {
            return Err(format!("invalid release date {:?}", self.date));
        }
        self.changelog.validate(MAX_CHANGELOG)?;
        for (platform, asset) in &self.assets {
            if platform.is_empty()
                || !platform
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            {
                return Err(format!("invalid platform {platform:?}"));
            }
            asset.validate(MAX_ARCHIVE)?;
        }
        Ok(())
    }

    /// The release's git tag, under which its files are published.
    pub fn tag(&self) -> String {
        format!("v{}", self.version)
    }

    /// The archive for `platform`.
    pub fn asset(&self, platform: &str) -> Option<&Asset> {
        self.assets.get(platform)
    }

    /// Describes the release of `version` in `dir`: the archive for each
    /// of [`PLATFORMS`] and [`HEADLESS_PLATFORMS`] found there as
    /// [`archive_name`], and `changelog`, a file in `dir`. Fails without
    /// any archive.
    pub fn describe(
        dir: &Path,
        version: Version,
        build_seq: u64,
        date: &str,
        protocol: u16,
        changelog: &str,
    ) -> Result<Self> {
        let mut assets = BTreeMap::new();
        for platform in PLATFORMS.into_iter().chain(HEADLESS_PLATFORMS) {
            let name = archive_name(&version, platform);
            if dir.join(&name).is_file() {
                assets.insert(platform.to_owned(), Asset::of(dir, &name)?);
            }
        }
        if assets.is_empty() {
            return Err(Error::Install(format!(
                "no chasm-{version}-<platform>.tar.gz archive in {}",
                dir.display()
            )));
        }
        let manifest = Self {
            schema: SCHEMA,
            version,
            build_seq,
            date: date.to_owned(),
            protocol,
            assets,
            changelog: Asset::of(dir, changelog)?,
        };
        manifest.validate().map_err(Error::Install)?;
        Ok(manifest)
    }

    pub fn to_json(&self) -> String {
        let mut json = serde_json::to_string_pretty(self).expect("a manifest serializes");
        json.push('\n');
        json
    }
}

impl Asset {
    /// Hashes the file `name` in `dir`.
    pub fn of(dir: &Path, name: &str) -> Result<Self> {
        let path = dir.join(name);
        let mut file = fs::File::open(&path).map_err(Error::at("open", &path))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0; 64 * 1024];
        let mut size = 0;
        loop {
            let n = file.read(&mut buf).map_err(Error::at("read", &path))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            size += n as u64;
        }
        Ok(Self {
            name: name.to_owned(),
            sha256: hex(&hasher.finalize()),
            size,
        })
    }

    fn validate(&self, max: u64) -> Result<(), String> {
        if !is_file_name(&self.name) {
            return Err(format!("invalid asset name {:?}", self.name));
        }
        if self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(format!("invalid sha256 for {}", self.name));
        }
        if self.size == 0 || self.size > max {
            return Err(format!(
                "{} has size {}, outside 1..={max}",
                self.name, self.size
            ));
        }
        Ok(())
    }
}

/// Lowercase hex of `bytes`.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// A single, plain path component: letters, digits, `.`, `_`, `+` and `-`,
/// not starting with `.`.
fn is_file_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// Whether `date` is a calendar date written `YYYY-MM-DD`.
pub(crate) fn is_date(date: &str) -> bool {
    let b = date.as_bytes();
    let digits = |r: std::ops::Range<usize>| -> Option<u32> {
        b[r].iter().try_fold(0, |n, &c| {
            c.is_ascii_digit().then(|| n * 10 + u32::from(c - b'0'))
        })
    };
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=days).contains(&day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        Manifest::parse(
            br#"{
              "schema": 1, "version": "0.3.0", "build_seq": 1797198914,
              "date": "2026-12-20", "protocol": 102, "channel": "later",
              "assets": {
                "macos-aarch64": {"name": "chasm-0.3.0-macos-aarch64.tar.gz",
                  "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                  "size": 123}
              },
              "changelog": {"name": "CHANGELOG.md",
                "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
                "size": 45}
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn a_manifest_names_its_tag_and_assets() {
        let manifest = sample();
        assert_eq!(manifest.tag(), "v0.3.0");
        assert_eq!(
            manifest.asset("macos-aarch64").unwrap().name,
            "chasm-0.3.0-macos-aarch64.tar.gz"
        );
        assert!(manifest.asset("linux-x86_64").is_none());
        assert_eq!(
            Manifest::parse(manifest.to_json().as_bytes()).unwrap(),
            manifest
        );
    }

    #[test]
    fn invalid_manifests_are_refused() {
        type Change = fn(&mut Manifest);
        let cases: [(&str, Change); 13] = [
            ("schema", |m| m.schema = 2),
            ("month", |m| m.date = "2026-13-20".into()),
            ("day", |m| m.date = "2026-12-32".into()),
            ("day zero", |m| m.date = "2026-12-00".into()),
            ("29 February", |m| m.date = "2027-02-29".into()),
            ("build metadata", |m| {
                m.version = Version::parse("0.3.0+x").unwrap()
            }),
            ("date", |m| m.date = "20-12-2026".into()),
            ("path", |m| m.changelog.name = "../CHANGELOG.md".into()),
            ("dir", |m| m.changelog.name = "docs/CHANGELOG.md".into()),
            ("hidden", |m| m.changelog.name = ".x".into()),
            ("hash", |m| m.changelog.sha256 = "ABC".into()),
            ("empty", |m| m.changelog.size = 0),
            ("huge", |m| {
                m.assets.get_mut("macos-aarch64").unwrap().size = MAX_ARCHIVE + 1
            }),
        ];
        for (what, change) in cases {
            let mut manifest = sample();
            change(&mut manifest);
            let json = serde_json::to_string(&manifest).unwrap();
            assert!(
                matches!(
                    Manifest::parse(json.as_bytes()),
                    Err(Error::Verification(_))
                ),
                "{what}"
            );
        }
        assert!(Manifest::parse(b"{}").is_err());
        assert!(Manifest::parse(b"not json").is_err());
    }

    #[test]
    fn describe_hashes_the_release_s_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("CHANGELOG.md"), "# Changelog\n").unwrap();
        fs::write(dir.path().join("chasm-0.3.0-linux-x86_64.tar.gz"), "abc").unwrap();
        fs::write(dir.path().join("chasm-0.3.0-windows-x86_64.tar.gz"), "win").unwrap();
        fs::write(dir.path().join("chasm-0.2.0-macos-aarch64.tar.gz"), "old").unwrap();
        fs::write(
            dir.path().join("chasm-0.3.0-linux-x86_64-headless.tar.gz"),
            "headless",
        )
        .unwrap();
        let version = Version::parse("0.3.0").unwrap();
        let manifest = Manifest::describe(
            dir.path(),
            version.clone(),
            7,
            "2026-12-20",
            1,
            "CHANGELOG.md",
        )
        .unwrap();
        assert_eq!(manifest.assets.len(), 3);
        assert_eq!(manifest.assets["windows-x86_64"].size, 3);
        assert_eq!(
            manifest.assets["linux-x86_64-headless"].name,
            "chasm-0.3.0-linux-x86_64-headless.tar.gz"
        );
        assert!(!manifest.assets.contains_key("linux-aarch64-headless"));
        let asset = &manifest.assets["linux-x86_64"];
        assert_eq!(asset.size, 3);
        assert_eq!(
            asset.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(manifest.changelog.size, 12);
        let empty = tempfile::tempdir().unwrap();
        fs::write(empty.path().join("CHANGELOG.md"), "x").unwrap();
        assert!(
            Manifest::describe(empty.path(), version, 7, "2026-12-20", 1, "CHANGELOG.md").is_err()
        );
    }
}
