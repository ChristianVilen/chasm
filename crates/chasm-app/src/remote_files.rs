//! Files that go from this machine to a server, so that a prompt sent there
//! can name them: images and pasted texts to its attachment store, without
//! which chasmd refuses the prompt, and videos and other files to where its
//! agents read them by path.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chasm_client::bridge::MAX_ATTACHMENT_BYTES;
use chasm_client::send_file::Transfer;
use chasm_client::ssh::SshError;
use chasm_core::channel::ChannelPaths;
use chasm_model::Attachment;
use gpui::{App, AppContext as _, AsyncApp, Task};

use crate::hosts::{HostId, HostRegistry, HostStatus};
use crate::remote_ports::Forwards;

/// How long a file is on its way before it says how far it is.
const PERCENT_AFTER: Duration = Duration::from_secs(1);
/// How often what shows how far files are is told to look.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// A file of this machine on its way to a server. Clones are the same
/// upload.
#[derive(Clone, Debug)]
pub struct Upload {
    /// It as this machine has it.
    pub file: Attachment,
    transfer: Arc<Transfer>,
    /// When it set off, once it did.
    since: Arc<OnceLock<Instant>>,
}

impl PartialEq for Upload {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.transfer, &other.transfer)
    }
}

impl Upload {
    pub fn new(file: Attachment) -> Self {
        Self {
            file,
            transfer: Arc::default(),
            since: Arc::default(),
        }
    }

    /// Ends it, as nobody wants the file any more.
    pub fn cancel(&self) {
        self.transfer.cancel();
    }

    pub fn is_canceled(&self) -> bool {
        self.transfer.is_canceled()
    }

    /// It as the composer shows it.
    pub fn shown(&self) -> Arriving {
        let bytes = match &self.file {
            Attachment::Video { bytes, .. } | Attachment::File { bytes, .. } => *bytes,
            Attachment::Image { .. } | Attachment::Text { .. } => 0,
        };
        let long = (self.since.get()).is_some_and(|since| since.elapsed() >= PERCENT_AFTER);
        Arriving {
            file: self.file.clone(),
            percent: (long && bytes > 0)
                .then(|| (self.transfer.arrived().min(bytes) as f64 / bytes as f64 * 100.) as u8),
        }
    }
}

/// A file on its way to a server, as the composer shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Arriving {
    pub file: Attachment,
    /// How much of it is there, for one that takes long.
    pub percent: Option<u8>,
}

/// `file`, of this machine, as an attachment of its copy on a server at
/// `there`.
fn copied(file: &Attachment, there: String) -> Attachment {
    let mut file = file.clone();
    if let Attachment::Video { path, origin, .. } | Attachment::File { path, origin, .. } =
        &mut file
    {
        *origin = Some(std::mem::replace(path, there));
    }
    file
}

/// What the files on their way to `server` take turns by.
fn turn(server: &str) -> Arc<Mutex<()>> {
    static TURNS: Mutex<BTreeMap<String, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    turns.entry(server.to_owned()).or_default().clone()
}

/// Runs `work`, which may block for as long as a large file takes, on a
/// thread of its own: the executor's are few, and others need them.
pub fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    cx: &App,
) -> Task<Option<T>> {
    // The tests' executor waits only for what it runs itself.
    if cfg!(test) {
        return cx.background_spawn(async move { Some(work()) });
    }
    let (done, result) = async_channel::bounded(1);
    let started = std::thread::Builder::new()
        .name("chasm-upload".into())
        .spawn(move || {
            let _ = done.try_send(work());
        });
    if let Err(e) = started {
        eprintln!("chasm-app: cannot start an upload: {e}");
    }
    cx.background_spawn(async move { result.recv().await.ok() })
}

/// What `uploading` gives, calling `look` meanwhile whenever how far files
/// are may have changed.
pub async fn with_progress<T: Unpin + 'static>(
    mut uploading: Task<T>,
    cx: &mut AsyncApp,
    mut look: impl FnMut(&mut AsyncApp),
) -> T {
    loop {
        let timer = cx.background_executor().timer(PROGRESS_EVERY);
        let next = futures_lite::future::or(async { Some((&mut uploading).await) }, async {
            timer.await;
            None
        });
        match next.await {
            Some(done) => return done,
            None => look(cx),
        }
    }
}

/// Where a server takes the files that a prompt to it names.
#[derive(Clone)]
pub struct ServerStore {
    server: String,
    /// `None` while the user has the server disconnected.
    forwards: Option<Arc<dyn Forwards>>,
}

impl ServerStore {
    /// That of `host`; `None` for this machine.
    pub fn of(host: &HostId, cx: &App) -> Option<Self> {
        if host.is_local() {
            return None;
        }
        let entry = HostRegistry::try_global(cx).and_then(|r| {
            let entry = r.read(cx).entry(host)?;
            let away = matches!(entry.status(cx), HostStatus::ExplicitlyDisconnected);
            Some(Self {
                server: entry.display_name().to_owned(),
                forwards: entry.forwards().filter(|_| !away),
            })
        });
        Some(entry.unwrap_or_else(|| Self {
            server: "the server".into(),
            forwards: None,
        }))
    }

    /// Puts the file of `upload` where the server's agents get it, and
    /// returns the attachment that names it there, or the reason it didn't
    /// get there, in which `what` names it. Blocks until then.
    pub fn put(
        &self,
        paths: &ChannelPaths,
        upload: &Upload,
        what: &str,
    ) -> Result<Attachment, String> {
        let (server, file) = (&self.server, &upload.file);
        let forwards = self.forwards()?;
        let sent = match (file.path(), file.blob()) {
            (Some(path), _) => {
                // One at a time: each has a connection of its own, which
                // together would crowd out the chat's.
                let turn = turn(server);
                let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
                let _ = upload.since.set(Instant::now());
                forwards
                    .send_file(Path::new(path), &file.label(), &upload.transfer)
                    .map(|there| copied(file, there))
            }
            (None, Some(blob)) => {
                let bytes = std::fs::read(chasm_core::attachments::path(paths, blob.as_str()))
                    .map_err(|e| format!("cannot read {what}: {e}"))?;
                if bytes.len() > MAX_ATTACHMENT_BYTES {
                    let most = MAX_ATTACHMENT_BYTES >> 20;
                    return Err(format!("{what} is over {most} MB, the most {server} takes"));
                }
                forwards.put_attachment(&bytes).map(|()| file.clone())
            }
            (None, None) => return Err(format!("{what} can't go to {server}")),
        };
        sent.map_err(|e| match e {
            SshError::Outdated => format!(
                "Chasm on {server} is too old to take {what}. Update it there and try again."
            ),
            e => format!("{what} didn't reach {server}: {}", self.reason(&e)),
        })
    }

    /// Puts the picture `bytes`, which an agent on the server asked for,
    /// where its `chasm browser` takes it. Returns its name there, or what
    /// to tell the agent.
    pub fn put_picture(&self, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err("The screenshot is too large to send to this server.".into());
        }
        (self.forwards()?.put_picture(bytes)).map_err(|e| match e {
            SshError::Outdated => "Chasm on this server is too old to take a screenshot. Ask the \
                                   user to update it there, or read the page with `chasm browser \
                                   snapshot`."
                .to_owned(),
            e => format!("The screenshot didn't reach this server: {e}."),
        })?;
        Ok(chasm_core::attachments::id_of(bytes))
    }

    fn forwards(&self) -> Result<&Arc<dyn Forwards>, String> {
        (self.forwards.as_ref()).ok_or_else(|| format!("{} is disconnected", self.server))
    }

    /// `error` in a few words; the log has all of it.
    fn reason(&self, error: &SshError) -> String {
        eprintln!("chasm-app: file to {}: {error}", self.server);
        match error {
            SshError::Io(e) if e.kind() == io::ErrorKind::TimedOut => {
                "the connection stalled".into()
            }
            // What the server itself answered.
            SshError::Io(e) if e.kind() == io::ErrorKind::Other => e.to_string(),
            SshError::Io(_) => "the server can't be reached".into(),
            e => e.to_string(),
        }
    }
}
