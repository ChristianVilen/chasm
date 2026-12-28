//! The images agents looked at, for the chat's previews.
//!
//! An image in a call's result is in the run's evidence already, and is
//! read back from there. A harness that names only the file it showed the
//! agent leaves nothing to read back, and agents write the same file again,
//! so chasmd copies the file as the call ends ([`Images::settle`]). A file
//! that was written after the call started isn't what the agent saw and is
//! never copied, whenever that is looked at.
//!
//! Both live in the session's directory, under `images/`, and go with it:
//!
//! - `kept/` holds the copies, at most [`KEPT_BYTES`] of them. The oldest
//!   make room for a new one, and leave an empty directory behind so that
//!   they aren't copied anew.
//! - `read/` holds images read back from the evidence for the app to open,
//!   at most [`READ_BYTES`]; they can be read again.
//!
//! Each image is alone in a directory named by its item, so its file can
//! have a name to show.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use chasm_model::{
    ImageFrom, ImageOwner, Item, ItemBody, ItemId, SessionId, ToolImage, image_extension,
    image_size,
};
use chasm_run::SESSIONS_DIR;

use crate::harness::HarnessDriver;
use crate::source::RunSource;

/// The largest file copied.
const FILE_BYTES: u64 = 10 << 20;
/// What a session's copies take at most.
const KEPT_BYTES: u64 = 256 << 20;
/// What a session's images read back from its evidence take at most.
const READ_BYTES: u64 = 64 << 20;
/// How much of a file is read for its size in pixels.
const HEAD: u64 = 256 << 10;

/// The images of one channel's sessions.
#[derive(Clone, Debug)]
pub(crate) struct Images {
    sessions: PathBuf,
}

/// The images of `item`'s call.
pub(crate) fn of(item: &Item) -> &[ToolImage] {
    match &item.body {
        ItemBody::ToolCall {
            result: Some(result),
            ..
        } => &result.images,
        _ => &[],
    }
}

pub(crate) fn of_mut(item: &mut Item) -> Option<&mut Vec<ToolImage>> {
    match &mut item.body {
        ItemBody::ToolCall {
            result: Some(result),
            ..
        } => Some(&mut result.images),
        _ => None,
    }
}

/// Makes the images of copied `item`, `from` a session, name the item they
/// were first in.
pub(crate) fn owned_by(item: &mut Item, from: SessionId) {
    let id = item.id.clone();
    for image in of_mut(item).into_iter().flatten() {
        image.of.get_or_insert_with(|| ImageOwner {
            session: from,
            item: id.clone(),
        });
    }
}

impl Images {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            sessions: data_dir.join(SESSIONS_DIR),
        }
    }

    fn dir(&self, session: &str, what: &str) -> PathBuf {
        self.sessions.join(session).join("images").join(what)
    }

    /// Copies the image file that `item` of `session` names, if it still is
    /// as the agent read it and wasn't copied before.
    pub fn keep(&self, session: &str, item: &Item) {
        for (index, image) in of(item).iter().enumerate() {
            if matches!(image.from, ImageFrom::File { .. }) {
                self.file(session, item, index, image);
            }
        }
    }

    /// Leaves `item` of `session` the images that can be shown, each with
    /// its size. What is published goes through this.
    pub fn settle(&self, session: &str, item: &mut Item) {
        if of(item).is_empty() {
            return;
        }
        let sizes: Vec<Option<(u32, u32)>> = (of(item).iter().enumerate())
            .map(|(index, image)| match &image.from {
                ImageFrom::Output { at, .. } => {
                    // A copied item's evidence went with its session.
                    let there = image.of.as_ref().is_none_or(|of| {
                        self.sessions
                            .join(of.session.to_string())
                            .join(chasm_run::RUNS_DIR)
                            .join(at.run.to_string())
                            .is_dir()
                    });
                    image.size.filter(|_| there)
                }
                _ => size_of(&self.file(session, item, index, image)?),
            })
            .collect();
        let images = of_mut(item).expect("it has images");
        // A call's images are all from its output, or all chasmd's: none
        // of the first goes unless all do, so an index names the same image
        // before and after.
        for (image, size) in images.iter_mut().zip(&sizes) {
            image.size = *size;
        }
        if sizes.iter().any(Option::is_none) {
            images.clear();
        }
    }

    /// The copy of the image file `image`, number `index` of `item`, making
    /// it if there is none and the file is as the agent read it.
    fn file(&self, session: &str, item: &Item, index: usize, image: &ToolImage) -> Option<PathBuf> {
        if let Some(of) = &image.of {
            let dir = self.dir(&of.session.to_string(), "kept");
            if let Some(path) = held(&dir.join(key(&of.item, index))) {
                return Some(path);
            }
        }
        let dir = self.dir(session, "kept");
        let target = dir.join(key(&item.id, index));
        if target.is_dir() {
            return held(&target);
        }
        // A deleted session keeps nothing.
        if !self.sessions.join(session).is_dir() {
            return None;
        }
        let ImageFrom::File { path } = &image.from else {
            return None;
        };
        let path = Path::new(path);
        unchanged(path, item.at_ms)?;
        let name = path.file_name()?;
        let made = put(&dir, &target, name.as_ref(), KEPT_BYTES, true, |to| {
            fs::copy(path, to)?;
            // Not one written while it was copied.
            match unchanged(path, item.at_ms) {
                Some(()) => Ok(()),
                None => Err(io::Error::other("it changed")),
            }
        });
        made.inspect_err(|e| {
            eprintln!("chasmd: cannot keep the image {}: {e}", path.display());
        })
        .ok()
    }

    /// A file holding image `index` of `item` of `session`, for the app to
    /// open.
    pub fn path(
        &self,
        source: &RunSource,
        driver: &dyn HarnessDriver,
        session: &str,
        item: &Item,
        index: usize,
    ) -> Option<PathBuf> {
        let image = of(item).get(index)?;
        let ImageFrom::Output { at, index: nth } = &image.from else {
            return self.file(session, item, index, image);
        };
        let dir = self.dir(session, "read");
        let target = dir.join(key(&item.id, index));
        if let Some(path) = held(&target) {
            return Some(path);
        }
        let (owner, call) = match &image.of {
            Some(of) => (of.session.to_string(), &of.item),
            None => (session.to_owned(), &item.id),
        };
        let mut line = Vec::new();
        source
            .read_out(
                &owner,
                at.run,
                at.offset,
                Some(at.offset + at.len),
                &mut |_, chunk| {
                    line.extend_from_slice(chunk);
                    Ok(())
                },
            )
            .ok()?;
        let bytes = driver.tool_image(&line, call.tool_use_id()?, *nth as usize)?;
        let name = name_of(item, &bytes);
        put(&dir, &target, name.as_ref(), READ_BYTES, false, |to| {
            fs::write(to, &bytes)
        })
        .inspect_err(|e| eprintln!("chasmd: cannot write an image to show: {e}"))
        .ok()
    }

    /// Writes out the images `items`, an earlier conversation of
    /// `session` ([`crate::import`]), came with.
    pub fn keep_earlier(&self, session: &str, items: &[Item]) {
        let dir = self.dir(session, "kept");
        for item in items {
            for (index, image) in of(item).iter().enumerate() {
                let ImageFrom::Kept { bytes } = &image.from else {
                    continue;
                };
                if bytes.is_empty() {
                    continue;
                }
                let target = dir.join(key(&item.id, index));
                let name = name_of(item, bytes);
                let write = |to: &Path| fs::write(to, bytes);
                if let Err(e) = put(&dir, &target, name.as_ref(), KEPT_BYTES, true, write) {
                    eprintln!("chasmd: cannot keep an earlier image: {e}");
                }
            }
        }
    }
}

/// What the file of an image from `item`'s result is called: as the file
/// it read, if it names one, with the extension of its `bytes`, which the
/// harness may have converted.
fn name_of(item: &Item, bytes: &[u8]) -> String {
    let stem = match &item.body {
        ItemBody::ToolCall { input, .. } => input["file_path"].as_str(),
        _ => None,
    };
    let stem = stem
        .and_then(|path| Path::new(path).file_stem()?.to_str())
        .filter(|stem| stem.len() <= 200)
        .unwrap_or("image");
    format!("{stem}.{}", image_extension(bytes))
}

/// The name of the directory of image `index` of item `id`.
fn key(id: &ItemId, index: usize) -> String {
    let id = chasm_core::attachments::id_of(id.as_str().as_bytes());
    format!("{}-{index}", &id[..32])
}

/// The image in directory `dir`, if it holds one.
fn held(dir: &Path) -> Option<PathBuf> {
    let entry = fs::read_dir(dir).ok()?.next()?.ok()?;
    Some(entry.path())
}

fn size_of(path: &Path) -> Option<(u32, u32)> {
    let mut head = Vec::new();
    let file = File::open(path).ok()?;
    file.take(HEAD).read_to_end(&mut head).ok()?;
    image_size(&head)
}

/// Whether the file at `path` is an image that nothing touched since
/// `at_ms`: neither written, nor put in another's place, which keeps the
/// time it was written but not the time its entry changed.
fn unchanged(path: &Path, at_ms: i64) -> Option<()> {
    // Not a FIFO, which opening would wait on.
    let meta = fs::metadata(path).ok()?;
    let fits = meta.is_file() && meta.len() <= FILE_BYTES;
    (fits && changed_ms(&meta)? <= at_ms && size_of(path).is_some()).then_some(())
}

#[cfg(unix)]
fn changed_ms(meta: &Metadata) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    let ms = |s: i64, ns: i64| s * 1000 + ns / 1_000_000;
    Some(ms(meta.mtime(), meta.mtime_nsec()).max(ms(meta.ctime(), meta.ctime_nsec())))
}

#[cfg(not(unix))]
fn changed_ms(meta: &Metadata) -> Option<i64> {
    let at = meta.modified().ok()?.max(meta.created().ok()?);
    let since = at.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// Makes directory `target` in `dir`, holding file `name` as `write`
/// writes it, whole or not at all. The oldest others in `dir` go while
/// they take more than `budget` with it, leaving their directory if
/// `mark`.
fn put(
    dir: &Path,
    target: &Path,
    name: &Path,
    budget: u64,
    mark: bool,
    write: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let made = || chasm_core::os::private_dir();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp-{}-{n}", std::process::id()));
    made().recursive(true).create(&tmp)?;
    let placed = write(&tmp.join(name)).and_then(|()| {
        // An emptied directory gives way; one that holds a file doesn't.
        let _ = fs::remove_dir(target);
        fs::rename(&tmp, target)
    });
    if let Err(e) = placed {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    make_room(dir, target, budget, mark)?;
    Ok(target.join(name))
}

fn make_room(dir: &Path, newest: &Path, budget: u64, mark: bool) -> io::Result<()> {
    let mut all: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if let Some(file) = held(&entry.path()) {
            // When it was put there: a copy may keep its file's own time.
            let at = entry.metadata()?.modified()?;
            all.push((at, fs::metadata(&file)?.len(), file));
        }
    }
    let mut total: u64 = all.iter().map(|(_, len, _)| len).sum();
    all.sort();
    for (_, len, file) in all {
        if total <= budget {
            break;
        }
        let holder = file.parent().expect("in a directory");
        if holder == newest {
            continue;
        }
        fs::remove_file(&file)?;
        if !mark {
            fs::remove_dir(holder)?;
        }
        total -= len;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ItemStatus, RunSeq, ScopeId, ToolKind, ToolOutcome, ToolResult};
    use serde_json::json;

    fn png(w: u32, pad: usize) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(w.to_be_bytes());
        bytes.extend(1u32.to_be_bytes());
        bytes.extend(vec![0; pad]);
        bytes
    }

    fn read_of(call: &str, path: &Path, at_ms: i64) -> Item {
        let input = json!({"file_path": path});
        Item {
            id: ItemId::tool(RunSeq(1), call),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::ToolCall {
                tool: ToolKind::Read,
                name: "Read".into(),
                live_tail: None,
                waited_ms: 0,
                result: Some(ToolResult {
                    outcome: ToolOutcome::Success,
                    preview: String::new(),
                    full: None,
                    exit_code: None,
                    patch: Vec::new(),
                    images: chasm_model::read_image(ToolKind::Read, &input, ToolOutcome::Success),
                }),
                input,
                ended_ms: None,
            },
        }
    }

    /// The width `item` is published with, if with an image.
    fn width(images: &Images, session: &str, item: &Item) -> Option<u32> {
        let mut item = item.clone();
        images.settle(session, &mut item);
        of(&item).first().map(|i| i.size.unwrap().0)
    }

    fn soon() -> i64 {
        crate::now_ms() + 1
    }

    #[test]
    fn a_row_keeps_the_picture_it_was_read_as() {
        let tmp = tempfile::tempdir().unwrap();
        let images = Images::new(&tmp.path().join("data"));
        let shot = tmp.path().join("shot.png");
        fs::create_dir_all(images.sessions.join("S")).unwrap();
        fs::write(&shot, png(10, 0)).unwrap();
        let first = read_of("a", &shot, soon());
        images.keep("S", &first);

        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(&shot, png(20, 0)).unwrap();
        let second = read_of("b", &shot, soon());
        assert_eq!(width(&images, "S", &first), Some(10));
        assert_eq!(width(&images, "S", &second), Some(20));
        fs::remove_file(&shot).unwrap();
        assert_eq!(width(&images, "S", &first), Some(10));
        assert_eq!(width(&images, "S", &second), Some(20));
    }

    #[test]
    fn a_file_changed_or_replaced_since_shows_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let images = Images::new(&tmp.path().join("data"));
        let shot = tmp.path().join("shot.png");
        fs::create_dir_all(images.sessions.join("S")).unwrap();
        let item = read_of("a", &shot, soon());
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(width(&images, "S", &item), None, "gone");
        fs::write(&shot, png(10, 0)).unwrap();
        assert_eq!(width(&images, "S", &item), None, "written since");
        // Moved into place with an old modification time.
        let other = tmp.path().join("other.png");
        fs::write(&other, png(30, 0)).unwrap();
        File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        fs::rename(&other, &shot).unwrap();
        assert_eq!(width(&images, "S", &item), None, "replaced since");
        assert!(!images.dir("S", "kept").exists(), "nothing was kept");
    }

    #[test]
    fn a_copied_item_shows_its_first_session_s_image() {
        let tmp = tempfile::tempdir().unwrap();
        let images = Images::new(&tmp.path().join("data"));
        let shot = tmp.path().join("shot.png");
        fs::write(&shot, png(10, 0)).unwrap();
        let source = SessionId(ulid::Ulid::generate());
        fs::create_dir_all(images.sessions.join(source.to_string())).unwrap();
        fs::create_dir_all(images.sessions.join("fork")).unwrap();
        let first = read_of("a", &shot, soon());
        images.keep(&source.to_string(), &first);
        fs::remove_file(&shot).unwrap();
        let mut copy = first.clone();
        owned_by(&mut copy, source);
        copy.id = copy.id.forked();
        assert_eq!(width(&images, "fork", &copy), Some(10));
        fs::remove_dir_all(images.sessions.join(source.to_string())).unwrap();
        assert_eq!(width(&images, "fork", &copy), None);
        assert!(!images.sessions.join(source.to_string()).exists());
    }

    #[test]
    fn the_oldest_copies_make_room_and_stay_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("kept");
        let add = |name: &str| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let write = |to: &Path| fs::write(to, [0; 40]);
            put(&dir, &dir.join(name), "x.png".as_ref(), 100, true, write).unwrap()
        };
        let paths = ["a", "b", "c"].map(add);
        assert_eq!(paths.map(|p| p.exists()), [false, true, true]);
        assert!(dir.join("a").is_dir(), "it marks what was dropped");
    }

    #[test]
    fn a_huge_file_is_not_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let images = Images::new(&tmp.path().join("data"));
        let shot = tmp.path().join("shot.png");
        fs::create_dir_all(images.sessions.join("S")).unwrap();
        fs::write(&shot, png(10, FILE_BYTES as usize)).unwrap();
        assert_eq!(width(&images, "S", &read_of("a", &shot, soon())), None);
    }
}
