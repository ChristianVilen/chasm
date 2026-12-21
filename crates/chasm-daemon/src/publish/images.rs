//! Finds the images in projects' repositories that could be their icons,
//! on a thread of its own: listing a large repository's files takes long
//! enough to hold up the catalog.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread;

use chasm_catalog::Tools;
use chasm_protocol::{ProjectId, ProjectImage};

use super::global::GlobalMsg;

/// A project's main checkout as the catalog last read it.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Checkout {
    pub project: ProjectId,
    pub name: String,
    pub root: PathBuf,
    pub head: Option<String>,
}

/// Starts the thread. A project's images are listed again only once its
/// main checkout is on another commit.
pub(super) fn spawn(tools: Tools, global: Sender<GlobalMsg>) -> Sender<Checkout> {
    let (tx, rx) = mpsc::channel::<Checkout>();
    thread::spawn(move || {
        let mut read: HashMap<ProjectId, Checkout> = HashMap::new();
        for checkout in rx {
            if read.get(&checkout.project) == Some(&checkout) {
                continue;
            }
            match chasm_catalog::images::images(&tools, &checkout.root, &checkout.name) {
                Ok(found) => {
                    let images = found.into_iter().map(row).collect();
                    let project = checkout.project.clone();
                    if global.send(GlobalMsg::Images { project, images }).is_err() {
                        return;
                    }
                }
                Err(e) => eprintln!(
                    "chasmd: cannot look for images in {}: {e}",
                    checkout.root.display()
                ),
            }
            read.insert(checkout.project.clone(), checkout);
        }
    });
    tx
}

fn row(image: chasm_catalog::images::Image) -> ProjectImage {
    let modified = |path: &Path| {
        let time = path.metadata().and_then(|m| m.modified()).ok()?;
        let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
        i64::try_from(since.as_millis()).ok()
    };
    let files = [Some(&image.path), image.dark.as_ref()];
    let modified_ms = (files.into_iter().flatten())
        .filter_map(|path| modified(path))
        .max()
        .unwrap_or_default();
    ProjectImage {
        path: image.path.to_string_lossy().into_owned(),
        dark: image.dark.map(|dark| dark.to_string_lossy().into_owned()),
        modified_ms,
    }
}
