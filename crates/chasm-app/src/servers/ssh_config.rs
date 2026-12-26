//! The hosts named in the user's SSH config, to suggest in Add server.
//!
//! Follows OpenSSH's `readconf.c` where it decides which names a file
//! gives: how a line is split into words, what `Include` finds, and that
//! a file included in a `Host` block applies only to hosts of that block.
//! The files are only read.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// How deep OpenSSH follows `Include`.
const MAX_DEPTH: usize = 16;
/// The most files read, for ones that include each other.
const MAX_FILES: usize = 256;
/// The most read of one file.
const MAX_BYTES: u64 = 1 << 20;

/// The names `Host` lines give in `home`'s `.ssh/config` and the files it
/// includes, in the order they are read, without patterns.
pub(super) fn hosts(home: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut left = MAX_FILES;
    let config = home.join(".ssh/config");
    read(&config, home, &[], &mut Vec::new(), &mut left, &mut found);
    found
}

/// Adds the names of `file`, included in blocks for the hosts of each of
/// `within`, to `found`. `parents` are the files that led to it, and
/// `left` how many more may be read.
fn read(
    file: &Path,
    home: &Path,
    within: &[Vec<String>],
    parents: &mut Vec<PathBuf>,
    left: &mut usize,
    found: &mut Vec<String>,
) {
    let looped = parents.iter().any(|parent| parent == file);
    if looped || parents.len() > MAX_DEPTH || *left == 0 || !file.is_file() {
        return;
    }
    *left -= 1;
    let mut bytes = Vec::new();
    let Ok(opened) = fs::File::open(file) else {
        return;
    };
    if opened.take(MAX_BYTES).read_to_end(&mut bytes).is_err() {
        return;
    }
    // The patterns of the `Host` block the line is in, if it is in one.
    let mut block: Option<Vec<String>> = None;
    parents.push(file.to_owned());
    for line in String::from_utf8_lossy(&bytes).lines() {
        let Some((keyword, args)) = directive(line) else {
            continue;
        };
        match keyword.as_str() {
            "host" => {
                for name in &args {
                    if !name.is_empty()
                        && !name.contains(['*', '?', '!'])
                        && !found.contains(name)
                        && applies(&args, name)
                        && within.iter().all(|patterns| applies(patterns, name))
                        && chasm_client::bridge::validate_destination(name).is_ok()
                    {
                        found.push(name.clone());
                    }
                }
                block = Some(args);
            }
            // What it matches isn't known here, so what it includes is
            // taken to apply.
            "match" => block = None,
            "include" => {
                let mut within = within.to_vec();
                within.extend(block.clone());
                for path in args.iter().filter_map(|arg| expand(arg, home)) {
                    for file in included(&path) {
                        read(&file, home, &within, parents, left, found);
                    }
                }
            }
            _ => {}
        }
    }
    parents.pop();
}

/// `line`'s keyword in lower case and its arguments, unless it is empty or
/// a comment.
fn directive(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let (keyword, rest) = line.split_at(end);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    Some((keyword.to_ascii_lowercase(), words(rest)))
}

/// Splits `text` at blanks outside quotes, up to a comment. A backslash
/// keeps a quote, a backslash or, outside quotes, a space.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none_or(|c| *c == '#') {
            return out;
        }
        let mut word = String::new();
        let mut quote = None;
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    let kept = chars.next_if(|next| {
                        matches!(next, '\'' | '"' | '\\') || (quote.is_none() && *next == ' ')
                    });
                    word.push(kept.unwrap_or('\\'));
                }
                _ if quote == Some(c) => quote = None,
                '"' | '\'' if quote.is_none() => quote = Some(c),
                _ if quote.is_none() && c.is_whitespace() => break,
                _ => word.push(c),
            }
        }
        out.push(word);
    }
}

/// The pattern for the files an `Include` in a user's config names, with `~`, `%d`, `%%`
/// and `${VAR}` expanded and a relative one taken from `~/.ssh`. `None`
/// for one that depends on the host connected to.
fn expand(arg: &str, home: &Path) -> Option<String> {
    let home = glob::Pattern::escape(home.to_str()?);
    let mut out = String::new();
    let mut rest = arg;
    while let Some(at) = rest.find(['%', '$']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("${") {
            let (name, after) = after.split_once('}')?;
            out.push_str(&std::env::var(name).ok()?);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("%d") {
            out.push_str(&home);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("%%") {
            out.push('%');
            rest = after;
        } else {
            let after = rest.strip_prefix('$')?;
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    Some(match out.strip_prefix("~/") {
        Some(below) => format!("{home}/{below}"),
        None if out.starts_with('/') => out,
        None => format!("{home}/.ssh/{out}"),
    })
}

/// The files `pattern` names, in lexical order.
fn included(pattern: &str) -> Vec<PathBuf> {
    let options = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: true,
    };
    glob::glob_with(pattern, options)
        .ok()
        .map(|files| files.flatten().collect())
        .unwrap_or_default()
}

/// Whether a `Host` line of `patterns` applies to `host`: one matches it
/// and no negated one does.
fn applies(patterns: &[String], host: &str) -> bool {
    let mut any = false;
    for pattern in patterns {
        match pattern.strip_prefix('!') {
            Some(negated) if matches(negated.as_bytes(), host.as_bytes()) => return false,
            Some(_) => {}
            None => any |= matches(pattern.as_bytes(), host.as_bytes()),
        }
    }
    any
}

/// Whether `pattern`, with `*` and `?`, matches all of `text`.
fn matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // The last `*`, and where in `text` what follows it was last tried.
    let mut star = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(c) if *c == b'?' || *c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((at, tried)) = star else {
                    return false;
                };
                star = Some((at, tried + 1));
                p = at + 1;
                t = tried + 1;
            }
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

/// Those of `hosts` that `typed` is part of, without the ones already
/// added as one of `added`, whatever account they were added with.
pub(super) fn suggestions<'a>(hosts: &'a [String], added: &[String], typed: &str) -> Vec<&'a str> {
    let typed = typed.trim().to_lowercase();
    hosts
        .iter()
        .map(String::as_str)
        .filter(|host| {
            !added
                .iter()
                .any(|added| super::types::host_label(added) == super::types::host_label(host))
        })
        .filter(|host| host.to_lowercase().contains(&typed))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(files: &[(&str, &str)]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = home.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        home
    }

    #[test]
    fn names_are_listed_without_patterns_comments_and_repeats() {
        let home = home(&[(
            ".ssh/config",
            "# Host commented\r\nHost build buildbox *.example.com !bad ho?t # Host note\r\n  \
             HostName 192.0.2.1\nhost=staging\nHOST = \"quoted\" build\nHostName other\n\
             Match host matched\nHost *\n  User dev\n",
        )]);
        assert_eq!(
            hosts(home.path()),
            ["build", "buildbox", "staging", "quoted"]
        );
        assert!(hosts(&home.path().join("nobody")).is_empty());
    }

    #[test]
    fn included_files_are_read_where_ssh_reads_them() {
        let home = home(&[
            (
                ".ssh/config",
                "Include conf.d/* ~/work/ssh.conf \"%d/with space\" conf.d/%h missing\nHost last\n",
            ),
            (".ssh/conf.d/20-b", "Host b\n"),
            (".ssh/conf.d/10-a", "Include nested\nHost a\n"),
            (".ssh/conf.d/.hidden", "Host hidden\n"),
            (".ssh/nested", "Host nested\nInclude config\n"),
            ("work/ssh.conf", "Host work\n"),
            ("with space", "Host spaced\n"),
        ]);
        assert_eq!(
            hosts(home.path()),
            ["nested", "a", "b", "work", "spaced", "last"]
        );
    }

    #[test]
    fn a_file_included_in_a_host_block_gives_only_that_block_s_hosts() {
        let home = home(&[
            (
                ".ssh/config",
                "Host *.lan !old.lan\n  Include some\nHost *\n  Include all\nMatch all\n  Include more\n",
            ),
            (".ssh/some", "Host nas.lan old.lan web\n"),
            (".ssh/all", "Host any\n"),
            (".ssh/more", "Host more\n"),
        ]);
        assert_eq!(hosts(home.path()), ["nas.lan", "any", "more"]);
    }

    #[test]
    fn files_that_include_each_other_end() {
        let all = "Include conf.d/*\n";
        let home = home(&[
            (".ssh/config", all),
            (".ssh/conf.d/a", &format!("Host a\nMatch all\n{all}")),
            (".ssh/conf.d/b", &format!("Host b !c c\nMatch all\n{all}")),
        ]);
        assert_eq!(hosts(home.path()), ["a", "b"]);
    }

    #[test]
    fn patterns_match_as_ssh_s_do() {
        let is = |pattern: &str, text: &str| matches(pattern.as_bytes(), text.as_bytes());
        assert!(is("*", "") && is("a*c", "abbc") && is("*.lan", "a.lan.lan") && is("b?x", "box"));
        assert!(!is("a*c", "acb") && !is("b?x", "bx") && !is("", "a") && !is("*?", ""));
        assert!(!is(&"*a".repeat(40), &"a".repeat(39)));
    }

    #[test]
    fn suggestions_narrow_and_leave_out_added_servers() {
        let hosts = ["build", "Buildbox", "staging"].map(str::to_owned);
        assert_eq!(
            suggestions(&hosts, &[], ""),
            ["build", "Buildbox", "staging"]
        );
        assert_eq!(suggestions(&hosts, &[], " BUILD"), ["build", "Buildbox"]);
        assert_eq!(
            suggestions(&hosts, &["dev@build".to_owned()], "build"),
            ["Buildbox"]
        );
        assert!(suggestions(&hosts, &[], "dev@example.com").is_empty());
    }
}
