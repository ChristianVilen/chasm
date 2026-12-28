use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use chasm_client::read_file::{Facts, Listing};
use chasm_client::send_file::Transfer;
use chasm_client::ssh::SshError;
use chasm_client::tunnel::{ForwardError, Forwarded};

use crate::remote_ports::Forwards;

/// Forwards without a server: each port to the one `offset` above it,
/// or as `fails` says.
#[derive(Default)]
pub struct FakeForwards {
    pub offset: u16,
    pub fails: Mutex<Option<ForwardError>>,
    pub forwarded: Mutex<Vec<Forwarded>>,
    /// Ports that nothing on the server listens on.
    pub silent: Mutex<Vec<u16>>,
    /// Ports that something else has on this machine.
    pub taken: Mutex<Vec<u16>>,
    pub connections: std::sync::atomic::AtomicU64,
    pub attached: Mutex<Vec<Vec<u8>>>,
    pub pictures: Mutex<Vec<Vec<u8>>>,
    /// The files sent, by name.
    pub files: Mutex<Vec<String>>,
    /// The files the server has to read: what is in them and when they
    /// were last written.
    pub served: Mutex<std::collections::BTreeMap<String, (Vec<u8>, i64)>>,
    /// How many of the hub's fetches [`Self::tell`] went through.
    pub told: Mutex<usize>,
    /// The server doesn't say what is at a path.
    pub away: Mutex<bool>,
    /// The files read, by path.
    pub read: Mutex<Vec<String>>,
    /// The server's chasm takes no pictures of pages.
    pub outdated: std::sync::atomic::AtomicBool,
    /// Why the server takes no attachment or file, if it doesn't.
    pub refuses: Mutex<Option<fn() -> SshError>>,
    /// Calls other than of `open`, `list` and `stop`.
    pub calls: Mutex<Vec<&'static str>>,
}

impl FakeForwards {
    fn call(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }

    /// Answers, as chasmd there, what `hub` asked about files, until it
    /// asks no more.
    pub fn tell(&self, hub: &gpui::Entity<crate::sync::SyncHub>, cx: &mut gpui::VisualTestContext) {
        use chasm_protocol::FetchReq;
        cx.run_until_parked_with_frame();
        loop {
            let mut told = self.told.lock().unwrap();
            let next = hub.read_with(cx, |hub, _| hub.asked().get(*told).cloned());
            let Some((req, what)) = next else {
                return;
            };
            *told += 1;
            drop(told);
            if let FetchReq::FileFacts { paths } = what {
                let body = match *self.away.lock().unwrap() {
                    true => Err(chasm_protocol::FetchError::Superseded {}),
                    false => Ok(self.facts(&paths)),
                };
                hub.update(cx, |hub, cx| hub.answer(req, body, cx));
                cx.run_until_parked_with_frame();
            }
        }
    }

    pub fn serve(&self, path: &str, bytes: &[u8], modified_ms: i64) {
        let file = (bytes.to_vec(), modified_ms);
        self.served.lock().unwrap().insert(path.to_owned(), file);
    }

    /// What chasmd there says is at each of `paths`.
    pub fn facts(&self, paths: &[String]) -> chasm_protocol::FetchBody {
        let served = self.served.lock().unwrap();
        let fact = |path: &String| match served.get(path) {
            Some((bytes, modified_ms)) => chasm_protocol::FileFact::File {
                bytes: bytes.len() as u64,
                modified_ms: *modified_ms,
            },
            None => chasm_protocol::FileFact::Missing {},
        };
        chasm_protocol::FetchBody::FileFacts {
            facts: paths.iter().map(fact).collect(),
        }
    }
}

impl Forwards for FakeForwards {
    fn open(&self, port: u16) -> Result<Forwarded, ForwardError> {
        if let Some(e) = &*self.fails.lock().unwrap() {
            return Err(e.clone());
        }
        if self.silent.lock().unwrap().contains(&port) {
            return Err(ForwardError::NothingListens);
        }
        let f = Forwarded {
            remote: port,
            local: port + self.offset,
        };
        let mut forwarded = self.forwarded.lock().unwrap();
        if !forwarded.contains(&f) {
            forwarded.push(f);
        }
        Ok(f)
    }
    fn free(&self, port: u16) -> bool {
        !self.taken.lock().unwrap().contains(&port)
    }
    fn list(&self) -> Vec<Forwarded> {
        self.forwarded.lock().unwrap().clone()
    }
    fn stop(&self, port: u16) -> bool {
        let mut forwarded = self.forwarded.lock().unwrap();
        let before = forwarded.len();
        forwarded.retain(|f| f.remote != port);
        forwarded.len() != before
    }
    fn connections(&self) -> u64 {
        self.connections.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn put_attachment(&self, bytes: &[u8]) -> Result<(), SshError> {
        if let Some(why) = *self.refuses.lock().unwrap() {
            return Err(why());
        }
        self.attached.lock().unwrap().push(bytes.to_owned());
        Ok(())
    }
    fn send_file(&self, _: &Path, name: &str, transfer: &Transfer) -> Result<String, SshError> {
        if transfer.is_canceled() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        if let Some(why) = *self.refuses.lock().unwrap() {
            return Err(why());
        }
        let mut files = self.files.lock().unwrap();
        files.push(name.to_owned());
        Ok(format!("/srv/pastes/{}/{name}", files.len()))
    }
    fn put_picture(&self, bytes: &[u8]) -> Result<(), SshError> {
        if self.outdated.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(SshError::Outdated);
        }
        self.pictures.lock().unwrap().push(bytes.to_owned());
        Ok(())
    }
    fn read_file(
        &self,
        path: &str,
        max: u64,
        cut: bool,
        into: &mut dyn Write,
        _: &AtomicBool,
    ) -> Result<Facts, SshError> {
        self.read.lock().unwrap().push(path.to_owned());
        if let Some(why) = *self.refuses.lock().unwrap() {
            return Err(why());
        }
        let served = self.served.lock().unwrap();
        let (bytes, modified_ms) =
            (served.get(path)).ok_or_else(|| std::io::Error::other("it doesn't exist"))?;
        let size = bytes.len() as u64;
        if size > max && !cut {
            return Err(std::io::Error::other("it is too large").into());
        }
        into.write_all(&bytes[..size.min(max) as usize])?;
        Ok(Facts {
            size,
            modified_ms: *modified_ms,
        })
    }
    /// It serves `<rev>:<root>/<path>`.
    fn read_revision(
        &self,
        (root, rev, path): (&str, &str, &str),
        max: u64,
        into: &mut dyn Write,
        stop: &AtomicBool,
    ) -> Result<Facts, SshError> {
        self.read_file(&format!("{rev}:{root}/{path}"), max, false, into, stop)
    }
    fn list_files(
        &self,
        root: &str,
        seen: Option<&str>,
        _: &AtomicBool,
    ) -> Result<Option<Listing>, SshError> {
        if let Some(why) = *self.refuses.lock().unwrap() {
            return Err(why());
        }
        let files: Vec<String> = (self.served.lock().unwrap().keys())
            .filter_map(|path| path.strip_prefix(root)?.strip_prefix('/'))
            .map(str::to_owned)
            .collect();
        let digest = files.join(" ");
        Ok((seen != Some(&digest)).then_some(Listing {
            files,
            changed: Vec::new(),
            digest,
        }))
    }
    fn suspend(&self) {
        self.call("suspend");
    }
    fn resume(&self) {
        self.call("resume");
    }
    fn retry(&self) {
        self.call("retry");
    }
    fn probe(&self) {
        self.call("probe");
    }
    fn end(&self) {
        self.call("end");
    }
}
