//! Measures the PTY shim under heavy output, without a GUI.
//!
//! `shim_bench [live|inproc] [SCENARIO...]` with scenarios `flood` (4000
//! coloured lines/s for 10 s), `cat` (`cat` of a 100 MB log) and `redraw`
//! (a full-screen repaint 120 times/s for 10 s), all on a 160×50 terminal.
//! `live echo` measures keystroke echo: from sending a key to the first
//! frame showing the program's echo of it, while the program is otherwise
//! quiet and while it floods the rest of the screen.
//!
//! - `live` runs `chasm-shim --pty` (found next to this example's directory,
//!   so build both with the same profile) with the scenario as its program
//!   and a viewer that applies every frame. It reports the shim's CPU time
//!   from the viewer's attach until the viewer sees the program's end
//!   marker, which proves the burst's final state arrived, plus frames and
//!   bytes received and a digest of the final screen and scrollback.
//! - `inproc` feeds the same output to a `vt::Core` in fixed chunks and
//!   takes a snapshot and a frame for one client every 4 ms and every
//!   16 ms of output time; it reports their cost and the same digest.
//!
//! - `files DIR [KIND...]` feeds `scripts/term_workloads.py`'s `<kind>.bin`
//!   files, with the PTY's newline translation, in 64 KiB reads at
//!   120×40: through a bare alacritty `Processor` and `Term`, through
//!   `vt::Core`, and through the bare `vte` parser with a handler that does
//!   nothing, and reports each one's MB/s.
//!
//! The digests match across runs and builds when the viewer's output is
//! the same. Results go to stdout as one JSON object per scenario.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_run::session_dir::{self, Intent};
use chasm_shim::frames::{ClientFrames, Snapshot, get_rows};
use chasm_shim::vt::Core;
use chasm_shim_protocol::{
    Event, Features, PROTOCOL, Request, Role, Row, Screen, ShimKind, encode_msg, read_msg,
    write_msg,
};

const SIZE: (u16, u16) = (160, 50);
const CHILD_ENV: &str = "CHASM_SHIM_BENCH_CHILD";
const END: &str = "BENCH-END";
const SESSION_ID: &str = "01JF0BENCHSHIM000000000000";
const SECONDS: f64 = 10.0;
const FLOOD_RATE: f64 = 4000.0;
const REDRAW_HZ: f64 = 120.0;
const CAT_BYTES: usize = 100 << 20;

fn main() {
    if let Ok(spec) = std::env::var(CHILD_ENV) {
        child(&spec);
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("files") {
        files(Path::new(&args[1]), &args[2..]);
        return;
    }
    let mode = args.first().map_or("live", String::as_str);
    let mut scenarios: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    if scenarios.is_empty() {
        scenarios = vec!["flood", "cat", "redraw"];
    }
    let tmp = tempfile::tempdir().unwrap();
    for scenario in scenarios {
        let result = match mode {
            "live" => live(scenario, tmp.path()),
            "inproc" => inproc(scenario),
            _ => panic!("usage: shim_bench [live|inproc] [flood|cat|redraw]..."),
        };
        println!("{}", serde_json::to_string(&result).unwrap());
    }
}

// Workloads

/// SplitMix64, so the output replays from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Line `n` of the flood, as `scripts/bench`'s generator prints it.
fn flood_line(n: u64) -> String {
    const COLOURS: [&str; 4] = ["\x1b[32m", "\x1b[33m", "\x1b[36m", "\x1b[35m"];
    format!(
        "{}   Compiling\x1b[0m crate-{:03} v0.{}.{} (/src/flood/crates/crate-{:03}) line {n:08} [{}]\r\n",
        COLOURS[(n % 4) as usize],
        n % 997,
        n % 31,
        n % 7,
        n % 997,
        "#".repeat((n % 23) as usize)
    )
}

/// A log of mixed lines, some coloured and some wrapping, `len` bytes long.
fn cat_file(len: usize) -> Vec<u8> {
    let mut rng = Rng(7);
    let mut out = Vec::with_capacity(len + 512);
    let words = [
        "INFO",
        "request",
        "handled",
        "in",
        "ms",
        "user",
        "cache",
        "miss",
        "GET",
        "/api/v1/items",
        "200",
        "warn:",
        "retrying",
        "connection",
        "pool",
        "exhausted",
        "0x7f3a",
        "ok",
    ];
    let mut n = 0u64;
    while out.len() < len {
        n += 1;
        if rng.next().is_multiple_of(5) {
            out.extend_from_slice(b"\x1b[1;34m");
        }
        write!(out, "{n:09} ").unwrap();
        let count = 2 + rng.next() % 40;
        for _ in 0..count {
            out.extend_from_slice(words[(rng.next() % words.len() as u64) as usize].as_bytes());
            out.push(b' ');
        }
        out.extend_from_slice(b"\x1b[0m\n");
    }
    out
}

/// Frame `n` of the full-screen redraw: every cell changes every frame.
fn redraw_frame(n: u64) -> String {
    let (cols, rows) = (usize::from(SIZE.0), usize::from(SIZE.1));
    let mut out = String::from("\x1b[H");
    for r in 0..rows {
        let colour = 31 + (n as usize + r) % 7;
        out.push_str(&format!("\x1b[{colour}m"));
        let line: String = (0..cols)
            .map(|c| char::from(b'!' + ((n as usize * 7 + r * 3 + c) % 90) as u8))
            .collect();
        out.push_str(&line);
        if r + 1 < rows {
            out.push_str("\r\n");
        }
    }
    out.push_str("\x1b[0m");
    out
}

/// The scenario's output as chunks, each with the time it is written at.
fn chunks(scenario: &str, file: Option<&Path>) -> Vec<(f64, Vec<u8>)> {
    match scenario {
        "flood" => {
            // Written every 5 ms, like `scripts/bench`'s generator.
            let mut out = Vec::new();
            let mut n = 0u64;
            let steps = (SECONDS / 0.005) as u64;
            for step in 1..=steps {
                let t = step as f64 * 0.005;
                let due = (t * FLOOD_RATE) as u64;
                let mut chunk = String::new();
                while n < due {
                    n += 1;
                    chunk.push_str(&flood_line(n));
                }
                out.push((t, chunk.into_bytes()));
            }
            out
        }
        "redraw" => {
            let frames = (SECONDS * REDRAW_HZ) as u64;
            (0..frames)
                .map(|n| (n as f64 / REDRAW_HZ, redraw_frame(n).into_bytes()))
                .collect()
        }
        "cat" => {
            // As fast as it goes: in-process, one read's worth at a time
            // with no time passing between reads but every 4 ms schedule
            // point taken once per 64 KiB.
            let data = match file {
                Some(path) => fs::read(path).unwrap(),
                None => cat_file(CAT_BYTES),
            };
            data.chunks(64 * 1024)
                .enumerate()
                .map(|(i, c)| (i as f64 * 0.004, c.to_vec()))
                .collect()
        }
        _ => panic!("unknown scenario {scenario}"),
    }
}

/// Run as the shim's program: writes the scenario's output on its
/// schedule, then the end marker, then waits to be measured.
fn child(spec: &str) {
    let (scenario, file) = spec.split_once('\n').unwrap_or((spec, ""));
    let mut out = io::stdout().lock();
    if scenario == "echo" {
        echo_child(&mut out);
        return;
    }
    if scenario == "cat" {
        let status = Command::new("/bin/cat").arg(file).status().unwrap();
        assert!(status.success());
    } else {
        let start = Instant::now();
        for (t, chunk) in chunks(scenario, None) {
            let due = start + Duration::from_secs_f64(t);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            out.write_all(&chunk).unwrap();
            out.flush().unwrap();
        }
    }
    // Nothing after the marker, so the frame that shows it shows the
    // final state.
    write!(out, "\x1b[0m\r\n{END}").unwrap();
    out.flush().unwrap();
    std::thread::sleep(Duration::from_secs(30));
}

/// Keys typed in each phase of `echo`.
const ECHO_KEYS: u32 = 40;

/// Shows the count of keys read on the top row. After [`ECHO_KEYS`] keys
/// it also floods the rows below, in a scroll region, until `q`.
fn echo_child(out: &mut impl Write) {
    // SAFETY: `termios` is plain data, filled in by `tcgetattr`.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        libc::tcgetattr(0, &mut t);
        libc::cfmakeraw(&mut t);
        libc::tcsetattr(0, libc::TCSANOW, &t);
    }
    let rows = SIZE.1;
    write!(out, "\x1b[2J\x1b[2;{rows}r\x1b[1;1HKEY 0\x1b[{rows};1H").unwrap();
    out.flush().unwrap();
    let (mut keys, mut line) = (0u32, 0u64);
    let start = Instant::now();
    loop {
        let mut poll = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut poll, 1, 5) };
        if ready > 0 {
            let mut buf = [0u8; 64];
            let n = io::stdin().read(&mut buf).unwrap();
            for &b in &buf[..n] {
                if b == b'q' {
                    write!(out, "\x1b[r\x1b[1;1H\x1b[2K{END}").unwrap();
                    out.flush().unwrap();
                    std::thread::sleep(Duration::from_secs(30));
                    return;
                }
                keys += 1;
            }
            write!(out, "\x1b7\x1b[1;1H\x1b[2KKEY {keys}\x1b8").unwrap();
        }
        if keys >= ECHO_KEYS {
            let due = (start.elapsed().as_secs_f64() * FLOOD_RATE) as u64;
            while line < due {
                line += 1;
                out.write_all(flood_line(line).as_bytes()).unwrap();
            }
        } else {
            line = (start.elapsed().as_secs_f64() * FLOOD_RATE) as u64;
        }
        out.flush().unwrap();
    }
}

// Live

struct Counting<R>(R, u64);

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1 += n as u64;
        Ok(n)
    }
}

/// The CPU time `pid` has used, from `ps`.
fn cpu_seconds(pid: u32) -> f64 {
    let out = Command::new("ps")
        .args(["-o", "time=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    text.trim()
        .split(':')
        .fold(0.0, |acc, part| acc * 60.0 + part.parse::<f64>().unwrap())
}

fn rss_kib(pid: u32) -> u64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

struct Shim {
    child: Child,
}

impl Drop for Shim {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn hello(channel: &str) -> Request {
    Request::Hello {
        protocol: PROTOCOL,
        channel: channel.into(),
        epoch: 1,
        role: Role::Viewer,
        frames: true,
        session_id: Some(SESSION_ID.into()),
        run_id: None,
        features: Features::ALL,
    }
}

/// Starts the shim with `scenario` as its program, and connects to it as a
/// viewer.
fn start(scenario: &str, tmp: &Path) -> (Shim, UnixStream) {
    let mut spec = scenario.to_owned();
    if scenario == "cat" {
        let path = tmp.join("cat.log");
        if !path.exists() {
            fs::write(&path, cat_file(CAT_BYTES)).unwrap();
        }
        spec = format!("cat\n{}", path.display());
    }
    let channel = format!("bench-shim-{}-{scenario}", std::process::id());
    let dir = tmp.join(&channel);
    fs::create_dir(&dir).unwrap();
    let run_id = format!("{SESSION_ID}:{channel}");
    let exe = std::env::current_exe().unwrap();
    let intent = Intent {
        session_id: SESSION_ID.into(),
        run_id: run_id.clone(),
        kind: ShimKind::Pty,
        run_token: session_dir::new_run_token().unwrap(),
        channel: channel.clone(),
        argv: vec![exe.to_str().unwrap().to_owned()],
        cwd: Some(tmp.to_owned()),
        env: BTreeMap::from([(CHILD_ENV.to_owned(), spec)]),
        size: Some(SIZE),
        sync_markers: Vec::new(),
        redact: Vec::new(),
        scrollback: None,
        direnv_keys: Vec::new(),
    };
    session_dir::write_json_atomic(&dir, session_dir::INTENT, &intent).unwrap();
    let paths = ChannelPaths::new(
        Channel::parse(&channel).unwrap(),
        &std::env::home_dir().unwrap(),
        // SAFETY: no preconditions.
        unsafe { libc::geteuid() },
    );
    let socket = paths.shim_socket_path(SESSION_ID, &run_id).unwrap();
    let shim_exe = exe.parent().unwrap().parent().unwrap().join("chasm-shim");
    let shim = Shim {
        child: Command::new(&shim_exe)
            .arg("--pty")
            .arg(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(tmp.join(format!("{channel}.stderr"))).unwrap())
            .spawn()
            .unwrap_or_else(|e| panic!("{}: {e}", shim_exe.display())),
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stream = loop {
        if let Ok(stream) = UnixStream::connect(&socket) {
            break stream;
        }
        assert!(Instant::now() < deadline, "no shim socket");
        std::thread::sleep(Duration::from_millis(5));
    };
    write_msg(&mut stream, &hello(&channel)).unwrap();
    (shim, stream)
}

fn live(scenario: &str, tmp: &Path) -> serde_json::Value {
    if scenario == "echo" {
        return echo(tmp);
    }
    let (shim, stream) = start(scenario, tmp);
    let pid = shim.child.id();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::with_capacity(1 << 20, Counting(stream, 0));
    let cpu0 = cpu_seconds(pid);
    let t0 = Instant::now();
    let mut screen: Option<Screen> = None;
    let (mut frames, mut rows_received) = (0u64, 0u64);
    let mut max_rss = 0;
    let mut next_rss = Instant::now();
    loop {
        let event: Event = read_msg(&mut reader).unwrap().expect("shim closed");
        if let Event::Frame(frame) = &event {
            frames += 1;
            rows_received += frame.rows.len() as u64;
            match &mut screen {
                Some(s) => s.apply(frame).expect("frames follow each other"),
                None => screen = Screen::from_full(frame),
            }
            if screen.as_ref().unwrap().text().iter().any(|r| r == END) {
                break;
            }
        }
        if Instant::now() >= next_rss {
            max_rss = max_rss.max(rss_kib(pid));
            next_rss += Duration::from_millis(500);
        }
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let cpu = cpu_seconds(pid) - cpu0;
    max_rss = max_rss.max(rss_kib(pid));
    let bytes = reader.get_ref().1;
    let screen = screen.unwrap();
    // The scrollback, page by page.
    let mut history = Vec::new();
    let mut from = 0;
    loop {
        write_msg(
            &mut writer,
            &Request::GetRows {
                from_abs_line: from,
                count: 1000,
            },
        )
        .unwrap();
        let rows = loop {
            match read_msg(&mut reader).unwrap().expect("shim closed") {
                Event::Rows {
                    from_abs_line,
                    rows,
                    ..
                } => break (from_abs_line, rows),
                _ => continue,
            }
        };
        if rows.1.is_empty() {
            break;
        }
        from = rows.0 + rows.1.len() as u64;
        history.extend(rows.1);
    }
    drop(shim);
    serde_json::json!({
        "mode": "live",
        "scenario": scenario,
        "seconds": round(elapsed, 3),
        "shim_cpu_s": round(cpu, 3),
        "shim_cpu_pct": round(100.0 * cpu / elapsed, 2),
        "shim_max_rss_mib": round(max_rss as f64 / 1024.0, 1),
        "frames": frames,
        "frames_per_s": round(frames as f64 / elapsed, 1),
        "rows_received": rows_received,
        "mib_received": round(bytes as f64 / (1 << 20) as f64, 2),
        "digest": digest(&screen, &history),
    })
}

/// Times each key's echo: keys 50 ms apart while the program is quiet,
/// then, while it floods, keys far enough apart that frames are back at
/// the busy pace before each.
fn echo(tmp: &Path) -> serde_json::Value {
    let (shim, mut stream) = start("echo", tmp);
    let reader = stream.try_clone().unwrap();
    // The reader applies frames and reports each new top row, timed.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::with_capacity(1 << 20, reader);
        let mut screen: Option<Screen> = None;
        let mut top = String::new();
        while let Ok(Some(event)) = read_msg::<Event>(&mut reader) {
            if let Event::Frame(frame) = &event {
                match &mut screen {
                    Some(s) => s.apply(frame).expect("frames follow each other"),
                    None => screen = Screen::from_full(frame),
                }
                let row = screen.as_ref().unwrap().row_text(0);
                if row != top {
                    top.clone_from(&row);
                    if tx.send((Instant::now(), row)).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let wait_for = |want: &str| loop {
        let (at, row) = rx.recv_timeout(Duration::from_secs(10)).expect("echo");
        if row == want {
            return at;
        }
    };
    wait_for("KEY 0");
    let key = |c: &str| {
        Request::Input(chasm_shim_protocol::InputEvent::key(
            chasm_shim_protocol::Key::Char(c.into()),
            chasm_shim_protocol::Mods::default(),
            None,
        ))
    };
    let mut latencies = Vec::new();
    for n in 1..=2 * ECHO_KEYS {
        let sent = Instant::now();
        write_msg(&mut stream, &key("k")).unwrap();
        let at = wait_for(&format!("KEY {n}"));
        latencies.push(at.duration_since(sent).as_secs_f64() * 1e3);
        let gap = if n < ECHO_KEYS { 50 } else { 250 };
        if let Some(rest) = Duration::from_millis(gap).checked_sub(sent.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    write_msg(&mut stream, &key("q")).unwrap();
    wait_for(END);
    drop(shim);
    let stats = |ms: &[f64]| {
        let mut ms = ms.to_vec();
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| round(ms[((ms.len() - 1) as f64 * q).round() as usize], 2);
        serde_json::json!({ "p50_ms": at(0.5), "p95_ms": at(0.95), "max_ms": at(1.0) })
    };
    let quiet = ECHO_KEYS as usize;
    serde_json::json!({
        "mode": "live",
        "scenario": "echo",
        "quiet": stats(&latencies[..quiet]),
        "flooding": stats(&latencies[quiet..]),
    })
}

fn round(x: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    (x * k).round() / k
}

/// A digest of what a viewer shows: the screen without its connection
/// counters, and the scrollback.
fn digest(screen: &Screen, history: &[Row]) -> String {
    let mut hasher = DefaultHasher::new();
    let screen = Screen {
        stream_gen: 0,
        rev: 0,
        ..screen.clone()
    };
    format!("{screen:?}").hash(&mut hasher);
    history.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

// In-process

fn inproc(scenario: &str) -> serde_json::Value {
    let chunks = chunks(scenario, None);
    let mut runs = serde_json::Map::new();
    for interval_ms in [4.0, 16.0] {
        let mut core = Core::new(SIZE.0, SIZE.1);
        let mut client = ClientFrames::new(Features::ALL);
        let mut screen: Option<Screen> = None;
        let mut next_gen = 0;
        let (mut snap_time, mut frame_time, mut encode_time) =
            (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let (mut snaps, mut rows_sent, mut bytes) = (0u64, 0u64, 0u64);
        let mut feed_time = Duration::ZERO;
        let mut next = 0.0;
        let mut spare = None;
        let mut take = |core: &mut Core, screen: &mut Option<Screen>| {
            let t = Instant::now();
            let snap = Snapshot::of(core);
            snap_time += t.elapsed();
            snaps += 1;
            let t = Instant::now();
            let frame = client.frame_reusing(
                &snap,
                || {
                    next_gen += 1;
                    next_gen
                },
                spare.take(),
            );
            frame_time += t.elapsed();
            if let Some(frame) = frame {
                let t = Instant::now();
                let event = Event::Frame(frame);
                let encoded = encode_msg(&event).unwrap();
                bytes += encoded.len() as u64;
                encode_time += t.elapsed();
                let Event::Frame(frame) = event else {
                    unreachable!()
                };
                // Applied as the viewer gets it: decoding unpacks a packed
                // frame's rows.
                let Some(Event::Frame(sent)) = read_msg(&mut encoded.as_slice()).unwrap() else {
                    unreachable!()
                };
                rows_sent += sent.rows.len() as u64;
                match screen {
                    Some(s) => s.apply(&sent).unwrap(),
                    None => *screen = Screen::from_full(&sent),
                }
                spare = Some(frame);
            }
        };
        for (t, chunk) in &chunks {
            if *t >= next {
                take(&mut core, &mut screen);
                next = t + interval_ms / 1000.0;
            }
            let start = Instant::now();
            core.feed(chunk, &mut Vec::new());
            feed_time += start.elapsed();
        }
        take(&mut core, &mut screen);
        let mut history = Vec::new();
        let mut from = 0;
        loop {
            let Event::Rows {
                from_abs_line,
                rows,
                ..
            } = get_rows(&core, from, 1000)
            else {
                unreachable!()
            };
            if rows.is_empty() {
                break;
            }
            from = from_abs_line + rows.len() as u64;
            history.extend(rows);
        }
        let us = |d: Duration| round(d.as_secs_f64() * 1e6 / snaps as f64, 1);
        runs.insert(
            format!("every_{interval_ms}ms"),
            serde_json::json!({
                "snapshots": snaps,
                "snapshot_us": us(snap_time),
                "frame_us": us(frame_time),
                "encode_us": us(encode_time),
                "snapshot_total_ms": round(snap_time.as_secs_f64() * 1e3, 1),
                "frame_total_ms": round(frame_time.as_secs_f64() * 1e3, 1),
                "encode_total_ms": round(encode_time.as_secs_f64() * 1e3, 1),
                "feed_total_ms": round(feed_time.as_secs_f64() * 1e3, 1),
                "rows_sent": rows_sent,
                "mib_sent": round(bytes as f64 / (1 << 20) as f64, 2),
                "digest": digest(screen.as_ref().unwrap(), &history),
            }),
        );
    }
    serde_json::json!({ "mode": "inproc", "scenario": scenario, "runs": runs })
}

/// The PTY's `onlcr`: what a terminal reads when a program writes `data`.
fn onlcr(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 32);
    for &b in data {
        if b == b'\n' {
            out.push(b'\r');
        }
        out.push(b);
    }
    out
}

fn files(dir: &Path, kinds: &[String]) {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term, test::TermSize};
    use alacritty_terminal::vte::{self, ansi};

    struct Nop;
    impl vte::Perform for Nop {}

    // Bytes per feed: a PTY read on macOS returns about 1 KiB at a time.
    let read: usize = std::env::var("SHIM_BENCH_READ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64 << 10);
    const REPS: usize = 3;
    let default = ["cat", "dense", "scroll", "unicode", "colour", "fullscreen"];
    let kinds: Vec<&str> = if kinds.is_empty() {
        default.to_vec()
    } else {
        kinds.iter().map(String::as_str).collect()
    };
    for kind in kinds {
        let data = onlcr(&fs::read(dir.join(format!("{kind}.bin"))).unwrap());
        let mb = data.len() as f64 / 1e6;
        let best = |f: &mut dyn FnMut()| {
            (0..REPS)
                .map(|_| {
                    let t = Instant::now();
                    f();
                    t.elapsed().as_secs_f64()
                })
                .fold(f64::INFINITY, f64::min)
        };
        let bare = best(&mut || {
            let config = Config {
                scrolling_history: chasm_shim::vt::HISTORY,
                ..Config::default()
            };
            let mut term = Term::new(config, &TermSize::new(120, 40), VoidListener);
            let mut parser: ansi::Processor = ansi::Processor::new();
            for chunk in data.chunks(read) {
                parser.advance(&mut term, chunk);
            }
        });
        let core = best(&mut || {
            let mut core = Core::new(120, 40);
            let mut out = Vec::new();
            for chunk in data.chunks(read) {
                core.feed(chunk, &mut out);
                out.clear();
            }
        });
        // A frame's snapshot per 8 ms of output at 100 MB/s.
        let mut snap_s = 0.0;
        let mut snaps = 0;
        let with_snaps = best(&mut || {
            let mut core = Core::new(120, 40);
            let mut out = Vec::new();
            snap_s = 0.0;
            snaps = 0;
            for chunk in data.chunks(800_000) {
                for c in chunk.chunks(read) {
                    core.feed(c, &mut out);
                    out.clear();
                }
                let t = Instant::now();
                std::hint::black_box(chasm_shim::frames::Snapshot::of(&mut core));
                snap_s += t.elapsed().as_secs_f64();
                snaps += 1;
            }
        });
        let vte_only = best(&mut || {
            let mut parser = vte::Parser::new();
            for chunk in data.chunks(read) {
                parser.advance(&mut Nop, chunk);
            }
        });
        let rate = |s: f64| round(mb / s, 1);
        println!(
            "{}",
            serde_json::json!({
                "kind": kind,
                "mb": round(mb, 1),
                "bare_term_mbs": rate(bare),
                "core_mbs": rate(core),
                "vte_nop_mbs": rate(vte_only),
                "with_snaps_mbs": rate(with_snaps),
                "snap_ms": round(snap_s * 1e3 / snaps.max(1) as f64, 3),
            })
        );
    }
}
