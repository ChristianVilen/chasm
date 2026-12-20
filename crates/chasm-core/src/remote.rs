//! Shared, UI-free validation and host-metadata helpers for remote server
//! agents and optional file-copy transfers.

use std::fmt;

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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn platform_reports_os_and_arch() {
        let p = platform();
        assert!(p.contains('-'));
        assert!(p.starts_with(std::env::consts::OS));
    }
}
