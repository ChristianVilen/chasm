//! What makes a download trustworthy: the manifest's minisign signature
//! by the release key, each file's SHA-256 and size as the manifest gives
//! them, on macOS the bundle's code signature, and every staged
//! executable's `--version`.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chasm_core::text::hex_lower;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::manifest::Asset;

/// The minisign public key (the base64 line of a `.pub` file) whose
/// signature a release manifest needs (key ID DECE366A407FFB4B). A build
/// with `None` refuses to install updates. See `dev/releasing.md`.
pub const RELEASE_PUBLIC_KEY: Option<&str> =
    Some("RWRL+39AajbO3lCD5BeullChZz4dzVvM8vBUENGBD/MQB/tgWA3QhUTS");

/// The code signing requirement a release bundle must satisfy: chasm's
/// Developer ID. Compiled in rather than read from the running bundle, so
/// a self-signed source build can still check a release.
pub const RELEASE_CODESIGN_REQUIREMENT: &str = "anchor apple generic and identifier \"fi.zendit.chasm\" \
     and certificate leaf[subject.OU] = \"YG824X87Y2\"";

/// With the `update-test` feature, replaces [`RELEASE_PUBLIC_KEY`].
pub const PUBLIC_KEY_ENV: &str = "CHASM_UPDATE_PUBKEY";
/// With the `update-test` feature, replaces
/// [`RELEASE_CODESIGN_REQUIREMENT`].
pub const CODESIGN_REQUIREMENT_ENV: &str = "CHASM_UPDATE_CODESIGN_REQUIREMENT";

/// The roots an update is verified against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trust {
    /// A minisign public key, base64.
    pub public_key: Option<String>,
    /// A `codesign -R` requirement for the staged bundle (macOS).
    pub codesign_requirement: String,
}

impl Trust {
    /// The roots compiled into this build.
    pub fn release() -> Self {
        Self {
            public_key: RELEASE_PUBLIC_KEY.map(str::to_owned),
            codesign_requirement: RELEASE_CODESIGN_REQUIREMENT.to_owned(),
        }
    }

    /// The roots for this process: [`Trust::release`], which a build with
    /// the `update-test` feature lets [`PUBLIC_KEY_ENV`] and
    /// [`CODESIGN_REQUIREMENT_ENV`] replace.
    pub fn for_process() -> Self {
        #[allow(unused_mut)]
        let mut trust = Self::release();
        #[cfg(feature = "update-test")]
        {
            let var = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
            if let Some(key) = var(PUBLIC_KEY_ENV) {
                trust.public_key = Some(key);
            }
            if let Some(requirement) = var(CODESIGN_REQUIREMENT_ENV) {
                trust.codesign_requirement = requirement;
            }
        }
        trust
    }

    /// Fails unless `signature`, a minisign signature file, is the release
    /// key's over `manifest`.
    pub fn verify_manifest(&self, manifest: &[u8], signature: &str) -> Result<()> {
        let key = self.public_key.as_deref().ok_or(Error::NoKey)?;
        let key = minisign_verify::PublicKey::from_base64(key.trim())
            .map_err(|e| Error::Verification(format!("invalid release public key: {e}")))?;
        let signature = minisign_verify::Signature::decode(signature)
            .map_err(|e| Error::Verification(format!("invalid manifest signature: {e}")))?;
        key.verify(manifest, &signature, false).map_err(|e| {
            Error::Verification(format!(
                "the manifest's signature is not the release key's: {e}"
            ))
        })
    }
}

/// Copies `reader` to `writer`, failing unless it is exactly `asset`'s
/// size and SHA-256. Reports the bytes copied so far to `progress`, and
/// stops when `cancel` is set.
pub(crate) fn copy_checked(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    asset: &Asset,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::Network(format!("downloading {}: {e}", asset.name))),
        };
        done += n as u64;
        if done > asset.size {
            return Err(Error::Verification(format!(
                "{} is larger than the {} bytes the manifest gives",
                asset.name, asset.size
            )));
        }
        hasher.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(Error::io(format!("writing {}", asset.name)))?;
        progress(done);
    }
    if done != asset.size {
        return Err(Error::Verification(format!(
            "{} has {done} bytes, the manifest gives {}",
            asset.name, asset.size
        )));
    }
    let sha256 = hex_lower(&hasher.finalize());
    if sha256 != asset.sha256 {
        return Err(Error::Verification(format!(
            "{} has SHA-256 {sha256}, the manifest gives {}",
            asset.name, asset.sha256
        )));
    }
    Ok(())
}

/// Whether the file at `path` is `asset`, by size and SHA-256.
pub(crate) fn file_matches(path: &Path, asset: &Asset) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    copy_checked(
        &mut file,
        &mut std::io::sink(),
        asset,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .is_ok()
}

/// How long a staged executable may take to print its version.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Fails unless `exe --version` prints `<name> <version>`, as every chasm
/// binary does before it starts anything. Runs on a throwaway channel with
/// a minimal environment.
pub(crate) fn probe_version(exe: &Path, name: &str, version: &str) -> Result<()> {
    let out = probe_output(exe)?;
    let expected = format!("{name} {version}");
    if out != expected {
        return Err(Error::Verification(format!(
            "{} --version printed {out:?}, expected {expected:?}",
            exe.display(),
        )));
    }
    Ok(())
}

/// What `exe --version` prints, without its trailing newline, from a
/// sandboxed, time-limited run. Fails if it can't run, doesn't finish in
/// time, or exits unsuccessfully.
pub(crate) fn probe_output(exe: &Path) -> Result<String> {
    let mut command = Command::new(exe);
    command
        .arg("--version")
        .env_clear()
        .env(
            "CHASM_CHANNEL",
            format!("update-check-{}", std::process::id()),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    command.env("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    for key in ["SystemRoot", "USERPROFILE", "LOCALAPPDATA", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if let Some(home) = std::env::home_dir() {
        command.env("HOME", home);
    }
    // A file just written may still be open for writing in a child forked
    // meanwhile, until that child execs.
    #[cfg(unix)]
    let mut attempts = 0;
    let mut child = loop {
        match chasm_core::spawn::spawn(&mut command) {
            #[cfg(unix)]
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            other => {
                break other.map_err(|e| {
                    Error::Verification(format!("cannot run {} --version: {e}", exe.display()))
                })?;
            }
        }
    };
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Verification(format!(
                    "{} --version did not finish",
                    exe.display()
                )));
            }
            Err(e) => return Err(Error::io(format!("waiting for {}", exe.display()))(e)),
        }
    };
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    if !status.success() {
        return Err(Error::Verification(format!(
            "{} --version printed {:?} ({status})",
            exe.display(),
            out.trim_end()
        )));
    }
    Ok(out.trim_end().to_owned())
}

/// Fails unless the bundle at `path` has a valid code signature, nested
/// code included, that satisfies `requirement`.
#[cfg(target_os = "macos")]
pub(crate) fn codesign(path: &Path, requirement: &str) -> Result<()> {
    let output = chasm_core::spawn::output(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(format!("-R={requirement}"))
            .arg(path),
    )
    .map_err(Error::io("running codesign"))?;
    if !output.status.success() {
        return Err(Error::Verification(format!(
            "the update's code signature isn't chasm's: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(bytes: &[u8]) -> Asset {
        Asset {
            name: "a.tar.gz".into(),
            sha256: hex_lower(&Sha256::digest(bytes)),
            size: bytes.len() as u64,
        }
    }

    fn copy(bytes: &[u8], asset: &Asset) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut seen = 0;
        copy_checked(
            &mut &bytes[..],
            &mut out,
            asset,
            &AtomicBool::new(false),
            &mut |n| seen = n,
        )?;
        assert_eq!(seen, bytes.len() as u64);
        Ok(out)
    }

    #[test]
    fn copies_must_match_size_and_hash() {
        let good = asset(b"hello");
        assert_eq!(copy(b"hello", &good).unwrap(), b"hello");
        assert!(matches!(copy(b"hell", &good), Err(Error::Verification(_))));
        assert!(matches!(
            copy(b"hello!", &good),
            Err(Error::Verification(_))
        ));
        assert!(matches!(copy(b"jello", &good), Err(Error::Verification(_))));
        let cancelled = copy_checked(
            &mut &b"hello"[..],
            &mut Vec::new(),
            &good,
            &AtomicBool::new(true),
            &mut |_| {},
        );
        assert!(matches!(cancelled, Err(Error::Cancelled)));
    }

    #[test]
    fn manifests_need_the_release_key_s_signature() {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        let other =
            minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                .unwrap();
        let sign = |data: &[u8], pair: &minisign::KeyPair| {
            minisign::sign(None, &pair.sk, data, None, None)
                .unwrap()
                .into_string()
        };
        let trust = Trust {
            public_key: Some(pair.pk.to_base64()),
            codesign_requirement: String::new(),
        };
        let manifest = b"{\"schema\":1}";
        trust
            .verify_manifest(manifest, &sign(manifest, &pair))
            .unwrap();
        for (what, result) in [
            (
                "tampered",
                trust.verify_manifest(b"{\"schema\":2}", &sign(manifest, &pair)),
            ),
            (
                "other key",
                trust.verify_manifest(manifest, &sign(manifest, &other)),
            ),
            (
                "garbage",
                trust.verify_manifest(manifest, "untrusted comment: x\nnot base64\n"),
            ),
        ] {
            assert!(matches!(result, Err(Error::Verification(_))), "{what}");
        }
        let keyless = Trust {
            public_key: None,
            ..trust
        };
        assert!(matches!(
            keyless.verify_manifest(manifest, &sign(manifest, &pair)),
            Err(Error::NoKey)
        ));
    }

    #[test]
    fn release_builds_trust_only_the_compiled_in_roots() {
        assert_eq!(
            Trust::release().public_key,
            RELEASE_PUBLIC_KEY.map(str::to_owned)
        );
        #[cfg(not(feature = "update-test"))]
        assert_eq!(Trust::for_process(), Trust::release());
    }

    #[cfg(unix)]
    #[test]
    fn probes_check_the_printed_version() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("chasm");
        std::fs::write(&exe, "#!/bin/sh\necho \"chasm 0.3.0\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        probe_version(&exe, "chasm", "0.3.0").unwrap();
        assert!(probe_version(&exe, "chasm", "0.3.1").is_err());
        assert!(probe_version(&exe, "chasmd", "0.3.0").is_err());
        assert!(probe_version(&dir.path().join("missing"), "chasm", "0.3.0").is_err());
    }
}
