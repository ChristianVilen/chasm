#![cfg(unix)]
//! The updater against a feed served over loopback HTTP: releases signed
//! with a throwaway minisign key, real tar.gz archives of stub executables,
//! and installs into temporary directories (an ad hoc signed bundle on
//! macOS, the release's own `install` on Linux).

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use chasm_update::manifest::{self, Manifest};
use chasm_update::{Build, Error, Feed, Offer, StateDir, Trust, Updater};
use semver::Version;
use sha2::{Digest as _, Sha256};

/// A minimal HTTP/1.1 server of fixed files under `/releases`.
struct Server {
    port: u16,
    shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
    files: HashMap<String, Served>,
    log: Vec<Request>,
}

#[derive(Clone, Default)]
struct Served {
    body: Vec<u8>,
    etag: Option<String>,
    /// Close the connection after this many bytes of the body, though the
    /// headers promise all of it.
    truncate_at: Option<usize>,
    /// Answer `302 Found` to this location instead.
    redirect: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Request {
    path: String,
    if_none_match: Option<String>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let state = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = state.clone();
                std::thread::spawn(move || serve(stream, &state));
            }
        });
        Self { port, shared }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}/releases", self.port)
    }

    /// Serves `body` at `path`, relative to the base.
    fn put(&self, path: &str, served: Served) {
        self.shared
            .lock()
            .unwrap()
            .files
            .insert(format!("/releases/{path}"), served);
    }

    fn body(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.put(
            path,
            Served {
                body: body.into(),
                ..Served::default()
            },
        );
    }

    /// The paths requested since the last call, relative to the base.
    fn take_log(&self) -> Vec<Request> {
        std::mem::take(&mut self.shared.lock().unwrap().log)
    }
}

fn serve(stream: TcpStream, shared: &Mutex<Shared>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
    let mut if_none_match = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("if-none-match")
        {
            if_none_match = Some(value.trim().to_owned());
        }
    }
    let served = {
        let mut shared = shared.lock().unwrap();
        shared.log.push(Request {
            path: path.strip_prefix("/releases/").unwrap_or(&path).to_owned(),
            if_none_match: if_none_match.clone(),
        });
        shared.files.get(&path).cloned()
    };
    let mut out = stream;
    if let Some(location) = served.as_ref().and_then(|s| s.redirect.clone()) {
        let _ = write!(
            out,
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    let Some(served) = served else {
        let _ = out
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    if let Some(etag) = &served.etag
        && Some(etag) == if_none_match.as_ref()
    {
        let _ = write!(
            out,
            "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    let mut head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n",
        served.body.len()
    );
    if let Some(etag) = &served.etag {
        head.push_str(&format!("ETag: {etag}\r\n"));
    }
    head.push_str("\r\n");
    let body = &served.body[..served.truncate_at.unwrap_or(served.body.len())];
    let _ = out.write_all(head.as_bytes());
    let _ = out.write_all(body);
    let _ = out.flush();
    let _ = out.shutdown(Shutdown::Both);
}

/// The platform whose archives the tests publish and install.
fn platform() -> &'static str {
    manifest::platform().unwrap_or(manifest::PLATFORMS[0])
}

const CHANGELOG: &str = "# Changelog

## Unreleased

## v0.3.0 (2026-12-20)

- Fix: the thing that broke
- Breaking: the old flag is gone

## v0.2.5 (2026-12-18)

- New: a feature

## v0.2.0 (2026-12-10)

- New: the first release
";

/// A feed on a loopback server and the key that signs its releases.
struct TestFeed {
    server: Server,
    key: minisign::KeyPair,
    /// Where each release's files are written before they are served.
    dir: tempfile::TempDir,
}

/// A release's files: its archive for [`platform`] and its changelog.
struct Release<'a> {
    version: &'a str,
    build_seq: u64,
    archive: Vec<u8>,
    changelog: &'a str,
}

impl TestFeed {
    fn new() -> Self {
        Self {
            server: Server::start(),
            key: keypair(),
            dir: tempfile::tempdir().unwrap(),
        }
    }

    /// Publishes `release` as the latest, signed with `key`.
    fn publish_signed(&self, release: &Release, key: &minisign::KeyPair) -> Manifest {
        let version = Version::parse(release.version).unwrap();
        let dir = self.dir.path().join(release.version);
        fs::create_dir_all(&dir).unwrap();
        let archive = manifest::archive_name(&version, platform());
        fs::write(dir.join(&archive), &release.archive).unwrap();
        fs::write(dir.join("CHANGELOG.md"), release.changelog).unwrap();
        let manifest = Manifest::describe(
            &dir,
            version,
            release.build_seq,
            "2026-12-20",
            1,
            "CHANGELOG.md",
        )
        .unwrap();
        let json = manifest.to_json();
        let tag = manifest.tag();
        let at = |file: &str| format!("download/{tag}/{file}");
        self.server.body(&at(manifest::MANIFEST), json.clone());
        self.server
            .body(&at(manifest::SIGNATURE), sign(json.as_bytes(), key));
        self.server.body(&at(&archive), release.archive.clone());
        self.server.body(&at("CHANGELOG.md"), release.changelog);
        self.server.put(
            &format!("latest/download/{}", manifest::MANIFEST),
            Served {
                body: json.clone().into_bytes(),
                etag: Some(format!("\"{}\"", hex(json.as_bytes()))),
                ..Served::default()
            },
        );
        manifest
    }

    fn publish(&self, release: &Release) -> Manifest {
        self.publish_signed(release, &self.key)
    }

    /// An updater of build `version` at `build_seq`, its state in `data`.
    fn updater(&self, data: &Path, version: &str, build_seq: u64) -> Updater {
        Updater {
            feed: Feed::parse(&self.server.base()).unwrap(),
            trust: Trust {
                public_key: Some(self.key.pk.to_base64()),
                codesign_requirement: "identifier \"fi.zendit.chasm\"".into(),
            },
            state: StateDir::new(data),
            current: Build::parse(version, build_seq).unwrap(),
            platform: platform().to_owned(),
        }
    }
}

fn keypair() -> minisign::KeyPair {
    minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap()
}

fn sign(data: &[u8], key: &minisign::KeyPair) -> String {
    minisign::sign(None, &key.sk, data, None, None)
        .unwrap()
        .into_string()
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn release(version: &str, build_seq: u64) -> Release<'_> {
    Release {
        version,
        build_seq,
        archive: format!("archive of {version}").into_bytes(),
        changelog: CHANGELOG,
    }
}

fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

fn paths(log: &[Request]) -> Vec<&str> {
    log.iter().map(|r| r.path.as_str()).collect()
}

fn check(updater: &Updater) -> chasm_update::Result<Option<Offer>> {
    updater.check(&no_cancel())
}

#[test]
fn offers_a_newer_release_pinned_to_its_tag_and_revalidates_with_its_etag() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    let manifest = feed.publish(&release("0.3.0", 200));
    let updater = feed.updater(data.path(), "0.2.0", 100);

    let offer = check(&updater).unwrap().expect("an offer");
    assert_eq!(offer.version(), &Version::new(0, 3, 0));
    assert_eq!(offer.asset, *manifest.asset(platform()).unwrap());
    let notes = offer.notes();
    assert_eq!(
        notes
            .iter()
            .map(|n| n.version.to_string())
            .collect::<Vec<_>>(),
        ["0.3.0", "0.2.5"]
    );
    assert_eq!(
        notes[0].groups[0].kind,
        chasm_update::changelog::Kind::Breaking
    );
    assert_eq!(
        paths(&feed.server.take_log()),
        [
            "latest/download/manifest.json",
            "download/v0.3.0/manifest.json",
            "download/v0.3.0/manifest.json.sig",
            "download/v0.3.0/CHANGELOG.md",
        ]
    );
    let state = updater.state.load();
    assert!(state.etag.is_some());
    assert_eq!(state.failures, 0);
    assert!(state.next_check_ms.is_some());

    // The second check revalidates the cached manifest and reads the
    // changelog from the download cache.
    assert_eq!(check(&updater).unwrap(), Some(offer));
    let log = feed.server.take_log();
    assert_eq!(paths(&log), ["latest/download/manifest.json"]);
    assert_eq!(log[0].if_none_match, state.etag);
}

#[test]
fn releases_that_dont_replace_the_build_are_not_offered() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    feed.publish(&release("0.3.0", 200));
    for (version, seq) in [("0.3.0", 200), ("0.4.0", 300), ("0.2.0", 300)] {
        assert_eq!(
            check(&feed.updater(data.path(), version, seq)).unwrap(),
            None,
            "{version} at {seq}"
        );
    }
    // A source build of the same version, whose build ID carries a hash.
    assert_eq!(
        check(&feed.updater(data.path(), "0.3.0+0123456789abcdef", 100)).unwrap(),
        None
    );
}

#[test]
fn only_chasm_s_own_feed_may_have_no_releases() {
    // chasm's feed answers 404 before the first release; any other feed
    // without a latest manifest is misconfigured or broken.
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    let updater = feed.updater(data.path(), "0.2.0", 100);
    assert!(!updater.feed.is_default());
    let error = check(&updater).unwrap_err();
    assert!(matches!(error, Error::Network(_)), "{error}");
    assert_eq!(updater.state.load().failures, 1);
}

#[test]
fn a_loopback_feed_follows_no_redirects() {
    let feed = TestFeed::new();
    let other = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    other.publish(&release("0.3.0", 200));
    feed.server.put(
        "latest/download/manifest.json",
        Served {
            redirect: Some(format!(
                "http://localhost:{}/releases/latest/download/manifest.json",
                other.server.port
            )),
            ..Served::default()
        },
    );
    let mut updater = feed.updater(data.path(), "0.2.0", 100);
    updater.trust.public_key = Some(other.key.pk.to_base64());
    let error = check(&updater).unwrap_err();
    assert!(matches!(error, Error::Network(_)), "{error}");
    assert!(other.server.take_log().is_empty(), "followed the redirect");
}

#[test]
fn concurrent_checks_share_the_changelog_cache() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    let mut long = release("0.3.0", 200);
    let changelog = format!("{CHANGELOG}{}", "\n- Fix: padding\n".repeat(20_000));
    long.changelog = &changelog;
    feed.publish(&long);
    let downloads = data.path().join("update/downloads");
    for round in 0..20 {
        let _ = fs::remove_dir_all(&downloads);
        let results: Vec<_> = std::thread::scope(|scope| {
            let checks: Vec<_> = (0..4)
                .map(|_| {
                    let updater = feed.updater(data.path(), "0.2.0", 100);
                    scope.spawn(move || check(&updater).map(|o| o.map(|o| o.changelog)))
                })
                .collect();
            checks.into_iter().map(|c| c.join().unwrap()).collect()
        });
        for result in results {
            match result {
                Ok(Some(text)) => assert_eq!(text, changelog, "round {round}"),
                other => panic!("round {round}: {other:?}"),
            }
        }
    }
}

#[test]
fn a_download_keeps_another_process_s_partial_files() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    feed.publish(&release("0.3.0", 200));
    let updater = feed.updater(data.path(), "0.2.0", 100);
    let offer = check(&updater).unwrap().unwrap();
    let downloads = data.path().join("update/downloads");
    // A changelog another process is writing, and a file the updater
    // doesn't know.
    let partial = downloads.join(format!("{}.md.part", "1".repeat(64)));
    let foreign = downloads.join("notes.txt");
    fs::write(&partial, "half").unwrap();
    fs::write(&foreign, "mine").unwrap();
    let stale = downloads.join(format!("{}.tar.gz", "2".repeat(64)));
    fs::write(&stale, "an older release").unwrap();
    updater.download(&offer, &mut |_| {}, &no_cancel()).unwrap();
    assert!(partial.exists(), "an active partial download was swept");
    assert!(foreign.exists());
    assert!(!stale.exists(), "an older download was kept");
}

#[test]
fn a_release_without_this_platform_offers_nothing() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    feed.publish(&release("0.3.0", 200));
    let mut updater = feed.updater(data.path(), "0.2.0", 100);
    updater.platform = "plan9-mips".into();
    assert_eq!(check(&updater).unwrap(), None);
}

#[test]
fn a_manifest_signed_by_another_key_is_refused() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    feed.publish_signed(&release("0.3.0", 200), &keypair());
    let updater = feed.updater(data.path(), "0.2.0", 100);
    let error = check(&updater).unwrap_err();
    assert!(matches!(error, Error::Verification(_)), "{error}");
    let state = updater.state.load();
    assert_eq!(state.manifest, None, "nothing unverified is cached");
    assert_eq!(state.failures, 1);

    let mut keyless = updater.clone();
    keyless.trust.public_key = None;
    assert!(matches!(check(&keyless), Err(Error::NoKey)));
}

#[test]
fn the_latest_manifest_must_be_the_release_it_names() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    let old = feed.publish(&release("0.3.0", 200));
    // The latest manifest names 0.4.0, whose pinned manifest is 0.3.0's,
    // signed: a replayed older release.
    let mut newer = old.clone();
    newer.version = Version::new(0, 4, 0);
    feed.server
        .body("latest/download/manifest.json", newer.to_json());
    let json = old.to_json();
    feed.server
        .body("download/v0.4.0/manifest.json", json.clone());
    feed.server.body(
        "download/v0.4.0/manifest.json.sig",
        sign(json.as_bytes(), &feed.key),
    );
    let error = check(&feed.updater(data.path(), "0.2.0", 100)).unwrap_err();
    assert!(matches!(error, Error::Verification(_)), "{error}");
}

#[test]
fn a_changelog_unlike_the_manifests_is_refused() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    feed.publish(&release("0.3.0", 200));
    feed.server.body(
        "download/v0.3.0/CHANGELOG.md",
        CHANGELOG.replace("broke", "bro!e"),
    );
    let error = check(&feed.updater(data.path(), "0.2.0", 100)).unwrap_err();
    assert!(matches!(error, Error::Verification(_)), "{error}");
}

#[test]
fn oversized_manifests_are_refused() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    feed.server.body(
        "latest/download/manifest.json",
        vec![b' '; manifest::MAX_MANIFEST as usize + 1],
    );
    let error = check(&feed.updater(data.path(), "0.2.0", 100)).unwrap_err();
    assert!(matches!(error, Error::Verification(_)), "{error}");
}

#[test]
fn downloads_are_verified_and_cached() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    let mut big = release("0.3.0", 200);
    big.archive = (0..300_000u32).flat_map(u32::to_le_bytes).collect();
    feed.publish(&big);
    let updater = feed.updater(data.path(), "0.2.0", 100);
    let offer = check(&updater).unwrap().unwrap();
    feed.server.take_log();

    let mut seen = Vec::new();
    let download = updater
        .download(&offer, &mut |p| seen.push(p), &no_cancel())
        .unwrap();
    assert_eq!(fs::read(&download.archive).unwrap(), big.archive);
    let total = big.archive.len() as u64;
    assert!(seen.len() > 1);
    assert!(seen.windows(2).all(|w| w[0].done <= w[1].done));
    assert_eq!(
        seen.last().copied(),
        Some(chasm_update::Progress { done: total, total })
    );
    assert_eq!(feed.server.take_log().len(), 1);

    // The cached archive is reused.
    let again = updater.download(&offer, &mut |_| {}, &no_cancel()).unwrap();
    assert_eq!(again, download);
    assert!(feed.server.take_log().is_empty());
}

#[test]
fn a_truncated_corrupt_or_oversized_download_is_discarded() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    let published = release("0.3.0", 200);
    let manifest = feed.publish(&published);
    let updater = feed.updater(data.path(), "0.2.0", 100);
    let offer = check(&updater).unwrap().unwrap();
    let archive = format!(
        "download/v0.3.0/{}",
        manifest.asset(platform()).unwrap().name
    );
    let body = published.archive.clone();

    let mut corrupt = body.clone();
    corrupt[0] ^= 1;
    let mut longer = body.clone();
    longer.extend_from_slice(b"more");
    let cases = [
        (
            "truncated",
            Served {
                body: body.clone(),
                truncate_at: Some(body.len() / 2),
                ..Served::default()
            },
        ),
        (
            "corrupt",
            Served {
                body: corrupt,
                ..Served::default()
            },
        ),
        (
            "longer",
            Served {
                body: longer,
                ..Served::default()
            },
        ),
        (
            "shorter",
            Served {
                body: body[..body.len() - 1].to_vec(),
                ..Served::default()
            },
        ),
    ];
    let downloads = updater.state.path().join("downloads");
    for (what, served) in cases {
        feed.server.put(&archive, served);
        let error = updater
            .download(&offer, &mut |_| {}, &no_cancel())
            .unwrap_err();
        assert!(
            matches!(error, Error::Verification(_) | Error::Network(_)),
            "{what}: {error}"
        );
        let left: Vec<_> = fs::read_dir(&downloads)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            left.iter().all(|name| name.ends_with(".md")),
            "{what}: {left:?}"
        );
    }

    feed.server.body(&archive, body);
    let cancelled = updater.download(&offer, &mut |_| {}, &AtomicBool::new(true));
    assert!(matches!(cancelled, Err(Error::Cancelled)));
}

#[test]
fn one_process_at_a_time_downloads_or_installs() {
    let feed = TestFeed::new();
    let data = tempfile::tempdir().unwrap();
    feed.publish(&release("0.3.0", 200));
    let updater = feed.updater(data.path(), "0.2.0", 100);
    let offer = check(&updater).unwrap().unwrap();
    let held = updater.state.lock().unwrap();
    assert!(matches!(
        updater.download(&offer, &mut |_| {}, &no_cancel()),
        Err(Error::Busy)
    ));
    // The check takes no lock: it changes nothing outside the state.
    assert!(check(&updater).unwrap().is_some());
    drop(held);
    updater.download(&offer, &mut |_| {}, &no_cancel()).unwrap();
}

/// Writes an executable shell script.
fn script(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stub that prints `<name> <version>` for `--version`.
fn stub(dir: &Path, name: &str, version: &str) {
    script(
        &dir.join(name),
        &format!("[ \"$1\" = --version ] && echo \"{name} {version}\""),
    );
}

#[cfg(target_os = "macos")]
mod macos {
    use std::process::Command;

    use chasm_update::Target;

    use super::*;

    /// A `Chasm.app` of `version` at `seq` in `dir`, whose binaries are
    /// stubs printing `versions[name]` or `version`, ad hoc signed.
    fn bundle(dir: &Path, version: &str, seq: u64, wrong: Option<&str>) -> PathBuf {
        let app = dir.join("Chasm.app");
        let bin = app.join("Contents/MacOS");
        fs::create_dir_all(&bin).unwrap();
        fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>fi.zendit.chasm</string>
<key>CFBundleExecutable</key><string>chasm-app</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{seq}</string>
</dict></plist>
"#
            ),
        )
        .unwrap();
        for name in ["chasm-app", "chasmd", "chasm-shim", "chasm"] {
            let printed = if wrong == Some(name) {
                "9.9.9"
            } else {
                version
            };
            stub(&bin, name, printed);
        }
        let status = chasm_core::spawn::status(
            Command::new("/usr/bin/codesign")
                .args(["--sign", "-", "--force", "--deep"])
                .arg(&app),
        )
        .unwrap();
        assert!(status.success());
        app
    }

    /// `app` archived as a release is: `Chasm.app/` at the root, the code
    /// signatures of scripts in `com.apple.cs.*` extended attributes.
    fn archive(app: &Path) -> Vec<u8> {
        let out = tempfile::tempdir().unwrap();
        let path = out.path().join("a.tar.gz");
        let status = chasm_core::spawn::status(
            Command::new("/usr/bin/tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-czf")
                .arg(&path)
                .arg("-C")
                .arg(app.parent().unwrap())
                .arg("Chasm.app"),
        )
        .unwrap();
        assert!(status.success());
        fs::read(path).unwrap()
    }

    fn plist(app: &Path, key: &str) -> Option<String> {
        chasm_core::channel::plist_string(&app.join("Contents/Info.plist"), key).unwrap()
    }

    struct Setup {
        feed: TestFeed,
        data: tempfile::TempDir,
        apps: tempfile::TempDir,
        installed: PathBuf,
    }

    /// 0.2.0 installed in a temporary Applications-like directory, and a
    /// feed publishing 0.3.0 built by `make`.
    fn setup(make: impl FnOnce(&Path) -> PathBuf) -> Setup {
        let feed = TestFeed::new();
        let apps = tempfile::tempdir().unwrap();
        let installed = bundle(apps.path(), "0.2.0", 100, None);
        let build = tempfile::tempdir().unwrap();
        let mut published = release("0.3.0", 200);
        published.archive = archive(&make(build.path()));
        feed.publish(&published);
        Setup {
            feed,
            data: tempfile::tempdir().unwrap(),
            apps,
            installed,
        }
    }

    fn install(setup: &Setup) -> chasm_update::Result<chasm_update::Installed> {
        let updater = setup.feed.updater(setup.data.path(), "0.2.0", 100);
        let offer = check(&updater).unwrap().unwrap();
        let download = updater.download(&offer, &mut |_| {}, &no_cancel())?;
        let target = Target::of_executable(&setup.installed.join("Contents/MacOS/chasm")).unwrap();
        updater.install(&download, &target, &no_cancel())
    }

    fn leftovers(setup: &Setup) -> Vec<String> {
        fs::read_dir(setup.apps.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n != "Chasm.app")
            .collect()
    }

    #[test]
    fn a_release_swaps_in_and_the_previous_bundle_is_cleaned_up_later() {
        let setup = setup(|dir| bundle(dir, "0.3.0", 200, None));
        let installed = install(&setup).unwrap();
        assert!(!installed.already);
        assert_eq!(
            installed.target,
            Target::MacBundle {
                bundle: setup.installed.canonicalize().unwrap()
            }
        );
        let app = &setup.installed;
        assert_eq!(
            plist(app, "CFBundleShortVersionString").as_deref(),
            Some("0.3.0")
        );
        let printed = chasm_core::spawn::output(
            Command::new(app.join("Contents/MacOS/chasmd")).arg("--version"),
        )
        .unwrap();
        assert_eq!(printed.stdout, b"chasmd 0.3.0\n");
        // The scripts' signatures came through the archive's xattrs.
        let status = chasm_core::spawn::status(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", "--deep"])
                .arg(app),
        )
        .unwrap();
        assert!(status.success());

        let previous = setup.apps.path().join(".chasm-update-previous");
        assert_eq!(
            plist(&previous.join("Chasm.app"), "CFBundleShortVersionString").as_deref(),
            Some("0.2.0")
        );
        assert_eq!(leftovers(&setup), [".chasm-update-previous"]);
        let state = StateDir::new(setup.data.path());
        assert!(state.load().pending_cleanup.is_some());
        chasm_update::cleanup(&state);
        assert!(!previous.exists());
        assert_eq!(state.load().pending_cleanup, None);

        // Installing the same release again changes nothing.
        assert!(install(&setup).unwrap().already);
        assert!(leftovers(&setup).is_empty());
    }

    #[test]
    fn a_binary_of_another_version_keeps_the_installed_bundle() {
        let setup = setup(|dir| bundle(dir, "0.3.0", 200, Some("chasmd")));
        let error = install(&setup).unwrap_err();
        assert!(matches!(error, Error::Verification(_)), "{error}");
        assert!(error.to_string().contains("chasmd"), "{error}");
        assert_eq!(
            plist(&setup.installed, "CFBundleShortVersionString").as_deref(),
            Some("0.2.0")
        );
        assert!(leftovers(&setup).is_empty());
    }

    #[test]
    fn a_bundle_unlike_the_manifest_or_unsigned_is_refused() {
        // Info.plist names another build than the manifest.
        let setup1 = setup(|dir| bundle(dir, "0.3.0", 199, None));
        // Modified after signing.
        let setup2 = setup(|dir| {
            let app = bundle(dir, "0.3.0", 200, None);
            stub(&app.join("Contents/MacOS"), "chasm-shim", "0.3.0 ");
            app
        });
        // A link inside the bundle.
        let setup3 = setup(|dir| {
            let app = bundle(dir, "0.3.0", 200, None);
            std::os::unix::fs::symlink("/etc", app.join("Contents/etc")).unwrap();
            app
        });
        for (what, setup) in [("build", setup1), ("modified", setup2), ("link", setup3)] {
            let error = install(&setup).unwrap_err();
            assert!(matches!(error, Error::Verification(_)), "{what}: {error}");
            assert_eq!(
                plist(&setup.installed, "CFBundleVersion").as_deref(),
                Some("100"),
                "{what}"
            );
            assert!(leftovers(&setup).is_empty(), "{what}");
        }
    }

    #[test]
    fn a_signature_the_requirement_rejects_is_refused() {
        let setup = setup(|dir| bundle(dir, "0.3.0", 200, None));
        let mut updater = setup.feed.updater(setup.data.path(), "0.2.0", 100);
        updater.trust.codesign_requirement = "identifier \"com.example.other\"".into();
        let offer = check(&updater).unwrap().unwrap();
        let download = updater.download(&offer, &mut |_| {}, &no_cancel()).unwrap();
        let target = Target::MacBundle {
            bundle: setup.installed.clone(),
        };
        let error = updater
            .install(&download, &target, &no_cancel())
            .unwrap_err();
        assert!(matches!(error, Error::Verification(_)), "{error}");
        assert_eq!(
            plist(&setup.installed, "CFBundleVersion").as_deref(),
            Some("100")
        );
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::process::Command;

    use chasm_update::Target;

    use super::*;

    const CHANNEL: &str = "upd-test";

    /// A Linux release archive of `version`: stub programs, the real
    /// installer as `install`, the license notices and `SHA256SUMS`. `wrong`
    /// prints another version.
    fn archive(version: &str, wrong: Option<&str>) -> Vec<u8> {
        archive_with(version, wrong, None)
    }

    /// [`archive`], with `installer` as the script `install` runs instead
    /// of the real installer.
    fn archive_with(version: &str, wrong: Option<&str>, installer: Option<&str>) -> Vec<u8> {
        let stage = tempfile::tempdir().unwrap();
        let tree = stage.path().join("chasm-linux");
        fs::create_dir(&tree).unwrap();
        let printed = |name: &str| {
            if wrong == Some(name) {
                "9.9.9"
            } else {
                version
            }
        };
        for name in ["chasm", "chasmd", "chasm-shim"] {
            stub(&tree, name, printed(name));
        }
        script(
            &tree.join("chasm-webkit"),
            &format!("echo \"chasm-webkit {}\"", printed("chasm-webkit")),
        );
        let helper = hex(&fs::read(tree.join("chasm-webkit")).unwrap());
        script(
            &tree.join("chasm-app"),
            &format!(
                "case \"$1\" in --version) echo \"chasm-app {}\";; \
                 --print-webkit-helper-sha256) echo {helper};; esac",
                printed("chasm-app")
            ),
        );
        script(&tree.join("chasm-file-picker"), "exit 0");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-linux");
        match installer {
            Some(text) => script(&tree.join("install"), text),
            None => {
                fs::copy(path, tree.join("install")).unwrap();
            }
        }
        fs::write(
            tree.join("chasm.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>\n",
        )
        .unwrap();
        for icon in ["chasm-128.png", "chasm-256.png"] {
            fs::write(tree.join(icon), b"\x89PNG\r\n\x1a\n").unwrap();
        }
        fs::write(tree.join("README.md"), "# chasm\n").unwrap();
        // The license notices every distribution carries.
        for name in ["LICENSE", "THIRD_PARTY_LICENSES"] {
            fs::write(tree.join(name), "notice\n").unwrap();
        }
        let mut names: Vec<_> = fs::read_dir(&tree)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let sums: String = names
            .iter()
            .map(|n| format!("{}  ./{n}\n", hex(&fs::read(tree.join(n)).unwrap())))
            .collect();
        fs::write(tree.join("SHA256SUMS"), sums).unwrap();

        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        tar.append_dir_all("chasm-linux", &tree).unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }

    struct Setup {
        feed: TestFeed,
        data: tempfile::TempDir,
        home: tempfile::TempDir,
    }

    impl Setup {
        fn tree(&self) -> PathBuf {
            self.home.path().join(format!("lib/chasm-{CHANNEL}"))
        }

        fn version(&self) -> String {
            let out =
                chasm_core::spawn::output(Command::new(self.tree().join("chasm")).arg("--version"))
                    .unwrap();
            String::from_utf8(out.stdout).unwrap()
        }
    }

    /// 0.2.0 installed by its own installer into a temporary home, and a
    /// feed publishing `published` as 0.3.0.
    fn setup(published: Vec<u8>) -> Setup {
        let home = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let archive_path = first.path().join("a.tar.gz");
        fs::write(&archive_path, archive("0.2.0", None)).unwrap();
        let root = chasm_update::archive::extract(
            &archive_path,
            first.path(),
            "chasm-linux",
            &no_cancel(),
        )
        .unwrap();
        let h = home.path();
        let output = chasm_core::spawn::output(
            Command::new(root.join("install"))
                .args(["--channel", CHANNEL])
                .arg("--dest")
                .arg(h.join("lib"))
                .arg("--bin-dir")
                .arg(h.join("bin"))
                .env("XDG_DATA_HOME", h.join("share")),
        )
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let feed = TestFeed::new();
        let mut release = release("0.3.0", 200);
        release.archive = published;
        feed.publish(&release);
        Setup {
            feed,
            data: tempfile::tempdir().unwrap(),
            home,
        }
    }

    fn install(setup: &Setup) -> chasm_update::Result<chasm_update::Installed> {
        let updater = setup.feed.updater(setup.data.path(), "0.2.0", 100);
        let offer = check(&updater).unwrap().unwrap();
        let download = updater.download(&offer, &mut |_| {}, &no_cancel())?;
        let target = Target::of_executable(&setup.tree().join("chasm")).unwrap();
        updater.install(&download, &target, &no_cancel())
    }

    #[test]
    fn the_release_s_installer_replaces_the_tree() {
        let setup = setup(archive("0.3.0", None));
        let h = setup.home.path();
        assert_eq!(
            Target::of_executable(&setup.tree().join("chasm")).unwrap(),
            Target::LinuxTree {
                tree: setup.tree(),
                channel: CHANNEL.into(),
                dest: h.join("lib"),
                bin_dir: h.join("bin"),
                data_home: h.join("share"),
            }
        );
        assert_eq!(setup.version(), "chasm 0.2.0\n");
        let installed = install(&setup).unwrap();
        assert!(!installed.already);
        assert_eq!(setup.version(), "chasm 0.3.0\n");
        assert_eq!(
            fs::read_link(h.join(format!("bin/chasm-{CHANNEL}"))).unwrap(),
            setup.tree().join("chasm")
        );
        // Nothing staged is left behind.
        let staged: Vec<_> = fs::read_dir(setup.data.path().join("update"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with("staging-"))
            .collect();
        assert!(staged.is_empty(), "{staged:?}");

        assert!(install(&setup).unwrap().already);
    }

    #[test]
    fn a_binary_of_another_version_keeps_the_installed_tree() {
        let setup = setup(archive("0.3.0", Some("chasmd")));
        let error = install(&setup).unwrap_err();
        assert!(matches!(error, Error::Verification(_)), "{error}");
        assert_eq!(setup.version(), "chasm 0.2.0\n");
    }

    #[test]
    fn staged_binaries_are_probed_before_the_installer_runs() {
        let marker = tempfile::tempdir().unwrap();
        let ran = marker.path().join("ran");
        let installer = format!("touch '{}'", ran.display());
        for wrong in ["chasm", "chasmd", "chasm-shim", "chasm-app"] {
            let setup = setup(archive_with("0.3.0", Some(wrong), Some(&installer)));
            let error = install(&setup).unwrap_err();
            assert!(matches!(error, Error::Verification(_)), "{wrong}: {error}");
            assert!(!ran.exists(), "{wrong}: the installer ran");
        }
    }

    #[test]
    fn a_failure_after_the_installer_ran_says_the_tree_changed() {
        // An installer that claims success but leaves a tree that isn't
        // the release: whatever is installed now, it isn't the old tree.
        let setup = setup(archive_with("0.3.0", None, Some("exit 0")));
        let error = install(&setup).unwrap_err();
        assert!(matches!(error, Error::AfterSwap(_)), "{error}");
    }

    #[test]
    fn a_tree_unlike_its_sums_is_refused() {
        // An archive whose SHA256SUMS lists a file the tree lacks.
        let stage = tempfile::tempdir().unwrap();
        let path = stage.path().join("a.tar.gz");
        fs::write(&path, archive("0.3.0", None)).unwrap();
        let root = chasm_update::archive::extract(&path, stage.path(), "chasm-linux", &no_cancel())
            .unwrap();
        fs::remove_file(root.join("README.md")).unwrap();
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        tar.append_dir_all("chasm-linux", &root).unwrap();
        let setup = setup(tar.into_inner().unwrap().finish().unwrap());
        let error = install(&setup).unwrap_err();
        assert!(matches!(error, Error::Verification(_)), "{error}");
        assert_eq!(setup.version(), "chasm 0.2.0\n");
    }

    #[test]
    fn verify_archive_checks_a_release_tree_as_an_install_does() {
        let dir = tempfile::tempdir().unwrap();
        let verify = |bytes: Vec<u8>, version: &str| {
            let path = dir.path().join("chasm.tar.gz");
            fs::write(&path, bytes).unwrap();
            chasm_update::install::verify_archive(
                &path,
                &semver::Version::parse(version).unwrap(),
                1,
                &Trust::release(),
            )
        };
        verify(archive("0.3.0", None), "0.3.0").unwrap();
        let error = verify(archive("0.3.0", None), "0.4.0").unwrap_err();
        assert!(matches!(error, Error::Verification(_)), "{error}");
        let error = verify(archive_with("0.3.0", Some("chasmd"), None), "0.3.0").unwrap_err();
        assert!(matches!(error, Error::Verification(_)), "{error}");
    }
}
