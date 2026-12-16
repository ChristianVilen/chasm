//! Measures the terminal data path without a window: a real `chasm-shim
//! --pty` running a workload, a [`Viewer`] attached to it, and a consumer
//! that takes the viewer's updates into its own screen copy as the UI's
//! pump does.
//!
//! ```text
//! term_bench [--shim PATH] [--size COLSxROWS] [--scrollback N] throughput FILE...
//! term_bench [--shim PATH] [--size COLSxROWS] [--scrollback N] latency [N]
//! term_bench [--shim PATH] [--size COLSxROWS] [--scrollback N] exec ARGV...
//! ```
//!
//! `throughput` prints each file to the terminal with `cat` once the viewer
//! is attached and reports the time until the consumer's copy shows the
//! marker printed after it, the shim's and this process's CPU time, the
//! frames and drains seen, and the shim's RSS at the end. `latency` runs
//! `cat` in raw mode and sends N keys (default 500), one at a time, timing
//! each from `Viewer::input` until the consumer's copy shows its echo.
//! `exec` runs ARGV in the terminal, taking every update, until it exits.
//! Results print as one JSON object per line, for `scripts/term-bench`.
//!
//! `--scrollback` sets the lines of history the terminal keeps; the shim's
//! default otherwise.
//!
//! Build the shim with the same profile (`cargo build --profile perf -p
//! chasm-shim`); the default is the shim next to this example's target
//! directory. Runs use the current channel (`CHASM_CHANNEL`).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use chasm_client::terminal::{Damage, Status, Viewer};
use chasm_core::channel::ChannelPaths;
use chasm_model::{RunSeq, TerminalId};
use chasm_run::session_dir::{self, INTENT, Intent};
use chasm_shim_protocol::{InputEvent, Key, Mods, Screen, ShimKind};

type Result<T> = std::result::Result<T, String>;

const MARKER: &str = "TERM-BENCH-DONE";
const TIMEOUT: Duration = Duration::from_secs(300);

fn main() {
    if let Err(e) = run() {
        eprintln!("term_bench: {e}");
        std::process::exit(1);
    }
}

struct Opts {
    shim: PathBuf,
    size: (u16, u16),
    scrollback: Option<usize>,
}

fn run() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = Opts {
        shim: default_shim()?,
        size: (120, 40),
        scrollback: None,
    };
    while args.first().is_some_and(|a| a.starts_with("--")) {
        let flag = args.remove(0);
        let value = (!args.is_empty())
            .then(|| args.remove(0))
            .ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--shim" => opts.shim = value.into(),
            "--size" => {
                let (c, r) = value.split_once('x').ok_or("--size COLSxROWS")?;
                opts.size = (
                    c.parse().map_err(|e| format!("{e}"))?,
                    r.parse().map_err(|e| format!("{e}"))?,
                );
            }
            "--scrollback" => opts.scrollback = Some(value.parse().map_err(|e| format!("{e}"))?),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    let paths = ChannelPaths::current().map_err(|e| e.to_string())?;
    match args.first().map(String::as_str) {
        Some("throughput") if args.len() > 1 => {
            for file in &args[1..] {
                throughput(&paths, &opts, Path::new(file))?;
            }
            Ok(())
        }
        Some("latency") => {
            let n = args
                .get(1)
                .map_or(Ok(500), |n| n.parse().map_err(|e| format!("{e}")))?;
            latency(&paths, &opts, n)
        }
        Some("exec") if args.len() > 1 => {
            let mut run = Run::start(&paths, &opts, args[1..].to_vec())?;
            run.until(|run| {
                run.viewer.status() != Status::Connecting
                    && !matches!(run.viewer.status(), Status::Ready(_))
            })
        }
        _ => Err(
            "usage: term_bench [--shim PATH] [--size CxR] (throughput FILE... | latency [N])"
                .into(),
        ),
    }
}

fn default_shim() -> Result<PathBuf> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // target/<profile>/examples/term_bench
    let dir = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("no target directory")?;
    Ok(dir.join("chasm-shim"))
}

/// A shim running `argv`, with a viewer attached and woken through `woken`.
struct Run {
    shim: Child,
    viewer: Viewer,
    woken: mpsc::Receiver<()>,
    screen: Option<Screen>,
    /// Takes of the viewer's updates that changed the screen.
    drains: u64,
    /// Rows copied into the consumer's screen.
    rows_copied: u64,
    /// Time spent in `take_updates_into`.
    take: Duration,
    dir: PathBuf,
}

impl Run {
    fn start(paths: &ChannelPaths, opts: &Opts, argv: Vec<String>) -> Result<Self> {
        let terminal = TerminalId(ulid::Ulid::generate());
        let dir = std::env::temp_dir().join(format!("chasm-term-bench-{terminal}"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let intent = Intent {
            session_id: terminal.to_string(),
            run_id: RunSeq(1).to_string(),
            kind: ShimKind::Pty,
            run_token: session_dir::new_run_token().map_err(|e| e.to_string())?,
            channel: paths.channel.as_str().to_owned(),
            argv,
            cwd: std::env::current_dir().ok(),
            env: [("TERM".to_owned(), "xterm-256color".to_owned())].into(),
            size: Some(opts.size),
            sync_markers: Vec::new(),
            redact: Vec::new(),
            scrollback: opts.scrollback,
            direnv_keys: Vec::new(),
        };
        session_dir::write_json_atomic(&dir, INTENT, &intent).map_err(|e| e.to_string())?;
        paths.ensure_shim_socket_dir().map_err(|e| e.to_string())?;
        let shim = Command::new(&opts.shim)
            .arg("--pty")
            .arg(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{}: {e}", opts.shim.display()))?;
        let (wake, woken) = mpsc::sync_channel(1);
        let viewer = Viewer::open(paths.clone(), terminal, RunSeq(1), move || {
            let _ = wake.try_send(());
        });
        let mut run = Self {
            shim,
            viewer,
            woken,
            screen: None,
            drains: 0,
            rows_copied: 0,
            take: Duration::ZERO,
            dir,
        };
        // Attached, sized and showing the child's first screen.
        let (cols, rows) = opts.size;
        run.viewer.set_focus(true).ok();
        run.viewer.resize(cols, rows, 0, 0).ok();
        run.until(|run| {
            matches!(run.viewer.status(), Status::Ready(_))
                && run.screen.as_ref().is_some_and(|s| s.size == opts.size)
        })?;
        Ok(run)
    }

    /// Takes the viewer's updates into the screen copy.
    fn drain(&mut self) -> Status {
        let started = Instant::now();
        let updates = self.viewer.take_updates_into(&mut self.screen);
        self.take += started.elapsed();
        if updates.screen_changed {
            self.drains += 1;
            self.rows_copied += match &updates.damage {
                Damage::None => 0,
                Damage::Rows(rows) => rows.len() as u64,
                Damage::All => self.screen.as_ref().map_or(0, |s| s.rows.len() as u64),
            };
        }
        updates.status
    }

    /// Drains on every wake until `done`, failing if the child ends first.
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) -> Result<()> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let status = self.drain();
            if done(self) {
                return Ok(());
            }
            if let Status::Failed(f) = &status {
                return Err(format!("viewer failed: {f}"));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!(
                    "timed out: {:?}, screen {:?}",
                    self.viewer.status(),
                    self.screen
                        .as_ref()
                        .map(|s| (s.size, s.rev, s.cursor, s.text()))
                ));
            }
            match self.woken.recv_timeout(left) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("viewer gone".into()),
            }
        }
    }

    fn shows(&self, text: &str) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|s| s.rows.iter().any(|r| row_text(r).contains(text)))
    }

    fn rev(&self) -> u64 {
        self.screen.as_ref().map_or(0, |s| s.rev)
    }

    fn key(&self, c: char) -> Result<()> {
        self.viewer
            .input(InputEvent::key(
                Key::Char(c.to_string()),
                Mods::default(),
                Some(c.to_string()),
            ))
            .map_err(|e| e.to_string())
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        // The shim ends once its child exits and no viewer is left.
        self.shim.kill().ok();
        self.shim.wait().ok();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn row_text(row: &chasm_shim_protocol::Row) -> String {
    row.cells.iter().map(|c| c.text.as_str()).collect()
}

/// CPU time of process `pid` and its RSS in KiB, from `ps`.
fn ps(pid: u32) -> Option<(f64, u64)> {
    let out = Command::new("ps")
        .args(["-o", "cputime=,rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut fields = text.split_whitespace();
    let cpu = fields.next()?;
    let rss = fields.next()?.parse().ok()?;
    // [[hh:]mm:]ss.cc
    let secs = cpu.split(':').try_fold(0.0, |acc, part| {
        part.parse::<f64>().ok().map(|v| acc * 60. + v)
    })?;
    Some((secs, rss))
}

#[cfg(windows)]
fn self_cpu() -> f64 {
    f64::NAN
}
#[cfg(unix)]
fn self_cpu() -> f64 {
    // SAFETY: getrusage fills the struct it's given.
    let usage = unsafe {
        let mut usage = std::mem::zeroed::<libc::rusage>();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    secs(usage.ru_utime) + secs(usage.ru_stime)
}

fn throughput(paths: &ChannelPaths, opts: &Opts, file: &Path) -> Result<()> {
    let bytes = std::fs::metadata(file).map_err(|e| e.to_string())?.len();
    let file = file.canonicalize().map_err(|e| e.to_string())?;
    // Waits for one byte of input, so the clock starts with the viewer
    // attached, then prints the file and the marker.
    let script = format!(
        "stty raw -echo; head -c 1 >/dev/null; stty sane; cat '{}'; printf '\\033[0m\\n{MARKER}'; sleep 600",
        file.display()
    );
    let mut run = Run::start(paths, opts, vec!["/bin/sh".into(), "-c".into(), script])?;
    let pid = run.shim.id();
    let (shim_cpu0, _) = ps(pid).ok_or("no shim")?;
    let (cpu0, rev0, drains0) = (self_cpu(), run.rev(), run.drains);
    let started = Instant::now();
    run.key('g')?;
    run.until(|run| run.shows(MARKER))?;
    let wall = started.elapsed();
    let cpu = self_cpu() - cpu0;
    let (shim_cpu1, shim_rss) = ps(pid).ok_or("no shim")?;
    println!(
        "{{\"kind\":\"throughput\",\"file\":{:?},\"bytes\":{bytes},\"size\":\"{}x{}\",\
         \"wall_s\":{:.4},\"mb_per_s\":{:.2},\"shim_cpu_s\":{:.3},\"viewer_cpu_s\":{:.3},\
         \"frames\":{},\"drains\":{},\"rows_copied\":{},\"take_ms\":{:.2},\"shim_rss_kib\":{shim_rss}}}",
        file.file_name().unwrap_or_default().to_string_lossy(),
        opts.size.0,
        opts.size.1,
        wall.as_secs_f64(),
        bytes as f64 / 1e6 / wall.as_secs_f64(),
        shim_cpu1 - shim_cpu0,
        cpu,
        run.rev() - rev0,
        run.drains - drains0,
        run.rows_copied,
        run.take.as_secs_f64() * 1e3,
    );
    Ok(())
}

fn latency(paths: &ChannelPaths, opts: &Opts, n: usize) -> Result<()> {
    // Echoes each key as it's typed, wrapping lines, as a shell would.
    let script = "stty raw -echo; exec cat".to_owned();
    let mut run = Run::start(paths, opts, vec!["/bin/sh".into(), "-c".into(), script])?;
    // Settle, then time one key at a time; each echo moves the cursor.
    std::thread::sleep(Duration::from_millis(300));
    run.drain();
    let mut samples = Vec::with_capacity(n);
    let keys: Vec<char> = ('a'..='z').collect();
    for i in 0..n {
        let before = run.rev();
        let started = Instant::now();
        run.key(keys[i % keys.len()])?;
        run.until(|run| run.rev() > before)?;
        samples.push(started.elapsed().as_secs_f64() * 1e3);
        // Jitter the next key against the shim's frame clock.
        std::thread::sleep(Duration::from_micros(2000 + (i as u64 * 7919) % 6000));
    }
    samples.sort_by(f64::total_cmp);
    let pct = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    println!(
        "{{\"kind\":\"latency\",\"n\":{n},\"p50_ms\":{:.3},\"p90_ms\":{:.3},\"p99_ms\":{:.3},\"max_ms\":{:.3}}}",
        pct(0.5),
        pct(0.9),
        pct(0.99),
        samples[samples.len() - 1]
    );
    Ok(())
}
