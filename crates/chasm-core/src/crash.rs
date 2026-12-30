//! Crash logs: a panic hook every chasm binary installs first thing in
//! `main`, and the reading side the app and `chasm ctl crashes` share.
//!
//! The hook always captures a backtrace, whatever `RUST_BACKTRACE` says,
//! and writes a report to stderr and to `<data>/crashes/` of the channel,
//! named `<UTC time>-<binary>-<pid>.txt` so that name order is time order
//! across binaries. The newest [`KEEP`] reports stay. Release builds carry
//! line tables: macOS bundles ship each binary's dSYM beside it, and Linux
//! reports record the ELF Build ID and PIE-relative frame offsets so
//! stripped release binaries stay symbolizable offline with split `.debug`
//! files.
//!
//! Crashes that aren't panics (abort, SIGSEGV) never reach the hook; macOS
//! writes those to [`MACOS_REPORTS_DIR`] under the home directory.

use std::backtrace::Backtrace;
use std::fs;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::mem::ManuallyDrop;
#[cfg(unix)]
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::channel::ChannelPaths;

/// How many reports a channel keeps.
pub const KEEP: usize = 50;

/// Set to a binary's name (`chasm-app`, `chasmd`, `chasm-shim`, `chasm`,
/// `chasm-device-shim`) to make
/// that binary panic right after installing the hook, for testing crash
/// reports in any build.
pub const TEST_PANIC_ENV: &str = "CHASM_TEST_PANIC";

/// Where macOS puts reports of crashes that aren't panics, relative to the
/// home directory.
pub const MACOS_REPORTS_DIR: &str = "Library/Logs/DiagnosticReports";

/// The binaries whose macOS crash reports [`macos_reports`] lists.
const BINARIES: [&str; 5] = [
    "chasm-app",
    "chasmd",
    "chasm-shim",
    "chasm",
    "chasm-device-shim",
];

/// Holds the name of the newest report the user has seen.
const SEEN_FILE: &str = ".last-seen";

/// Length of the time at the start of a report's name:
/// `20261207T071411.428Z`.
const TIME_LEN: usize = 20;

/// Installs the panic hook for `binary`, chaining to the hook in place, and
/// panics at once if [`TEST_PANIC_ENV`] names `binary`. The channel's crash
/// directory is resolved here, so the hook does no lookups; when the channel
/// can't be resolved, reports go to stderr only.
pub fn install(binary: &'static str, build_id: &'static str) {
    let paths = ChannelPaths::current().ok();
    let channel = paths
        .as_ref()
        .map_or_else(|| "unknown".to_owned(), |p| p.channel.to_string());
    let dir = paths.map(|p| p.crashes_dir());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(binary, build_id, &channel, dir.as_deref(), info);
        previous(info);
    }));
    if std::env::var_os(TEST_PANIC_ENV).is_some_and(|v| v == binary) {
        test_panic(binary);
    }
}

#[inline(never)]
fn test_panic(binary: &str) -> ! {
    panic!("{TEST_PANIC_ENV} asked {binary} to panic");
}

/// Writes the report to the crash directory, then straight to fd 2,
/// without the lock of Rust's stderr. The only lock taken is std's
/// backtrace lock. Every failure is ignored; a panic in here aborts the
/// process, as std does for a panic while processing a panic.
fn report(
    binary: &str,
    build_id: &str,
    channel: &str,
    dir: Option<&Path>,
    info: &std::panic::PanicHookInfo<'_>,
) {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let pid = std::process::id();
    let thread = std::thread::current();
    let message = info.payload_as_str().unwrap_or("Box<dyn Any>");
    let location = info
        .location()
        .map_or_else(|| "an unknown location".to_owned(), ToString::to_string);
    let backtrace = Backtrace::force_capture();
    #[cfg(target_os = "linux")]
    let (build_id_line, offsets_section) = {
        let trace = linux::capture(binary);
        let build_id_line = trace
            .build_id
            .as_deref()
            .map_or_else(String::new, |id| format!("build-id: {id}\n"));
        let offsets_section = trace.format_offsets();
        (build_id_line, offsets_section)
    };
    #[cfg(not(target_os = "linux"))]
    let (build_id_line, offsets_section) = ("", "");
    let text = format!(
        "{binary} panicked at {location}: {message}\n\n\
         binary: {binary}\nbuild: {build_id}\n{build_id_line}channel: {channel}\npid: {pid}\n\
         thread: {thread}\ntime: {time}\n\nbacktrace:\n{backtrace}\n{offsets_section}",
        thread = thread.name().unwrap_or("<unnamed>"),
        time = iso_time(now.as_secs(), now.subsec_millis()),
    );
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let saved = dir.and_then(|dir| {
        let suffix = if seq == 0 {
            String::new()
        } else {
            format!("-{seq}")
        };
        let name = format!(
            "{}-{binary}-{pid}{suffix}.txt",
            name_time(now.as_secs(), now.subsec_millis())
        );
        let path = save(dir, &name, text.as_bytes()).ok()?;
        prune(dir);
        Some(path)
    });
    // SAFETY: fd 2 stays open; ManuallyDrop keeps it from being closed.
    #[cfg(windows)]
    let mut stderr = std::io::stderr();
    #[cfg(unix)]
    let mut stderr = ManuallyDrop::new(unsafe { fs::File::from_raw_fd(2) });
    let _ = stderr.write_all(text.as_bytes());
    if let Some(path) = saved {
        let _ = writeln!(stderr, "{binary}: crash log written to {}", path.display());
    }
}

/// Writes `bytes` to `dir/name` through a hidden partial file, so readers
/// never see half a report.
fn save(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    crate::os::private_dir().recursive(true).create(dir)?;
    let partial = dir.join(format!(".{name}.partial"));
    let path = dir.join(name);
    write_new(&partial, &path, bytes)?;
    Ok(path)
}

/// Writes `bytes` to the new file `partial`, private to the user, and
/// renames it to `path`, removing it on failure.
fn write_new(partial: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = crate::os::private_file()
        .write(true)
        .create_new(true)
        .open(partial)?;
    let result = file.write_all(bytes).and_then(|()| {
        #[cfg(windows)]
        drop(file);
        fs::rename(partial, path)
    });
    if result.is_err() {
        let _ = fs::remove_file(partial);
    }
    result
}

/// Removes all but the newest [`KEEP`] reports in `dir`.
fn prune(dir: &Path) {
    let names = report_names(dir);
    for name in names.iter().take(names.len().saturating_sub(KEEP)) {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// Names of the reports in `dir`, oldest first.
fn report_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| parse_name(name).is_some())
        .collect();
    names.sort();
    names
}

/// The time and binary in a report's name, if it is one.
fn parse_name(name: &str) -> Option<(&str, &str)> {
    let stem = name.strip_suffix(".txt")?;
    let time = stem.get(..TIME_LEN)?;
    let valid_time = time.bytes().enumerate().all(|(i, b)| match i {
        8 => b == b'T',
        15 => b == b'.',
        19 => b == b'Z',
        _ => b.is_ascii_digit(),
    });
    if !valid_time {
        return None;
    }
    // `-<binary>-<pid>[-<seq>]`; binary names have no all-digit parts.
    let rest = stem[TIME_LEN..].strip_prefix('-')?;
    let mut binary = rest;
    while let Some((head, tail)) = binary.rsplit_once('-')
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_digit())
    {
        binary = head;
    }
    (binary != rest && !binary.is_empty()).then_some((time, binary))
}

/// A crash report on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub path: PathBuf,
    /// The file's name, which orders reports by time.
    pub name: String,
    pub binary: String,
    /// When it crashed, in UTC: `2026-12-07 07:14:11Z`.
    pub time: String,
}

impl Report {
    /// The report's first line, which names the binary, where it panicked
    /// and the start of the message.
    pub fn first_line(&self) -> String {
        first_line(&self.path)
    }
}

/// The channel's reports in `dir`, newest first.
pub fn reports(dir: &Path) -> Vec<Report> {
    let mut reports: Vec<Report> = report_names(dir)
        .into_iter()
        .filter_map(|name| {
            let (time, binary) = parse_name(&name)?;
            let time = format!(
                "{}-{}-{} {}:{}:{}Z",
                &time[0..4],
                &time[4..6],
                &time[6..8],
                &time[9..11],
                &time[11..13],
                &time[13..15]
            );
            Some(Report {
                path: dir.join(&name),
                binary: binary.to_owned(),
                time,
                name,
            })
        })
        .collect();
    reports.reverse();
    reports
}

/// The reports in `dir` newer than the last one marked seen, newest first.
pub fn unseen(dir: &Path) -> Vec<Report> {
    let seen = last_seen(dir);
    reports(dir)
        .into_iter()
        .take_while(|r| r.name > seen)
        .collect()
}

fn last_seen(dir: &Path) -> String {
    let seen = fs::read_to_string(dir.join(SEEN_FILE)).unwrap_or_default();
    seen.trim().to_owned()
}

/// Marks `report` and every older one seen, unless a newer one is already.
pub fn mark_seen(dir: &Path, report: &Report) -> io::Result<()> {
    if last_seen(dir) >= report.name {
        return Ok(());
    }
    let partial = dir.join(format!(".{SEEN_FILE}-{}.partial", std::process::id()));
    write_new(&partial, &dir.join(SEEN_FILE), report.name.as_bytes())
}

/// chasm's binaries' reports in macOS's [`MACOS_REPORTS_DIR`] under `home`
/// and its `Retired` subdirectory, where macOS moves them once it has
/// handled them, newest first by the date in their names. They aren't tied
/// to a channel.
pub fn macos_reports(home: &Path) -> Vec<PathBuf> {
    let dir = home.join(MACOS_REPORTS_DIR);
    let mut found: Vec<(String, PathBuf)> = [dir.clone(), dir.join("Retired")]
        .into_iter()
        .flat_map(|dir| fs::read_dir(dir).into_iter().flatten())
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            let name = entry.file_name().into_string().ok()?;
            let stem = name
                .strip_suffix(".ips")
                .or_else(|| name.strip_suffix(".crash"))?;
            // `<process>-2026-12-07-071411[...]`
            let date = BINARIES.iter().find_map(|bin| {
                let date = stem.strip_prefix(bin)?.strip_prefix('-')?;
                date.starts_with(|c: char| c.is_ascii_digit())
                    .then(|| date.to_owned())
            })?;
            Some((date, path))
        })
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, path)| path).collect()
}

/// The first line of the file at `path`, read at most 4 KiB in.
pub fn first_line(path: &Path) -> String {
    let mut head = Vec::with_capacity(4096);
    let _ = fs::File::open(path).and_then(|f| f.take(4096).read_to_end(&mut head));
    let head = String::from_utf8_lossy(&head);
    head.lines().next().unwrap_or_default().to_owned()
}

/// `20261207T071411.428Z`
fn name_time(secs: u64, millis: u32) -> String {
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}.{millis:03}Z")
}

/// `2026-12-07T07:14:11.428Z`
pub fn iso_time(secs: u64, millis: u32) -> String {
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{millis:03}Z")
}

/// The UTC date and time of a Unix time, by Howard Hinnant's
/// `civil_from_days`.
fn civil(secs: u64) -> (u64, u64, u64, u64, u64, u64) {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::CStr;
    use std::fmt::Write as _;

    const MAX_FRAMES: usize = 128;

    pub(super) struct Trace {
        pub(super) build_id: Option<String>,
        pub(super) frames: Vec<Frame>,
    }

    pub(super) struct Frame {
        pub(super) module: Option<String>,
        pub(super) offset: usize,
    }

    impl Trace {
        pub(super) fn format_offsets(&self) -> String {
            if self.frames.is_empty() {
                return String::new();
            }
            let mut out = String::from("\noffsets:\n");
            for (i, frame) in self.frames.iter().enumerate() {
                let module = frame.module.as_deref().unwrap_or("<unknown>");
                let _ = writeln!(out, "  {i}: {module}+0x{:x}", frame.offset);
            }
            out
        }
    }

    struct UnwindState {
        ips: [usize; MAX_FRAMES],
        len: usize,
    }

    unsafe extern "C" {
        fn _Unwind_Backtrace(
            trace: unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> libc::c_int,
            trace_argument: *mut libc::c_void,
        ) -> libc::c_int;
        fn _Unwind_GetIPInfo(context: *mut libc::c_void, ip_before_insn: *mut libc::c_int)
        -> usize;
    }

    unsafe extern "C" fn unwind_trace(
        ctx: *mut libc::c_void,
        arg: *mut libc::c_void,
    ) -> libc::c_int {
        const URC_NO_REASON: libc::c_int = 0;
        const URC_END_OF_STACK: libc::c_int = 5;

        // SAFETY: `arg` points to `UnwindState` on the caller's stack for the
        // duration of `_Unwind_Backtrace`.
        let state = unsafe { &mut *(arg as *mut UnwindState) };
        if state.len >= MAX_FRAMES {
            return URC_END_OF_STACK;
        }
        let mut ip_before_insn: libc::c_int = 0;
        // SAFETY: `ctx` is a valid unwinder context passed by `_Unwind_Backtrace`.
        let mut ip = unsafe { _Unwind_GetIPInfo(ctx, &mut ip_before_insn) };
        if ip == 0 {
            return URC_NO_REASON;
        }
        if ip_before_insn == 0 {
            ip = ip.saturating_sub(1);
        }
        state.ips[state.len] = ip;
        state.len += 1;
        URC_NO_REASON
    }

    struct PhdrContext<'a> {
        binary: &'a str,
        ips: &'a [usize],
        resolved: Vec<Option<(String, usize)>>,
        build_id: Option<String>,
    }

    unsafe extern "C" fn phdr_callback(
        info: *mut libc::dl_phdr_info,
        _size: libc::size_t,
        data: *mut libc::c_void,
    ) -> libc::c_int {
        // SAFETY: `dl_iterate_phdr` passes valid pointers for `info` and `data`.
        let info = unsafe { &*info };
        let ctx = unsafe { &mut *(data as *mut PhdrContext<'_>) };
        if info.dlpi_phdr.is_null() || info.dlpi_phnum == 0 {
            return 0;
        }
        // SAFETY: `dlpi_phdr` points to `dlpi_phnum` program headers.
        let phdrs = unsafe { std::slice::from_raw_parts(info.dlpi_phdr, info.dlpi_phnum as usize) };
        let base = info.dlpi_addr as usize;
        let is_main = info.dlpi_name.is_null() || unsafe { *info.dlpi_name } == 0;

        if is_main && ctx.build_id.is_none() {
            ctx.build_id = extract_build_id(base, phdrs);
        }

        let mut module_name: Option<String> = None;
        for phdr in phdrs {
            if phdr.p_type != libc::PT_LOAD || phdr.p_memsz == 0 {
                continue;
            }
            let seg_start = base.wrapping_add(phdr.p_vaddr as usize);
            let Some(seg_end) = seg_start.checked_add(phdr.p_memsz as usize) else {
                continue;
            };
            for (i, &ip) in ctx.ips.iter().enumerate() {
                if ctx.resolved[i].is_none() && ip >= seg_start && ip < seg_end {
                    let name = module_name.get_or_insert_with(|| {
                        if is_main {
                            ctx.binary.to_owned()
                        } else {
                            // SAFETY: `dlpi_name` is non-null and NUL-terminated.
                            let raw = unsafe { CStr::from_ptr(info.dlpi_name) }.to_string_lossy();
                            raw.rsplit('/').next().unwrap_or(&raw).to_owned()
                        }
                    });
                    ctx.resolved[i] = Some((name.clone(), ip.wrapping_sub(base)));
                }
            }
        }
        0
    }

    #[cfg(target_pointer_width = "64")]
    type ElfPhdr = libc::Elf64_Phdr;
    #[cfg(target_pointer_width = "32")]
    type ElfPhdr = libc::Elf32_Phdr;

    fn extract_build_id(base: usize, phdrs: &[ElfPhdr]) -> Option<String> {
        for phdr in phdrs {
            if phdr.p_type != libc::PT_NOTE {
                continue;
            }
            let note_len = (phdr.p_filesz.min(phdr.p_memsz)) as usize;
            if note_len < 12 {
                continue;
            }
            let note_vaddr = phdr.p_vaddr as usize;
            let Some(note_end) = note_vaddr.checked_add(note_len) else {
                continue;
            };
            // Only dereference notes that are mapped by a PT_LOAD segment.
            let mapped = phdrs.iter().any(|load| {
                load.p_type == libc::PT_LOAD
                    && note_vaddr >= load.p_vaddr as usize
                    && (load.p_vaddr as usize)
                        .checked_add(load.p_memsz as usize)
                        .is_some_and(|load_end| note_end <= load_end)
            });
            if !mapped {
                continue;
            }
            let ptr = base.wrapping_add(note_vaddr) as *const u8;
            // SAFETY: The note range is inside a mapped PT_LOAD segment of this image.
            let bytes = unsafe { std::slice::from_raw_parts(ptr, note_len) };
            if let Some(id) = parse_gnu_build_id(bytes, phdr.p_align as usize) {
                return Some(id);
            }
        }
        None
    }

    fn align_up(value: usize, align: usize) -> Option<usize> {
        let mask = align.checked_sub(1)?;
        Some(value.checked_add(mask)? & !mask)
    }

    fn parse_gnu_build_id(bytes: &[u8], align: usize) -> Option<String> {
        const NT_GNU_BUILD_ID: u32 = 3;
        let align = if align == 8 { 8 } else { 4 };
        let mut pos = 0;
        while pos + 12 <= bytes.len() {
            let namesz = u32::from_ne_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
            let descsz = u32::from_ne_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
            let note_type = u32::from_ne_bytes(bytes[pos + 8..pos + 12].try_into().ok()?);
            pos += 12;
            let name_end = pos.checked_add(namesz)?;
            if name_end > bytes.len() {
                break;
            }
            let name = &bytes[pos..name_end];
            let desc_start = align_up(name_end, align)?;
            let desc_end = desc_start.checked_add(descsz)?;
            if desc_end > bytes.len() {
                break;
            }
            if note_type == NT_GNU_BUILD_ID && name == b"GNU\0" && descsz > 0 {
                let mut hex = String::with_capacity(descsz * 2);
                for &b in &bytes[desc_start..desc_end] {
                    let _ = write!(hex, "{b:02x}");
                }
                return Some(hex);
            }
            pos = align_up(desc_end, align)?;
        }
        None
    }

    pub(super) fn capture(binary: &str) -> Trace {
        let mut state = UnwindState {
            ips: [0; MAX_FRAMES],
            len: 0,
        };
        // SAFETY: `unwind_trace` only accesses `state`, which lives on this stack.
        unsafe {
            _Unwind_Backtrace(unwind_trace, (&raw mut state).cast());
        }
        let ips = &state.ips[..state.len];
        let mut ctx = PhdrContext {
            binary,
            ips,
            resolved: vec![None; ips.len()],
            build_id: None,
        };
        // SAFETY: `phdr_callback` only accesses `ctx`, which lives on this stack.
        unsafe {
            libc::dl_iterate_phdr(Some(phdr_callback), (&raw mut ctx).cast());
        }
        let frames = ips
            .iter()
            .zip(ctx.resolved)
            .map(|(&ip, resolved)| match resolved {
                Some((module, offset)) => Frame {
                    module: Some(module),
                    offset,
                },
                None => Frame {
                    module: None,
                    offset: ip,
                },
            })
            .collect();
        Trace {
            build_id: ctx.build_id,
            frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str) {
        fs::write(dir.join(name), format!("{name}\nmore\n")).unwrap();
    }

    #[test]
    fn prune_keeps_the_newest_and_foreign_files() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..KEEP + 5 {
            let binary = if i % 2 == 0 { "chasmd" } else { "chasm-app" };
            write(
                tmp.path(),
                &format!("20261207T0700{i:02}.000Z-{binary}-1.txt"),
            );
        }
        write(tmp.path(), "notes.txt");
        write(tmp.path(), ".20261207T080000.000Z-chasmd-1.txt.partial");
        prune(tmp.path());
        let left = reports(tmp.path());
        assert_eq!(left.len(), KEEP);
        assert_eq!(left[0].name, "20261207T070054.000Z-chasmd-1.txt");
        assert_eq!(left[0].time, "2026-12-07 07:00:54Z");
        assert_eq!(
            left.last().unwrap().name,
            "20261207T070005.000Z-chasm-app-1.txt"
        );
        assert!(tmp.path().join("notes.txt").exists());
        assert!(
            tmp.path()
                .join(".20261207T080000.000Z-chasmd-1.txt.partial")
                .exists()
        );
    }

    #[test]
    fn unseen_lists_reports_after_the_marked_one() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(unseen(dir).is_empty());
        write(dir, "20261207T070000.000Z-chasmd-1.txt");
        write(dir, "20261207T070100.000Z-chasm-app-2.txt");
        let all = unseen(dir);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].binary, "chasm-app");
        assert_eq!(all[0].first_line(), "20261207T070100.000Z-chasm-app-2.txt");
        mark_seen(dir, &all[0]).unwrap();
        assert!(unseen(dir).is_empty());
        mark_seen(dir, &all[1]).unwrap();
        assert!(
            unseen(dir).is_empty(),
            "marking an older report seen keeps the newer"
        );
        write(dir, "20261207T070200.000Z-chasm-shim-3.txt");
        let new = unseen(dir);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].binary, "chasm-shim");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stripped_binary_helper() {
        if std::env::var_os("CHASM_CORE_TEST_STRIPPED_PANIC").is_some() {
            install("chasm-core-test", "test");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stripped_binary_panic_resolves_with_split_debug() {
        use std::process::Command;

        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("chasm-core-test");
        let debug = tmp.path().join("chasm-core-test.debug");
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();

        let status = Command::new("objcopy")
            .arg("--only-keep-debug")
            .arg(&exe)
            .arg(&debug)
            .status()
            .expect("objcopy must be available on Linux");
        assert!(status.success(), "objcopy failed: {status}");

        let status = Command::new("strip")
            .arg("--strip-all")
            .arg(&exe)
            .status()
            .expect("strip must be available on Linux");
        assert!(status.success(), "strip failed: {status}");

        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        let out = Command::new(&exe)
            .args(["--exact", "crash::tests::stripped_binary_helper"])
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join("data"))
            .env("CHASM_CHANNEL", "test-strip")
            .env("CHASM_CORE_TEST_STRIPPED_PANIC", "1")
            .env(TEST_PANIC_ENV, "chasm-core-test")
            .env("RUST_BACKTRACE", "0")
            .output()
            .unwrap();
        assert!(!out.status.success(), "stripped helper exited cleanly");

        let crashes = home.join("data/chasm/test-strip/crashes");
        let saved = reports(&crashes);
        assert_eq!(saved.len(), 1, "expected one crash report in {crashes:?}");
        let text = fs::read_to_string(&saved[0].path).unwrap();

        // Confirm the binary's own backtrace lost its symbols when stripped.
        let (_, after_bt) = text
            .split_once("\nbacktrace:\n")
            .expect("backtrace section");
        let (bt_section, offsets_section) = after_bt
            .split_once("\noffsets:\n")
            .expect("offsets section");
        assert!(
            bt_section.contains("<unknown>"),
            "expected stripped backtrace to contain <unknown>: {bt_section}"
        );

        // Confirm build-id matches the split .debug file's GNU Build ID.
        let build_id = text
            .lines()
            .find_map(|l| l.strip_prefix("build-id: "))
            .expect("build-id line missing");
        assert!(
            build_id.len() >= 16 && build_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid build-id: {build_id}"
        );
        let readelf = Command::new("readelf")
            .args(["-n"])
            .arg(&debug)
            .output()
            .expect("readelf must be available on Linux");
        assert!(readelf.status.success());
        let notes = String::from_utf8_lossy(&readelf.stdout);
        assert!(
            notes.contains(&format!("Build ID: {build_id}")),
            "build-id {build_id} not found in readelf -n output:\n{notes}"
        );

        // Collect PIE-relative offsets belonging to this binary and symbolize them.
        let offsets: Vec<&str> = offsets_section
            .lines()
            .filter_map(|line| {
                let (_, entry) = line.split_once(": ")?;
                entry.strip_prefix("chasm-core-test+")
            })
            .collect();
        assert!(
            !offsets.is_empty(),
            "no chasm-core-test offsets found:\n{offsets_section}"
        );

        let sym = Command::new("addr2line")
            .arg("-e")
            .arg(&debug)
            .args(["-f", "-C", "-i"])
            .args(&offsets)
            .output()
            .expect("addr2line must be available on Linux");
        assert!(sym.status.success());
        let resolved = String::from_utf8_lossy(&sym.stdout);
        assert!(
            resolved.contains("test_panic") && resolved.contains("crash.rs:"),
            "addr2line did not resolve test_panic / crash.rs:\n{resolved}"
        );
    }
}
