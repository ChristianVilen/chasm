//! `chasm-release`: writes and signs a release's `manifest.json`, which the
//! updater verifies before trusting anything else in the release, and makes
//! throwaway keys to test the updater with, and checks release archives as
//! the updater would. See `dev/releasing.md`.

use std::fs;
#[cfg(any(unix, test))]
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use chasm_update::changelog;
use chasm_update::manifest::{self, Manifest};
use chasm_update::verify::{self, Trust};
use semver::Version;

const USAGE: &str = "\
Usage:
  chasm-release manifest DIR --version X.Y.Z --build-seq N --key FILE [--test-key]
  chasm-release keygen DIR
  chasm-release verify-archive ARCHIVE --version X.Y.Z --build-seq N
                              [--codesign-requirement REQ]
  chasm-release verify-archive ARCHIVE --headless --version X.Y.Z

manifest  Describes the release in DIR: its chasm-X.Y.Z-<platform>.tar.gz
          archives and CHANGELOG.md, whose `## vX.Y.Z (YYYY-MM-DD)` heading
          gives the release date. Writes DIR/manifest.json and signs it
          into DIR/manifest.json.sig with FILE, an unencrypted minisign
          secret key. N is the CHASM_BUILD_SEQ the release was built with.
          The key must be the release key compiled into chasm unless
          --test-key is given.
keygen    Writes a new unencrypted minisign key pair to DIR/chasm-release.key
          and DIR/chasm-release.pub, and prints the public key, the value of
          CHASM_UPDATE_PUBKEY for a build with the update-test feature.
verify-archive
          Checks a release archive for this platform as the updater does
          before installing it: extracts it with the updater's extractor,
          then on macOS checks Chasm.app's Info.plist, its code signature
          against the release requirement (or REQ) and each binary's
          --version, and on Linux the tree's SHA256SUMS and each binary's
          --version. With --headless (Linux), checks a headless archive:
          its SHA256SUMS, no chasm-app, and the --version of chasm, chasmd
          and chasm-shim.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("manifest") => parse_manifest(&args[1..]).and_then(|a| write_manifest(&a)),
        Some("keygen") if args.len() == 2 => keygen(Path::new(&args[1])),
        Some("verify-archive") => parse_verify(&args[1..]).and_then(|a| verify_archive(&a)),
        Some("-h" | "--help") => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => Err(USAGE.trim_end().to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("chasm-release: {e}");
            ExitCode::FAILURE
        }
    }
}

struct ManifestArgs {
    dir: PathBuf,
    version: Version,
    build_seq: u64,
    key: PathBuf,
    test_key: bool,
}

fn parse_manifest(args: &[String]) -> Result<ManifestArgs, String> {
    let mut dir = None;
    let mut version = None;
    let mut build_seq = None;
    let mut key = None;
    let mut test_key = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--version" => version = Some(parse_version(&value()?)?),
            "--build-seq" => build_seq = Some(parse_build_seq(&value()?)?),
            "--key" => key = Some(PathBuf::from(value()?)),
            "--test-key" => test_key = true,
            other if !other.starts_with('-') && dir.is_none() => dir = Some(PathBuf::from(other)),
            other => return Err(format!("unexpected argument {other}\n\n{USAGE}")),
        }
    }
    let missing = |what: &str| format!("missing {what}\n\n{USAGE}");
    Ok(ManifestArgs {
        dir: dir.ok_or_else(|| missing("DIR"))?,
        version: version.ok_or_else(|| missing("--version"))?,
        build_seq: build_seq.ok_or_else(|| missing("--build-seq"))?,
        key: key.ok_or_else(|| missing("--key"))?,
        test_key,
    })
}

struct VerifyArgs {
    archive: PathBuf,
    version: Version,
    /// `None` for a headless archive, which has no bundle to read it from.
    build_seq: Option<u64>,
    trust: Trust,
}

fn parse_verify(args: &[String]) -> Result<VerifyArgs, String> {
    let mut archive = None;
    let mut version = None;
    let mut build_seq = None;
    let mut headless = false;
    let mut trust = Trust::release();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--version" => version = Some(parse_version(&value()?)?),
            "--build-seq" => build_seq = Some(parse_build_seq(&value()?)?),
            "--codesign-requirement" => trust.codesign_requirement = value()?,
            "--headless" => headless = true,
            other if !other.starts_with('-') && archive.is_none() => {
                archive = Some(PathBuf::from(other));
            }
            other => return Err(format!("unexpected argument {other}\n\n{USAGE}")),
        }
    }
    let missing = |what: &str| format!("missing {what}\n\n{USAGE}");
    Ok(VerifyArgs {
        archive: archive.ok_or_else(|| missing("ARCHIVE"))?,
        version: version.ok_or_else(|| missing("--version"))?,
        build_seq: match (headless, build_seq) {
            (true, None) => None,
            (true, Some(_)) => return Err(format!("--headless takes no --build-seq\n\n{USAGE}")),
            (false, seq) => Some(seq.ok_or_else(|| missing("--build-seq"))?),
        },
        trust,
    })
}

fn verify_archive(args: &VerifyArgs) -> Result<(), String> {
    let Some(build_seq) = args.build_seq else {
        return verify_headless_archive(args);
    };
    chasm_update::install::verify_archive(&args.archive, &args.version, build_seq, &args.trust)
        .map_err(|e| format!("{}: {e}", args.archive.display()))?;
    println!(
        "{}: chasm {} (build {build_seq}) verifies",
        args.archive.display(),
        args.version,
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_headless_archive(args: &VerifyArgs) -> Result<(), String> {
    chasm_update::install::verify_headless_archive(&args.archive, &args.version)
        .map_err(|e| format!("{}: {e}", args.archive.display()))?;
    println!(
        "{}: headless chasm {} verifies",
        args.archive.display(),
        args.version
    );
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn verify_headless_archive(_: &VerifyArgs) -> Result<(), String> {
    Err("--headless checks Linux archives, on Linux".into())
}

fn parse_version(v: &str) -> Result<Version, String> {
    Version::parse(v).map_err(|e| format!("--version {v}: {e}"))
}

fn parse_build_seq(v: &str) -> Result<u64, String> {
    v.parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("invalid --build-seq {v}"))
}

const CHANGELOG: &str = "CHANGELOG.md";

fn write_manifest(args: &ManifestArgs) -> Result<(), String> {
    let text = fs::read_to_string(&args.key).map_err(|e| format!("{}: {e}", args.key.display()))?;
    let secret = minisign::SecretKeyBox::from_string(&text)
        .and_then(minisign::SecretKey::from_unencrypted_box)
        .map_err(|e| {
            format!(
                "{}: not an unencrypted minisign secret key: {e}",
                args.key.display()
            )
        })?;
    let public = minisign::PublicKey::from_secret_key(&secret)
        .map_err(|e| format!("{}: {e}", args.key.display()))?
        .to_base64();
    match verify::RELEASE_PUBLIC_KEY {
        Some(release) if release != public && !args.test_key => {
            return Err(format!(
                "{} is not the release key chasm verifies with; pass --test-key to sign \
                 a release for a test build",
                args.key.display()
            ));
        }
        None if !args.test_key => {
            return Err(
                "chasm has no release key yet (chasm_update::verify::RELEASE_PUBLIC_KEY); \
                 pass --test-key to sign a release for a test build"
                    .into(),
            );
        }
        _ => {}
    }

    let notes_path = args.dir.join(CHANGELOG);
    let notes =
        fs::read_to_string(&notes_path).map_err(|e| format!("{}: {e}", notes_path.display()))?;
    changelog::check(&notes).map_err(|e| format!("{}: {e}", notes_path.display()))?;
    let date = release_date(&notes, &args.version).ok_or_else(|| {
        format!(
            "{} has no `## v{} (YYYY-MM-DD)` section",
            notes_path.display(),
            args.version
        )
    })?;

    let manifest = Manifest::describe(
        &args.dir,
        args.version.clone(),
        args.build_seq,
        &date,
        chasm_protocol::PROTOCOL,
        CHANGELOG,
    )
    .map_err(|e| e.to_string())?;
    let json = manifest.to_json();
    let signature = minisign::sign(
        None,
        &secret,
        json.as_bytes(),
        Some(&format!("chasm {} {}", manifest.tag(), manifest::MANIFEST)),
        None,
    )
    .map_err(|e| format!("signing: {e}"))?
    .into_string();
    // What the updater will do with them.
    Trust {
        public_key: Some(public),
        codesign_requirement: String::new(),
    }
    .verify_manifest(json.as_bytes(), &signature)
    .map_err(|e| e.to_string())?;

    for (name, text) in [
        (manifest::MANIFEST, &json),
        (manifest::SIGNATURE, &signature),
    ] {
        let path = args.dir.join(name);
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    for (platform, asset) in &manifest.assets {
        println!("{platform}: {} ({} bytes)", asset.name, asset.size);
    }
    println!(
        "wrote {} and {} for {} ({date}, build {})",
        manifest::MANIFEST,
        manifest::SIGNATURE,
        manifest.tag(),
        manifest.build_seq
    );
    Ok(())
}

/// The date of `version`'s section of the changelog.
fn release_date(notes: &str, version: &Version) -> Option<String> {
    changelog::releases_between(notes, &Version::new(0, 0, 0), version)
        .into_iter()
        .find(|release| release.version == *version)?
        .date
}

#[cfg(windows)]
fn keygen(_: &Path) -> Result<(), String> {
    Err("release key generation requires Unix file permissions".into())
}

#[cfg(unix)]
use write_keypair as keygen;

// Tests generate disposable keys in a private fixture directory.
#[cfg(any(unix, test))]
fn write_keypair(dir: &Path) -> Result<(), String> {
    let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .map_err(|e| e.to_string())?;
    let secret = pair
        .sk
        .to_box(Some("chasm release test key"))
        .map_err(|e| e.to_string())?
        .into_string();
    let public = pair.pk.to_box().map_err(|e| e.to_string())?.into_string();
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (name, text, mode) in [
        ("chasm-release.key", &secret, 0o600),
        ("chasm-release.pub", &public, 0o644),
    ] {
        let path = dir.join(name);
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        options.mode(mode);
        #[cfg(windows)]
        let _ = mode;
        options
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!("{}", pair.pk.to_base64());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTES: &str = "# Changelog\n\n## Unreleased\n\n## v0.3.0 (2026-12-20)\n\n- Fix: a bug\n";

    fn release(dir: &Path) -> ManifestArgs {
        write_keypair(&dir.join("keys")).unwrap();
        let release = dir.join("release");
        fs::create_dir(&release).unwrap();
        fs::write(release.join(CHANGELOG), NOTES).unwrap();
        fs::write(
            release.join(manifest::archive_name(
                &Version::new(0, 3, 0),
                "macos-aarch64",
            )),
            "archive",
        )
        .unwrap();
        ManifestArgs {
            dir: release,
            version: Version::new(0, 3, 0),
            build_seq: 42,
            key: dir.join("keys/chasm-release.key"),
            test_key: true,
        }
    }

    #[test]
    fn a_signed_manifest_verifies_with_the_generated_public_key() {
        let dir = tempfile::tempdir().unwrap();
        let args = release(dir.path());
        write_manifest(&args).unwrap();
        let json = fs::read(args.dir.join(manifest::MANIFEST)).unwrap();
        let signature = fs::read_to_string(args.dir.join(manifest::SIGNATURE)).unwrap();
        let public = fs::read_to_string(dir.path().join("keys/chasm-release.pub")).unwrap();
        let key = minisign_verify::PublicKey::decode(&public).unwrap();
        key.verify(
            &json,
            &minisign_verify::Signature::decode(&signature).unwrap(),
            false,
        )
        .unwrap();
        let manifest = Manifest::parse(&json).unwrap();
        assert_eq!(manifest.date, "2026-12-20");
        assert_eq!(manifest.build_seq, 42);
        assert_eq!(manifest.protocol, chasm_protocol::PROTOCOL);
        assert_eq!(manifest.assets.len(), 1);

        // keygen never replaces a key.
        assert!(write_keypair(&dir.path().join("keys")).is_err());
    }

    #[test]
    fn a_release_needs_its_changelog_section_and_a_chosen_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut args = release(dir.path());
        args.version = Version::new(0, 4, 0);
        fs::write(
            args.dir
                .join(manifest::archive_name(&args.version, "macos-aarch64")),
            "archive",
        )
        .unwrap();
        assert!(write_manifest(&args).unwrap_err().contains("no `## v0.4.0"));
        args.version = Version::new(0, 3, 0);
        args.test_key = false;
        assert!(
            write_manifest(&args).is_err(),
            "a test key without --test-key"
        );
        assert!(!args.dir.join(manifest::MANIFEST).exists());
    }

    #[test]
    fn verify_archive_takes_a_build_sequence_unless_headless() {
        let args = |list: &[&str]| -> Vec<String> { list.iter().map(|s| s.to_string()).collect() };
        let desktop = parse_verify(&args(&[
            "a.tar.gz",
            "--version",
            "0.3.0",
            "--build-seq",
            "7",
        ]))
        .unwrap();
        assert_eq!(desktop.build_seq, Some(7));
        assert!(parse_verify(&args(&["a.tar.gz", "--version", "0.3.0"])).is_err());
        let headless =
            parse_verify(&args(&["a.tar.gz", "--headless", "--version", "0.3.0"])).unwrap();
        assert_eq!(headless.build_seq, None);
        assert!(
            parse_verify(&args(&[
                "a.tar.gz",
                "--headless",
                "--version",
                "0.3.0",
                "--build-seq",
                "7"
            ]))
            .is_err()
        );
    }
}
