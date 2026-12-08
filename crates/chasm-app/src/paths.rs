//! Home-directory handling for paths the app reads and shows.

use std::path::{Path, PathBuf};

/// The user's home directory; none when `HOME` is unset or empty.
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// `path` with a leading `~` or `~/` standing for `home`. A path that starts
/// with `~` has no meaning without a home, so it is none then; any other
/// path is returned as it is.
pub(crate) fn expand_tilde(path: &str, home: Option<&Path>) -> Option<PathBuf> {
    let tilded = path == "~" || path.starts_with("~/");
    match (tilded, home) {
        (true, None) => None,
        (true, Some(home)) => Some(chasm_config::expand_home(path, home)),
        (false, _) => Some(PathBuf::from(path)),
    }
}

/// The last component of `path`; all of it when that would leave nothing.
pub(crate) fn basename(path: &str) -> &str {
    match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

/// `path` with the home directory shown as `~`.
pub(crate) fn tilde(path: &str) -> String {
    match home_dir() {
        Some(home) => tilde_under(path, &home),
        None => path.to_owned(),
    }
}

fn tilde_under(path: &str, home: &Path) -> String {
    match Path::new(path).strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_stands_for_the_home_directory() {
        let home = Path::new("/home/me");
        assert_eq!(
            expand_tilde("~", Some(home)),
            Some(PathBuf::from("/home/me"))
        );
        assert_eq!(
            expand_tilde("~/bin", Some(home)),
            Some(PathBuf::from("/home/me/bin"))
        );
        assert_eq!(
            expand_tilde("~me/bin", Some(home)),
            Some(PathBuf::from("~me/bin"))
        );
        assert_eq!(expand_tilde("/etc", None), Some(PathBuf::from("/etc")));
        assert_eq!(expand_tilde("~/bin", None), None);
    }

    #[test]
    fn basename_is_the_last_component() {
        assert_eq!(basename("/code/chasm"), "Chasm");
        assert_eq!(basename("Chasm"), "Chasm");
        assert_eq!(basename("/"), "/");
    }

    #[test]
    fn home_shows_as_a_tilde() {
        let home = Path::new("/home/me");
        assert_eq!(tilde_under("/home/me", home), "~");
        assert_eq!(tilde_under("/home/me/code", home), "~/code");
        assert_eq!(tilde_under("/home/mel/code", home), "/home/mel/code");
        assert_eq!(tilde_under("/etc", home), "/etc");
    }
}
