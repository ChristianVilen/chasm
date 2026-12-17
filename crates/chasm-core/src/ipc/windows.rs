//! Local byte pipes. Each operation has its own event so reads and writes
//! can block independently while another clone shuts down the connection.
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{IO::*, Pipes::*, Threading::*},
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
unsafe fn own(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: caller transfers a freshly opened handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut s = null_mut();
    // SAFETY: token and owner queries supply valid SIDs. The returned SID
    // string is NUL terminated ASCII allocated by LocalAlloc.
    unsafe {
        check(ConvertSidToStringSidW(sid, &mut s))?;
        let mut len = 0;
        while *s.add(len) != 0 {
            len += 1
        }
        let value = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
        LocalFree(s.cast());
        Ok(value)
    }
}

#[derive(Debug)]
struct Endpoint {
    name: Vec<u16>,
    sid: String,
}

impl Endpoint {
    fn new(path: &Path) -> io::Result<Self> {
        let mut token = null_mut();
        // TOKEN_USER followed by a variable length SID, aligned for pointers.
        let mut buf = [0usize; 128];
        let mut size = 0;
        let sid = unsafe {
            check(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            let token = own(token)?;
            check(GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buf.as_mut_ptr().cast(),
                std::mem::size_of_val(&buf) as u32,
                &mut size,
            ))?;
            sid_string((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)?
        };
        // The logical path includes the channel and, for shims, the stable
        // session/run hash. No filesystem object needs unlinking or inode checks.
        let bytes = path.as_os_str().as_encoded_bytes();
        let mut logical = bytes
            .strip_prefix(br"\\?\")
            .unwrap_or(bytes)
            .to_ascii_lowercase();
        for byte in &mut logical {
            if *byte == b'/' {
                *byte = b'\\';
            }
        }
        use std::fmt::Write as _;

        let mut name = format!(r"\\.\pipe\chasm-{sid}-");
        for byte in Sha256::digest(logical) {
            let _ = write!(&mut name, "{byte:02x}");
        }
        Ok(Self {
            name: wide(&name),
            sid,
        })
    }
    fn instance(&self, first: bool) -> io::Result<OwnedHandle> {
        let sddl = wide(&format!("O:{0}D:P(A;;GA;;;{0})", self.sid));
        let mut sd = null_mut();
        let flags = if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
        // SAFETY: the descriptor belongs to this call and is copied by the kernel.
        unsafe {
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ))?;
            let attrs = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let pipe = own(CreateNamedPipeW(
                self.name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | flags,
                PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &attrs,
            ));
            LocalFree(sd);
            pipe
        }
    }
    fn connect(&self) -> io::Result<OwnedHandle> {
        let start = Instant::now();
        loop {
            // Limit impersonation even before checking for a squatted name.
            let result = unsafe {
                own(CreateFileW(
                    self.name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                ))
            };
            match result {
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && start.elapsed() < Duration::from_secs(2) =>
                unsafe {
                    WaitNamedPipeW(self.name.as_ptr(), 100);
                },
                other => {
                    let pipe = other?;
                    let mut owner = null_mut();
                    let mut sd = null_mut();
                    // SAFETY: owner points inside sd until LocalFree.
                    let sid = unsafe {
                        let err = GetSecurityInfo(
                            pipe.as_raw_handle(),
                            SE_KERNEL_OBJECT,
                            OWNER_SECURITY_INFORMATION,
                            &mut owner,
                            null_mut(),
                            null_mut(),
                            null_mut(),
                            &mut sd,
                        );
                        if err != 0 {
                            return Err(io::Error::from_raw_os_error(err as i32));
                        }
                        let sid = sid_string(owner);
                        LocalFree(sd);
                        sid?
                    };
                    if sid != self.sid {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    return Ok(pipe);
                }
            }
        }
    }
}

#[derive(Debug)]
struct Listener {
    endpoint: Endpoint,
    accepting: Mutex<()>,
    slot: Mutex<Option<Arc<OwnedHandle>>>,
}

#[derive(Debug)]
pub struct IpcListener(Arc<Listener>);
impl IpcListener {
    pub fn bind(path: impl AsRef<Path>) -> io::Result<Self> {
        let endpoint = Endpoint::new(path.as_ref())?;
        let first = endpoint.instance(true)?;
        Ok(Self(Arc::new(Listener {
            endpoint,
            accepting: Mutex::new(()),
            slot: Mutex::new(Some(Arc::new(first))),
        })))
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }

    pub fn incoming(&self) -> impl Iterator<Item = io::Result<IpcStream>> {
        std::iter::from_fn(|| {
            let result = self.accept().map(|p| p.0);
            if result.is_err() && self.0.slot.lock().unwrap().is_none() {
                None
            } else {
                Some(result)
            }
        })
    }

    /// Stop accepting across all clones and release the pending instance
    /// before the daemon gives up its channel lock.
    pub fn close(&self) {
        if let Some(pipe) = self.0.slot.lock().unwrap().take() {
            unsafe {
                CancelIoEx(pipe.as_raw_handle(), null());
            }
        }
        // Wait for the worker to drain cancellation and drop its handle.
        drop(self.0.accepting.lock().unwrap());
    }

    pub fn accept(&self) -> io::Result<(IpcStream, ())> {
        let _accepting = self.0.accepting.lock().unwrap();
        let slot = self.0.slot.lock().unwrap();
        let pipe = slot.clone().ok_or(io::ErrorKind::NotConnected)?;
        let event = event()?;
        let mut op = OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..Default::default()
        };
        let h = pipe.as_raw_handle();
        // SAFETY: pipe, event and op remain live until completion.
        if unsafe { ConnectNamedPipe(h, &raw mut op) } == 0 {
            let e = io::Error::last_os_error();
            match e.raw_os_error().unwrap_or_default() as u32 {
                ERROR_PIPE_CONNECTED => drop(slot),
                ERROR_IO_PENDING => {
                    drop(slot);
                    if let Err(e) = finish(h, &raw mut op, None) {
                        unsafe {
                            DisconnectNamedPipe(h);
                        }
                        return Err(e);
                    }
                }
                ERROR_NO_DATA => {
                    unsafe {
                        DisconnectNamedPipe(h);
                    }
                    return Err(e);
                }
                _ => return Err(e),
            }
        } else {
            drop(slot);
        }
        let mut slot = self.0.slot.lock().unwrap();
        if slot.is_none() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        // Keep the accepted instance alive until its replacement exists.
        let next = self.0.endpoint.instance(false).inspect_err(|_| unsafe {
            DisconnectNamedPipe(h);
        })?;
        *slot = Some(Arc::new(next));
        Ok((IpcStream::new(Arc::into_inner(pipe).unwrap()), ()))
    }
}

fn event() -> io::Result<OwnedHandle> {
    unsafe { own(CreateEventW(null(), 1, 0, null())) }
}
fn finish(h: HANDLE, op: *mut OVERLAPPED, timeout: Option<Duration>) -> io::Result<usize> {
    let ms = timeout.map_or(INFINITE, |d| {
        d.as_millis().clamp(1, (INFINITE - 1) as u128) as u32
    });
    let mut n = 0;
    // Drain cancellation before releasing either the OVERLAPPED or its buffer.
    unsafe {
        if GetOverlappedResultEx(h, op, &mut n, ms, 0) == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(WAIT_TIMEOUT as i32) {
                return Err(e);
            }
            CancelIoEx(h, op);
            if GetOverlappedResult(h, op, &mut n, 1) == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_OPERATION_ABORTED as i32) {
                    return Err(err);
                }
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }
    Ok(n as usize)
}

#[derive(Debug)]
struct State {
    pipe: Option<Arc<OwnedHandle>>,
    read: Option<Duration>,
    write: Option<Duration>,
}

#[derive(Debug)]
pub struct IpcStream(Arc<Mutex<State>>);
impl IpcStream {
    fn new(pipe: OwnedHandle) -> Self {
        Self(Arc::new(Mutex::new(State {
            pipe: Some(Arc::new(pipe)),
            read: None,
            write: None,
        })))
    }

    pub fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self::new(Endpoint::new(path.as_ref())?.connect()?))
    }

    pub fn pair() -> io::Result<(Self, Self)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "pair-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let listener = IpcListener::bind(&name)?;
        let client = Self::connect(&name)?;
        Ok((listener.accept()?.0, client))
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        if how != Shutdown::Both {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let mut state = self.0.lock().unwrap();
        if let Some(pipe) = state.pipe.take() {
            unsafe {
                CancelIoEx(pipe.as_raw_handle(), null());
            }
        }
        Ok(())
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        if t == Some(Duration::ZERO) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.0.lock().unwrap().read = t;
        Ok(())
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        if t == Some(Duration::ZERO) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.0.lock().unwrap().write = t;
        Ok(())
    }
    fn transfer(
        &self,
        read: bool,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        let event = event()?;
        let mut op = OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..Default::default()
        };
        // Serialize submission with shutdown, never the wait with another operation.
        let state = self.0.lock().unwrap();
        let pipe = state.pipe.clone().ok_or(io::ErrorKind::BrokenPipe)?;
        let timeout = if read { state.read } else { state.write };
        let h = pipe.as_raw_handle();
        if start(h, &mut op) == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(e);
            }
        }
        drop(state);
        finish(h, &raw mut op, timeout)
    }
}

impl Read for &IpcStream {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        match self.transfer(true, |h, op| unsafe {
            ReadFile(
                h,
                b.as_mut_ptr(),
                b.len().min(u32::MAX as usize) as u32,
                null_mut(),
                op,
            )
        }) {
            Err(e)
                if e.kind() == io::ErrorKind::BrokenPipe
                    || e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) =>
            {
                Ok(0)
            }
            r => r,
        }
    }
}

impl Write for &IpcStream {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        self.transfer(false, |h, op| unsafe {
            WriteFile(
                h,
                b.as_ptr(),
                b.len().min(u32::MAX as usize) as u32,
                null_mut(),
                op,
            )
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for IpcStream {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        (&*self).read(b)
    }
}

impl Write for IpcStream {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        (&*self).write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn equivalent_paths() -> io::Result<()> {
        let path = format!("C:/Demo/{}", std::process::id());
        let listener = IpcListener::bind(&path)?;
        let _client = IpcStream::connect(path.to_lowercase().replace('/', r"\"))?;
        listener.accept()?;
        Ok(())
    }

    #[test]
    fn zero_timeout() -> io::Result<()> {
        let (a, _b) = IpcStream::pair()?;
        assert!(a.set_read_timeout(Some(Duration::ZERO)).is_err());
        assert!(a.set_write_timeout(Some(Duration::ZERO)).is_err());
        Ok(())
    }

    #[test]
    fn shutdown_preserves_reply() -> io::Result<()> {
        let (mut server, mut client) = IpcStream::pair()?;
        server.write_all(b"ok")?;
        server.shutdown(Shutdown::Both)?;
        let mut reply = Vec::new();
        client.read_to_end(&mut reply)?;
        assert_eq!(reply, b"ok");
        Ok(())
    }

    #[test]
    fn release_idle_listener() -> io::Result<()> {
        let name = format!("idle-{}", std::process::id());
        let listener = IpcListener::bind(&name)?;
        let worker = listener.try_clone()?;
        let thread = std::thread::spawn(move || worker.incoming().next().is_none());
        std::thread::sleep(Duration::from_millis(30));
        listener.close();
        let _new = IpcListener::bind(&name)?;
        assert!(thread.join().unwrap());
        Ok(())
    }

    #[test]
    fn rebind_with_old_client() -> io::Result<()> {
        let name = format!("restart-{}", std::process::id());
        let listener = IpcListener::bind(&name)?;
        let _client = IpcStream::connect(&name)?;
        drop(listener.accept()?);
        drop(listener);
        let _new = IpcListener::bind(&name)?;
        Ok(())
    }

    #[test]
    fn shim_reconnect_and_singleton() -> io::Result<()> {
        use crate::channel::{Channel, ChannelPaths};
        let paths = ChannelPaths::new(Channel::parse("demo-ipc").unwrap(), Path::new("test"), 0);
        let path = || {
            paths
                .shim_socket_path("session", &std::process::id().to_string())
                .unwrap()
        };
        let listener = IpcListener::bind(path())?;
        assert!(IpcListener::bind(path()).is_err());
        let mut a = IpcStream::connect(path())?;
        let mut first = listener.accept()?.0;
        let mut b = IpcStream::connect(path())?;
        let mut second = listener.try_clone()?.accept()?.0;
        a.write_all(b"a")?;
        b.write_all(b"b")?;
        for (peer, client, expected) in [(&mut first, &mut a, b'a'), (&mut second, &mut b, b'b')] {
            let mut buf = [0];
            peer.read_exact(&mut buf)?;
            peer.write_all(&buf)?;
            client.read_exact(&mut buf)?;
            assert_eq!(buf, [expected]);
        }
        Ok(())
    }

    #[test]
    fn shutdown_wakes_reader() -> io::Result<()> {
        for server in [true, false] {
            let (a, b) = IpcStream::pair()?;
            let stream = if server { &a } else { &b };
            let mut reader = stream.try_clone()?;
            reader.set_read_timeout(Some(Duration::from_secs(5)))?;
            let start = Instant::now();
            let thread = std::thread::spawn(move || reader.read(&mut [0]));
            std::thread::sleep(Duration::from_millis(30));
            stream.shutdown(Shutdown::Both)?;
            assert_eq!(thread.join().unwrap()?, 0);
            assert!(start.elapsed() < Duration::from_secs(2));
        }
        Ok(())
    }

    #[test]
    fn timeout_then_read() -> io::Result<()> {
        let (mut a, mut b) = IpcStream::pair()?;
        a.set_read_timeout(Some(Duration::from_millis(20)))?;
        assert_eq!(
            a.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        b.write_all(b"x")?;
        a.read_exact(&mut [0])
    }
}
