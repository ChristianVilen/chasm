//! Home-directory handling for paths the app reads and shows.

use std::path::{Path, PathBuf};

pub(crate) use chasm_core::os::home_dir;

/// The home directory in paths of a server, which only the server knows:
/// they go to it with the `~`.
pub(crate) const SERVER_HOME: &str = "~";

pub(crate) fn is_tilded(path: &str) -> bool {
    path == "~"
        || path
            .strip_prefix('~')
            .is_some_and(|s| s.starts_with(std::path::is_separator))
}

/// `path` with a leading `~` or `~/` standing for `home`. A path that starts
/// with `~` has no meaning without a home, so it is none then; any other
/// path is returned as it is.
pub(crate) fn expand_tilde(path: &str, home: Option<&Path>) -> Option<PathBuf> {
    match (is_tilded(path), home) {
        (true, None) => None,
        (true, Some(home)) => Some(chasm_config::expand_home(path, home)),
        (false, _) => Some(PathBuf::from(path)),
    }
}

/// `path` of a server with a leading `~` standing for `home` there. `None`
/// for one that starts with `~` while the server's home isn't known.
pub(crate) fn expand_server_tilde(path: &str, home: Option<&str>) -> Option<String> {
    let rest = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => rest,
        _ => return Some(path.to_owned()),
    };
    let home = home?.trim_end_matches('/');
    match (home, rest) {
        ("", "") => Some("/".to_owned()),
        _ => Some(format!("{home}{rest}")),
    }
}

pub(crate) fn trim_dir(path: &str) -> &str {
    let trimmed = path.trim_end_matches(std::path::is_separator);
    if trimmed.is_empty() {
        "/"
    } else if cfg!(windows) && !Path::new(trimmed).is_absolute() && Path::new(path).is_absolute() {
        &path[..trimmed.len() + 1]
    } else {
        trimmed
    }
}

/// The last component of `path`; all of it when that would leave nothing.
pub(crate) fn basename(path: &str) -> &str {
    match path.rsplit(std::path::is_separator).next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

/// `path` as one line to draw: git allows a line break or another control
/// character in a name, shown as its symbol. As many characters as `path`,
/// not as many bytes.
pub(crate) fn one_line(path: &str) -> std::borrow::Cow<'_, str> {
    if !path.contains(char::is_control) {
        return path.into();
    }
    let symbol = |c: char| match c {
        '\0'..='\x1f' => char::from_u32(0x2400 + c as u32).unwrap_or('\u{fffd}'),
        '\x7f' => '\u{2421}',
        c if c.is_control() => '\u{fffd}',
        c => c,
    };
    path.chars().map(symbol).collect::<String>().into()
}

/// `path` with the home directory shown as `~`.
pub(crate) fn tilde(path: &str) -> String {
    match home_dir() {
        Some(home) => tilde_under(path, &home),
        None => path.to_owned(),
    }
}

fn tilde_under(path: &str, home: &Path) -> String {
    chasm_core::new_project::tilde(Path::new(path), Some(home))
}

/// `text` with each occurrence of the home directory, as a path, shown as
/// `~`: `/home/me/code` is `~/code`, `/home/mel` stays as it is.
pub(crate) fn tilde_in(text: &str) -> String {
    match home_dir().as_deref().and_then(Path::to_str) {
        Some(home) => tilde_in_under(text, home),
        None => text.to_owned(),
    }
}

fn tilde_in_under(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(std::path::is_separator);
    if home.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(home) {
        let (before, after) = rest.split_at(at);
        let tail = &after[home.len()..];
        // A path starts at the start, or after a character a word can't
        // continue a path from, and the home ends at a separator or the end.
        let starts = before
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '=' | ':' | '(' | '`'));
        let ends = tail
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')));
        out.push_str(before);
        out.push_str(if starts && ends { "~" } else { home });
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// `command` without a leading `cd <dir> &&` when `dir` is one of `dirs`
/// (as written, or with the home directory as `~`): the command a session
/// runs in its own directory reads as what it does there.
pub(crate) fn without_cd<'a>(command: &'a str, dirs: &[String]) -> &'a str {
    strip_cd(command, dirs, home_dir().as_deref()).unwrap_or(command)
}

fn strip_cd<'a>(command: &'a str, dirs: &[String], home: Option<&Path>) -> Option<&'a str> {
    let rest = command.trim_start().strip_prefix("cd")?;
    let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
    let (dir, after) = match rest.chars().next()? {
        quote @ ('"' | '\'') => {
            let end = rest[1..].find(quote)? + 1;
            (&rest[1..end], &rest[end + 1..])
        }
        _ => {
            let end = rest.find(char::is_whitespace)?;
            rest.split_at(end)
        }
    };
    let after = after.trim_start().strip_prefix("&&")?.trim_start();
    let dir = expand_tilde(dir, home)?;
    #[cfg(unix)]
    let matches =
        |d: &String| d.trim_end_matches('/') == dir.to_string_lossy().trim_end_matches('/');
    #[cfg(windows)]
    let matches = |d: &String| Path::new(d) == dir;
    dirs.iter()
        .any(matches)
        .then_some(after)
        .filter(|after| !after.is_empty())
}

/// `path` as a session working in `dirs` reads it: relative to the first
/// of them it is under, else with the home directory as `~`. A path that
/// is one of `dirs` is `.`.
pub(crate) fn shown_path(path: &str, dirs: &[String]) -> String {
    let home = home_dir();
    shown_path_under(path, dirs, home.as_deref())
}

fn shown_path_under(path: &str, dirs: &[String], home: Option<&Path>) -> String {
    let full = expand_tilde(path, home).unwrap_or_else(|| PathBuf::from(path));
    let within = dirs.iter().find_map(|dir| {
        let dir = expand_tilde(dir, home)?;
        let rest = full.strip_prefix(&dir).ok()?;
        Some(match rest.as_os_str().is_empty() {
            true => ".".to_owned(),
            false => rest.display().to_string(),
        })
    });
    within.unwrap_or_else(|| match home {
        Some(home) => tilde_under(path, home),
        None => path.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cd_into_the_sessions_own_directory_is_dropped() {
        let dirs = vec!["/home/me/app".to_owned()];
        let home = Some(Path::new("/home/me"));
        let strip = |c| strip_cd(c, &dirs, home);
        assert_eq!(strip("cd /home/me/app && make"), Some("make"));
        assert_eq!(strip("cd '/home/me/app/' &&  make -j"), Some("make -j"));
        assert_eq!(strip("cd \"~/app\" && make"), Some("make"));
        assert_eq!(strip("cd /home/me/other && make"), None);
        assert_eq!(strip("cd /home/me/app; make"), None);
        assert_eq!(strip("cd /home/me/app || make"), None);
        assert_eq!(strip("cdx /home/me/app && make"), None);
        assert_eq!(strip("make"), None);
    }
}
