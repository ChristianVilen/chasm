//! `chasm bridge --read`: one file or list from the projects' folders.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::bridge::{
    BridgeMode, BridgeTiming, BulkError, BulkFound, BulkFrame, BulkRead, FILE_CHUNK,
    MAX_READ_BYTES, READ_WINDOW, file_stall, write_bulk_frame,
};
use chasm_client::{ctl, read_file};
use chasm_core::channel::ChannelPaths;
use chasm_core::project_files::{self, Folders, Refused};
use chasm_core::revision::{self, Unread};
use chasm_protocol::{FetchBody, FetchReq};

use super::{EXIT_PEER_STALLED, next_bulk_frame, verify_endpoint, write_ready};

/// How long chasmd has to name the projects' folders, which asks git about
/// each project.
const FOLDERS_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) fn run(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    timing: BridgeTiming,
) -> ExitCode {
    let info = match verify_endpoint(paths, expected_store_id) {
        Ok(endpoint) => endpoint.info,
        Err(code) => return code,
    };
    if write_ready(paths, BridgeMode::Read, info, timing).is_err() {
        return ExitCode::FAILURE;
    }
    let stall = file_stall(&timing);
    let going = Going::watched(stall);
    match give(paths, stall, going) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("chasm bridge: cannot give the file: {e}");
            let error = BulkError {
                code: "read".into(),
                message: match e.kind() {
                    io::ErrorKind::PermissionDenied => "you may not read it there".into(),
                    _ => e.to_string(),
                },
                retryable: false,
            };
            let _ = write_bulk_frame(&mut io::stdout().lock(), &BulkFrame::Error(error));
            ExitCode::FAILURE
        }
    }
}

/// When something last went to the client. A client that stops reading
/// leaves a write stuck, and with it this process.
struct Going(Mutex<Instant>);

impl Going {
    fn watched(stall: Duration) -> &'static Self {
        let going: &Self = Box::leak(Box::new(Self(Mutex::new(Instant::now()))));
        thread::spawn(move || {
            // Reads give up at `stall` and say so.
            let limit = stall + FOLDERS_TIMEOUT;
            loop {
                let idle = going.0.lock().unwrap().elapsed();
                let Some(left) = limit.checked_sub(idle) else {
                    eprintln!("chasm bridge: peer stalled on stdout write");
                    std::process::exit(i32::from(EXIT_PEER_STALLED));
                };
                thread::sleep(left.max(Duration::from_millis(10)));
            }
        });
        going
    }

    fn on(&self) {
        *self.0.lock().unwrap() = Instant::now();
    }
}

fn give(paths: &ChannelPaths, stall: Duration, going: &Going) -> io::Result<()> {
    let wanted = match next_bulk_frame(stall)? {
        Some(BulkFrame::Read(wanted)) => wanted,
        Some(_) => return Err(invalid("no file was asked for")),
        None => return Err(io::ErrorKind::UnexpectedEof.into()),
    };
    let folders = folders(paths)?;
    match wanted {
        BulkRead::File { path, max, cut } => {
            let (file, meta) = project_files::open(&locate(&folders, &path)?)?;
            let max = max.min(MAX_READ_BYTES);
            let size = meta.len();
            if size > max && !cut {
                return Err(too_large(max));
            }
            let found = BulkFound {
                bytes: size.min(max),
                size,
                modified_ms: project_files::modified_ms(&meta),
                digest: None,
            };
            send(found, file, stall, going)
        }
        BulkRead::Revision {
            root,
            rev,
            path,
            max,
        } => {
            let max = max.min(MAX_READ_BYTES);
            let root = locate(&folders, &root)?;
            let bytes = revision::read(&root, &rev, &path, max).map_err(|e| match e {
                Unread::Gone => io::Error::other("it can't be read from git"),
                Unread::TooLarge => too_large(max),
            })?;
            let found = BulkFound {
                bytes: bytes.len() as u64,
                size: bytes.len() as u64,
                ..BulkFound::default()
            };
            send(found, bytes.as_slice(), stall, going)
        }
        BulkRead::List { root, seen } => {
            let root = locate(&folders, &root)?;
            let (digest, packed) = read_file::pack_list(
                chasm_core::files::list(&root),
                chasm_core::files::changed(&root),
            )?;
            let same = seen.as_ref() == Some(&digest);
            let found = BulkFound {
                bytes: if same { 0 } else { packed.len() as u64 },
                digest: Some(digest),
                ..BulkFound::default()
            };
            send(found, packed.as_slice(), stall, going)
        }
    }
}

fn too_large(max: u64) -> io::Error {
    io::Error::other(format!("it is larger than {} MB", max >> 20))
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn folders(paths: &ChannelPaths) -> io::Result<Folders> {
    let body = ctl::Session::connect(paths)?
        .fetch_with_timeout(FetchReq::ProjectFolders {}, FOLDERS_TIMEOUT)?;
    match body {
        Ok(FetchBody::ProjectFolders { folders }) => Ok(Folders::new(
            folders.into_iter().map(PathBuf::from).collect(),
        )
        .with_images(&paths.data_dir.join(chasm_run::SESSIONS_DIR))),
        other => Err(io::Error::other(format!(
            "chasmd didn't name the projects' folders: {other:?}"
        ))),
    }
}

fn locate(folders: &Folders, path: &str) -> io::Result<PathBuf> {
    folders.locate(path).map_err(|refused| {
        io::Error::other(match refused {
            Refused::Missing => "it doesn't exist",
            Refused::Outside => "it isn't in a project's folder",
        })
    })
}

/// Sends the first `found.bytes` of `from`, no further ahead of the client
/// than [`READ_WINDOW`].
fn send(found: BulkFound, mut from: impl Read, stall: Duration, going: &Going) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    let bytes = found.bytes;
    write_bulk_frame(&mut stdout, &BulkFrame::Found(found))?;
    let (mut sent, mut arrived) = (0, 0);
    let mut buf = vec![0; FILE_CHUNK];
    while sent < bytes {
        while sent - arrived >= READ_WINDOW {
            match next_bulk_frame(stall)? {
                Some(BulkFrame::Ack(ack)) => arrived = ack.received_bytes.min(sent),
                Some(_) => return Err(invalid("an unexpected frame")),
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
        going.on();
        let want = usize::try_from(bytes - sent).map_or(buf.len(), |n| n.min(buf.len()));
        let n = from.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::other("it changed while it was being read"));
        }
        let chunk = BulkFrame::Chunk {
            offset: sent,
            data: buf[..n].to_vec(),
        };
        write_bulk_frame(&mut stdout, &chunk)?;
        sent += n as u64;
    }
    Ok(())
}
