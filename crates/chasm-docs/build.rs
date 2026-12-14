//! Embeds docs/sidebar.yaml's pages from docs/src/content/docs, failing the
//! build when the manifest and the pages disagree (see `manifest::read`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[path = "src/manifest.rs"]
mod manifest;

fn main() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let sidebar = docs.join("sidebar.yaml");
    let content = docs.join("src/content/docs");
    println!("cargo::rerun-if-changed={}", sidebar.display());
    println!("cargo::rerun-if-changed={}", content.display());

    let manifest = read(&sidebar);
    let mut files = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let dir = std::fs::read_dir(&content)
        .unwrap_or_else(|e| panic!("reading {}: {e}", content.display()));
    for entry in dir {
        let path = entry.unwrap().path();
        let Some(slug) = path
            .file_name()
            .and_then(|n| n.to_str()?.strip_suffix(".md"))
        else {
            continue;
        };
        sources.insert(slug.to_owned(), read(&path));
        files.insert(slug.to_owned(), path.canonicalize().unwrap());
    }

    let entries = manifest::read(&manifest, &sources).unwrap_or_else(|errors| {
        panic!(
            "docs/sidebar.yaml and docs/src/content/docs disagree:\n  {}",
            errors.join("\n  ")
        )
    });
    let mut out = String::from("&[\n");
    for e in entries {
        let path: &PathBuf = &files[&e.slug];
        writeln!(
            out,
            "    Page {{ group: {:?}, slug: {:?}, title: {:?}, description: {:?}, \
             source: include_str!({:?}), body_start: {} }},",
            e.group, e.slug, e.title, e.description, path, e.body_start
        )
        .unwrap();
    }
    out.push(']');
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out_dir.join("pages.rs"), out).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}
