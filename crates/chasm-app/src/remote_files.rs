//! Files that go from this machine to a server, so that a prompt sent there
//! can name them: images and pasted texts to its attachment store, without
//! which chasmd refuses the prompt, and videos and other files to where its
//! agents read them by path.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use chasm_client::bridge::MAX_ATTACHMENT_BYTES;
use chasm_client::send_file::Transfer;
use chasm_client::ssh::SshError;
use chasm_core::channel::ChannelPaths;
use chasm_model::Attachment;
use chasm_terminal_view::Sending;
use gpui::{App, AppContext as _, AsyncApp, Task};

use crate::chat::attachments::{self, video::import_file};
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

/// Files of this machine on their way to a server, whose paths there a
/// terminal types.
#[derive(Default)]
struct Batch {
    canceled: AtomicBool,
    /// Those on their way so far; the last is the one under way.
    uploads: Mutex<Vec<Upload>>,
}

impl Batch {
    fn uploads(&self) -> MutexGuard<'_, Vec<Upload>> {
        self.uploads.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends the files at `files` one by one. Blocks until all are there or
    /// one isn't.
    fn send(
        &self,
        files: &[PathBuf],
        store: &ServerStore,
        paths: &ChannelPaths,
    ) -> Result<Vec<PathBuf>, String> {
        let canceled = || "The files were canceled".to_owned();
        if self.canceled.load(Ordering::Acquire) {
            return Err(canceled());
        }
        // What can't be sent says so before the others take their time.
        let files = (files.iter().map(|f| import_file(f))).collect::<Result<Vec<_>, _>>()?;
        let sent = files.into_iter().map(|file| {
            let upload = Upload::new(file);
            {
                let mut uploads = self.uploads();
                if self.canceled.load(Ordering::Acquire) {
                    return Err(canceled());
                }
                uploads.push(upload.clone());
            }
            let there = store.put(paths, &upload, &upload.file.label())?;
            Ok(PathBuf::from(there.path().unwrap_or_default()))
        });
        sent.collect()
    }

    fn cancel(&self) {
        let uploads = self.uploads();
        self.canceled.store(true, Ordering::Release);
        uploads.iter().for_each(Upload::cancel);
    }

    fn shown(&self) -> String {
        match self.uploads().last().map(Upload::shown) {
            Some(Arriving { file, percent }) => {
                let percent = percent.map(|p| format!(" {p}%")).unwrap_or_default();
                format!("Sending {}…{percent}", file.label())
            }
            None => "Sending…".into(),
        }
    }
}

/// Sends `files` to `host`, for a terminal there.
pub fn send_to_terminal(
    host: &HostId,
    paths: ChannelPaths,
    files: Vec<PathBuf>,
    cx: &App,
) -> Sending {
    let batch = Arc::new(Batch::default());
    let sent = ServerStore::of(host, cx).map(|store| {
        let batch = batch.clone();
        run_blocking(move || batch.send(&files, &store, &paths), cx)
    });
    let done = cx.background_spawn(async move {
        let sent = match sent {
            Some(sent) => sent.await,
            None => None,
        };
        sent.unwrap_or_else(|| Err("The files couldn't be sent".into()))
    });
    let shown = batch.clone();
    Sending {
        done,
        shown: Box::new(move || shown.shown()),
        cancel: Box::new(move || batch.cancel()),
    }
}

/// What the files on their way to `server` take turns by.
fn turn(server: &str) -> Arc<Mutex<()>> {
    static TURNS: Mutex<BTreeMap<String, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    turns.entry(server.to_owned()).or_default().clone()
}

/// Puts the files of `uploads` where the agents of `host` get them, off the
/// main thread, if it is a server and they aren't there yet. Gives each as
/// it is attached, or the reason it didn't get there.
pub fn upload_to(
    host: &HostId,
    uploads: Vec<Upload>,
    cx: &App,
) -> Task<Vec<Result<Attachment, String>>> {
    let (Some(store), Some(paths)) = (ServerStore::of(host, cx), attachments::paths(cx)) else {
        return Task::ready(uploads.into_iter().map(|u| Ok(u.file)).collect());
    };
    let put = move |upload: &Upload| match upload.file.origin() {
        Some(_) => Ok(upload.file.clone()),
        None => {
            let what = match &upload.file {
                Attachment::Image { .. } => "the image".to_owned(),
                Attachment::Text { .. } => "the pasted text".to_owned(),
                file => file.label(),
            };
            store.put(&paths, upload, &what)
        }
    };
    let n = uploads.len();
    let sending = run_blocking(move || uploads.iter().map(put).collect(), cx);
    cx.background_spawn(async move {
        let stopped = || Err("the upload stopped".to_owned());
        (sending.await).unwrap_or_else(|| std::iter::repeat_with(stopped).take(n).collect())
    })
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
        .name("chasm-file".into())
        .spawn(move || {
            let _ = done.try_send(work());
        });
    if let Err(e) = started {
        eprintln!("chasm-app: cannot start a file: {e}");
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

    pub fn name(&self) -> &str {
        &self.server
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
                if upload.is_canceled() {
                    return Err(format!("{what} was canceled"));
                }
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
            e => format!("{what} didn't reach {server}: {}", reason(server, &e)),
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

    pub fn forwards(&self) -> Result<&Arc<dyn Forwards>, String> {
        (self.forwards.as_ref()).ok_or_else(|| format!("{} is disconnected", self.server))
    }
}

/// `error`, about a file between here and `server`, in a few words; the log
/// has all of it.
pub fn reason(server: &str, error: &SshError) -> String {
    eprintln!("chasm-app: file and {server}: {error}");
    match error {
        SshError::Io(e) if e.kind() == io::ErrorKind::TimedOut => "the connection stalled".into(),
        // What the server itself answered.
        SshError::Io(e) if e.kind() == io::ErrorKind::Other => e.to_string(),
        SshError::Io(_) => "the server can't be reached".into(),
        e => e.to_string(),
    }
}
