//! Channels keep separate chasm installations apart on one machine.
//!
//! Release builds use the `stable` channel. Debug builds use
//! `dev-<checkout>`, where `<checkout>` is the basename of the workspace
//! directory the binary was built from, so each worktree gets its own data,
//! runtime directory and sockets. `CHASM_CHANNEL` overrides both.
//!
//! Per channel:
//! - data: `~/Library/Application Support/chasm/<channel>/`
//! - runtime: `/tmp/chasm-<uid>/<channel>/` (mode 0700). The runtime root is
//!   `/tmp` rather than `$TMPDIR` because macOS's per-user temporary directory
//!   is long enough to push socket paths past the `sun_path` limit.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// Environment variable that overrides the build's default channel.
pub const CHANNEL_ENV: &str = "CHASM_CHANNEL";

/// Size of `sockaddr_un.sun_path` on macOS, including the trailing NUL, so a
/// socket path must be shorter than this many bytes.
pub const SOCKET_PATH_MAX: usize = 104;

const MAX_CHANNEL_LEN: usize = 48;
const RUNTIME_ROOT: &str = "/tmp";
const SHIM_SOCKET_DIR: &str = "s";

/// A validated channel name: 1 to 48 characters of `[a-z0-9_-]`, starting
/// with a letter or digit. The grammar keeps it safe as a path component and
/// free of case-only aliases on case-insensitive volumes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel(String);

impl Channel {
    pub fn parse(name: &str) -> Result<Self, ChannelError> {
        let valid = !name.is_empty()
            && name.len() <= MAX_CHANNEL_LEN
            && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(ChannelError::InvalidName(name.to_owned()))
        }
    }

    /// Resolves the channel for this process from `CHASM_CHANNEL` and the
    /// build profile.
    pub fn current() -> Result<Self, ChannelError> {
        resolve(std::env::var_os(CHANNEL_ENV), build_default())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildDefault<'a> {
    Stable,
    /// Debug build; holds `CARGO_MANIFEST_DIR` of this crate.
    Dev(&'a str),
}

fn build_default() -> BuildDefault<'static> {
    if cfg!(debug_assertions) {
        BuildDefault::Dev(env!("CARGO_MANIFEST_DIR"))
    } else {
        BuildDefault::Stable
    }
}

fn resolve(
    env_override: Option<OsString>,
    default: BuildDefault<'_>,
) -> Result<Channel, ChannelError> {
    if let Some(value) = env_override {
        let value = value
            .into_string()
            .map_err(|value| ChannelError::InvalidName(value.to_string_lossy().into_owned()))?;
        return Channel::parse(&value);
    }
    match default {
        BuildDefault::Stable => Ok(Channel("stable".to_owned())),
        BuildDefault::Dev(manifest_dir) => {
            // This crate lives at <workspace>/crates/chasm-core.
            let checkout = Path::new(manifest_dir)
                .ancestors()
                .nth(2)
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(dev_channel(&checkout))
        }
    }
}

/// Maps a checkout directory name to a valid `dev-` channel. A name that
/// is not already a valid channel suffix is sanitized and gets a hash of the
/// original appended, so distinct checkouts such as `a.b` and `a-b` never
/// share a channel.
fn dev_channel(checkout: &str) -> Channel {
    const PREFIX: &str = "dev-";
    if !checkout.is_empty()
        && let Ok(channel) = Channel::parse(&format!("{PREFIX}{checkout}"))
    {
        return channel;
    }
    let hash = format!("{:08x}", fnv1a32(checkout.as_bytes()));
    let sanitized: String = checkout
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(MAX_CHANNEL_LEN - PREFIX.len() - hash.len() - 1)
        .collect();
    let base = if sanitized.is_empty() {
        "local"
    } else {
        &sanitized
    };
    Channel(format!("{PREFIX}{base}-{hash}"))
}

/// FNV-1a, chosen because its output never changes across toolchains, so a
/// checkout keeps its channel.
fn fnv1a32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// 64-bit FNV-1a, stable for the same reason as [`fnv1a32`].
fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Filesystem locations for one channel. Constructing it has no side effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelPaths {
    pub channel: Channel,
    /// Persistent data: `~/Library/Application Support/chasm/<channel>`.
    pub data_dir: PathBuf,
    /// Sockets and other per-boot state: `/tmp/chasm-<uid>/<channel>`.
    pub runtime_dir: PathBuf,
    uid: u32,
}

impl ChannelPaths {
    pub fn new(channel: Channel, home: &Path, uid: u32) -> Self {
        let data_dir = home
            .join("Library/Application Support/chasm")
            .join(channel.as_str());
        let runtime_dir = Path::new(RUNTIME_ROOT)
            .join(format!("chasm-{uid}"))
            .join(channel.as_str());
        Self {
            channel,
            data_dir,
            runtime_dir,
            uid,
        }
    }

    /// Paths for this process's channel, home directory and effective uid.
    pub fn current() -> Result<Self, ChannelError> {
        let channel = Channel::current()?;
        let home = std::env::home_dir().ok_or(ChannelError::NoHome)?;
        Ok(Self::new(channel, &home, current_uid()))
    }

    /// Creates the runtime directory and its `chasm-<uid>` parent with mode
    /// 0700 if missing, and fails if either exists but is not a directory
    /// owned by the paths' uid with mode 0700.
    pub fn ensure_runtime_dir(&self) -> io::Result<&Path> {
        if let Some(parent) = self.runtime_dir.parent() {
            ensure_private_dir(parent, self.uid)?;
        }
        ensure_private_dir(&self.runtime_dir, self.uid)?;
        Ok(&self.runtime_dir)
    }

    /// Creates the runtime directory and its `s/` subdirectory for shim
    /// sockets, with the same checks as [`Self::ensure_runtime_dir`].
    pub fn ensure_shim_socket_dir(&self) -> io::Result<PathBuf> {
        self.ensure_runtime_dir()?;
        let dir = self.runtime_dir.join(SHIM_SOCKET_DIR);
        ensure_private_dir(&dir, self.uid)?;
        Ok(dir)
    }

    /// Socket of the shim running run `run_id` of session `session_id`:
    /// `<runtime>/s/<id16>.sock`, where `id16` is a 64-bit hash of both IDs
    /// in hex, so any IDs give a short, path-safe name. Only the holder of
    /// the run's lock binds it.
    pub fn shim_socket_path(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<PathBuf, ChannelError> {
        let key = [session_id.as_bytes(), &[0], run_id.as_bytes()].concat();
        let id16 = format!("{:016x}", fnv1a64(&key));
        self.socket_path(&format!("{SHIM_SOCKET_DIR}/{id16}.sock"))
    }

    /// Path of socket `name`, a relative path inside the runtime directory,
    /// checked against [`SOCKET_PATH_MAX`].
    pub fn socket_path(&self, name: &str) -> Result<PathBuf, ChannelError> {
        let relative = Path::new(name);
        if name.is_empty()
            || !relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(ChannelError::InvalidSocketName(name.to_owned()));
        }
        let path = self.runtime_dir.join(relative);
        check_socket_path(&path)?;
        Ok(path)
    }
}

/// Fails if `path` does not fit in `sockaddr_un.sun_path`.
pub fn check_socket_path(path: &Path) -> Result<(), ChannelError> {
    let len = path.as_os_str().as_encoded_bytes().len();
    if len < SOCKET_PATH_MAX {
        Ok(())
    } else {
        Err(ChannelError::SocketPathTooLong {
            path: path.to_owned(),
            len,
        })
    }
}

fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// `/tmp` is sticky, so once `lstat` shows a real directory we own, other
/// users can't swap it out; ownership and mode are checked rather than
/// repaired so a squatted or loosened directory is reported.
fn ensure_private_dir(path: &Path, uid: u32) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(path)?;
    let problem = if !meta.file_type().is_dir() {
        Some("is not a directory".to_owned())
    } else if meta.uid() != uid {
        Some(format!("is owned by uid {}, expected {uid}", meta.uid()))
    } else if meta.permissions().mode() & 0o7777 != 0o700 {
        Some(format!(
            "has mode {:o}, expected 700",
            meta.permissions().mode() & 0o7777
        ))
    } else {
        None
    };
    match problem {
        Some(problem) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("runtime directory {} {problem}", path.display()),
        )),
        None => Ok(()),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ChannelError {
    InvalidName(String),
    NoHome,
    InvalidSocketName(String),
    SocketPathTooLong { path: PathBuf, len: usize },
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(
                f,
                "invalid channel {name:?}: use 1-{MAX_CHANNEL_LEN} characters of a-z, 0-9, \
                 '_' or '-', starting with a letter or digit"
            ),
            Self::NoHome => f.write_str("cannot determine the home directory"),
            Self::InvalidSocketName(name) => write!(
                f,
                "invalid socket name {name:?}: must be a relative path inside the runtime \
                 directory"
            ),
            Self::SocketPathTooLong { path, len } => write!(
                f,
                "socket path {} is {len} bytes, must be under {SOCKET_PATH_MAX}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ChannelError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(name: &str) -> Channel {
        Channel::parse(name).unwrap()
    }

    #[test]
    fn parse_accepts_and_rejects() {
        for ok in ["stable", "dev-scaffold", "a", "x_1-2", &"a".repeat(48)] {
            assert!(Channel::parse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "_x",
            "Dev",
            "a/b",
            "..",
            "a.b",
            "a b",
            &"a".repeat(49),
        ] {
            assert!(Channel::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn release_default_is_stable() {
        assert_eq!(resolve(None, BuildDefault::Stable), Ok(channel("stable")));
    }

    #[test]
    fn debug_default_uses_checkout_basename() {
        let default = BuildDefault::Dev("/src/chasm__worktrees/scaffold/crates/chasm-core");
        assert_eq!(resolve(None, default), Ok(channel("dev-scaffold")));
    }

    #[test]
    fn dev_channel_keeps_valid_names_and_disambiguates_others() {
        assert_eq!(dev_channel("scaffold"), channel("dev-scaffold"));
        assert_eq!(dev_channel("feature-v2"), channel("dev-feature-v2"));
        let dotted = dev_channel("feature.v2");
        assert!(dotted.as_str().starts_with("dev-feature-v2-"), "{dotted}");
        assert_ne!(dotted, dev_channel("Feature.v2"));
        assert!(dev_channel("").as_str().starts_with("dev-local-"));
        let long_a = dev_channel(&format!("{}a", "x".repeat(60)));
        let long_b = dev_channel(&format!("{}b", "x".repeat(60)));
        assert_ne!(long_a, long_b);
        assert_eq!(long_a.as_str().len(), MAX_CHANNEL_LEN);
        assert_eq!(dev_channel(&"x".repeat(44)).as_str().len(), MAX_CHANNEL_LEN);
    }

    #[test]
    fn override_wins_and_is_validated() {
        let default = BuildDefault::Dev("/src/chasm/crates/chasm-core");
        assert_eq!(
            resolve(Some("test-1".into()), default),
            Ok(channel("test-1"))
        );
        assert_eq!(
            resolve(Some("".into()), BuildDefault::Stable),
            Err(ChannelError::InvalidName(String::new()))
        );
        assert!(resolve(Some("../x".into()), BuildDefault::Stable).is_err());
    }

    #[test]
    fn paths_follow_layout() {
        let paths = ChannelPaths::new(channel("dev-a"), Path::new("/Users/u"), 501);
        assert_eq!(
            paths.data_dir,
            Path::new("/Users/u/Library/Application Support/chasm/dev-a")
        );
        assert_eq!(paths.runtime_dir, Path::new("/tmp/chasm-501/dev-a"));
        assert_eq!(
            paths.socket_path("chasmd.sock").unwrap(),
            Path::new("/tmp/chasm-501/dev-a/chasmd.sock")
        );
        for bad in ["", "/tmp/x.sock", "../stable/chasmd.sock", "s/../../x.sock"] {
            assert_eq!(
                paths.socket_path(bad),
                Err(ChannelError::InvalidSocketName(bad.to_owned()))
            );
        }
    }

    #[test]
    fn longest_channel_leaves_room_for_sockets() {
        let paths = ChannelPaths::new(channel(&"a".repeat(48)), Path::new("/h"), u32::MAX);
        assert!(paths.socket_path("s/0123456789abcdef.sock").is_ok());
    }

    #[test]
    fn shim_socket_path_is_stable_and_short() {
        let paths = ChannelPaths::new(channel(&"a".repeat(48)), Path::new("/h"), u32::MAX);
        let path = |session, run| paths.shim_socket_path(session, run).unwrap();
        let a = path("01JEXAMPLE0SESSION0ID00000", "r1");
        assert_eq!(a, path("01JEXAMPLE0SESSION0ID00000", "r1"));
        assert_ne!(a, path("01JEXAMPLE0SESSION0ID00001", "r1"));
        assert_ne!(a, path("01JEXAMPLE0SESSION0ID00000", "r2"));
        // The IDs are separated, not concatenated.
        assert_ne!(path("ab", "c"), path("a", "bc"));
        assert_eq!(a.parent().unwrap(), paths.runtime_dir.join("s"));
        assert_eq!(a.file_name().unwrap().len(), "0123456789abcdef.sock".len());
        // Pinned: chasmd, the UI and shims from other builds must agree.
        let short = ChannelPaths::new(channel("stable"), Path::new("/h"), 501);
        assert_eq!(
            short.shim_socket_path("", "").unwrap(),
            Path::new("/tmp/chasm-501/stable/s/af63bd4c8601b7df.sock")
        );
    }

    #[test]
    fn socket_path_limit_is_exclusive() {
        let path = |len: usize| PathBuf::from(format!("/{}", "a".repeat(len - 1)));
        assert!(check_socket_path(&path(SOCKET_PATH_MAX - 1)).is_ok());
        assert_eq!(
            check_socket_path(&path(SOCKET_PATH_MAX)),
            Err(ChannelError::SocketPathTooLong {
                path: path(SOCKET_PATH_MAX),
                len: SOCKET_PATH_MAX
            })
        );
    }

    #[test]
    fn private_dir_is_created_and_reused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run");
        ensure_private_dir(&dir, current_uid()).unwrap();
        ensure_private_dir(&dir, current_uid()).unwrap();
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn private_dir_rejects_loose_mode_symlink_and_wrong_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let loose = tmp.path().join("loose");
        fs::create_dir(&loose).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(ensure_private_dir(&loose, current_uid()).is_err());

        let target = tmp.path().join("target");
        ensure_private_dir(&target, current_uid()).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(ensure_private_dir(&link, current_uid()).is_err());

        assert!(ensure_private_dir(&target, current_uid().wrapping_add(1)).is_err());
    }
}
