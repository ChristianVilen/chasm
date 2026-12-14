//! Checks docs/sidebar.yaml against the pages in docs/src/content/docs and
//! reads each page's frontmatter. The build script embeds what this returns;
//! the crate's tests call it directly.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    group: String,
    pages: Vec<String>,
}

#[derive(Deserialize)]
struct Frontmatter {
    title: Option<String>,
    description: Option<String>,
}

/// A page as the manifest places it.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub group: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    /// Where the body starts in the page's file, after the frontmatter.
    pub body_start: usize,
}

/// The manifest's pages in order, given the manifest's YAML and each page
/// file's slug (its file name without `.md`) and contents. Fails with every
/// problem found: a page missing from the manifest, a manifest slug with no
/// page, a duplicate slug, or a page without a `title` or `description`.
pub fn read(manifest: &str, pages: &BTreeMap<String, String>) -> Result<Vec<Entry>, Vec<String>> {
    let groups: Vec<Group> = serde_yaml_ng::from_str::<Option<Vec<Group>>>(manifest)
        .map_err(|e| vec![format!("sidebar.yaml: {e}")])?
        .unwrap_or_default();
    let mut errors = Vec::new();
    let mut entries = Vec::new();
    let mut listed = BTreeSet::new();
    for group in &groups {
        for slug in &group.pages {
            if !listed.insert(slug.as_str()) {
                errors.push(format!("sidebar.yaml lists `{slug}` more than once"));
                continue;
            }
            let Some(source) = pages.get(slug) else {
                errors.push(format!(
                    "sidebar.yaml lists `{slug}`, but there is no {slug}.md"
                ));
                continue;
            };
            match frontmatter(source) {
                Ok((title, description, body_start)) => entries.push(Entry {
                    group: group.group.clone(),
                    slug: slug.clone(),
                    title,
                    description,
                    body_start,
                }),
                Err(e) => errors.push(format!("{slug}.md: {e}")),
            }
        }
    }
    for slug in pages.keys() {
        if !listed.contains(slug.as_str()) {
            errors.push(format!("{slug}.md is not in sidebar.yaml"));
        }
    }
    if errors.is_empty() {
        Ok(entries)
    } else {
        Err(errors)
    }
}

/// The title, description and body offset of a page with `---` frontmatter.
fn frontmatter(source: &str) -> Result<(String, String, usize), String> {
    let rest = source
        .strip_prefix("---\n")
        .ok_or("the page doesn't start with `---` frontmatter")?;
    let (yaml, body_start) = if let Some(rest_body) = rest.strip_prefix("---\n") {
        ("", source.len() - rest_body.len())
    } else {
        let end = rest
            .find("\n---\n")
            .or_else(|| rest.strip_suffix("\n---").map(str::len));
        let end = end.ok_or("the frontmatter has no closing `---`")?;
        let body_start = (4 + end + 5).min(source.len());
        (&rest[..end], body_start)
    };
    let fm: Frontmatter = serde_yaml_ng::from_str::<Option<Frontmatter>>(yaml)
        .map_err(|e| format!("frontmatter: {e}"))?
        .unwrap_or(Frontmatter {
            title: None,
            description: None,
        });
    let present = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
    match (present(fm.title), present(fm.description)) {
        (Some(t), Some(d)) => Ok((t, d, body_start)),
        (None, _) => Err("the frontmatter has no `title`".into()),
        (_, None) => Err("the frontmatter has no `description`".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter()
            .map(|(s, c)| (s.to_string(), c.to_string()))
            .collect()
    }

    const PAGE: &str = "---\ntitle: Worktrees\ndescription: Make them.\n---\n\n## Hooks\n";

    #[test]
    fn reads_pages_in_manifest_order() {
        let manifest = "- group: A\n  pages: [b]\n- group: B\n  pages: [a]\n";
        let entries = read(manifest, &pages(&[("a", PAGE), ("b", PAGE)])).unwrap();
        let order: Vec<_> = entries.iter().map(|e| (&*e.group, &*e.slug)).collect();
        assert_eq!(order, [("A", "b"), ("B", "a")]);
        assert_eq!(entries[0].title, "Worktrees");
        assert_eq!(entries[0].description, "Make them.");
        assert_eq!(&PAGE[entries[0].body_start..], "\n## Hooks\n");
    }

    #[test]
    fn an_empty_manifest_with_no_pages_is_fine() {
        assert_eq!(read("[]\n", &pages(&[])).unwrap(), []);
        assert_eq!(read("# only a comment\n", &pages(&[])).unwrap(), []);
    }

    #[test]
    fn a_page_missing_from_the_manifest_fails() {
        let errors = read("[]", &pages(&[("a", PAGE)])).unwrap_err();
        assert_eq!(errors, ["a.md is not in sidebar.yaml"]);
    }

    #[test]
    fn a_manifest_slug_without_a_page_fails() {
        let errors = read("- group: A\n  pages: [a]\n", &pages(&[])).unwrap_err();
        assert_eq!(errors, ["sidebar.yaml lists `a`, but there is no a.md"]);
    }

    #[test]
    fn a_duplicate_slug_fails() {
        let manifest = "- group: A\n  pages: [a]\n- group: B\n  pages: [a]\n";
        let errors = read(manifest, &pages(&[("a", PAGE)])).unwrap_err();
        assert_eq!(errors, ["sidebar.yaml lists `a` more than once"]);
    }

    #[test]
    fn a_page_needs_a_title_and_a_description() {
        let manifest = "- group: A\n  pages: [a, b, c, d]\n";
        let errors = read(
            manifest,
            &pages(&[
                ("a", "---\ndescription: D.\n---\n"),
                ("b", "---\ntitle: B\n---\n"),
                ("c", "no frontmatter\n"),
                ("d", "---\ntitle: D\ndescription: '  '\n---\n"),
            ]),
        )
        .unwrap_err();
        assert_eq!(
            errors,
            [
                "a.md: the frontmatter has no `title`",
                "b.md: the frontmatter has no `description`",
                "c.md: the page doesn't start with `---` frontmatter",
                "d.md: the frontmatter has no `description`",
            ]
        );
    }

    #[test]
    fn a_page_can_end_at_its_frontmatter() {
        let source = "---\ntitle: T\ndescription: D.\n---";
        let entries = read("- group: A\n  pages: [a]\n", &pages(&[("a", source)])).unwrap();
        assert_eq!(&source[entries[0].body_start..], "");
    }
}
