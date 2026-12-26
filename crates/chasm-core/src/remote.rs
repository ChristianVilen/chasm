//! Shared, UI-free validation and host-metadata helpers for remote server
//! agents and optional file-copy transfers.

use std::fmt;
use std::fs;
use std::path::Path;

/// Why a transfer identifier failed validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidTransferId {
    /// Empty or longer than 128 bytes.
    Length,
    /// Leading `.`, trailing `.`, or `..` path/ref sequence.
    DotSequence,
    /// Character outside `[A-Za-z0-9._-]`.
    Character,
}

impl fmt::Display for InvalidTransferId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length => f.write_str("bad length"),
            Self::DotSequence => f.write_str("unsafe dot sequence"),
            Self::Character => f.write_str("contains forbidden characters"),
        }
    }
}

impl std::error::Error for InvalidTransferId {}

/// Validates a transfer identifier so it is safe as both a Git ref component
/// and a staging filename.
pub fn validate_transfer_id(id: &str) -> Result<(), InvalidTransferId> {
    if id.is_empty() || id.len() > 128 {
        return Err(InvalidTransferId::Length);
    }
    if id.starts_with('.') || id.ends_with('.') || id.contains("..") {
        return Err(InvalidTransferId::DotSequence);
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(InvalidTransferId::Character);
    }
    Ok(())
}

/// Canonical, credential-free repository origin identity used for pairing
/// suggestions and persisted pairing records.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OriginIdentity(String);

impl OriginIdentity {
    /// Parses and normalizes a raw Git remote URL (SCP-like `user@host:path`
    /// or scheme URL `scheme://[user[:pass]@]host[:port]/path` or `file://...`),
    /// stripping embedded credentials and trailing `.git` suffixes.
    pub fn from_git_url(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
            return None;
        }
        // SCP-like syntax: [user@]host:path (not `host:port/path` and not
        // schemeless `user:pass@host/path`).
        if !trimmed.contains("://")
            && let Some((left, path)) = trimmed.split_once(':')
            && !left.contains('/')
            && !path.is_empty()
            && !is_port_prefixed_path(path)
            && (left.contains('@') || !path.split('/').next().unwrap_or("").contains('@'))
        {
            let host = left.rsplit_once('@').map_or(left, |(_, h)| h);
            let path = strip_path_suffix(path.trim_start_matches('/'));
            if is_valid_host(host) && !path.is_empty() {
                return Some(Self(format!("{}/{}", host.to_ascii_lowercase(), path)));
            }
            return None;
        }
        // Scheme URL: https://[user[:pass]@]host[:port]/path
        if let Some((scheme, rest)) = trimmed.split_once("://") {
            if scheme.eq_ignore_ascii_case("file") {
                let path = strip_path_suffix(rest);
                return (!path.is_empty()).then(|| Self(format!("file://{path}")));
            }
            let (authority, path) = rest.split_once('/')?;
            let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            let path = strip_path_suffix(path);
            if is_valid_host(host_port) && !path.is_empty() {
                return Some(Self(format!("{}/{}", host_port.to_ascii_lowercase(), path)));
            }
        }
        None
    }

    /// Parses either a raw Git remote URL or an already-canonicalized wire
    /// origin identity (`host[:port]/path`, `file://path`), always stripping
    /// embedded credentials and rejecting malformed or control-bearing inputs.
    pub fn from_wire(value: &str) -> Option<Self> {
        if value.chars().any(char::is_control) {
            return None;
        }
        if let Some(id) = Self::from_git_url(value) {
            return Some(id);
        }
        let trimmed = value.trim();
        if trimmed.is_empty()
            || trimmed.contains("://")
            || trimmed.contains('@')
            || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let (host_port, path) = trimmed.split_once('/')?;
        let path = strip_path_suffix(path);
        if is_valid_host(host_port) && !path.is_empty() {
            return Some(Self(format!("{}/{}", host_port.to_ascii_lowercase(), path)));
        }
        None
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

fn strip_path_suffix(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.strip_suffix(".git").unwrap_or(path)
}

fn is_port_prefixed_path(after_colon: &str) -> bool {
    after_colon.split_once('/').is_some_and(|(port, rest)| {
        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty()
    })
}

fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.contains('@')
        && !host.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Normalizes a raw Git remote URL into its canonical credential-free string.
pub fn normalize_origin_url(raw: &str) -> Option<String> {
    OriginIdentity::from_git_url(raw).map(OriginIdentity::into_string)
}

/// Normalizes a wire-supplied origin (either raw Git URL or canonical
/// `host[:port]/path`) into its canonical credential-free string.
pub fn normalize_origin_wire(value: &str) -> Option<String> {
    OriginIdentity::from_wire(value).map(OriginIdentity::into_string)
}

/// The Git remote address `raw` as another machine's copy of the repository
/// can keep it: an http(s) one without its user name, password, query and
/// fragment, an SSH one with its user name but no password. `None` for one
/// that means nothing there, such as a local path, or that isn't understood.
pub fn portable_origin(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.starts_with('-') || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        // `[user@]host:path`, as `git@github.com:org/repo.git`. An `@` past
        // the colon ends a password.
        let (left, path) = raw.split_once(':')?;
        let (user, host) = match left.split_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, left),
        };
        let named = match user {
            Some(user) => !user.is_empty(),
            // Not a Windows drive, nor an address missing its `//`.
            None => {
                let scheme = ["file", "http", "https", "ssh", "git"];
                host.len() > 1 && !scheme.iter().any(|s| host.eq_ignore_ascii_case(s))
            }
        };
        let understood = named
            && is_valid_host(host)
            && !host.starts_with('-')
            && !left.contains(['/', '\\'])
            && !path.is_empty()
            && !path.starts_with(':')
            && !path.contains('@');
        return understood.then(|| raw.to_owned());
    };
    let scheme = scheme.to_ascii_lowercase();
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let (userinfo, host) = match authority.rsplit_once('@') {
        Some((userinfo, host)) => (Some(userinfo), host),
        None => (None, authority),
    };
    if !is_host_and_port(host) || !path.starts_with('/') || path.len() < 2 {
        return None;
    }
    match scheme.as_str() {
        "http" | "https" | "git" => {
            let path = path.split(['?', '#']).next().unwrap_or("");
            // An `@` here ends a password that has a `/` in it.
            (path.len() > 1 && !path.contains('@')).then(|| format!("{scheme}://{host}{path}"))
        }
        "ssh" | "git+ssh" | "ssh+git" => {
            let user = userinfo.map(|u| u.split(':').next().unwrap_or(""));
            match user {
                None | Some("") => Some(format!("{scheme}://{host}{path}")),
                Some(user) if user.starts_with('-') || user.contains('@') => None,
                Some(user) => Some(format!("{scheme}://{user}@{host}{path}")),
            }
        }
        _ => None,
    }
}

/// Whether `value` is a host, or one in brackets, with at most a port.
fn is_host_and_port(value: &str) -> bool {
    let (host, port) = match value.strip_prefix('[').and_then(|v| v.split_once(']')) {
        Some((host, "")) => (host, None),
        Some((host, rest)) => match rest.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None => return false,
        },
        None => match value.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (value, None),
        },
    };
    is_valid_host(host)
        && !host.starts_with('-')
        && !host.contains(['[', ']', '\\'])
        && port.is_none_or(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok())
}

/// The OS hostname reported by `gethostname`, when available and UTF-8.
pub fn hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc != 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = std::str::from_utf8(&buf[..end]).ok()?.trim();
        (!name.is_empty()).then(|| name.to_owned())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// The platform string (`<os>-<arch>`) reported in host status and info.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Whether the running program belongs to a headless installation, as a
/// server's does ([`install_kind`]). An update may replace the program's
/// directory while it runs.
pub fn headless() -> Option<bool> {
    let exe = std::env::current_exe().and_then(fs::canonicalize).ok()?;
    install_kind(exe.parent()?)
}

/// Whether the installation in `dir`, the directory of its programs,
/// is headless: `Some(true)` for a tree `install --headless` made, which it
/// marks with a `.chasm-headless` file; `Some(false)` for a desktop
/// installation, with its app or the links `install` records; `None` for a
/// checkout or a layout of the user's own.
fn install_kind(dir: &Path) -> Option<bool> {
    if fs::symlink_metadata(dir.join(".chasm-headless")).is_ok_and(|m| m.is_file()) {
        Some(true)
    } else if [".chasm-links", "chasm-app"]
        .iter()
        .any(|name| fs::symlink_metadata(dir.join(name)).is_ok())
    {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_kind_tells_headless_desktop_and_unknown_trees_apart() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path();
        assert_eq!(install_kind(tree), None, "a checkout or custom layout");

        fs::write(tree.join("chasm-app"), "").unwrap();
        assert_eq!(install_kind(tree), Some(false), "a desktop tree");
        fs::remove_file(tree.join("chasm-app")).unwrap();
        fs::write(tree.join(".chasm-links"), "").unwrap();
        assert_eq!(install_kind(tree), Some(false), "an installed desktop tree");

        // install --headless records its links too.
        fs::write(tree.join(".chasm-headless"), "1\n").unwrap();
        assert_eq!(install_kind(tree), Some(true));

        fs::remove_file(tree.join(".chasm-headless")).unwrap();
        fs::create_dir(tree.join(".chasm-headless")).unwrap();
        assert_eq!(
            install_kind(tree),
            Some(false),
            "only a regular file marks a headless tree"
        );
    }

    #[test]
    fn transfer_id_validation_enforces_length_dots_and_charset() {
        assert_eq!(validate_transfer_id("tr_01ABC-def.1"), Ok(()));
        assert_eq!(validate_transfer_id(""), Err(InvalidTransferId::Length));
        assert_eq!(
            validate_transfer_id(&"a".repeat(129)),
            Err(InvalidTransferId::Length)
        );
        assert_eq!(
            validate_transfer_id(".hidden"),
            Err(InvalidTransferId::DotSequence)
        );
        assert_eq!(
            validate_transfer_id("trail."),
            Err(InvalidTransferId::DotSequence)
        );
        assert_eq!(
            validate_transfer_id("a..b"),
            Err(InvalidTransferId::DotSequence)
        );
        assert_eq!(
            validate_transfer_id("bad/id"),
            Err(InvalidTransferId::Character)
        );
        assert_eq!(
            validate_transfer_id("bad id"),
            Err(InvalidTransferId::Character)
        );
    }

    #[test]
    fn origin_normalization_strips_credentials_and_round_trips_wire_form() {
        assert_eq!(
            normalize_origin_url("git@GitHub.com:Org/Repo.git"),
            Some("github.com/Org/Repo".to_owned())
        );
        assert_eq!(
            normalize_origin_url("https://user:secret@GitHub.com:443/Org/Repo.git/"),
            Some("github.com:443/Org/Repo".to_owned())
        );
        assert_eq!(
            normalize_origin_url("ssh://git@example.com:2222/team/proj.git"),
            Some("example.com:2222/team/proj".to_owned())
        );
        assert_eq!(
            normalize_origin_url("file:///srv/repos/demo.git/"),
            Some("file:///srv/repos/demo".to_owned())
        );
        // Raw parser rejects bare canonical strings, while wire parser accepts
        // both raw URLs and already-canonicalized identities.
        assert_eq!(normalize_origin_url("github.com/Org/Repo"), None);
        assert_eq!(
            normalize_origin_wire("github.com/Org/Repo"),
            Some("github.com/Org/Repo".to_owned())
        );
        assert_eq!(
            normalize_origin_wire("GitHub.com:443/Org/Repo.git"),
            Some("github.com:443/Org/Repo".to_owned())
        );
        assert_eq!(
            normalize_origin_wire("https://token@github.com/Org/Repo.git"),
            Some("github.com/Org/Repo".to_owned())
        );
        assert_eq!(
            normalize_origin_wire("file:///srv/repos/demo"),
            Some("file:///srv/repos/demo".to_owned())
        );
        // Credential-bearing bare strings or whitespace/control chars are rejected.
        assert_eq!(normalize_origin_wire("user:pass@github.com/Org/Repo"), None);
        assert_eq!(normalize_origin_wire("github.com/org/repo\n"), None);
        assert_eq!(normalize_origin_wire("not-a-repo"), None);
    }

    #[test]
    fn a_portable_origin_keeps_the_address_and_drops_its_secrets() {
        let same = [
            "https://github.com/org/app.git",
            "http://git.example.com:8080/org/app",
            "git@github.com:org/app.git",
            "github-work:org/app.git",
            "ssh://git@example.com:2222/team/proj.git",
            "ssh://git@[::1]:22/team/proj.git",
            "git://example.com/proj.git",
        ];
        for url in same {
            assert_eq!(portable_origin(url).as_deref(), Some(url));
        }
        for url in [
            "https://me@github.com/org/app.git",
            "https://me:secret@github.com/org/app.git",
            "https://secret@github.com/org/app.git",
            "https://x-access-token:secret@github.com/org/app.git",
            "https://me:se@cret@github.com/org/app.git",
            "HTTPS://me:secret@github.com/org/app.git?private_token=secret#secret",
        ] {
            let kept = portable_origin(url);
            assert_eq!(kept.as_deref(), Some("https://github.com/org/app.git"));
        }
        assert_eq!(
            portable_origin("ssh://git:secret@example.com/proj.git").as_deref(),
            Some("ssh://git@example.com/proj.git")
        );
        for url in [
            "",
            "/Users/me/app.git",
            "../app.git",
            "C:\\repos\\app",
            "C:/repos/app",
            "file:///Users/me/app.git",
            "ext::sh -c whoami",
            "ext::whoami",
            "-oProxyCommand=whoami:app",
            "ssh://-oProxyCommand=whoami/app",
            "me:secret@github.com/org/app.git",
            "https://me:se/cret@github.com/org/app.git",
            "https://me:/secret@github.com/org/app.git",
            "https://me:12/secret@github.com/org/app.git",
            "https://me:pass:80/secret@github.com/org/app.git",
            "https://secret/x@github.com/org/app.git",
            "https://:80/org/app.git",
            "git://example.com?token=secret",
            "me:sec/ret@github.com/org/app.git",
            "file:/Users/me/app.git",
            "ssh://-oProxyCommand=whoami@example.com/app.git",
            "ssh://a@b@example.com/app.git",
            "https://github.com",
            "https://github.com/org/app.git\nx",
        ] {
            assert_eq!(portable_origin(url), None, "{url:?}");
        }
    }

    #[test]
    fn platform_reports_os_and_arch() {
        let p = platform();
        assert!(p.contains('-'));
        assert!(p.starts_with(std::env::consts::OS));
    }
}
