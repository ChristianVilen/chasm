//! Times [`Mapper`] over recorded Claude Code stdout, per line and per
//! kind of frame, with the allocations each kind makes.
//!
//! cargo run --profile perf -p chasm-claude --example mapper_bench -- [--reps N] FILE...
//!
//! Each FILE (a captured stdout or a run's `out.bin`) is decoded as its own
//! run, from its first line, `--reps` times (default 5). Lines are split
//! and classified before timing; the timed region is `Mapper::line` alone,
//! with its events dropped. The table reports, per frame kind, the lines,
//! bytes, the median over reps of the total time, the time per line and
//! the allocations and allocated bytes per line (from the last rep).

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chasm_claude::Mapper;
use chasm_model::RunSeq;
use chasm_run::lines::{LineSplitter, Record};
use serde_json::Value;

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// A frame's kind: its `type`, then `subtype` or the stream event's type,
/// and a delta's type.
fn kind(line: &[u8]) -> String {
    let Ok(frame) = serde_json::from_slice::<Value>(line) else {
        return "(not json)".into();
    };
    let mut kind = frame["type"].as_str().unwrap_or("?").to_owned();
    let event = &frame["event"];
    if let Some(sub) = frame["subtype"].as_str() {
        kind = format!("{kind}/{sub}");
    } else if let Some(ty) = event["type"].as_str() {
        kind = format!("{kind}/{ty}");
        if let Some(delta) = event["delta"]["type"].as_str() {
            kind = format!("{kind}/{delta}");
        }
    }
    kind
}

#[derive(Default)]
struct Row {
    lines: u64,
    bytes: u64,
    times: Vec<Duration>,
    allocs: u64,
    alloc_bytes: u64,
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let mut reps = 5;
    let mut files = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--reps" {
            reps = args.next().and_then(|n| n.parse().ok()).expect("--reps N");
        } else {
            files.push(arg);
        }
    }
    if files.is_empty() {
        eprintln!("usage: mapper_bench [--reps N] FILE...");
        std::process::exit(2);
    }
    // (offset, line, kind) per file.
    let runs: Vec<Vec<(u64, Vec<u8>, String)>> = files
        .iter()
        .map(|path| {
            let bytes = std::fs::read(path).expect("readable file");
            let mut lines = Vec::new();
            let mut splitter = LineSplitter::default();
            splitter.push(&bytes, |offset, record| {
                if let Record::Line(line) = record {
                    lines.push((offset, line.to_vec(), kind(line)));
                }
            });
            lines
        })
        .collect();
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    let mut totals = Vec::new();
    let mut events = 0u64;
    for rep in 0..reps {
        let mut rep_times: BTreeMap<&str, Duration> = BTreeMap::new();
        let mut total = Duration::ZERO;
        let last = rep + 1 == reps;
        for lines in &runs {
            let mut mapper = Mapper::new(RunSeq(1));
            for (offset, line, kind) in lines {
                let (a0, b0) = (
                    ALLOCS.load(Ordering::Relaxed),
                    BYTES.load(Ordering::Relaxed),
                );
                let t0 = Instant::now();
                let out = mapper.line(*offset, line, 0);
                let t = t0.elapsed();
                let (a1, b1) = (
                    ALLOCS.load(Ordering::Relaxed),
                    BYTES.load(Ordering::Relaxed),
                );
                if last {
                    events += out.len() as u64;
                }
                drop(out);
                total += t;
                *rep_times.entry(kind).or_default() += t;
                if last {
                    let row = rows.entry(kind.clone()).or_default();
                    row.lines += 1;
                    row.bytes += line.len() as u64;
                    row.allocs += a1 - a0;
                    row.alloc_bytes += b1 - b0;
                }
            }
        }
        totals.push(total);
        for (kind, t) in rep_times {
            rows.entry(kind.to_owned()).or_default().times.push(t);
        }
    }
    let median = |v: &mut Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    let lines: u64 = rows.values().map(|r| r.lines).sum();
    let bytes: u64 = rows.values().map(|r| r.bytes).sum();
    let allocs: u64 = rows.values().map(|r| r.allocs).sum();
    let alloc_bytes: u64 = rows.values().map(|r| r.alloc_bytes).sum();
    let total = median(&mut totals);
    println!(
        "{:<52} {:>6} {:>10} {:>9} {:>8} {:>8} {:>10}",
        "kind", "lines", "bytes", "ms", "ns/line", "allocs", "B alloc"
    );
    let mut sorted: Vec<_> = rows.into_iter().collect();
    sorted.sort_by_key(|(_, r)| std::cmp::Reverse(r.times.iter().sum::<Duration>()));
    for (kind, mut row) in sorted {
        let t = median(&mut row.times);
        println!(
            "{:<52} {:>6} {:>10} {:>9.2} {:>8.0} {:>8.1} {:>10.0}",
            kind,
            row.lines,
            row.bytes,
            t.as_secs_f64() * 1e3,
            t.as_nanos() as f64 / row.lines as f64,
            row.allocs as f64 / row.lines as f64,
            row.alloc_bytes as f64 / row.lines as f64,
        );
    }
    println!(
        "{:<52} {:>6} {:>10} {:>9.2} {:>8.0} {:>8.1} {:>10.0}",
        "TOTAL",
        lines,
        bytes,
        total.as_secs_f64() * 1e3,
        total.as_nanos() as f64 / lines as f64,
        allocs as f64 / lines as f64,
        alloc_bytes as f64 / lines as f64,
    );
    println!(
        "events {events}, {:.0} MB/s",
        bytes as f64 / total.as_secs_f64() / 1e6
    );
}
