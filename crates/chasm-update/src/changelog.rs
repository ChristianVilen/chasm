//! `CHANGELOG.md`: the release notes the updater, the app's update sheet,
//! its What's New and `chasm changelog` show.
//!
//! ```md
//! # Changelog
//!
//! ## Unreleased
//!
//! - New: …
//!
//! ## v0.2.0 (2026-12-20)
//!
//! - Fix: …
//! ```
//!
//! Each entry is one `- ` line, prefixed with its kind ([`Kind`]). A
//! release's heading is `## vX.Y.Z (YYYY-MM-DD)`; `## Unreleased` holds
//! what the next release will list.

use semver::Version;

/// This build's changelog, as it was when the build was made.
pub const EMBEDDED: &str = include_str!("../../../CHANGELOG.md");

const UNRELEASED: &str = "Unreleased";

/// One release's notes, entries grouped by kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseNotes {
    pub version: Version,
    /// As the heading writes it, `YYYY-MM-DD`.
    pub date: Option<String>,
    /// In [`Kind::ORDER`], none empty.
    pub groups: Vec<Group>,
}

/// The entries of one kind, their prefix removed, as Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub kind: Kind,
    pub entries: Vec<String>,
}

/// What an entry's prefix says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Breaking,
    New,
    Improved,
    Performance,
    Fixes,
    Changed,
}

impl Kind {
    /// The order groups are shown in: what may need the reader's action
    /// first.
    pub const ORDER: [Self; 6] = [
        Self::Breaking,
        Self::New,
        Self::Improved,
        Self::Performance,
        Self::Fixes,
        Self::Changed,
    ];

    /// The kind an entry prefix names.
    pub fn of_prefix(prefix: &str) -> Option<Self> {
        Some(match prefix {
            "Breaking" => Self::Breaking,
            "New" => Self::New,
            "UX" => Self::Improved,
            "Perf" => Self::Performance,
            "Fix" => Self::Fixes,
            "Changed" => Self::Changed,
            _ => return None,
        })
    }

    /// The group's name, as shown.
    pub fn label(self) -> &'static str {
        match self {
            Self::Breaking => "Breaking",
            Self::New => "New",
            Self::Improved => "Improved",
            Self::Performance => "Performance",
            Self::Fixes => "Fixes",
            Self::Changed => "Changed",
        }
    }
}

/// A `## ` section of the changelog.
#[derive(Debug)]
struct Section<'a> {
    /// `None` for `Unreleased`.
    release: Option<(Version, Option<String>)>,
    heading: &'a str,
    /// The section's lines, its heading included.
    lines: Vec<&'a str>,
}

impl Section<'_> {
    fn entries(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().filter_map(|line| line.strip_prefix("- "))
    }

    fn is_empty(&self) -> bool {
        self.lines[1..].iter().all(|line| line.trim().is_empty())
    }
}

fn sections(markdown: &str) -> Vec<Section<'_>> {
    let mut sections: Vec<Section<'_>> = Vec::new();
    for line in markdown.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            sections.push(Section {
                release: release_heading(heading),
                heading,
                lines: vec![line],
            });
        } else if let Some(section) = sections.last_mut() {
            section.lines.push(line);
        }
    }
    sections
}

/// The version and date of a `vX.Y.Z (YYYY-MM-DD)` heading.
fn release_heading(heading: &str) -> Option<(Version, Option<String>)> {
    let mut words = heading.split_whitespace();
    let version = Version::parse(words.next()?.strip_prefix('v')?).ok()?;
    let date = words
        .next()
        .and_then(|word| word.strip_prefix('(')?.strip_suffix(')'))
        .map(str::to_owned);
    Some((version, date))
}

/// The releases after `after` up to and including `upto`, newest first.
pub fn releases_between(markdown: &str, after: &Version, upto: &Version) -> Vec<ReleaseNotes> {
    let mut releases: Vec<ReleaseNotes> = sections(markdown)
        .iter()
        .filter_map(|section| {
            let (version, date) = section.release.clone()?;
            (version > *after && version <= *upto).then(|| ReleaseNotes {
                version,
                date,
                groups: group(section.entries()),
            })
        })
        .collect();
    releases.sort_by(|a, b| b.version.cmp(&a.version));
    releases
}

/// Groups entries by their prefix. An entry without a known prefix counts
/// as new and keeps its text.
pub fn group<'a>(entries: impl IntoIterator<Item = &'a str>) -> Vec<Group> {
    let mut groups: Vec<Group> = Kind::ORDER
        .iter()
        .map(|&kind| Group {
            kind,
            entries: Vec::new(),
        })
        .collect();
    for entry in entries {
        let entry = entry.trim();
        let (kind, text) = entry
            .split_once(": ")
            .and_then(|(prefix, rest)| Some((Kind::of_prefix(prefix)?, rest.trim_start())))
            .unwrap_or((Kind::New, entry));
        let index = Kind::ORDER.iter().position(|&k| k == kind).unwrap();
        groups[index].entries.push(text.to_owned());
    }
    groups.retain(|group| !group.entries.is_empty());
    groups
}

/// The changelog's sections without its title, `Unreleased` only if it
/// has entries; with `after`, only the releases newer than `after`.
pub fn text(markdown: &str, after: Option<&Version>) -> String {
    let mut out: Vec<&str> = Vec::new();
    for section in sections(markdown) {
        let keep = match (&section.release, after) {
            (None, _) => !section.is_empty(),
            (Some(_), None) => true,
            (Some((version, _)), Some(after)) => version > after,
        };
        if keep {
            out.extend(&section.lines);
        }
    }
    let mut text = out.join("\n").trim_end().to_owned();
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

/// Checks the rules the release tooling and the app rely on: a `#` title,
/// `Unreleased` at most once and first, every other heading a dated
/// `vX.Y.Z (YYYY-MM-DD)` without build metadata, in descending order;
/// one `- ` line per entry, no wrapped lines or HTML. Only a standalone
/// initial release note in the oldest release may omit the prefix.
pub fn check(markdown: &str) -> Result<(), String> {
    if !markdown.starts_with("# ") {
        return Err("the changelog doesn't start with a `# ` title".into());
    }
    let sections = sections(markdown);
    let mut previous: Option<&Version> = None;
    for (i, section) in sections.iter().enumerate() {
        match &section.release {
            None if section.heading == UNRELEASED && i == 0 => {}
            None => return Err(format!("unexpected heading `## {}`", section.heading)),
            Some((version, date)) => {
                if !version.build.is_empty() {
                    return Err(format!("`## {}` has build metadata", section.heading));
                }
                if !date.as_deref().is_some_and(crate::manifest::is_date) {
                    return Err(format!("`## {}` has no (YYYY-MM-DD) date", section.heading));
                }
                if previous.is_some_and(|newer| version >= newer) {
                    return Err(format!(
                        "`## {}` is not older than the release above it",
                        section.heading
                    ));
                }
                previous = Some(version);
            }
        }
        let initial = section.release.is_some()
            && i + 1 == sections.len()
            && section.entries().eq(["Initial release."]);
        for line in &section.lines[1..] {
            if line.trim().is_empty() {
                continue;
            }
            let Some(entry) = line.strip_prefix("- ") else {
                return Err(format!(
                    "under `## {}`, not a one-line `- ` entry: {line:?}",
                    section.heading
                ));
            };
            let known = entry
                .split_once(": ")
                .is_some_and(|(prefix, _)| Kind::of_prefix(prefix).is_some());
            if !known && !initial {
                return Err(format!(
                    "entry without a New/UX/Perf/Fix/Changed/Breaking prefix: {line:?}"
                ));
            }
            if entry.contains('<') && entry.contains('>') && !entry.contains('`') {
                return Err(format!("entry with HTML: {line:?}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Changelog\n\n## Unreleased\n\n- Fix: Not out yet.\n\n\
        ## v0.3.0 (2026-12-20)\n\n\
        - New: **Updates**, in the app.\n\
        - Changed: `chasm ctl` lists more.\n\
        - UX: The sheet scrolls.\n\
        - Perf: Search stays fast.\n\
        - Fix: Titles sort.\n\
        - Breaking: `chasm foo` is gone.\n\
        - Plain entry.\n\n\
        ## v0.2.1 (2026-12-18)\n\n\
        - Fix: One.\n\n\
        ## v0.2.0 (2026-12-10)\n\n\
        - New: First.\n";

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn releases_between_lists_newer_releases_newest_first() {
        let releases = releases_between(SAMPLE, &v("0.2.0"), &v("0.3.0"));
        let versions: Vec<String> = releases.iter().map(|r| r.version.to_string()).collect();
        assert_eq!(versions, ["0.3.0", "0.2.1"]);
        assert_eq!(releases[0].date.as_deref(), Some("2026-12-20"));
        assert!(releases_between(SAMPLE, &v("0.3.0"), &v("0.3.0")).is_empty());
        assert_eq!(releases_between(SAMPLE, &v("0.1.0"), &v("0.2.0")).len(), 1);
    }

    #[test]
    fn entries_group_breaking_first() {
        let releases = releases_between(SAMPLE, &v("0.2.1"), &v("0.3.0"));
        let groups = &releases[0].groups;
        let kinds: Vec<Kind> = groups.iter().map(|g| g.kind).collect();
        assert_eq!(kinds, Kind::ORDER);
        assert_eq!(groups[0].entries, ["`chasm foo` is gone."]);
        assert_eq!(
            groups[1].entries,
            ["**Updates**, in the app.", "Plain entry."],
            "an entry without a prefix is new"
        );
        assert_eq!(groups[5].entries, ["`chasm ctl` lists more."]);
        assert_eq!(Kind::Improved.label(), "Improved");
    }

    #[test]
    fn text_shows_releases_after_a_version() {
        let all = text(SAMPLE, None);
        assert!(all.starts_with("## Unreleased\n\n- Fix: Not out yet."));
        assert!(all.ends_with("- New: First.\n"));
        let since = text(SAMPLE, Some(&v("0.2.0")));
        assert!(since.contains("## v0.2.1"));
        assert!(!since.contains("## v0.2.0"));
        assert!(since.contains("## Unreleased"));
        let empty_unreleased =
            "# Changelog\n\n## Unreleased\n\n## v0.2.0 (2026-12-10)\n\n- New: First.\n";
        assert_eq!(
            text(empty_unreleased, None),
            "## v0.2.0 (2026-12-10)\n\n- New: First.\n"
        );
        assert_eq!(text(empty_unreleased, Some(&v("0.2.0"))), "");
    }

    #[test]
    fn only_the_first_release_can_use_a_standalone_initial_note() {
        let first = "## v0.1.0 (2026-12-15)\n\n- Initial release.\n";
        assert!(check(&format!("# Changelog\n\n{first}")).is_ok());
        assert!(check(&format!("# Changelog\n\n{first}- New: Extra.\n")).is_err());
        assert!(
            check(&format!(
                "# Changelog\n\n{first}\n## v0.0.1 (2026-12-14)\n- New: Earlier.\n"
            ))
            .is_err()
        );
        assert!(check("# Changelog\n\n## Unreleased\n\n- Initial release.\n").is_err());
    }

    #[test]
    fn check_enforces_the_format() {
        check(SAMPLE.replace("- Plain entry.\n", "").as_str()).unwrap();
        let bad = [
            ("no title", SAMPLE.replace("# Changelog\n", "")),
            ("no prefix", SAMPLE.to_owned()),
            ("undated", SAMPLE.replace(" (2026-12-18)", "")),
            ("order", SAMPLE.replace("v0.2.1", "v0.4.0")),
            (
                "wrapped",
                SAMPLE.replace("- Fix: One.", "- Fix: One\n  wrapped."),
            ),
            ("html", SAMPLE.replace("- Fix: One.", "- Fix: <b>One</b>.")),
            ("late unreleased", format!("{SAMPLE}\n## Unreleased\n")),
        ];
        for (what, markdown) in bad {
            let markdown = if what == "no prefix" {
                markdown
            } else {
                markdown.replace("- Plain entry.\n", "")
            };
            assert!(check(&markdown).is_err(), "{what}");
        }
    }

    #[test]
    fn the_repository_changelog_is_well_formed() {
        check(EMBEDDED).unwrap();
        let releases = releases_between(EMBEDDED, &v("0.0.0"), &v("999.0.0"));
        assert!(
            releases.iter().all(|r| !r.groups.is_empty()),
            "every release lists entries"
        );
    }
}
