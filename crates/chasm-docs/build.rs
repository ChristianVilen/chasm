//! Embeds docs/sidebar.yaml's pages from docs/src/content/docs, failing the
//! build when the manifest and the pages disagree (see `manifest::read`).
//! The `changelog` page is made from the repository's CHANGELOG.md.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[path = "src/manifest.rs"]
mod manifest;

fn main() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let sidebar = docs.join("sidebar.yaml");
    let content = docs.join("src/content/docs");
    let changelog = docs.join("../CHANGELOG.md");
    println!("cargo::rerun-if-changed={}", sidebar.display());
    println!("cargo::rerun-if-changed={}", content.display());
    println!("cargo::rerun-if-changed={}", changelog.display());
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());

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
    let (slug, page) = changelog_page(&read(&changelog));
    let path = out_dir.join(format!("{slug}.md"));
    std::fs::write(&path, &page).unwrap();
    if sources.insert(slug.to_owned(), page).is_some() {
        panic!("docs/src/content/docs/{slug}.md: that page is made from CHANGELOG.md");
    }
    files.insert(slug.to_owned(), path);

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
    std::fs::write(out_dir.join("pages.rs"), out).unwrap();
}

/// The slug and source of the page of every release's notes: CHANGELOG.md
/// under frontmatter, its `# Changelog` title the page's.
fn changelog_page(changelog: &str) -> (&'static str, String) {
    let body = changelog
        .strip_prefix("# Changelog\n")
        .expect("CHANGELOG.md doesn't start with `# Changelog`");
    let page = format!(
        "---\ntitle: Changelog\ndescription: What changed in each release of chasm.\n---\n{body}"
    );
    ("changelog", page)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}
