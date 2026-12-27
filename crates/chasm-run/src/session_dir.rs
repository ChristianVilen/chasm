//! The files of one session directory, shared by the shim that writes
//! them and the recovery code that reads them after the shim is gone.
//!
//! | File | Written by | Content |
//! | --- | --- | --- |
//! | `shim.lock` | shim | Empty; `flock`ed by the shim for its whole life |
//! | `intent.json` | chasmd | [`Intent`]: what to run |
//! | `child.json` | shim | [`ChildInfo`], before the child execs: the shim holds it until this is written, and removes it again if the program can't start |
//! | `out.bin`, `err.bin` | shim | The child's stdout and stderr bytes, addressed by offset. The shim never reclaims `out.bin`: it keeps all spooled stdout from offset 0 |
//! | `out.bin.zst` | chasmd | `out.bin` compressed, in its place once the run has ended and its shim is gone |
//! | `out.idx` | shim | Framed [`IdxRecord`]s, one per complete stdout line |
//! | `in.log` | shim | Framed [`InRecord`]s, one per state of each `Write` |
//! | `exit.json` | shim | [`ExitInfo`], once the child has exited |
//! | `last_frame.bin` | PTY shim | The screen the child left, as one framed full `Frame` without scrollback, written before `exit.json` |
//! | `saved` | agent shim | Empty; deleted while output waits for room on a full disk, [`output_held`] |
//! | `keeps_saved` | agent shim | Empty; says that the shim keeps `saved`. Both are deleted once `exit.json` is written |
//! | `abandoned` | chasmd | Empty; written by recovery under the lock when a run never recorded a child. A shim refuses a directory that has it |
//! | `shim.log` | shim | The shim's own diagnostics |
//! | `pastes/` | terminal viewer | Private clipboard PNGs until the PTY child exits |
//!
//! A PTY session has only `shim.lock`, `intent.json`, `child.json`,
//! `last_frame.bin`, `exit.json`, `shim.log` and optional `pastes/`: its
//! output lives in the shim's terminal, and `last_frame.bin` keeps the
//! screen for a viewer that attaches after the shim is gone.
//!
//! JSON files are replaced whole by write-then-rename. `out.idx` and `in.log`
//! use the checksummed frames of [`chasm_shim_protocol::framing`] with a CBOR
//! payload, so a record cut short by a crash or power loss is detected.
//! [`scan_log`] reports such a torn tail without touching the file;
//! [`recover_log`], which needs the session lock, truncates it. Records and
//! JSON objects evolve like the wire protocol: fields are only added, as
//! optional fields with defaults.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chasm_shim_protocol::framing::{self, HEADER_LEN};
use chasm_shim_protocol::{Error, ShimKind, decode_msg};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const LOCK: &str = "shim.lock";
pub const INTENT: &str = "intent.json";
pub const CHILD: &str = "child.json";
pub const EXIT: &str = "exit.json";
pub const LAST_FRAME: &str = "last_frame.bin";
pub const ABANDONED: &str = "abandoned";
pub const OUT: &str = "out.bin";
/// What takes the place of [`OUT`] once nothing writes to it any more.
pub const OUT_PACKED: &str = "out.bin.zst";
pub const ERR: &str = "err.bin";
pub const OUT_IDX: &str = "out.idx";
pub const IN_LOG: &str = "in.log";
pub const SHIM_LOG: &str = "shim.log";
pub const PASTES: &str = "pastes";
/// [`SpoolBroken`], written once `out.bin` or `out.idx` stops taking the
/// child's stdout.
pub const SPOOL_BROKEN: &str = "spool_broken.json";

/// There while the shim holds no stdout that waits for room on a full disk.
/// Deleting it says that some does: a full file system may refuse a new file,
/// a new name for one and, if it copies on write, a byte written over
/// another, but lets files go.
pub const SAVED: &str = "saved";
/// There until the run's end is recorded, if its shim keeps [`SAVED`].
pub const KEEPS_SAVED: &str = "keeps_saved";

/// Only the run's private clipboard directory belongs to the terminal.
/// A dropped path never enters it.
pub fn remove_pastes(dir: &Path) {
    if let Err(e) = fs::remove_dir_all(dir.join(PASTES))
        && e.kind() != io::ErrorKind::NotFound
    {
        eprintln!("cannot remove terminal pastes in {}: {e}", dir.display());
    }
}

/// Environment variable the shim sets in the child to [`Intent::run_token`],
/// so leftover descendants of the run can be found after the child is gone.
pub use chasm_core::daemon::RUN_TOKEN_ENV;

/// A stdout line that is a JSON object with a value at the pointer `when`
/// (RFC 6901) is spooled as only its `id` and the values at `keep`, with
/// the objects on the way to each, so that what the reader looks for still
/// has its place when the value is absent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redaction {
    pub when: String,
    pub keep: Vec<String>,
}

/// What the shim runs. chasmd writes it before starting the shim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    pub session_id: String,
    /// Unique per run of the session, not across sessions.
    pub run_id: String,
    /// Which shim mode runs it. A shim refuses an intent of the other kind.
    #[serde(default)]
    pub kind: ShimKind,
    /// Unique across every run on every channel ([`new_run_token`]). The
    /// child gets it as [`RUN_TOKEN_ENV`], and cleanup ends only processes
    /// carrying it. A shim refuses an intent without one.
    #[serde(default)]
    pub run_token: String,
    /// The channel the shim serves. Hellos from other channels are refused.
    pub channel: String,
    /// Program and arguments. The program is run as given, without a shell.
    pub argv: Vec<String>,
    /// Working directory; the shim's own if absent.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Variables added to the environment the shim inherited.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Agent: substrings of a stdout line that ends a turn, which calls
    /// for a sync of the spool once the line is written. A false match only
    /// costs an extra sync.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sync_markers: Vec<String>,
    /// Agent: stdout lines the shim cuts down before it spools them, for
    /// output that holds what must never reach the disk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redact: Vec<Redaction>,
    /// PTY: the terminal's `(cols, rows)` until a client resizes it; 80x24
    /// if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u16, u16)>,
    /// PTY: lines of scrollback history the terminal keeps, 0 for none;
    /// the shim's default if absent. The shim caps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollback: Option<usize>,
    /// The names, never the values, of the variables direnv gave the child,
    /// which are left out of `env`: they may hold secrets under any name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direnv_keys: Vec<String>,
}

/// The spawned child, written while it is held before exec, so a child
/// that runs its program always has one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildInfo {
    pub pid: i32,
    pub pgid: i32,
    /// `kern.bootsessionuuid` when the child started. The pid and pgid mean
    /// nothing on another boot.
    pub boot_uuid: String,
    /// The child's start time in microseconds since the Unix epoch, as the
    /// kernel reports it, to tell the child and its descendants from later
    /// processes that reuse their pids.
    #[serde(default)]
    pub start_us: u64,
    #[serde(default)]
    pub run_id: String,
    /// [`Intent::run_token`]. Empty in a record without one: then only the
    /// identity-checked group is ended, never processes found by
    /// environment.
    #[serde(default)]
    pub run_token: String,
    /// The child's [`sample::coalition`](crate::sample::coalition), which
    /// tells what the run left from apps macOS opened for it. Unique within
    /// a boot. Absent in a record without one, and anywhere but on macOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coalition: Option<u64>,
}

/// How the child ended, written after its output is spooled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitInfo {
    pub status: Option<i32>,
    pub signal: Option<i32>,
    /// Length of `out.bin`: the end of the child's stdout. For a PTY, the
    /// number of bytes read from it.
    pub final_offset: u64,
    /// The `out.bin` offset after which the child's stdout was dropped,
    /// because the spool stopped taking writes; `None` if all of it was
    /// spooled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spool_broken_at: Option<u64>,
    /// How long the child ran, in milliseconds, from its spawn to its exit
    /// on the shim's monotonic clock; `None` from a shim that doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran_ms: Option<u64>,
    /// Whether a viewer typed into the child before it exited.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typed: bool,
}

/// The agent spool stopped taking the child's stdout: `out.bin` ends at
/// `out_offset` and later output was dropped. Written as soon as the shim
/// can, so a run whose shim dies afterwards is still known to have a gap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolBroken {
    pub out_offset: u64,
    pub error: String,
}

/// One complete stdout line in `out.bin`. The shim syncs `out.bin` before
/// `out.idx`, but the system may write either back first, so after a power
/// loss a record can name bytes past the end of `out.bin`; readers clamp
/// records to its length.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdxRecord {
    /// Offset just past the line's `\n`. The line starts at the previous
    /// record's `out_offset`, or 0.
    pub out_offset: u64,
    /// Wall clock time the shim read the line, in milliseconds since the
    /// Unix epoch.
    pub wall_ms: u64,
    /// `CLOCK_MONOTONIC` at the same moment, in nanoseconds.
    pub mono_ns: u64,
    /// Position in the order of observations shared with `in.log`.
    pub obs_seq: u64,
}

/// One state change of a `Write`. Each `req_id` has one `Accepted` record,
/// appended and synced before any byte reaches the child, then at most one
/// `Written` or `Failed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InRecord {
    Accepted {
        req_id: u128,
        /// Epoch of the controller that sent it.
        epoch: u64,
        /// Length of `out.bin` when the write was accepted: the output the
        /// sender could have seen.
        out_offset: u64,
        obs_seq: u64,
        wall_ms: u64,
        /// The exact bytes for the child's stdin.
        #[serde(with = "serde_bytes")]
        payload: Vec<u8>,
    },
    /// Every byte reached the child's stdin pipe.
    Written { req_id: u128, obs_seq: u64 },
    /// Writing to stdin failed, typically with `EPIPE` after the child
    /// closed it. Some bytes may have reached the child.
    Failed { req_id: u128, obs_seq: u64 },
}

impl InRecord {
    pub fn req_id(&self) -> u128 {
        match *self {
            InRecord::Accepted { req_id, .. }
            | InRecord::Written { req_id, .. }
            | InRecord::Failed { req_id, .. } => req_id,
        }
    }
}

/// A new [`Intent::run_token`]: 128 random bits in hex.
pub fn new_run_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    #[cfg(windows)]
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    #[cfg(unix)]
    // SAFETY: `bytes` is valid for its length, which getentropy allows.
    if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Exclusive `flock` on `shim.lock`. A running shim holds it for its whole
/// life, so a free lock means no shim is running for the session.
#[derive(Debug)]
pub struct SessionLock {
    _file: File,
}

impl SessionLock {
    /// Takes the lock without waiting. Returns `None` if another process
    /// holds it. The lock file is never deleted, so every process locks the
    /// same inode.
    pub fn try_acquire(dir: &Path) -> io::Result<Option<Self>> {
        let file = chasm_core::os::private_file()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(LOCK))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }
}

/// Reads JSON file `name` in `dir`, or `None` if it doesn't exist.
pub fn read_json<T: DeserializeOwned>(dir: &Path, name: &str) -> io::Result<Option<T>> {
    match fs::read(dir.join(name)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| invalid(format!("{name}: {e}"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Replaces JSON file `name` in `dir` by writing and syncing a temporary
/// file, renaming it over `name` and syncing the directory, so a reader sees
/// the old content or the new, never a mix. Each call has a temporary file
/// of its own, so concurrent writers of one name don't share one.
pub fn write_json_atomic<T: Serialize>(dir: &Path, name: &str, value: &T) -> io::Result<()> {
    write_atomic(
        dir,
        name,
        &serde_json::to_vec(value).map_err(io::Error::other)?,
    )
}

/// [`write_json_atomic`] for a record that means nothing once the machine
/// has restarted, such as one of a terminal's run, which names the boot it
/// belongs to: the same replacement, without the syncs that only a restart
/// would need. macOS makes `sync_all` flush the disk's own cache too, which
/// takes milliseconds a file; a process that crashes leaves the file as
/// written either way.
pub fn write_json_ephemeral<T: Serialize>(dir: &Path, name: &str, value: &T) -> io::Result<()> {
    write_replacing(
        dir,
        name,
        &serde_json::to_vec(value).map_err(io::Error::other)?,
        false,
    )
}

/// [`write_json_atomic`] for bytes already encoded.
pub fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    write_replacing(dir, name, bytes, true)
}

/// [`write_json_ephemeral`] for bytes already encoded.
pub fn write_ephemeral(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    write_replacing(dir, name, bytes, false)
}

fn write_replacing(dir: &Path, name: &str, bytes: &[u8], durable: bool) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let result = (|| {
        let mut file = create_private(&tmp)?;
        file.write_all(bytes)?;
        if durable {
            file.sync_all()?;
        }
        #[cfg(windows)]
        drop(file);
        fs::rename(&tmp, dir.join(name))?;
        if durable {
            chasm_core::os::sync_dir(dir)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Opens `path` for reading and appending, creating it with mode 0600.
pub fn open_append(path: &Path) -> io::Result<File> {
    chasm_core::os::private_file()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
}

/// Opens `path` for reading and writing at any offset, creating it with mode
/// 0600.
pub fn open_anywhere(path: &Path) -> io::Result<File> {
    chasm_core::os::private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// Whether the shim of the run in `dir`, which has no `exit.json`, died
/// holding stdout it couldn't save ([`SAVED`]).
pub fn output_held(dir: &Path) -> bool {
    dir.join(KEEPS_SAVED).exists() && !dir.join(SAVED).exists()
}

fn create_private(path: &Path) -> io::Result<File> {
    chasm_core::os::private_file()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

/// The records of a framed log.
#[derive(Debug)]
pub struct LogScan<T> {
    pub records: Vec<T>,
    /// Length of the intact records: where the next one starts.
    pub valid_len: u64,
    /// Length of the file when it was read. More than `valid_len` if the
    /// final record is torn.
    pub file_len: u64,
}

impl<T> LogScan<T> {
    pub fn torn(&self) -> bool {
        self.valid_len < self.file_len
    }
}

/// Reads a framed log without modifying it. A missing file reads as empty.
///
/// A final record cut short or damaged by a torn write is left out and
/// reported through [`LogScan::torn`]. Damage followed by more data is not a
/// torn write and is an `InvalidData` error, as is an intact record that
/// doesn't decode. While a writer is appending, its record in progress reads
/// as torn, so only [`recover_log`] may act on it.
pub fn scan_log<T: DeserializeOwned>(path: &Path) -> io::Result<LogScan<T>> {
    match fs::read(path) {
        Ok(bytes) => scan_bytes(&bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(LogScan {
            records: Vec::new(),
            valid_len: 0,
            file_len: 0,
        }),
        Err(e) => Err(e),
    }
}

/// Reads a framed log like [`scan_log`] and truncates a torn final record,
/// syncing the file. Only the holder of the session lock may do this; no
/// one else appends to the log. The returned `file_len` is the length
/// before truncation.
pub fn recover_log<T: DeserializeOwned>(
    path: &Path,
    _lock: &SessionLock,
) -> io::Result<LogScan<T>> {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return scan_log(path),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let scan = scan_bytes(&bytes)?;
    if scan.torn() {
        file.set_len(scan.valid_len)?;
        file.sync_all()?;
    }
    Ok(scan)
}

fn scan_bytes<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<LogScan<T>> {
    let file_len = bytes.len() as u64;
    let mut records = Vec::new();
    let mut rest = bytes;
    loop {
        let pos = bytes.len() - rest.len();
        let torn = match framing::read_frame(&mut rest) {
            Ok(None) => false,
            Ok(Some(payload)) => {
                let record = decode_msg(&payload)
                    .map_err(|e| invalid(format!("record at offset {pos}: {e}")))?;
                records.push(record);
                continue;
            }
            Err(Error::Truncated) => true,
            // A complete frame failing its checksum is torn only if nothing
            // but zeros (unwritten blocks after a power loss) follows it.
            Err(Error::Checksum { .. }) => {
                let len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap());
                zeros(&bytes[pos + HEADER_LEN + len as usize..])
            }
            Err(Error::BadLength(_)) => zeros(&bytes[pos..]),
            Err(e) => return Err(invalid(format!("record at offset {pos}: {e}"))),
        };
        if torn || pos == bytes.len() {
            return Ok(LogScan {
                records,
                valid_len: pos as u64,
                file_len,
            });
        }
        return Err(invalid(format!(
            "damaged record at offset {pos} with {} bytes after it",
            bytes.len() - pos
        )));
    }
}

fn zeros(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| b == 0)
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
mod tests {
    use chasm_shim_protocol::encode_msg;

    use super::*;

    fn records() -> Vec<InRecord> {
        vec![
            InRecord::Accepted {
                req_id: 1,
                epoch: 2,
                out_offset: 3,
                obs_seq: 4,
                wall_ms: 5,
                payload: b"{\"type\":\"user\"}\n".to_vec(),
            },
            InRecord::Written {
                req_id: 1,
                obs_seq: 6,
            },
        ]
    }

    fn log(records: &[InRecord]) -> Vec<u8> {
        records
            .iter()
            .flat_map(|r| encode_msg(r).unwrap())
            .collect()
    }

    fn write(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join(IN_LOG);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn every_cut_of_the_final_record_is_torn_and_truncated() {
        let tmp = tempfile::tempdir().unwrap();
        let lock = SessionLock::try_acquire(tmp.path()).unwrap().unwrap();
        let full = log(&records());
        let first_len = encode_msg(&records()[0]).unwrap().len();
        for cut in first_len + 1..full.len() {
            let path = write(tmp.path(), &full[..cut]);
            let scan = scan_log::<InRecord>(&path).unwrap();
            assert!(scan.torn(), "cut {cut}");
            assert_eq!(scan.records, records()[..1]);
            assert_eq!(
                fs::read(&path).unwrap().len(),
                cut,
                "scan must not truncate"
            );

            let recovered = recover_log::<InRecord>(&path, &lock).unwrap();
            assert_eq!(recovered.records, records()[..1]);
            assert_eq!(fs::read(&path).unwrap(), full[..first_len], "cut {cut}");
            assert!(!scan_log::<InRecord>(&path).unwrap().torn());
        }
    }

    #[test]
    fn idx_records_recover_the_same_way() {
        let tmp = tempfile::tempdir().unwrap();
        let lock = SessionLock::try_acquire(tmp.path()).unwrap().unwrap();
        let rec = |n| IdxRecord {
            out_offset: n * 10,
            wall_ms: n,
            mono_ns: n,
            obs_seq: n,
        };
        let mut bytes = encode_msg(&rec(1)).unwrap();
        let good = bytes.len();
        bytes.extend(&encode_msg(&rec(2)).unwrap()[..5]);
        let path = tmp.path().join(OUT_IDX);
        fs::write(&path, &bytes).unwrap();
        let scan = recover_log::<IdxRecord>(&path, &lock).unwrap();
        assert_eq!(scan.records, [rec(1)]);
        assert_eq!(
            (scan.valid_len, scan.file_len),
            (good as u64, bytes.len() as u64)
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), good as u64);
    }

    #[test]
    fn zero_filled_or_damaged_final_record_is_torn() {
        let tmp = tempfile::tempdir().unwrap();
        let first = encode_msg(&records()[0]).unwrap();
        let mut damaged = log(&records());
        let last = damaged.len() - 1;
        damaged[last] ^= 1;
        let mut zero_filled = first.clone();
        zero_filled.extend([0; 64]);
        let mut zero_payload = log(&records());
        zero_payload.truncate(first.len() + HEADER_LEN);
        zero_payload.extend([0; 200]);
        for bytes in [damaged, zero_filled, zero_payload] {
            let scan = scan_log::<InRecord>(&write(tmp.path(), &bytes)).unwrap();
            assert!(scan.torn());
            assert_eq!(scan.valid_len, first.len() as u64);
        }
    }

    #[test]
    fn interior_damage_is_an_error_not_a_torn_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let lock = SessionLock::try_acquire(tmp.path()).unwrap().unwrap();
        let mut bytes = log(&records());
        bytes[HEADER_LEN + 2] ^= 1;
        let path = write(tmp.path(), &bytes);
        let err = recover_log::<InRecord>(&path, &lock).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), bytes, "nothing truncated");
    }

    #[test]
    fn missing_log_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let scan = scan_log::<InRecord>(&tmp.path().join(IN_LOG)).unwrap();
        assert!(scan.records.is_empty() && !scan.torn());
    }

    #[test]
    fn lock_is_exclusive_across_open_files() {
        let tmp = tempfile::tempdir().unwrap();
        let held = SessionLock::try_acquire(tmp.path()).unwrap();
        assert!(held.is_some());
        assert!(SessionLock::try_acquire(tmp.path()).unwrap().is_none());
        drop(held);
        assert!(SessionLock::try_acquire(tmp.path()).unwrap().is_some());
    }

    #[test]
    fn json_is_replaced_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let info = ExitInfo {
            status: Some(0),
            signal: None,
            final_offset: 9,
            spool_broken_at: None,
            ran_ms: Some(5),
            typed: true,
        };
        assert_eq!(read_json::<ExitInfo>(tmp.path(), EXIT).unwrap(), None);
        write_json_atomic(tmp.path(), EXIT, &info).unwrap();
        write_json_atomic(tmp.path(), EXIT, &info).unwrap();
        assert_eq!(read_json(tmp.path(), EXIT).unwrap(), Some(info));
        let names: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [EXIT]);
    }

    #[test]
    fn an_ephemeral_json_is_replaced_whole_and_leaves_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let mut info = ExitInfo {
            status: Some(0),
            signal: None,
            final_offset: 9,
            spool_broken_at: None,
            ran_ms: Some(5),
            typed: true,
        };
        write_json_ephemeral(tmp.path(), EXIT, &info).unwrap();
        info.status = Some(3);
        write_json_ephemeral(tmp.path(), EXIT, &info).unwrap();
        assert_eq!(read_json(tmp.path(), EXIT).unwrap(), Some(info));
        let names: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [EXIT]);
        #[cfg(unix)]
        {
            let mode = fs::metadata(tmp.path().join(EXIT)).unwrap().permissions();
            assert_eq!(
                std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
                0o600
            );
        }
    }
}
