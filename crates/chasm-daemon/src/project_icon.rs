//! The images users choose for projects, kept in the channel's data
//! directory: `project-icons/<digest>.<extension>`.
//!
//! An image the project's repository is known by is used where it is, and
//! follows its commits. Any other is copied: the file may be a temporary
//! one, or in a worktree that is removed. Naming the copy by its content
//! has the app read an edited file again, as its path is another.

use std::collections::HashSet;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chasm_protocol::{ProjectIcon, ProjectId};
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::Shared;

/// The largest image taken, which is the largest the app reads.
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// How long a copy no project has is left alone, as its action may not have
/// been carried out yet.
const GRACE: Duration = Duration::from_secs(3600);

/// What the copies are in, once there are any.
pub(crate) fn folder(shared: &Shared) -> PathBuf {
    shared.paths.data_dir.join("project-icons")
}

/// `icon` as it is stored for `project`: an image by a path that lasts. The
/// error says why the image can't be an icon.
pub(crate) fn lasting(
    shared: &Shared,
    project: &ProjectId,
    icon: &ProjectIcon,
) -> Result<ProjectIcon, String> {
    let path = match icon {
        ProjectIcon::Image { path } => path,
        ProjectIcon::Emoji { emoji } if !is_emoji(emoji) => {
            return Err(format!("{emoji:?} isn't a single emoji"));
        }
        ProjectIcon::Emoji { .. } | ProjectIcon::Letter {} => return Ok(icon.clone()),
    };
    let path = Path::new(path);
    let bytes = read(path)?;
    let extension = extension(&bytes).ok_or_else(|| {
        format!(
            "{} isn't an SVG, PNG, JPEG, WebP or ICO image",
            path.display()
        )
    })?;
    if is_repositorys(shared, project, path)? {
        return Ok(icon.clone());
    }
    let dir = folder(shared);
    if path.parent() == Some(&dir) {
        return Ok(icon.clone());
    }
    let kept = (|| {
        fs::create_dir_all(&dir)?;
        let digest = Sha256::digest(&bytes);
        let digest: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("{digest}.{extension}");
        chasm_run::session_dir::write_atomic(&dir, &name, &bytes)?;
        Ok(dir.join(name))
    })()
    .map_err(|e: std::io::Error| format!("cannot keep a copy of {}: {e}", path.display()))?;
    if let Err(e) = prune(&shared.db(), &dir, &kept) {
        eprintln!("chasmd: cannot clean up {}: {e}", dir.display());
    }
    Ok(ProjectIcon::Image {
        path: kept.to_string_lossy().into_owned(),
    })
}

/// Whether `text` is one emoji, which can be several characters joined.
fn is_emoji(text: &str) -> bool {
    text.graphemes(true).count() == 1 && text.chars().any(|c| {
        matches!(c, '\u{1f000}'..='\u{1faff}' | '\u{2300}'..='\u{23ff}' | '\u{25fd}' | '\u{25fe}'
                | '\u{2600}'..='\u{27bf}' | '\u{2b00}'..='\u{2bff}' | '\u{20e3}' | '\u{fe0f}')
    })
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    if !path.is_absolute() {
        return Err(format!("{} isn't an absolute path", path.display()));
    }
    let failed = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
    let meta = fs::metadata(path).map_err(failed)?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file", path.display()));
    }
    let mut bytes = Vec::new();
    let file = fs::File::open(path).map_err(failed)?;
    (file.take(MAX_FILE + 1).read_to_end(&mut bytes)).map_err(failed)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(format!("{} is over 4 MB", path.display()));
    }
    Ok(bytes)
}

/// The extension of the image format `bytes` are in, if the app shows it.
fn extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        [0, 0, 1, 0, ..] => Some("ico"),
        _ => (std::str::from_utf8(bytes).ok())
            .filter(|text| text.contains("<svg"))
            .map(|_| "svg"),
    }
}

/// Whether `path` is one of the images listed for `project`'s repository.
fn is_repositorys(shared: &Shared, project: &ProjectId, path: &Path) -> Result<bool, String> {
    let row: Option<(String, String)> = shared
        .db()
        .query_row(
            "SELECT root, name FROM projects WHERE project_id = ?1 AND kind = 'git'",
            [&project.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((root, name)) = row.filter(|(root, _)| path.starts_with(root)) else {
        return Ok(false);
    };
    let tools = crate::worktree::tools(shared)?;
    let listed = chasm_catalog::images::images(&tools, Path::new(&root), &name)
        .map_err(|e| e.to_string())?;
    Ok(listed.iter().any(|image| image.path == path))
}

/// Deletes the copies in `dir` that no project has, but for `kept` and
/// those made within [`GRACE`].
fn prune(db: &Connection, dir: &Path, kept: &Path) -> Result<(), String> {
    let used: HashSet<PathBuf> = db
        .prepare("SELECT icon FROM projects WHERE icon IS NOT NULL")
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|e| e.to_string())?
        .iter()
        .filter_map(|icon| match serde_json::from_str(icon).ok()? {
            ProjectIcon::Image { path } => Some(path.into()),
            ProjectIcon::Letter {} | ProjectIcon::Emoji { .. } => None,
        })
        .collect();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        let old = (entry.metadata().and_then(|m| m.modified()).ok())
            .and_then(|made| SystemTime::now().duration_since(made).ok())
            .is_some_and(|age| age > GRACE);
        if old && path != kept && !used.contains(&path) {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_told_by_its_content() {
        assert_eq!(extension(b"\x89PNG\r\n\x1a\n"), Some("png"));
        assert_eq!(extension(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(extension(b"<?xml version=\"1.0\"?>\n<svg/>"), Some("svg"));
        assert_eq!(extension(b"# Notes"), None);
        assert_eq!(extension(b""), None);
    }

    #[test]
    fn one_emoji_is_taken() {
        for emoji in ["🏠", "🏗️", "🧑‍🚀", "🇫🇮", "👍🏽", "1️⃣", "⚡"] {
            assert!(is_emoji(emoji), "{emoji}");
        }
        for text in ["", "a", "1", "ä", "🏠🏠", "🏠 ", "home"] {
            assert!(!is_emoji(text), "{text}");
        }
    }

    #[test]
    fn every_emoji_unicode_has_is_taken() {
        for emoji in emojis::iter() {
            assert!(is_emoji(emoji.as_str()), "{emoji} {}", emoji.name());
        }
    }

    #[test]
    fn old_copies_no_project_has_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, old: bool| {
            let path = dir.path().join(name);
            let file = fs::File::create(&path).unwrap();
            if old {
                file.set_modified(SystemTime::now() - 2 * GRACE).unwrap();
            }
            path
        };
        let (used, kept) = (file("used.svg", true), file("kept.svg", true));
        let (unused, new) = (file("unused.svg", true), file("new.svg", false));
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE projects (icon TEXT)")
            .unwrap();
        let icon = ProjectIcon::Image {
            path: used.to_string_lossy().into_owned(),
        };
        db.execute(
            "INSERT INTO projects VALUES (?1), (NULL)",
            [serde_json::to_string(&icon).unwrap()],
        )
        .unwrap();
        prune(&db, dir.path(), &kept).unwrap();
        assert!(used.exists() && kept.exists() && new.exists());
        assert!(!unused.exists());
    }
}
