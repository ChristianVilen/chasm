use super::*;
use crate::daemon::{LOCK_FILE, SOCKET, temporary_socket};
use std::io::Read;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

const DATA_ENV: &str = "CHASM_CHANNEL_DATA_DIR";
const RUNTIME_ENV: &str = "CHASM_CHANNEL_RUNTIME_DIR";

fn xdg_base(dir: &Path) -> Option<&Path> {
    dir.parent().filter(|p| p.ends_with("chasm"))?.parent()
}

impl Channel {
    /// The directories a process of this channel is to be pinned to, given
    /// the environment `var` of another chasm's terminal: the channel's own
    /// beside those of that chasm. The terminal's XDG variables may be its
    /// profile's rather than the login session's, and would put the
    /// channel's data where no other launch finds it. `None` if `var` pins
    /// no directories chasm made.
    pub fn pins_beside(
        &self,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> [(&'static str, Option<OsString>); 2] {
        let dir = |key| var(key).map(PathBuf::from).filter(|dir| dir.is_absolute());
        let own = match (dir(DATA_ENV), dir(RUNTIME_ENV)) {
            (Some(data), Some(runtime))
                if xdg_base(&data).is_some() && data.file_name() == runtime.file_name() =>
            {
                [data, runtime].map(|dir| Some(dir.with_file_name(self.as_str()).into()))
            }
            _ => [None, None],
        };
        let [data, runtime] = own;
        [(DATA_ENV, data), (RUNTIME_ENV, runtime)]
    }
}

impl ChannelPaths {
    /// Pin only chasm's paths. Profiles and direnv can still set the XDG
    /// environment used by other programs inside an agent or terminal.
    pub fn channel_env(&self) -> [(&'static str, &str); 2] {
        [
            (DATA_ENV, self.data_dir.to_str().unwrap()),
            (RUNTIME_ENV, self.runtime_dir.to_str().unwrap()),
        ]
    }

    pub(super) fn process_paths(self) -> Result<Self, ChannelError> {
        let pinned = |key| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute() && dir.ends_with(self.channel.as_str()))
        };
        let data = pinned(DATA_ENV);
        let runtime = pinned(RUNTIME_ENV);
        if let (Some(data), Some(runtime)) = (data, runtime)
            && let Some(base) = xdg_base(&data)
            && (runtime == self.runtime_dir || xdg_base(&runtime).is_some())
        {
            return self.with_xdg(Some(base), xdg_base(&runtime));
        }
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        self.with_xdg(data.as_deref(), runtime.as_deref())
    }

    pub(super) fn with_xdg(
        mut self,
        data: Option<&Path>,
        runtime: Option<&Path>,
    ) -> Result<Self, ChannelError> {
        if let Some(base) = data.filter(|p| p.is_absolute()) {
            self.data_dir = base.join("chasm").join(self.channel.as_str());
        }
        self.data_dir = self.data_dir.components().collect();
        // Some systems mount home directories below a root-owned link
        // such as /home -> /var/home. Resolve that prefix before checking
        // the actual storage tree, including for overlap with runtime.
        if let Some(prefix) = self
            .data_dir
            .ancestors()
            .find(|p| p.parent() == Some(Path::new("/")))
            && fs::symlink_metadata(prefix).is_ok_and(|m| m.is_symlink() && m.uid() == 0)
        {
            self.data_dir = fs::canonicalize(prefix)
                .map_err(|e| ChannelError::UnsafePath(e.to_string()))?
                .join(self.data_dir.strip_prefix(prefix).unwrap());
        }
        let unsafe_path = |err: io::Error| ChannelError::UnsafePath(err.to_string());
        check_tree(&self.data_dir, self.uid).map_err(unsafe_path)?;
        let fallback = self.runtime_dir.parent().unwrap();
        if self.data_dir.starts_with(fallback) {
            return Err(ChannelError::UnsafePath(format!(
                "data overlaps {}",
                fallback.display()
            )));
        }
        if let Some(base) = runtime.filter(|p| p.is_absolute()) {
            let base: PathBuf = base.components().collect();
            if (self.data_dir.starts_with(&base) || base.starts_with(&self.data_dir))
                && (check_private_dir(&base, self.uid).is_ok() || !base.exists())
            {
                return Err(ChannelError::UnsafePath(format!(
                    "data overlaps XDG_RUNTIME_DIR {}",
                    base.display()
                )));
            }
            if self.suitable(&base) {
                self.runtime_dir = base.join("chasm").join(self.channel.as_str());
            }
        }
        if let Some(active) = self.active_runtime() {
            self.runtime_dir = active;
        }
        self.check_runtime_dir().map_err(unsafe_path)?;
        Ok(self)
    }

    fn suitable(&self, base: &Path) -> bool {
        let dir = base.join("chasm").join(self.channel.as_str());
        // Reserve the longest name even when only connecting to chasmd.sock.
        !base.starts_with(format!("/tmp/chasm-{}", self.uid))
            && check_socket_path(&dir.join(temporary_socket(u32::MAX))).is_ok()
            && check_tree(base, self.uid).is_ok()
            && check_private_dir(base, self.uid).is_ok()
    }

    /// The lock survives shutdown, so use its hint only for a published
    /// socket at a location the normal resolver would accept for this channel.
    pub(super) fn active_runtime(&self) -> Option<PathBuf> {
        let (meta, path) = self.lock_hint(&self.data_dir)?;
        let dir = PathBuf::from(String::from_utf8(path).ok()?);
        if dir == self.runtime_dir || !dir.ends_with(self.channel.as_str()) {
            return None;
        }
        if dir
            != Path::new(RUNTIME_ROOT)
                .join(format!("chasm-{}", self.uid))
                .join(self.channel.as_str())
        {
            let base = xdg_base(&dir)?;
            if !self.suitable(base)
                || self.data_dir.starts_with(base)
                || base.starts_with(&self.data_dir)
            {
                return None;
            }
        }
        let mut candidate = self.clone();
        candidate.runtime_dir = dir;
        candidate.check_runtime_dir().ok()?;
        let (_, identity) = self.lock_hint(&candidate.runtime_dir)?;
        if identity != crate::daemon::lock_identity(&meta) {
            return None;
        }
        let is_socket = |path| fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket());
        (is_socket(candidate.runtime_dir.join(SOCKET))
            || fs::read_dir(candidate.runtime_dir.join(SHIM_SOCKET_DIR))
                .is_ok_and(|entries| entries.flatten().any(|e| is_socket(e.path()))))
        .then_some(candidate.runtime_dir)
    }

    pub(super) fn check_connection(&self) -> io::Result<()> {
        if self.runtime_dir.join(SOCKET).exists()
            && let Some((_, identity)) = self.lock_hint(&self.runtime_dir)
            && !identity.is_empty()
            && !self
                .lock_hint(&self.data_dir)
                .is_some_and(|(meta, _)| identity == crate::daemon::lock_identity(&meta))
        {
            return Err(io::Error::other("chasmd serves another data directory"));
        }
        Ok(())
    }

    fn lock_hint(&self, dir: &Path) -> Option<(fs::Metadata, Vec<u8>)> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(LOCK_FILE))
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file()
            || meta.uid() != self.uid
            || meta.mode() & 0o077 != 0
            || meta.len() >= SOCKET_PATH_MAX as u64
        {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(SOCKET_PATH_MAX as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        Some((meta, bytes))
    }

    pub(super) fn check_runtime_base(&self) -> io::Result<()> {
        let base = self
            .runtime_dir
            .ancestors()
            .nth(2)
            .ok_or(io::ErrorKind::InvalidInput)?;
        check_tree(base, self.uid)?;
        if base != Path::new(RUNTIME_ROOT) {
            check_private_dir(base, self.uid)?;
        }
        Ok(())
    }

    /// Validate existing components without creating anything on lookup or cleanup.
    pub fn check_runtime_dir(&self) -> io::Result<()> {
        self.check_runtime_base()?;
        for dir in [
            self.runtime_dir.parent().unwrap(),
            &self.runtime_dir,
            &self.runtime_dir.join(SHIM_SOCKET_DIR),
        ] {
            match check_private_dir(dir, self.uid) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                result => result?,
            }
        }
        Ok(())
    }
}

/// Check from the root down so no other user can replace a checked component.
/// A sticky parent such as /tmp protects existing entries owned by us or root.
fn check_tree(path: &Path, uid: u32) -> io::Result<()> {
    if !path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
        || path.to_str().is_none_or(|s| s.contains(char::is_control))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            path.display().to_string(),
        ));
    }
    let mut prefix = PathBuf::new();
    let mut sticky = false;
    for part in path.components() {
        prefix.push(part);
        let invalid = |why: &str| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} {why}", prefix.display()),
            )
        };
        let meta = match fs::symlink_metadata(&prefix) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !sticky => {
                return Ok(());
            }
            other => other?,
        };
        if meta.is_symlink() {
            return Err(invalid("is a symbolic link"));
        }
        if !meta.is_dir() {
            return Err(invalid("is not a folder"));
        }
        if meta.uid() != uid && meta.uid() != 0 {
            return Err(invalid("belongs to another user"));
        }
        sticky = meta.mode() & 0o022 != 0;
        if sticky && meta.mode() & 0o1000 == 0 {
            return Err(invalid("can be changed by other users"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{fs::symlink, net::UnixListener};

    fn paths(home: &Path, name: &str) -> ChannelPaths {
        ChannelPaths::new(Channel::parse(name).unwrap(), home, current_uid())
    }

    #[test]
    fn pins_move_to_the_channel_beside() {
        let own = Channel::parse("own").unwrap();
        let pins = |data: &str, runtime: &str| {
            own.pins_beside(|key| Some(if key == DATA_ENV { data } else { runtime }.into()))
                .map(|(_, dir)| dir.map(|d| d.into_string().unwrap()))
        };
        let beside = |data: &str, runtime: &str| [Some(data.to_owned()), Some(runtime.to_owned())];
        assert_eq!(
            pins("/h/share/chasm/other", "/run/user/1/chasm/other"),
            beside("/h/share/chasm/own", "/run/user/1/chasm/own")
        );
        assert_eq!(
            pins("/h/share/chasm/other", "/tmp/chasm-1/other"),
            beside("/h/share/chasm/own", "/tmp/chasm-1/own")
        );
        let same = ("/h/share/chasm/own", "/run/user/1/chasm/own");
        assert_eq!(pins(same.0, same.1), beside(same.0, same.1));
        for (data, runtime) in [
            ("/h/share/chasm/other", "/run/user/1/chasm/third"),
            ("/h/elsewhere/other", "/run/user/1/chasm/other"),
            ("chasm/other", "/run/user/1/chasm/other"),
        ] {
            assert_eq!(pins(data, runtime), [None, None], "{data} {runtime}");
        }
        assert!(own.pins_beside(|_| None).iter().all(|(_, d)| d.is_none()));
    }

    #[test]
    fn isolated_channels_with_long_homes_and_short_sockets() {
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let home = tmp.path().join("h".repeat(150));
        let runtime = tmp.path().join("run");
        ensure_private_dir(&runtime, current_uid()).unwrap();
        let resolve = |name| paths(&home, name).with_xdg(None, Some(&runtime)).unwrap();
        for name in ["one", "two"] {
            let p = resolve(name);
            assert_eq!(p.data_dir, home.join(".local/share/chasm").join(name));
            assert_eq!(p.runtime_dir, runtime.join("chasm").join(name));
            assert!(!p.runtime_dir.exists());
            p.ensure_shim_socket_dir().unwrap();
            for path in [
                p.shim_socket_path("s", "1").unwrap(),
                p.socket_path("chasmd.sock").unwrap(),
            ] {
                UnixListener::bind(path).unwrap();
            }
        }
        assert!(!home.exists());
    }

    #[test]
    fn longest_socket_sets_the_cutoff_in_bytes() {
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let p = paths(tmp.path(), &"a".repeat(MAX_CHANNEL_LEN));
        let name = temporary_socket(u32::MAX);
        let len = tmp
            .path()
            .join("é/chasm")
            .join(p.channel.as_str())
            .join(&name)
            .as_os_str()
            .len();
        for extra in [0, 1] {
            let base = tmp.path().join(format!(
                "é{}",
                "x".repeat(SOCKET_PATH_MAX - 1 - len + extra)
            ));
            ensure_private_dir(&base, current_uid()).unwrap();
            let resolved = p.clone().with_xdg(None, Some(&base)).unwrap();
            if extra == 0 {
                resolved.ensure_runtime_dir().unwrap();
                let socket = resolved.socket_path(&name).unwrap();
                assert_eq!(socket.as_os_str().len(), SOCKET_PATH_MAX - 1);
                UnixListener::bind(socket).unwrap();
            } else {
                assert_eq!(resolved, p);
            }
        }
    }

    #[test]
    fn unsuitable_runtime_roots_fall_back_without_repairs() {
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let p = paths(tmp.path(), "test-xdg");
        let base = tmp.path().join("base");
        let link = tmp.path().join("link");
        ensure_private_dir(&base, current_uid()).unwrap();
        symlink(&base, &link).unwrap();
        let loose = tmp.path().join("loose");
        fs::create_dir(&loose).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).unwrap();
        let file = tmp.path().join("file");
        fs::write(&file, "").unwrap();
        let missing = tmp.path().join("missing");
        for dir in [
            Path::new(""),
            Path::new("relative"),
            &missing,
            &file,
            &link,
            &loose,
            &link.join("nested"),
            &base.join("../base"),
            p.runtime_dir.parent().unwrap(),
        ] {
            assert_eq!(
                p.clone()
                    .with_xdg(Some(Path::new("relative")), Some(dir))
                    .unwrap(),
                p
            );
        }
        assert!(!missing.exists());
        assert!(!loose.join("chasm").exists());
        assert!(p.clone().with_xdg(Some(&link), None).is_err());
        assert!(p.clone().with_xdg(Some(&base), Some(&base)).is_err());
        assert!(
            p.clone()
                .with_xdg(Some(&missing.join("data")), Some(&missing))
                .is_err()
        );
        assert_eq!(
            p.clone()
                .with_xdg(None, Some(&base.join(".")))
                .unwrap()
                .runtime_dir,
            base.join("chasm/test-xdg")
        );
        symlink(tmp.path(), base.join("chasm")).unwrap();
        assert!(p.with_xdg(None, Some(&base)).is_err());
    }

    #[test]
    fn discovery_requires_a_private_socket_tree_for_the_same_channel() {
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let p = paths(tmp.path(), "test-discovery");
        let base = tmp.path().join("run");
        ensure_private_dir(&base, current_uid()).unwrap();
        crate::daemon::ensure_data_dir(&p.data_dir).unwrap();
        let lock = crate::daemon::DaemonLock::try_acquire(&p.data_dir)
            .unwrap()
            .unwrap();
        let resolve = || p.clone().with_xdg(None, None).unwrap();
        for name in ["other", p.channel.as_str()] {
            let other = paths(tmp.path(), name).with_xdg(None, Some(&base)).unwrap();
            other.ensure_runtime_dir().unwrap();
            let runtime = crate::daemon::DaemonLock::try_acquire(&other.runtime_dir)
                .unwrap()
                .unwrap();
            lock.record_runtime(&runtime, &other.runtime_dir).unwrap();
            assert_eq!(resolve(), p);
            let _listener = UnixListener::bind(other.socket_path(SOCKET).unwrap()).unwrap();
            if name == p.channel.as_str() {
                assert_eq!(resolve(), other);
                let another = crate::daemon::DaemonLock::try_acquire(tmp.path())
                    .unwrap()
                    .unwrap();
                another
                    .record_runtime(&runtime, &other.runtime_dir)
                    .unwrap();
                assert_eq!(resolve(), p);
                assert!(other.connection_paths().is_err());
                lock.record_runtime(&runtime, &other.runtime_dir).unwrap();
            }
            fs::set_permissions(&other.runtime_dir, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(resolve(), p);
        }
    }
}
