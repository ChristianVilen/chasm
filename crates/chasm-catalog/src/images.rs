//! The images a repository ships that could stand for it: favicons, app
//! icons and logos among its tracked files.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::git::git;
use crate::{CatalogError, Tools};

/// The most images listed for a repository.
const MAX: usize = 8;
/// How long git may take to list the files.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Directories whose images belong to something else: dependencies, tests
/// and examples.
const FOREIGN: &[&str] = &[
    "node_modules",
    "bower_components",
    "vendor",
    "third_party",
    "test",
    "tests",
    "testdata",
    "fixtures",
    "__tests__",
    "example",
    "examples",
    "templates",
];

/// An image that could stand for a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub path: PathBuf,
    /// Its counterpart for dark backgrounds, if it has one.
    pub dark: Option<PathBuf>,
}

/// The images tracked in the checkout at `root` that could stand for the
/// project called `name`, the likeliest first.
pub fn images(tools: &Tools, root: &Path, name: &str) -> Result<Vec<Image>, CatalogError> {
    let mut args = vec!["ls-files".to_owned(), "-z".into(), "--".into()];
    args.extend(
        ["svg", "png", "webp", "ico"].map(|extension| format!(":(top,icase,glob)**/*.{extension}")),
    );
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let listed = git(tools, root, &args, Some(Instant::now() + TIMEOUT))?;
    let files = listed
        .split(|&b| b == 0)
        .filter_map(|path| std::str::from_utf8(path).ok())
        .filter(|path| !path.is_empty());
    let mut images = rank(files, name);
    for image in &mut images {
        image.path = root.join(&image.path);
        image.dark = image.dark.take().map(|dark| root.join(dark));
    }
    // A tracked file can be missing from the checkout.
    images.retain(|image| image.path.is_file());
    images.truncate(MAX);
    Ok(images)
}

/// Which background an image is drawn for, by its name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Theme {
    Any,
    Light,
    Dark,
}

struct Candidate<'a> {
    path: &'a str,
    /// The path without its extension and theme, which counterparts share.
    base: String,
    extension: String,
    theme: Theme,
    /// The path as `base`, without the pixel size.
    series: String,
    /// The pixel size a bitmap's name ends in.
    size: Option<u32>,
    /// Lower is likelier: how well the format scales, what the file is
    /// called, and how deep it is.
    rank: (u8, u8, usize),
}

/// The files of `files` named as a project's own icon or logo is, the
/// likeliest first, each with its counterpart for dark backgrounds.
fn rank<'a>(files: impl Iterator<Item = &'a str>, name: &str) -> Vec<Image> {
    let name = name.to_lowercase();
    let mut found: Vec<Candidate> = files.filter_map(|path| candidate(path, &name)).collect();
    found.sort_by(|a, b| (a.rank, a.theme, a.path).cmp(&(b.rank, b.theme, b.path)));
    let mut images = Vec::new();
    for image in &found {
        // The largest of the sizes a bitmap comes in stands for them all.
        let larger = |other: &Candidate| {
            (&other.series, &other.extension, other.theme)
                == (&image.series, &image.extension, image.theme)
                && other.size > image.size
        };
        if image.size.is_some() && found.iter().any(larger) {
            continue;
        }
        let counterpart = |theme| {
            found.iter().find(|other| {
                other.theme == theme
                    && other.base == image.base
                    && other.extension == image.extension
            })
        };
        let dark = match image.theme {
            // Listed with the one it goes with.
            Theme::Dark
                if counterpart(Theme::Any)
                    .or(counterpart(Theme::Light))
                    .is_some() =>
            {
                continue;
            }
            Theme::Light if counterpart(Theme::Any).is_some() => continue,
            Theme::Dark => None,
            Theme::Any | Theme::Light => counterpart(Theme::Dark),
        };
        images.push(Image {
            path: image.path.into(),
            dark: dark.map(|dark| dark.path.into()),
        });
    }
    images
}

fn candidate<'a>(path: &'a str, name: &str) -> Option<Candidate<'a>> {
    let lower = path.to_lowercase();
    let (dir, file) = lower.rsplit_once('/').unwrap_or(("", &lower));
    if dir.split('/').any(|part| FOREIGN.contains(&part)) {
        return None;
    }
    let (stem, extension) = file.rsplit_once('.')?;
    let (stem, mut theme) = without_theme(stem, name);
    let stem = stem.as_str();
    // Counterparts can also have a directory each.
    let (parent, last) = dir.rsplit_once('/').unwrap_or(("", dir));
    let dir = match THEMES.iter().find(|(word, _)| *word == last) {
        Some((_, of)) if theme == Theme::Any => {
            theme = *of;
            parent
        }
        _ => dir,
    };
    let vector = extension == "svg";
    // A bitmap favicon is a few pixels wide; a touch icon is made to be
    // shown as an app's.
    let kind = match without_size(stem) {
        "favicon" if vector => 0,
        "apple-touch-icon" => 0,
        "app-icon" | "appicon" => 1,
        "icon" => 2,
        "logo" => 3,
        "favicon" => 4,
        own if own == name => 3,
        own => match own.strip_prefix(name)? {
            "-icon" | "_icon" => 2,
            "-logo" | "_logo" => 3,
            _ => return None,
        },
    };
    let format = match extension {
        "svg" => 0,
        "ico" => 2,
        _ => 1,
    };
    let depth = path.matches('/').count();
    let within = |stem: &str| match dir {
        "" => stem.to_owned(),
        dir => format!("{dir}/{stem}"),
    };
    let sizeless = without_size(stem);
    let size = (stem[sizeless.len()..]
        .trim_start_matches('-')
        .split('x')
        .next())
    .filter(|_| !vector)
    .and_then(|size| size.parse().ok());
    Some(Candidate {
        path,
        base: within(stem),
        series: within(sizeless),
        size,
        extension: extension.to_owned(),
        theme,
        rank: (format, kind, depth),
    })
}

/// The words that tell which background an image is for. A white image is
/// for a dark one.
const THEMES: [(&str, Theme); 4] = [
    ("dark", Theme::Dark),
    ("white", Theme::Dark),
    ("light", Theme::Light),
    ("black", Theme::Light),
];

/// `stem` without the word for its background, which comes first, last or
/// before the pixel size, and that background. A word in the project's own
/// `name` isn't one.
fn without_theme(stem: &str, name: &str) -> (String, Theme) {
    const SEPARATORS: [char; 3] = ['-', '_', '.'];
    let core = without_size(stem);
    let size = &stem[core.len()..];
    for (word, theme) in THEMES {
        let last = (core.strip_suffix(word))
            .and_then(|rest| rest.strip_suffix(SEPARATORS))
            .filter(|_| core != name);
        let first = (core.strip_prefix(word))
            .and_then(|rest| rest.strip_prefix(SEPARATORS))
            .filter(|_| !core.starts_with(name));
        if let Some(rest) = last.or(first) {
            return (format!("{rest}{size}"), theme);
        }
    }
    (stem.to_owned(), Theme::Any)
}

/// `stem` without the pixel size a name such as `favicon-32x32` or
/// `icon-512` ends in.
fn without_size(stem: &str) -> &str {
    match stem.rsplit_once('-') {
        Some((rest, size))
            if size.starts_with(|c: char| c.is_ascii_digit())
                && size.chars().all(|c| c.is_ascii_digit() || c == 'x') =>
        {
            rest
        }
        _ => stem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked(name: &str, files: &[&str]) -> Vec<(String, Option<String>)> {
        let text = |path: PathBuf| path.to_str().unwrap().to_owned();
        rank(files.iter().copied(), name)
            .into_iter()
            .map(|image| (text(image.path), image.dark.map(text)))
            .collect()
    }

    fn paths(name: &str, files: &[&str]) -> Vec<String> {
        ranked(name, files)
            .into_iter()
            .map(|(path, _)| path)
            .collect()
    }

    #[test]
    fn vectors_come_first_then_what_is_made_to_be_an_icon() {
        assert_eq!(
            paths(
                "app",
                &[
                    "static/favicon.ico",
                    "static/favicon-32x32.png",
                    "static/apple-touch-icon.png",
                    "meta/logo.svg",
                    "docs/public/favicon.svg",
                ]
            ),
            [
                "docs/public/favicon.svg",
                "meta/logo.svg",
                "static/apple-touch-icon.png",
                "static/favicon-32x32.png",
                "static/favicon.ico",
            ]
        );
    }

    #[test]
    fn counterparts_are_told_by_the_usual_names() {
        for (light, dark) in [
            ("icon-light-32x32.png", "icon-dark-32x32.png"),
            ("icon-32x32.png", "icon-32x32-dark.png"),
            ("logo.svg", "logo_dark.svg"),
            ("logo.svg", "logo.dark.svg"),
            ("light-logo.svg", "dark-logo.svg"),
            ("logo-black.svg", "logo-white.svg"),
            ("img/light/logo.svg", "img/dark/logo.svg"),
            ("img/logo.svg", "img/dark/logo.svg"),
        ] {
            assert_eq!(
                ranked("app", &[dark, light]),
                [(light.to_owned(), Some(dark.to_owned()))]
            );
        }
        // The project's name can have such a word itself.
        assert_eq!(
            ranked("dark-app", &["dark-app.svg", "dark-app-dark.svg"]),
            [("dark-app.svg".into(), Some("dark-app-dark.svg".into()))]
        );
        assert_eq!(paths("app-dark", &["app-dark.svg"]), ["app-dark.svg"]);
    }

    #[test]
    fn the_largest_size_stands_for_the_others() {
        let files = [
            "assets/app-128.png",
            "assets/app-32.png",
            "assets/app-512.png",
            "web/favicon-16x16.png",
            "web/favicon-32x32.png",
            "web/favicon.png",
        ];
        assert_eq!(
            paths("app", &files),
            [
                "assets/app-512.png",
                "web/favicon-32x32.png",
                "web/favicon.png"
            ]
        );
    }

    #[test]
    fn only_the_projects_own_images_count() {
        assert_eq!(
            paths(
                "Epicenter",
                &[
                    "web/jira-favicon.png",
                    "web/airtable-logo.svg",
                    "web/epicenter-logo.svg",
                    "node_modules/x/favicon.svg",
                    "tests/fixtures/logo.svg",
                    "src/icons/arrow.svg",
                    "web/epicenter-screenshot.png",
                ]
            ),
            ["web/epicenter-logo.svg"]
        );
    }

    #[test]
    fn an_image_is_listed_once_with_its_dark_counterpart() {
        let pair = |path: &str, dark: &str| (path.to_owned(), Some(dark.to_owned()));
        assert_eq!(
            ranked("app", &["docs/icon-dark.svg", "docs/icon.svg"]),
            [pair("docs/icon.svg", "docs/icon-dark.svg")]
        );
        assert_eq!(
            ranked("app", &["logo-dark.svg", "logo-light.svg"]),
            [pair("logo-light.svg", "logo-dark.svg")]
        );
        assert_eq!(
            ranked("app", &["logo-dark.svg"]),
            [("logo-dark.svg".to_owned(), None)]
        );
    }
}
