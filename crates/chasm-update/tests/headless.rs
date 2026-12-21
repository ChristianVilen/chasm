#![cfg(unix)]
//! The headless archive resolver against a `file://` feed laid out as
//! GitHub serves releases, signed with a throwaway minisign key.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chasm_update::headless::Resolver;
use chasm_update::manifest::{self, Manifest};
use chasm_update::{Error, Feed, Trust};
use semver::Version;

const PROTOCOL: u16 = 7;
const PLATFORM: &str = "linux-x86_64-headless";

struct TestFeed {
    dir: tempfile::TempDir,
    key: minisign::KeyPair,
}

impl TestFeed {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            key: minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                .unwrap(),
        }
    }

    /// Publishes release `version` speaking `protocol`, with a headless
    /// archive holding `archive` for each of `platforms`.
    fn publish(&self, version: &str, protocol: u16, platforms: &[&str], archive: &[u8]) {
        let version = Version::parse(version).unwrap();
        let dir = self.release_dir(&version);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("CHANGELOG.md"), "# Changelog\n").unwrap();
        for platform in platforms {
            fs::write(
                dir.join(manifest::archive_name(&version, platform)),
                archive,
            )
            .unwrap();
        }
        let manifest =
            Manifest::describe(&dir, version, 1, "2026-12-20", protocol, "CHANGELOG.md").unwrap();
        let json = manifest.to_json();
        fs::write(dir.join(manifest::MANIFEST), &json).unwrap();
        let signature = minisign::sign(None, &self.key.sk, json.as_bytes(), None, None)
            .unwrap()
            .into_string();
        fs::write(dir.join(manifest::SIGNATURE), signature).unwrap();
    }

    fn release_dir(&self, version: &Version) -> PathBuf {
        self.dir.path().join(format!("download/v{version}"))
    }

    fn resolver(&self, build_id: &str, cache: &Path) -> Resolver {
        Resolver {
            feed: Feed::parse(&format!("file://{}", self.dir.path().display())).unwrap(),
            trust: Trust {
                public_key: Some(self.key.pk.to_base64()),
                ..Trust::release()
            },
            build_id: build_id.to_owned(),
            protocol: PROTOCOL,
            cache: cache.to_owned(),
        }
    }
}

fn resolve(resolver: &Resolver) -> chasm_update::Result<PathBuf> {
    resolver.resolve(PLATFORM, &AtomicBool::new(false))
}

#[test]
fn resolves_the_build_s_own_release_and_reuses_the_cache() {
    let feed = TestFeed::new();
    feed.publish("0.3.0", PROTOCOL, &[PLATFORM], b"server 0.3.0");
    // A later release, which a server of this desktop must not get.
    feed.publish("0.4.0", PROTOCOL, &[PLATFORM], b"server 0.4.0");
    let cache = tempfile::tempdir().unwrap();
    let resolver = feed.resolver("0.3.0", cache.path());

    let path = resolve(&resolver).unwrap();
    assert_eq!(
        path,
        cache
            .path()
            .join("chasm-0.3.0-linux-x86_64-headless.tar.gz")
    );
    assert_eq!(fs::read(&path).unwrap(), b"server 0.3.0");

    // A hit needs nothing from the feed.
    let release = feed.release_dir(&Version::new(0, 3, 0));
    fs::remove_file(release.join("chasm-0.3.0-linux-x86_64-headless.tar.gz")).unwrap();
    assert_eq!(resolve(&resolver).unwrap(), path);

    // A cached file unlike the manifest's is fetched again.
    fs::write(&path, b"server 0.3.X").unwrap();
    assert!(resolve(&resolver).is_err(), "the feed no longer has it");
    fs::write(
        release.join("chasm-0.3.0-linux-x86_64-headless.tar.gz"),
        b"server 0.3.0",
    )
    .unwrap();
    assert_eq!(
        fs::read(resolve(&resolver).unwrap()).unwrap(),
        b"server 0.3.0"
    );
}

#[test]
fn an_archive_unlike_the_signed_manifest_is_refused_and_not_cached() {
    let feed = TestFeed::new();
    feed.publish("0.3.0", PROTOCOL, &[PLATFORM], b"server 0.3.0");
    let release = feed.release_dir(&Version::new(0, 3, 0));
    fs::write(
        release.join("chasm-0.3.0-linux-x86_64-headless.tar.gz"),
        b"server 0.3.1",
    )
    .unwrap();
    let cache = tempfile::tempdir().unwrap();
    let err = resolve(&feed.resolver("0.3.0", cache.path())).unwrap_err();
    assert!(matches!(err, Error::Verification(_)), "{err}");
    assert_eq!(
        fs::read_dir(cache.path()).unwrap().count(),
        0,
        "nothing kept"
    );
}

#[test]
fn a_release_for_another_protocol_or_key_is_refused() {
    let feed = TestFeed::new();
    feed.publish("0.3.0", PROTOCOL + 1, &[PLATFORM], b"server");
    let cache = tempfile::tempdir().unwrap();
    let err = resolve(&feed.resolver("0.3.0", cache.path())).unwrap_err();
    assert!(
        matches!(&err, Error::Verification(m) if m.contains("protocol")),
        "{err}"
    );

    let other = TestFeed::new();
    other.publish("0.3.0", PROTOCOL, &[PLATFORM], b"server");
    let mut resolver = other.resolver("0.3.0", cache.path());
    resolver.trust.public_key = Some(feed.key.pk.to_base64());
    assert!(matches!(resolve(&resolver), Err(Error::Verification(_))));
    resolver.trust.public_key = None;
    assert!(matches!(resolve(&resolver), Err(Error::NoKey)));
}

#[test]
fn a_tag_whose_manifest_names_another_version_is_refused() {
    let feed = TestFeed::new();
    feed.publish("0.3.1", PROTOCOL, &[PLATFORM], b"server");
    let from = feed.release_dir(&Version::new(0, 3, 1));
    let to = feed.release_dir(&Version::new(0, 3, 0));
    fs::rename(from, to).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let err = resolve(&feed.resolver("0.3.0", cache.path())).unwrap_err();
    assert!(matches!(err, Error::Verification(_)), "{err}");
}

#[test]
fn development_builds_unpublished_releases_and_architectures_explain_themselves() {
    let feed = TestFeed::new();
    feed.publish("0.3.0", PROTOCOL, &[PLATFORM], b"server");
    let cache = tempfile::tempdir().unwrap();

    let err = resolve(&feed.resolver("0.3.0+abcdef", cache.path())).unwrap_err();
    assert!(err.to_string().contains("CHASM_HEADLESS_ARCHIVE"), "{err}");

    let err = resolve(&feed.resolver("0.9.0", cache.path())).unwrap_err();
    assert!(err.to_string().contains("no published release"), "{err}");

    let err = feed
        .resolver("0.3.0", cache.path())
        .resolve("linux-aarch64-headless", &AtomicBool::new(false))
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("no server build for linux-aarch64"),
        "{err}"
    );
    let err = feed
        .resolver("0.3.0", cache.path())
        .resolve("linux-x86_64", &AtomicBool::new(false))
        .unwrap_err();
    assert!(matches!(err, Error::Install(_)), "{err}");
}

#[test]
fn the_cache_keeps_one_release_per_platform() {
    let feed = TestFeed::new();
    let both = [PLATFORM, "linux-aarch64-headless"];
    feed.publish("0.3.0", PROTOCOL, &both, b"server 0.3.0");
    feed.publish("0.4.0", PROTOCOL, &both, b"server 0.4.0");
    let cache = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    for platform in both {
        feed.resolver("0.3.0", cache.path())
            .resolve(platform, &cancel)
            .unwrap();
    }
    feed.resolver("0.4.0", cache.path())
        .resolve(PLATFORM, &cancel)
        .unwrap();
    let mut names: Vec<String> = fs::read_dir(cache.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "chasm-0.3.0-linux-aarch64-headless.tar.gz",
            "chasm-0.4.0-linux-x86_64-headless.tar.gz"
        ]
    );
}
