//! The `statusbar` folder as it is on disk: which of its files are items,
//! and the SVG files their lines name.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::Path;

use chasm_model::status_bar::MAX_SVG;

use crate::config::Stamp;

/// A program in the folder.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Found {
    stamp: Stamp,
    /// Why it can't run, for the user.
    pub problem: Option<String>,
}

/// The folder's items by file name.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Folder {
    /// Whether there is one.
    pub exists: bool,
    pub items: BTreeMap<String, Found>,
}

/// Reads the folder again and again, each file that isn't executable only
/// once per change.
#[derive(Default)]
pub(super) struct Reader {
    /// Whether each such file starts with `#!`.
    scripts: HashMap<String, (Stamp, bool)>,
}

impl Reader {
    /// The folder's items: the executable files at its top level, and those
    /// meant to be. An error leaves unknown what is there.
    pub fn read(&mut self, dir: &Path) -> io::Result<Folder> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                self.scripts.clear();
                return Ok(Folder::default());
            }
            Err(e) => return Err(e),
        };
        let mut items = BTreeMap::new();
        let mut scripts = HashMap::new();
        for entry in entries {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') || name.ends_with('~') {
                continue;
            }
            let path = entry.path();
            // A link counts as what it leads to.
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let stamp = Stamp::from(&meta);
            let mut problem = None;
            if !executable(&path, &meta) {
                let known = (self.scripts.remove(&name)).filter(|(then, _)| *then == stamp);
                let script = known.map_or_else(|| is_script(&path), |(_, script)| script);
                scripts.insert(name.clone(), (stamp.clone(), script));
                if !script {
                    continue;
                }
                let path = chasm_core::text::shell_quote(&path.to_string_lossy());
                problem = Some(format!("not executable: run chmod +x {path}"));
            }
            items.insert(name, Found { stamp, problem });
        }
        self.scripts = scripts;
        Ok(Folder {
            exists: true,
            items,
        })
    }
}

#[cfg(unix)]
fn executable(_: &Path, meta: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
fn executable(path: &Path, _: &Metadata) -> bool {
    path.extension().is_some_and(|ext| {
        ["exe", "cmd", "bat"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Whether the file is a script that only lacks permission to run. Windows
/// has no such permission.
fn is_script(path: &Path) -> bool {
    cfg!(unix) && start_of(path, 2).is_ok_and(|start| start == b"#!")
}

/// The first `most` bytes of a regular file.
pub(super) fn start_of(path: &Path, most: usize) -> io::Result<Vec<u8>> {
    let mut start = Vec::new();
    open_regular(path)?
        .take(most as u64)
        .read_to_end(&mut start)?;
    Ok(start)
}

/// Opens `path` for reading if it is a regular file, never waiting for the
/// other end of a pipe.
fn open_regular(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let not_a_file = || io::Error::other("it isn't a file");
    // Opening a device can do something by itself.
    if !std::fs::metadata(path)?.is_file() {
        return Err(not_a_file());
    }
    let file = options.open(path)?;
    match file.metadata()?.is_file() {
        true => Ok(file),
        false => Err(not_a_file()),
    }
}

/// The text of the SVG file at `path`; the error is for whoever writes the
/// program.
pub(super) fn read_svg(path: &Path) -> Result<String, String> {
    let bytes = start_of(path, MAX_SVG + 1).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => format!("there is no {}", path.display()),
        _ => super::plain(&e),
    })?;
    if bytes.len() > MAX_SVG {
        return Err(format!("it is over {} KB", MAX_SVG / 1024));
    }
    String::from_utf8(bytes).map_err(|_| "it isn't UTF-8 text".to_owned())
}
