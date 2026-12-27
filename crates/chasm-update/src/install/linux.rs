//! Updating a tree `install-linux` installed, with the release's own
//! installer.
//!
//! The tree records its channel in `.chasm-channel` and its links in
//! `.chasm-links`: the CLI link in the bin directory and the desktop entry
//! under the data home. Trees installed before the PNG-only icon also list
//! the scalable SVG icon under the data home, which the release's installer
//! removes. The release is extracted into a private
//! directory, its `SHA256SUMS` checked and its programs' `--version`
//! probed, and only then its `install` run with the options those files
//! give, so the installer stages, probes and exchanges the tree as a
//! manual upgrade would.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use chasm_core::text::hex_lower;
use sha2::{Digest, Sha256};

use super::{Installed, NotUpdatable, Target};
use crate::archive;
use crate::error::{Error, Result};
use crate::manifest::Manifest;
use crate::state::StateDir;
use crate::verify;
use crate::version::parse_version;

/// The tree directory in a release archive.
pub const ARCHIVE_ROOT: &str = "chasm-linux";
/// The programs in a release tree whose `--version` must match.
pub(crate) const BINARIES: [&str; 4] = ["chasm", "chasmd", "chasm-shim", "chasm-app"];
/// The programs of a headless archive, which installs servers.
pub(crate) const HEADLESS_BINARIES: [&str; 3] = ["chasm", "chasmd", "chasm-shim"];

/// The tree `exe` runs from, if it may update itself.
pub fn target(exe: &Path) -> Result<Target, NotUpdatable> {
    let tree = exe.parent().ok_or_else(|| NotUpdatable::SourceBuild {
        exe: exe.to_owned(),
    })?;
    if !tree.join(".chasm-channel").exists() && !tree.join(".chasm-links").exists() {
        return Err(NotUpdatable::SourceBuild {
            exe: exe.to_owned(),
        });
    }
    tree_target(tree).map_err(|reason| NotUpdatable::UnknownLayout {
        path: tree.to_owned(),
        reason,
    })
}

/// Reads the options that installed `tree` from its marker files, and
/// checks that they describe it: the tree is the channel's, the links
/// are the ones `install-linux` makes for it.
fn tree_target(tree: &Path) -> Result<Target, String> {
    let read = |name: &str| -> Result<String, String> {
        let path = tree.join(name);
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{name}: {e}"))?;
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        if !meta.is_file() || meta.uid() != uid {
            return Err(format!("{name} is not a file of yours"));
        }
        fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))
    };
    let channel = read(".chasm-channel")?;
    let parsed = channel
        .strip_suffix('\n')
        .and_then(|c| chasm_core::channel::Channel::parse(c).ok())
        .ok_or("invalid .chasm-channel")?;
    let identity = parsed.desktop_id();
    let channel = parsed.as_str().to_owned();
    let name = if channel == "stable" {
        "chasm".to_owned()
    } else {
        format!("chasm-{channel}")
    };
    if tree.file_name().is_none_or(|n| *n != *name) {
        return Err(format!("the tree of channel {channel} is named {name}"));
    }
    let links: Vec<PathBuf> = serde_json::from_str(&read(".chasm-links")?)
        .map_err(|e| format!("invalid .chasm-links: {e}"))?;
    let (command, entry, icon) = match links.as_slice() {
        [command, entry] => (command, entry, None),
        [command, entry, icon] => (command, entry, Some(icon)),
        _ => return Err("invalid .chasm-links: expected two or three links".into()),
    };
    if !links.iter().all(|link| link.is_absolute()) {
        return Err("invalid .chasm-links: relative path".into());
    }
    let bin_dir = command
        .parent()
        .filter(|_| command.file_name().is_some_and(|n| *n == *name))
        .ok_or("invalid .chasm-links: unexpected CLI link")?;
    let data_home = entry
        .parent()
        .filter(|dir| dir.file_name().is_some_and(|n| n == "applications"))
        .and_then(Path::parent)
        .filter(|_| {
            entry
                .file_name()
                .is_some_and(|n| *n == *format!("{identity}.desktop"))
        })
        .ok_or("invalid .chasm-links: unexpected desktop entry")?;
    if icon.is_some_and(|icon| {
        *icon
            != data_home
                .join("icons/hicolor/scalable/apps")
                .join(format!("{identity}.svg"))
    }) {
        return Err("invalid .chasm-links: unexpected icon".into());
    }
    Ok(Target::LinuxTree {
        tree: tree.to_owned(),
        channel,
        dest: tree.parent().ok_or("no parent directory")?.to_owned(),
        bin_dir: bin_dir.to_owned(),
        data_home: data_home.to_owned(),
    })
}

/// Installs the verified `archive` of `manifest`'s release over the tree
/// of `target`, unless its `chasm` already is that version or newer. A
/// failure once the installer may have exchanged the tree is
/// [`Error::AfterSwap`].
pub(crate) fn install(
    target: &Target,
    archive: fs::File,
    manifest: &Manifest,
    state: &StateDir,
    cancel: &AtomicBool,
) -> Result<Installed> {
    let Target::LinuxTree {
        tree,
        channel,
        dest,
        bin_dir,
        data_home,
    } = target
    else {
        unreachable!("a Linux install of a macOS target")
    };
    if installed_version(tree).is_some_and(|v| v >= manifest.version) {
        return Ok(Installed {
            target: target.clone(),
            already: true,
        });
    }
    state.ensure()?;
    let staging = tempfile::Builder::new()
        .prefix("staging-")
        .tempdir_in(state.path())
        .map_err(Error::at("create a staging directory in", state.path()))?;
    let root = archive::extract_from(archive, staging.path(), ARCHIVE_ROOT, cancel)?;
    verify_tree(&root, &manifest.version, &BINARIES)?;
    let version = manifest.version.to_string();
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let output = chasm_core::spawn::output(
        Command::new(root.join("install"))
            .arg("--channel")
            .arg(channel)
            .arg("--dest")
            .arg(dest)
            .arg("--bin-dir")
            .arg(bin_dir)
            .env("XDG_DATA_HOME", data_home)
            .current_dir(staging.path()),
    )
    .map_err(Error::at("run", &root.join("install")))?;
    if !output.status.success() {
        let message = format!(
            "the release's installer failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        // The installer exchanges the tree last: if the tree is the
        // release, only what came after failed.
        return Err(
            if installed_version(tree).is_some_and(|v| v == manifest.version) {
                Error::AfterSwap(message)
            } else {
                Error::Install(message)
            },
        );
    }
    verify::probe_version(&tree.join("chasm"), "chasm", &version)
        .map_err(|e| Error::AfterSwap(e.to_string()))?;
    Ok(Installed {
        target: target.clone(),
        already: false,
    })
}

/// Fails unless the extracted release tree at `root` is whole and is
/// `version`: `SHA256SUMS` lists every file, and each of `binaries` prints
/// `version` for `--version`.
pub(crate) fn verify_tree(root: &Path, version: &semver::Version, binaries: &[&str]) -> Result<()> {
    check_sums(root)?;
    let version = version.to_string();
    for &name in binaries {
        verify::probe_version(&root.join(name), name, &version)?;
    }
    Ok(())
}

/// The version the tree's `chasm --version` prints.
fn installed_version(tree: &Path) -> Option<semver::Version> {
    let out = verify::probe_output(&tree.join("chasm")).ok()?;
    parse_version(out.strip_prefix("chasm ")?)
}

/// Fails unless `SHA256SUMS` in `root` lists every other file there, as
/// `./NAME`, with its hash.
pub(crate) fn check_sums(root: &Path) -> Result<()> {
    let bad = |why: String| Error::Verification(format!("release SHA256SUMS: {why}"));
    let sums = fs::read_to_string(root.join("SHA256SUMS")).map_err(|e| bad(e.to_string()))?;
    let mut listed = BTreeMap::new();
    for line in sums.lines() {
        let (hash, name) = line
            .split_once("  ")
            .ok_or_else(|| bad(format!("invalid line {line:?}")))?;
        let name = name.strip_prefix("./").unwrap_or(name);
        if name.contains('/') || listed.insert(name.to_owned(), hash.to_owned()).is_some() {
            return Err(bad(format!("invalid entry {name:?}")));
        }
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(root).map_err(Error::at("read", root))? {
        let entry = entry.map_err(Error::at("read", root))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != "SHA256SUMS" {
            files.push(name);
        }
    }
    files.sort();
    if files != listed.keys().cloned().collect::<Vec<_>>() {
        return Err(bad(format!(
            "lists {:?}, the archive has {files:?}",
            listed.keys()
        )));
    }
    for (name, hash) in &listed {
        let path = root.join(name);
        let bytes = fs::read(&path).map_err(Error::at("read", &path))?;
        if hex_lower(&Sha256::digest(&bytes)) != *hash {
            return Err(bad(format!("{name} doesn't match")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_core::channel::APP_ID;

    fn tree(dir: &Path, channel: &str, links: &str) -> PathBuf {
        let name = if channel == "stable" {
            "chasm".to_owned()
        } else {
            format!("chasm-{channel}")
        };
        let tree = dir.join("lib").join(name);
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join(".chasm-channel"), format!("{channel}\n")).unwrap();
        fs::write(tree.join(".chasm-links"), links).unwrap();
        fs::write(tree.join("chasm"), "").unwrap();
        tree
    }

    fn links(dir: &Path, name: &str, identity: &str) -> String {
        let d = dir.display();
        format!("[\"{d}/bin/{name}\", \"{d}/share/applications/{identity}.desktop\"]")
    }

    /// The links of a tree installed with the scalable SVG icon.
    fn legacy_links(dir: &Path, name: &str, identity: &str) -> String {
        let d = dir.display();
        format!(
            "[\"{d}/bin/{name}\", \"{d}/share/applications/{identity}.desktop\", \
             \"{d}/share/icons/hicolor/scalable/apps/{identity}.svg\"]"
        )
    }

    #[test]
    fn an_installed_tree_names_its_install_options() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let stable = tree(d, "stable", &links(d, "chasm", APP_ID));
        assert_eq!(
            target(&stable.join("chasm")),
            Ok(Target::LinuxTree {
                tree: stable.clone(),
                channel: "stable".into(),
                dest: d.join("lib"),
                bin_dir: d.join("bin"),
                data_home: d.join("share"),
            })
        );
        let preview = tree(
            d,
            "preview",
            &links(d, "chasm-preview", "fi.zendit.chasm.preview"),
        );
        assert!(target(&preview.join("chasm")).is_ok());
        let legacy = d.join("legacy");
        let tree = tree(&legacy, "stable", &legacy_links(&legacy, "chasm", APP_ID));
        assert_eq!(
            target(&tree.join("chasm")),
            Ok(Target::LinuxTree {
                tree: tree.clone(),
                channel: "stable".into(),
                dest: legacy.join("lib"),
                bin_dir: legacy.join("bin"),
                data_home: legacy.join("share"),
            })
        );
    }

    #[test]
    fn other_layouts_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let cargo = d.join("target/release");
        fs::create_dir_all(&cargo).unwrap();
        assert!(matches!(
            target(&cargo.join("chasm")),
            Err(NotUpdatable::SourceBuild { .. })
        ));
        for (what, links) in [
            ("wrong cli", links(d, "chasm-x", APP_ID)),
            ("wrong id", links(d, "chasm", "other")),
            (
                "no entry",
                format!("[\"{0}/bin/chasm\", \"{0}/x\"]", d.display()),
            ),
            (
                "wrong icon",
                links(d, "chasm", APP_ID).replace(']', &format!(", \"{}/x.svg\"]", d.display())),
            ),
            ("not json", "nope".to_owned()),
            (
                "relative",
                "[\"bin/chasm\", \"a/applications/fi.zendit.chasm.desktop\", \"x\"]".into(),
            ),
        ] {
            let sub = d.join(what.replace(' ', "-"));
            let tree = tree(&sub, "stable", &links);
            assert!(
                matches!(
                    target(&tree.join("chasm")),
                    Err(NotUpdatable::UnknownLayout { .. })
                ),
                "{what}"
            );
        }
        let misnamed = d.join("misnamed/chasm");
        fs::create_dir_all(&misnamed).unwrap();
        fs::write(misnamed.join(".chasm-channel"), "preview\n").unwrap();
        fs::write(
            misnamed.join(".chasm-links"),
            links(d, "chasm-preview", "fi.zendit.chasm.preview"),
        )
        .unwrap();
        assert!(matches!(
            target(&misnamed.join("chasm")),
            Err(NotUpdatable::UnknownLayout { .. })
        ));
    }

    #[test]
    fn sums_must_cover_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a"), "a").unwrap();
        fs::write(root.join("b"), "b").unwrap();
        let sum = |s: &str| hex_lower(&Sha256::digest(s.as_bytes()));
        let write = |text: String| fs::write(root.join("SHA256SUMS"), text).unwrap();
        write(format!("{}  ./a\n{}  ./b\n", sum("a"), sum("b")));
        check_sums(root).unwrap();
        write(format!("{}  ./a\n", sum("a")));
        assert!(check_sums(root).is_err(), "unlisted file");
        write(format!("{}  ./a\n{}  ./b\n", sum("a"), sum("c")));
        assert!(check_sums(root).is_err(), "wrong hash");
        write(format!(
            "{}  ./a\n{}  ./b\n{}  ./c\n",
            sum("a"),
            sum("b"),
            sum("c")
        ));
        assert!(check_sums(root).is_err(), "missing file");
    }
}
