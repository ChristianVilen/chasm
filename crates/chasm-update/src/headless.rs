//! The Linux headless archive of this build's own release, for installing
//! or updating chasm on a server over SSH.
//!
//! A server runs the release the desktop runs: the archive is fetched
//! pinned to this build's tag `v<version>`, described by the manifest the
//! release key signed for the protocol this build speaks, and checked
//! against that manifest's size and SHA-256 before anything uses it. A
//! source build has no release, so it resolves nothing; [`ARCHIVE_ENV`]
//! names an archive for it instead, which the caller checks first.
//!
//! Archives are kept in the channel's `update/headless/` under their
//! release names, apart from the self-update downloads, which an update
//! sweeps.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use semver::Version;

use crate::error::{Error, Result};
use crate::feed::{Feed, Fetched};
use crate::manifest::{self, HEADLESS_PLATFORMS, Manifest};
use crate::state::StateDir;
use crate::verify::{self, Trust};

/// Names a headless archive to use instead of the release's: the way a
/// source build installs servers.
pub const ARCHIVE_ENV: &str = "CHASM_HEADLESS_ARCHIVE";

const CACHE: &str = "headless";

/// The headless asset key for a server reporting `platform`
/// (`std::env::consts` `<os>-<arch>`, as `chasm bridge --status` gives
/// it), `None` for a platform chasm publishes no server build for.
pub fn platform_for(platform: &str) -> Option<&'static str> {
    match platform {
        "linux-x86_64" => Some(HEADLESS_PLATFORMS[0]),
        "linux-aarch64" => Some(HEADLESS_PLATFORMS[1]),
        _ => None,
    }
}

/// Where the archives of the channel data directory `data_dir` are kept.
pub fn cache_dir(data_dir: &Path) -> PathBuf {
    StateDir::new(data_dir).path().join(CACHE)
}

/// The release a build ID names, failing for a source or check build,
/// which has no published release to fetch a server build from.
pub fn release_version(build_id: &str) -> Result<Version> {
    match Version::parse(build_id) {
        Ok(version) if version.build.is_empty() => Ok(version),
        _ => Err(development_build(build_id)),
    }
}

fn development_build(build_id: &str) -> Error {
    Error::Install(format!(
        "this is a development build of Chasm ({build_id}), which has no published \
         server release. Set {ARCHIVE_ENV} to a chasm-<version>-linux-<arch>-headless.tar.gz \
         built from this checkout, or install Chasm on the server by hand"
    ))
}

/// Finds, downloads and verifies the headless archives of one build's
/// release.
#[derive(Clone, Debug)]
pub struct Resolver {
    pub feed: Feed,
    pub trust: Trust,
    /// The desktop build's ID, whose release the archives must be.
    pub build_id: String,
    /// The chasmd protocol the release must speak.
    pub protocol: u16,
    /// Where verified archives are kept.
    pub cache: PathBuf,
}

impl Resolver {
    /// The resolver of this process's build, speaking `protocol`, its
    /// cache in the channel data directory `data_dir`: the feed
    /// [`crate::feed::FEED_ENV`] names or chasm's, and the trust roots
    /// compiled in ([`Trust::for_process`]).
    pub fn for_process(data_dir: &Path, protocol: u16) -> Result<Self> {
        // Only a release build has a published release of its own; a
        // build for update tests may name one in a local feed.
        if !chasm_build::RELEASE && !cfg!(feature = "update-test") {
            return Err(development_build(chasm_build::BUILD_ID));
        }
        Ok(Self {
            feed: Feed::for_process()?,
            trust: Trust::for_process(),
            build_id: chasm_build::BUILD_ID.to_owned(),
            protocol,
            cache: cache_dir(data_dir),
        })
    }

    /// The verified archive for `platform`, one of [`HEADLESS_PLATFORMS`]:
    /// from the cache if a file there matches the signed manifest, else
    /// downloaded, checked and then moved into the cache.
    pub fn resolve(&self, platform: &str, cancel: &AtomicBool) -> Result<PathBuf> {
        if !HEADLESS_PLATFORMS.contains(&platform) {
            return Err(Error::Install(format!(
                "Chasm publishes no server build for {platform}"
            )));
        }
        let version = release_version(&self.build_id)?;
        let manifest = self.manifest(&version)?;
        let asset = manifest.asset(platform).ok_or_else(|| {
            Error::Install(format!(
                "Chasm {version} publishes no server build for {}; install Chasm on the \
                 server by hand",
                platform.trim_end_matches("-headless")
            ))
        })?;
        let path = self.cache.join(&asset.name);
        if !verify::file_matches(&path, asset) {
            chasm_core::os::private_dir()
                .recursive(true)
                .create(&self.cache)
                .map_err(Error::at("create", &self.cache))?;
            crate::download_verified(
                &self.feed,
                &manifest.tag(),
                asset,
                &path,
                cancel,
                &mut |_| {},
            )?;
        }
        self.sweep(platform, &asset.name);
        Ok(path)
    }

    /// The signed manifest of release `version`, which must be that
    /// release and speak [`Resolver::protocol`].
    fn manifest(&self, version: &Version) -> Result<Manifest> {
        if self.trust.public_key.is_none() {
            return Err(Error::NoKey);
        }
        let tag = format!("v{version}");
        let fetch = |file: &str, max| {
            let url = self.feed.pinned(&tag, file);
            match self.feed.fetch(&url, None, max)? {
                Fetched::Body { bytes, .. } => Ok(bytes),
                Fetched::NotFound => Err(Error::Install(format!(
                    "Chasm {version} has no published release at {}",
                    self.feed.base()
                ))),
                Fetched::NotModified => Err(Error::Network(format!("{url} answered 304"))),
            }
        };
        let text = fetch(manifest::MANIFEST, manifest::MAX_MANIFEST)?;
        let signature = fetch(manifest::SIGNATURE, manifest::MAX_SIGNATURE)?;
        let signature = String::from_utf8(signature)
            .map_err(|_| Error::Verification(format!("{} is not UTF-8", manifest::SIGNATURE)))?;
        self.trust.verify_manifest(&text, &signature)?;
        let manifest = Manifest::parse(&text)?;
        if manifest.version != *version {
            return Err(Error::Verification(format!(
                "the release tagged {tag} describes version {}",
                manifest.version
            )));
        }
        if manifest.protocol != self.protocol {
            return Err(Error::Verification(format!(
                "release {tag} speaks protocol {}, this Chasm speaks {}",
                manifest.protocol, self.protocol
            )));
        }
        Ok(manifest)
    }

    /// Removes the other releases' archives for `platform`, so the cache
    /// keeps one per platform.
    fn sweep(&self, platform: &str, keep: &str) {
        let Ok(entries) = fs::read_dir(&self.cache) else {
            return;
        };
        let suffix = format!("-{platform}.tar.gz");
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name != keep && name.starts_with("chasm-") && name.ends_with(&suffix) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_map_to_their_headless_builds() {
        assert_eq!(platform_for("linux-x86_64"), Some("linux-x86_64-headless"));
        assert_eq!(
            platform_for("linux-aarch64"),
            Some("linux-aarch64-headless")
        );
        for other in ["macos-aarch64", "linux-riscv64", "windows-x86_64", ""] {
            assert_eq!(platform_for(other), None, "{other}");
        }
    }

    #[test]
    fn only_release_builds_name_a_release() {
        assert_eq!(
            release_version("0.3.0").unwrap(),
            Version::parse("0.3.0").unwrap()
        );
        assert_eq!(
            release_version("0.3.0-rc.1").unwrap(),
            Version::parse("0.3.0-rc.1").unwrap()
        );
        for dev in ["0.3.0+00ff00ff", "check", ""] {
            let err = release_version(dev).unwrap_err().to_string();
            assert!(err.contains(ARCHIVE_ENV), "{dev}: {err}");
        }
    }
}
