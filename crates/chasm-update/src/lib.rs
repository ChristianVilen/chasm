//! Finding, verifying and installing chasm releases, for the app and the
//! CLI alike. Every call blocks; the app runs them on a background
//! executor and passes a cancel flag.
//!
//! 1. [`Updater::check`] reads the feed's latest manifest, verifies its
//!    signature and changelog, and returns an [`Offer`] when the release
//!    is newer than this build.
//! 2. [`Updater::download`] fetches the offer's archive into the channel's
//!    `update/downloads/`, checking its size and SHA-256 as it streams.
//!    Background work stops here, so nothing on disk outside the data
//!    directory changes until the user asks.
//! 3. [`Updater::install`] extracts and verifies the release beside the
//!    installation and swaps it in ([`install`]).
//! 4. [`Installed::handover`] has the new build's `chasm ctl upgrade`
//!    replace the running chasmd; shims and their agents keep running.
//!
//! The channel's `update/` directory ([`state`]) remembers the last check,
//! what the user has seen, and the previous installation to delete once
//! the new build runs ([`cleanup`]).

use std::fs;
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use semver::Version;
use serde::Deserialize;

pub mod archive;
pub mod changelog;
mod error;
pub mod feed;
pub mod headless;
pub mod install;
pub mod manifest;
pub mod state;
pub mod verify;
pub mod version;

pub use changelog::ReleaseNotes;
pub use error::{Error, Result};
pub use feed::Feed;
pub use install::{Installed, NotUpdatable, Target};
pub use manifest::{Asset, Manifest};
pub use state::{State, StateDir};
pub use verify::Trust;
pub use version::Build;

/// Checks for, downloads and installs releases for one channel.
#[derive(Clone, Debug)]
pub struct Updater {
    pub feed: Feed,
    pub trust: Trust,
    pub state: StateDir,
    /// The build an offer must be newer than.
    pub current: Build,
    /// The manifest asset this build installs.
    pub platform: String,
}

/// A release newer than the running build, verified as far as the
/// manifest and the changelog go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub manifest: Manifest,
    /// The archive for this platform.
    pub asset: Asset,
    /// The changelog published with the release.
    pub changelog: String,
    /// The build it replaces.
    pub current: Build,
}

impl Offer {
    pub fn version(&self) -> &Version {
        &self.manifest.version
    }

    /// The notes of every release after the running build's up to the
    /// offered one, newest first.
    pub fn notes(&self) -> Vec<ReleaseNotes> {
        changelog::releases_between(
            &self.changelog,
            &self.current.version,
            &self.manifest.version,
        )
    }
}

/// An offer's archive, downloaded and verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub offer: Offer,
    pub archive: PathBuf,
}

/// How far a download has come, for a progress bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

/// The part of a manifest read before its signature is checked: only the
/// version, to pin the rest of the check to its release.
#[derive(Deserialize)]
struct Latest {
    version: Version,
}

/// A partial download this old belongs to no running process.
const PART_GRACE: Duration = Duration::from_secs(10 * 60);

/// The time now, in ms since the epoch, as the state records times.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

impl Updater {
    /// The updater of this process's build, with its state in the channel
    /// data directory `data_dir`: the feed [`feed::FEED_ENV`] names or
    /// chasm's, and the trust roots compiled in ([`Trust::for_process`]).
    pub fn for_process(data_dir: &Path) -> Result<Self> {
        let current = Build::running().ok_or_else(|| {
            Error::Install(format!(
                "this build ({}) names no version to compare releases with",
                chasm_build::BUILD_ID
            ))
        })?;
        let platform = manifest::platform()
            .ok_or_else(|| Error::Install("chasm publishes no release for this platform".into()))?;
        Ok(Self {
            feed: Feed::for_process()?,
            trust: Trust::for_process(),
            state: StateDir::new(data_dir),
            current,
            platform: platform.to_owned(),
        })
    }

    /// Looks for a release newer than [`Updater::current`]. `None` when
    /// there is none, the feed has no release yet, or the release has no
    /// build for this platform. Records the outcome in the state, for the
    /// next automatic check's time.
    pub fn check(&self, cancel: &AtomicBool) -> Result<Option<Offer>> {
        // Nothing to record: no check could succeed.
        if self.trust.public_key.is_none() {
            return Err(Error::NoKey);
        }
        let result = self.check_inner(cancel);
        let now = now_ms();
        let _ = self.state.modify(|s| match &result {
            Ok(_) => s.checked(now),
            Err(Error::Cancelled) => {}
            Err(_) => s.check_failed(now),
        });
        result
    }

    fn check_inner(&self, cancel: &AtomicBool) -> Result<Option<Offer>> {
        let state = self.state.load();
        let etag = state.manifest.as_ref().and(state.etag.as_deref());
        let latest = self.feed.fetch(
            &self.feed.latest(manifest::MANIFEST),
            etag,
            manifest::MAX_MANIFEST,
        )?;
        let (manifest_text, signature, etag, discovered) = match latest {
            // Only chasm's own feed lacks a latest release, before the
            // first one; another is misconfigured or broken.
            feed::Fetched::NotFound if !self.feed.is_default() => {
                return Err(Error::Network(format!(
                    "{} was not found",
                    self.feed.latest(manifest::MANIFEST)
                )));
            }
            feed::Fetched::NotFound => {
                self.state.modify(|s| {
                    s.etag = None;
                    s.manifest = None;
                    s.signature = None;
                })?;
                return Ok(None);
            }
            feed::Fetched::NotModified => {
                match (state.manifest, state.signature) {
                    (Some(manifest), Some(signature)) => (manifest, signature, state.etag, None),
                    // Only a fetch with a cached manifest is conditional.
                    _ => return Err(Error::Network("the feed answered 304 unasked".into())),
                }
            }
            feed::Fetched::Body { bytes, etag } => {
                let latest: Latest = serde_json::from_slice(&bytes).map_err(|e| {
                    Error::Verification(format!("invalid latest {}: {e}", manifest::MANIFEST))
                })?;
                let tag = format!("v{}", latest.version);
                let pinned = |file| self.feed.pinned(&tag, file);
                let manifest = self
                    .feed
                    .fetch_file(&pinned(manifest::MANIFEST), manifest::MAX_MANIFEST)?;
                let signature = self
                    .feed
                    .fetch_file(&pinned(manifest::SIGNATURE), manifest::MAX_SIGNATURE)?;
                let manifest = String::from_utf8(manifest).map_err(|_| {
                    Error::Verification(format!("{} is not UTF-8", manifest::MANIFEST))
                })?;
                let signature = String::from_utf8(signature).map_err(|_| {
                    Error::Verification(format!("{} is not UTF-8", manifest::SIGNATURE))
                })?;
                (manifest, signature, etag, Some(latest.version))
            }
        };
        self.trust
            .verify_manifest(manifest_text.as_bytes(), &signature)?;
        let manifest = Manifest::parse(manifest_text.as_bytes())?;
        if let Some(tagged) = discovered
            && tagged != manifest.version
        {
            return Err(Error::Verification(format!(
                "the release tagged v{tagged} describes version {}",
                manifest.version
            )));
        }
        self.state.modify(|s| {
            s.etag = etag;
            s.manifest = Some(manifest_text.clone());
            s.signature = Some(signature.clone());
        })?;
        if !self
            .current
            .is_replaced_by(&manifest.version, manifest.build_seq)
        {
            return Ok(None);
        }
        let Some(asset) = manifest.asset(&self.platform).cloned() else {
            return Ok(None);
        };
        let changelog = self.changelog(&manifest, cancel)?;
        Ok(Some(Offer {
            manifest,
            asset,
            changelog,
            current: self.current.clone(),
        }))
    }

    /// The release's changelog, from the download cache or the feed. The
    /// bytes verified are the bytes returned; the cache is only kept for
    /// the next check.
    fn changelog(&self, manifest: &Manifest, cancel: &AtomicBool) -> Result<String> {
        let asset = &manifest.changelog;
        let cached = self.state.downloads().join(format!("{}.md", asset.sha256));
        let matches = |bytes: &[u8]| {
            verify::copy_checked(&mut &bytes[..], &mut io::sink(), asset, cancel, &mut |_| {})
        };
        let mut bytes = Vec::new();
        let read = fs::File::open(&cached)
            .and_then(|file| file.take(asset.size + 1).read_to_end(&mut bytes));
        if read.is_err() || matches(&bytes).is_err() {
            let url = self.feed.pinned(&manifest.tag(), &asset.name);
            bytes = self.feed.fetch_file(&url, asset.size)?;
            matches(&bytes)?;
            // Without a cache the next check fetches it again.
            let _ = self.store(&cached, &bytes);
        }
        String::from_utf8(bytes)
            .map_err(|_| Error::Verification(format!("{} is not UTF-8", asset.name)))
    }

    /// Writes `bytes` to `path` in the downloads through a partial file of
    /// this process's own, so concurrent writers never share one.
    fn store(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        self.state.ensure()?;
        let mut part = part_file(path)?;
        part.write_all(bytes)
            .map_err(Error::at("write", part.path()))?;
        part.persist(path)
            .map_err(|e| Error::at("write", path)(e.error))?;
        Ok(())
    }

    /// Downloads `asset` of release `tag` to `path`, through a partial
    /// file of its own, checking its size and hash.
    fn fetch_verified(
        &self,
        tag: &str,
        asset: &Asset,
        path: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<()> {
        self.state.ensure()?;
        download_verified(&self.feed, tag, asset, path, cancel, progress)
    }

    /// Downloads and verifies the offer's archive, unless it is in the
    /// download cache already, and removes every other download. Takes the
    /// update lock while it runs.
    pub fn download(
        &self,
        offer: &Offer,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<Download> {
        let _lock = self.state.lock()?;
        let asset = &offer.asset;
        let archive = self
            .state
            .downloads()
            .join(format!("{}.tar.gz", asset.sha256));
        let total = asset.size;
        if !verify::file_matches(&archive, asset) {
            self.fetch_verified(
                &offer.manifest.tag(),
                asset,
                &archive,
                cancel,
                &mut |done| progress(Progress { done, total }),
            )?;
        }
        progress(Progress { done: total, total });
        self.sweep_downloads(std::slice::from_ref(&archive), &offer.manifest);
        Ok(Download {
            offer: offer.clone(),
            archive,
        })
    }

    /// Removes the downloads other than `keep` and the manifest's
    /// changelog, and partial files old enough that no process still
    /// writes them. Anything else in the directory stays.
    fn sweep_downloads(&self, keep: &[PathBuf], manifest: &Manifest) {
        let changelog = self
            .state
            .downloads()
            .join(format!("{}.md", manifest.changelog.sha256));
        let Ok(entries) = fs::read_dir(self.state.downloads()) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path == changelog || keep.contains(&path) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let stale_part = name.ends_with(".part")
                && fs::symlink_metadata(&path)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age >= PART_GRACE);
            if is_download_name(&name) || stale_part {
                let _ = fs::remove_file(&path);
            }
        }
    }

    /// Installs a download into `target`, under the update lock. Does
    /// nothing if the installation already has the release or a newer
    /// one. The running chasmd isn't touched: see [`Installed::handover`].
    pub fn install(
        &self,
        download: &Download,
        target: &Target,
        cancel: &AtomicBool,
    ) -> Result<Installed> {
        let _lock = self.state.lock()?;
        let manifest = &download.offer.manifest;
        // Hashed and extracted through one descriptor, so what is
        // extracted is what was verified.
        let path = &download.archive;
        let mut archive = fs::File::open(path)
            .map_err(|e| Error::Verification(format!("{} is gone: {e}", path.display())))?;
        let asset = &download.offer.asset;
        match verify::copy_checked(&mut archive, &mut io::sink(), asset, cancel, &mut |_| {}) {
            Ok(()) => {}
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => {
                // Named by a hash it doesn't have: useless to anyone.
                let _ = fs::remove_file(path);
                return Err(Error::Verification(format!(
                    "{} changed since it was downloaded: {e}",
                    path.display()
                )));
            }
        }
        archive.rewind().map_err(Error::at("read", path))?;
        match target {
            #[cfg(windows)]
            Target::WindowsTree { tree } => {
                install::windows::install(tree, archive, manifest, cancel)
            }
            #[cfg(target_os = "macos")]
            Target::MacBundle { bundle } => {
                install::macos::install(bundle, archive, manifest, &self.trust, &self.state, cancel)
            }
            #[cfg(target_os = "linux")]
            Target::LinuxTree { .. } => {
                install::linux::install(target, archive, manifest, &self.state, cancel)
            }
            #[allow(unreachable_patterns)]
            other => Err(Error::NotUpdatable(NotUpdatable::UnknownLayout {
                path: other.path().to_owned(),
                reason: "not an installation of this platform".into(),
            })),
        }
    }
}

/// Downloads `asset` of release `tag` from `feed` to `path`, through a
/// partial file of its own beside it, checking its size and hash. `path`
/// appears only once it is whole and verified.
pub(crate) fn download_verified(
    feed: &Feed,
    tag: &str,
    asset: &Asset,
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let url = feed.pinned(tag, &asset.name);
    let (mut reader, _) = feed
        .open(&url)?
        .ok_or_else(|| Error::Network(format!("{url} was not found")))?;
    // Removed on drop unless persisted.
    let mut part = part_file(path)?;
    verify::copy_checked(&mut reader, part.as_file_mut(), asset, cancel, progress)?;
    part.as_file()
        .sync_all()
        .map_err(Error::at("write", part.path()))?;
    part.persist(path)
        .map_err(|e| Error::at("write", path)(e.error))?;
    Ok(())
}

/// A partial file beside `path`, named after it, that no other writer
/// shares.
fn part_file(path: &Path) -> Result<tempfile::NamedTempFile> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    tempfile::Builder::new()
        .prefix(&format!("{name}."))
        .suffix(".part")
        .tempfile_in(dir)
        .map_err(Error::at("create a partial file in", dir))
}

/// `<sha256>.tar.gz` or `<sha256>.md`: a finished download.
fn is_download_name(name: &str) -> bool {
    let hash = name
        .strip_suffix(".tar.gz")
        .or_else(|| name.strip_suffix(".md"));
    hash.is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Deletes the installation an earlier update replaced, if any: call it
/// once the new build runs. Only a `.chasm-update-previous` directory the
/// updater made, with its marker, is removed.
pub fn cleanup(state: &StateDir) {
    let Some(previous) = state.load().pending_cleanup else {
        return;
    };
    let ours = previous
        .file_name()
        .is_some_and(|n| n == ".chasm-update-previous")
        && install::made_by_updater(&previous);
    if ours && fs::remove_dir_all(&previous).is_err() {
        return;
    }
    let _ = state.modify(|s| {
        if s.pending_cleanup.as_ref() == Some(&previous) {
            s.pending_cleanup = None;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_deletes_only_a_previous_installation_the_updater_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let state = StateDir::new(data.path());
        let previous = dir.path().join(".chasm-update-previous");
        fs::create_dir(&previous).unwrap();
        fs::write(previous.join("precious"), "x").unwrap();
        state
            .modify(|s| s.pending_cleanup = Some(previous.clone()))
            .unwrap();
        cleanup(&state);
        assert!(previous.join("precious").exists(), "not the updater's");
        assert_eq!(state.load().pending_cleanup, None);
    }
}
