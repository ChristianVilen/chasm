//! The projects' folders, and what is at the paths an app elsewhere asks
//! about in them ([`chasm_core::project_files`]). The folder of the icons
//! users chose is one of them, and the images agents were shown count as in
//! them. The files themselves are read by a `chasm bridge --read`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chasm_core::project_files::{Folders, Refused, modified_ms};
use chasm_protocol::{FetchBody, FetchError, FileFact, MAX_FILE_FACTS};

use crate::Shared;

/// How long the folders are kept: finding them asks git about every
/// project.
const KEPT: Duration = Duration::from_secs(10);
/// How old they are at least when a path outside them has them found
/// again, as it may be in a new worktree; or this many times as long as
/// finding them took.
const SETTLED: Duration = Duration::from_secs(1);
const REST: u32 = 10;

#[derive(Default)]
pub(crate) struct Kept(Mutex<Option<(Instant, Arc<Found>)>>);

struct Found {
    took: Duration,
    named: Vec<PathBuf>,
    folders: Folders,
}

/// The projects' folders, found no longer than `age` ago.
fn found(shared: &Shared, age: Duration) -> Result<Arc<Found>, FetchError> {
    // Held meanwhile, so that those who ask at once share the answer.
    let mut kept = shared.project_folders.0.lock().unwrap();
    if let Some((at, found)) = &*kept
        && at.elapsed() < age.max(found.took * REST)
    {
        return Ok(found.clone());
    }
    let start = Instant::now();
    let mut named =
        crate::layout::folders(shared).map_err(|message| FetchError::Internal { message })?;
    named.push(crate::project_icon::folder(shared));
    let found = Arc::new(Found {
        folders: Folders::new(named.clone())
            .with_images(&shared.paths.data_dir.join(chasm_run::SESSIONS_DIR)),
        named,
        took: start.elapsed(),
    });
    *kept = Some((Instant::now(), found.clone()));
    Ok(found)
}

pub(crate) fn folders(shared: &Shared) -> Result<FetchBody, FetchError> {
    let found = found(shared, SETTLED)?;
    Ok(FetchBody::ProjectFolders {
        folders: (found.named.iter())
            .filter_map(|folder| folder.to_str().map(str::to_owned))
            .collect(),
    })
}

pub(crate) fn facts(shared: &Shared, paths: &[String]) -> Result<FetchBody, FetchError> {
    if paths.len() > MAX_FILE_FACTS {
        return Err(FetchError::InvalidInput {
            message: format!("more than {MAX_FILE_FACTS} paths"),
        });
    }
    let look = |found: &Found| -> Vec<FileFact> {
        paths
            .iter()
            .map(|path| fact(&found.folders, path))
            .collect()
    };
    let mut facts = look(&*found(shared, KEPT)?);
    if facts.contains(&FileFact::Outside {}) {
        facts = look(&*found(shared, SETTLED)?);
    }
    Ok(FetchBody::FileFacts { facts })
}

fn fact(folders: &Folders, path: &str) -> FileFact {
    let real = match folders.locate(path) {
        Ok(real) => real,
        Err(Refused::Missing) => return FileFact::Missing {},
        Err(Refused::Outside) => return FileFact::Outside {},
    };
    match std::fs::symlink_metadata(&real) {
        Ok(meta) if meta.is_file() => FileFact::File {
            bytes: meta.len(),
            modified_ms: modified_ms(&meta),
        },
        Ok(meta) if meta.is_dir() => FileFact::Folder {},
        Ok(_) => FileFact::Other {},
        Err(_) => FileFact::Missing {},
    }
}
