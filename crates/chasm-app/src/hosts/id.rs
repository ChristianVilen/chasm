//! What names a host, and values that belong to one.

use std::fmt;

/// Stable local identifier for a registered remote server entry, independent
/// of its display name or SSH alias.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServerId(String);

impl ServerId {
    /// Generates a new stable server registration identifier.
    pub fn generate() -> Self {
        Self(chasm_client::new_action_id().0.to_string())
    }

    /// Parses a non-empty persisted server identifier.
    pub fn parse(raw: impl Into<String>) -> Result<Self, String> {
        let raw = raw.into();
        if raw.trim().is_empty() || raw.chars().any(char::is_control) {
            return Err(format!("invalid server id {raw:?}"));
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Identifies the daemon owning a session, project, worktree, draft, or view.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HostId {
    Local,
    Remote(ServerId),
}

impl serde::Serialize for HostId {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for HostId {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Self::parse(&<String as serde::Deserialize>::deserialize(from)?)
            .map_err(serde::de::Error::custom)
    }
}

impl HostId {
    /// Parses what [`Display`](fmt::Display) writes.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw == "local" {
            return Ok(Self::Local);
        }
        let id = (raw.strip_prefix("remote:")).ok_or_else(|| format!("invalid host {raw:?}"))?;
        ServerId::parse(id).map(Self::Remote)
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn remote_id(&self) -> Option<&ServerId> {
        match self {
            Self::Local => None,
            Self::Remote(id) => Some(id),
        }
    }

    /// Qualifies a native daemon identifier with this host.
    pub fn bind<T>(&self, value: T) -> Hosted<T> {
        Hosted {
            host: self.clone(),
            value,
        }
    }
}

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("local"),
            Self::Remote(id) => write!(f, "remote:{id}"),
        }
    }
}

/// A native daemon identifier qualified by its owning [`HostId`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hosted<T> {
    pub host: HostId,
    pub value: T,
}

impl<T> Hosted<T> {
    pub fn new(host: HostId, value: T) -> Self {
        Self { host, value }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Hosted<U> {
        Hosted {
            host: self.host,
            value: f(self.value),
        }
    }
}
