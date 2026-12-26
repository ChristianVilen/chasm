//! The guides chasmd gives the agents it runs: the `chasm` and
//! `chasm-coordinator` skills, [`crate::skill`], which teach an agent the
//! `chasm` command and running work across agents. Each
//! harness takes it as a [`Bundle`] of files chasmd writes to the channel's
//! data directory and names on the agent's command line, so neither the
//! user's agent configuration nor the session's repository holds it:
//!
//! - Claude loads [`CLAUDE`], a plugin, with `--plugin-dir`, as the
//!   `chasm:chasm` and `chasm:chasm-coordinator` skills.
//! - agy loads [`AGY`] with `--add-dir`, which makes it a workspace root
//!   whose `.agents/skills` agy reads.
//! - Pi loads [`PI`] with `--skill`, which loads each skill in the
//!   directory besides the user's own.
//! - Codex loads [`CODEX`]'s `skills` directory as an extra skills root,
//!   which chasm sets over its app-server connection
//!   (`skills/extraRoots/set`), besides the user's own skills.
//!
//! Claude and Pi also take [`crate::skill::HINT`] from a file,
//! [`Plugins::hint`].

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chasm_run::session_dir::write_atomic;

/// A directory of guide files for one harness.
pub struct Bundle {
    /// The directory, in the channel's data directory.
    pub dir: &'static str,
    /// What the harness calls it, for problems.
    pub what: &'static str,
    /// The directory, relative to [`Bundle::dir`], whose entries are
    /// skills: [`ensure`] removes any it doesn't have.
    skills: &'static str,
    /// The files, by their path in [`Bundle::dir`].
    files: &'static [(&'static str, &'static str)],
}

/// Claude's plugin.
pub const CLAUDE: Bundle = Bundle {
    dir: "claude-plugin",
    what: "the claude plugin",
    skills: "skills",
    files: &[
        (
            ".claude-plugin/plugin.json",
            include_str!("../claude-plugin/.claude-plugin/plugin.json"),
        ),
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// agy's workspace root holding the skill.
pub const AGY: Bundle = Bundle {
    dir: "agy-guide",
    what: "agy's chasm skill",
    skills: ".agents/skills",
    files: &[
        (".agents/skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            ".agents/skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// OpenCode loads ambient instructions and discovers skills by path.
pub const OPENCODE: Bundle = Bundle {
    dir: "opencode-guide",
    what: "OpenCode's chasm skills",
    skills: "skills",
    files: &[
        ("hint.md", crate::skill::HINT),
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// Pi's directory of skills.
pub const PI: Bundle = Bundle {
    dir: "pi-guide",
    what: "Pi's chasm skill",
    skills: "skills",
    files: &[
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// Codex's directory of skills.
pub const CODEX: Bundle = Bundle {
    dir: "codex-guide",
    what: "Codex's chasm skill",
    skills: "skills",
    files: &[
        ("skills/chasm/SKILL.md", crate::skill::SKILL_MD),
        (
            "skills/chasm-coordinator/SKILL.md",
            crate::skill::COORDINATOR_SKILL_MD,
        ),
    ],
};

/// The file in the channel's data directory that holds
/// [`crate::skill::HINT`].
pub const HINT_FILE: &str = "agent-hint.md";

/// The guide bundles of one channel's data directory and why the last
/// agents that asked for them started without. Clones share the
/// problems; another daemon's handle knows nothing of them.
#[derive(Clone, Debug)]
pub struct Plugins {
    data_dir: PathBuf,
    /// Why the last agent that asked for each bundle started without it,
    /// by [`Bundle::dir`], or without the hint, by [`HINT_FILE`].
    problems: Arc<Mutex<BTreeMap<&'static str, String>>>,
    /// The guides tell of devices.
    devices: Arc<AtomicBool>,
}

impl Plugins {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            problems: Arc::default(),
            devices: Arc::default(),
        }
    }

    /// Whether the agents that start from now on are told of devices.
    pub fn set_devices(&self, on: bool) {
        self.devices.store(on, Ordering::Relaxed);
    }

    /// The directory of the texts agents get by file, which they may read
    /// without asking ([`chasm_core::attachments::texts_dir`]). Made if it
    /// isn't there, so an agent started before the first such text takes
    /// it as a directory.
    pub fn texts_dir(&self) -> PathBuf {
        let dir = chasm_core::attachments::texts_dir(&self.data_dir);
        if let Err(e) = chasm_core::os::private_dir().recursive(true).create(&dir) {
            eprintln!("chasmd: cannot make {}: {e}", dir.display());
        }
        dir
    }

    /// Why the last agents that asked for their bundles started without
    /// them, if any did.
    pub fn problem(&self) -> Option<String> {
        let problems = self.problems.lock().unwrap_or_else(|e| e.into_inner());
        (!problems.is_empty()).then(|| problems.values().cloned().collect::<Vec<_>>().join("; "))
    }

    /// `bundle`'s directory, written to the data directory first, as an
    /// argument. An agent whose bundle can't be written starts without
    /// it, and [`Self::problem`] says why until an agent gets that bundle
    /// again.
    pub(crate) fn arg(&self, bundle: &Bundle) -> Option<String> {
        let devices = self.devices.load(Ordering::Relaxed);
        let written = ensure(bundle, &self.data_dir, devices);
        self.written(bundle.dir, bundle.what, written)
    }

    /// The path of a file holding [`crate::skill::HINT`] with what is turned
    /// on, written first, as an argument. The text itself stays off agents'
    /// command lines, where a `pkill -f` for any of its words would match
    /// every agent. An agent whose file can't be written starts without it,
    /// as in [`Self::arg`].
    pub(crate) fn hint(&self) -> Option<String> {
        let path = self.data_dir.join(HINT_FILE);
        let written =
            ensure_file(&path, &hint(self.devices.load(Ordering::Relaxed))).map(|()| path);
        self.written(HINT_FILE, "the agents' instructions", written)
    }

    /// The path `written` as an argument, or nothing and the problem kept
    /// under `key`.
    fn written(
        &self,
        key: &'static str,
        what: &str,
        written: io::Result<PathBuf>,
    ) -> Option<String> {
        let path = written
            .map_err(|e| format!("cannot write {what}: {e}"))
            .and_then(|path| {
                path.into_os_string()
                    .into_string()
                    .map_err(|path| format!("{what}'s path {path:?} is not UTF-8"))
            });
        let mut problems = self.problems.lock().unwrap_or_else(|e| e.into_inner());
        match &path {
            Ok(_) => problems.remove(key),
            Err(e) => {
                eprintln!("chasmd: {e}");
                problems.insert(key, e.clone())
            }
        };
        path.ok()
    }
}

/// Makes the file at `path` hold `content`, replacing it atomically if it
/// differs.
fn ensure_file(path: &Path, content: &str) -> io::Result<()> {
    if fs::read(path).is_ok_and(|old| old == content.as_bytes()) {
        return Ok(());
    }
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        unreachable!("{} names a file in a directory", path.display());
    };
    fs::create_dir_all(dir)?;
    write_atomic(dir, name, content.as_bytes())
}

fn hint(devices: bool) -> String {
    let more = if devices {
        crate::skill::DEVICE_HINT
    } else {
        ""
    };
    format!("{}{more}", crate::skill::HINT)
}

/// Makes `bundle`'s directory in `data_dir` hold this chasmd's files, with
/// what they say of `devices` if those are on, rewriting any that differ and
/// removing skills it doesn't have, and returns its path. Each file is
/// replaced atomically, so an agent starting meanwhile reads a whole file,
/// old or new.
pub fn ensure(bundle: &Bundle, data_dir: &Path, devices: bool) -> io::Result<PathBuf> {
    let root = data_dir.join(bundle.dir);
    for &(rel, content) in bundle.files {
        let path = root.join(rel);
        if content == crate::skill::HINT {
            ensure_file(&path, &hint(devices))?;
        } else if devices && content == crate::skill::SKILL_MD {
            ensure_file(&path, &format!("{content}{}", crate::skill::DEVICE_GUIDE))?;
        } else {
            ensure_file(&path, content)?;
        }
    }
    for entry in fs::read_dir(root.join(bundle.skills))? {
        let entry = entry?;
        let known = bundle.files.iter().any(|(rel, _)| {
            Path::new(rel).starts_with(Path::new(bundle.skills).join(entry.file_name()))
        });
        if known {
            continue;
        }
        // Another agent starting meanwhile may have removed it first.
        let removed = match entry.file_type() {
            Ok(t) if t.is_dir() => fs::remove_dir_all(entry.path()),
            Ok(_) => fs::remove_file(entry.path()),
            Err(e) => Err(e),
        };
        match removed {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(root)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn ensure_writes_the_plugin_and_repairs_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = ensure(&CLAUDE, tmp.path(), false).unwrap();
        assert_eq!(root, tmp.path().join(CLAUDE.dir));
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(".claude-plugin/plugin.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["name"], "chasm");
        let skill = root.join("skills/chasm/SKILL.md");
        let text = fs::read_to_string(&skill).unwrap();
        assert!(
            text.starts_with("---\nname: chasm\ndescription: "),
            "{text}"
        );
        assert!(text.contains("chasm terminal create"));
        assert!(text.contains("chasm agent send"));
        let coord = fs::read_to_string(root.join("skills/chasm-coordinator/SKILL.md")).unwrap();
        assert!(coord.starts_with("---\nname: chasm-coordinator\ndescription: "));
        let (header, guide) = coord.split_once("\n---\n\n").unwrap();
        assert!(header.contains("automatic reports"));
        assert_eq!(guide, crate::skill::COORDINATOR);
        assert!(guide.contains("chasm skill merge"));
        assert!(guide.contains("chasm worktree merge --keep"));
        assert!(!guide.contains("chasm agent wait"));
        assert!(!guide.contains("--wait"));

        // An unchanged file is left alone; a changed one is put back, and a
        // skill chasm doesn't ship is removed.
        use std::os::unix::fs::MetadataExt;
        let ino = fs::metadata(&skill).unwrap().ino();
        ensure(&CLAUDE, tmp.path(), false).unwrap();
        assert_eq!(fs::metadata(&skill).unwrap().ino(), ino);
        fs::write(&skill, "edited").unwrap();
        let stale = root.join("skills/old");
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("SKILL.md"), "old").unwrap();
        ensure(&CLAUDE, tmp.path(), false).unwrap();
        assert_eq!(fs::read_to_string(&skill).unwrap(), text);
        assert!(!stale.exists());

        // While devices are on, it says so.
        ensure(&CLAUDE, tmp.path(), true).unwrap();
        let told = fs::read_to_string(&skill).unwrap();
        assert!(told.starts_with(&text) && told.contains("chasm skill device"));
        ensure(&CLAUDE, tmp.path(), false).unwrap();
        assert_eq!(fs::read_to_string(&skill).unwrap(), text);

        // Something else in the way is an error.
        let blocked = tempfile::tempdir().unwrap();
        fs::write(blocked.path().join(CLAUDE.dir), "").unwrap();
        assert!(ensure(&CLAUDE, blocked.path(), false).is_err());
    }

    #[test]
    fn each_bundles_problem_stands_until_that_bundle_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(AGY.dir), "").unwrap();
        let plugins = Plugins::new(tmp.path().to_owned());
        let other = Plugins::new(tmp.path().to_owned());
        assert_eq!(plugins.arg(&AGY), None);
        assert!(plugins.arg(&CLAUDE).is_some());
        assert!(
            plugins
                .problem()
                .is_some_and(|p| p.starts_with("cannot write agy's chasm skill"))
        );
        // Another daemon's problems are its own.
        assert_eq!(other.problem(), None);
        fs::remove_file(tmp.path().join(AGY.dir)).unwrap();
        assert!(plugins.arg(&AGY).is_some());
        assert_eq!(plugins.problem(), None);
    }

    #[test]
    fn the_hint_is_put_back_and_its_problem_told() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins = Plugins::new(tmp.path().to_owned());
        let path = tmp.path().join(HINT_FILE);
        for stale in [None, Some("of another version")] {
            if let Some(text) = stale {
                fs::write(&path, text).unwrap();
            }
            assert_eq!(plugins.hint().as_deref(), path.to_str());
            assert_eq!(fs::read_to_string(&path).unwrap(), crate::skill::HINT);
        }
        // While devices are on, it says so.
        plugins.set_devices(true);
        assert_eq!(plugins.hint().as_deref(), path.to_str());
        let told = fs::read_to_string(&path).unwrap();
        assert_eq!(told, hint(true));
        assert!(told.contains("chasm skill device"));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert_eq!(plugins.hint(), None);
        assert!(
            plugins
                .problem()
                .is_some_and(|p| p.starts_with("cannot write the agents' instructions"))
        );
        fs::remove_dir(&path).unwrap();
        assert!(plugins.hint().is_some());
        assert_eq!(plugins.problem(), None);
    }

    #[test]
    fn agys_bundle_is_a_workspace_with_the_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let root = ensure(&AGY, tmp.path(), false).unwrap();
        assert_eq!(root, tmp.path().join(AGY.dir));
        assert_eq!(
            fs::read_to_string(root.join(".agents/skills/chasm/SKILL.md")).unwrap(),
            crate::skill::SKILL_MD
        );
        let stale = root.join(".agents/skills/old");
        fs::create_dir(&stale).unwrap();
        ensure(&AGY, tmp.path(), false).unwrap();
        assert!(!stale.exists());
        // The bundles don't share a directory.
        assert_ne!(ensure(&CLAUDE, tmp.path(), false).unwrap(), root);
        assert_ne!(ensure(&PI, tmp.path(), false).unwrap(), root);
    }

    #[test]
    fn pis_bundle_is_a_directory_of_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let root = ensure(&PI, tmp.path(), false).unwrap();
        assert_eq!(root, tmp.path().join(PI.dir));
        assert_eq!(
            fs::read_to_string(root.join("skills/chasm/SKILL.md")).unwrap(),
            crate::skill::SKILL_MD
        );
        // Pi reads a directory's top-level markdown as skills too, so the
        // bundle has only the skill's own directory there.
        let top: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(top, ["skills"]);
    }
}
