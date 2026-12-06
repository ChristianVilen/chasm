//! Builds the index over this machine's history and times queries typed
//! one keystroke at a time.
//!
//! `cargo run --release -p chasm-history --example history-bench -- INDEX
//! [--readers N] [QUERY...]`
//!
//! INDEX is the index file to build or update; a second run over the same
//! file reads only what changed since. Each query is timed at every
//! prefix, as a palette sends it while the user types.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use chasm_history::index::{Index, Searcher, SyncOptions};

const DEFAULT_QUERIES: &[&str] = &[
    "fix the bug",
    "workmux",
    "sqlite fts5",
    "release notes",
    "tmux sidebar",
    "error",
    "the",
    "notification permission",
    "zstd",
    "palette",
    "xyzzy plugh",
];

fn main() {
    let mut args = std::env::args().skip(1);
    let index_path = PathBuf::from(
        args.next()
            .expect("usage: history-bench INDEX [--readers N] [QUERY...]"),
    );
    let mut readers = 4;
    let mut queries = Vec::new();
    while let Some(a) = args.next() {
        if a == "--readers" {
            readers = args
                .next()
                .and_then(|n| n.parse().ok())
                .expect("--readers N");
        } else {
            queries.push(a);
        }
    }
    if queries.is_empty() {
        queries = DEFAULT_QUERIES.iter().map(|q| (*q).to_owned()).collect();
    }

    let mut index = Index::open(&index_path, chasm_history::adapters()).expect("open index");
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let mut last = Instant::now();
    let stats = index
        .sync(SyncOptions {
            readers,
            stop: &stop,
            progress: &mut |done, total| {
                if last.elapsed().as_secs() >= 5 {
                    eprintln!("  {done}/{total} files, {:.0?}", started.elapsed());
                    last = Instant::now();
                }
            },
        })
        .expect("sync");
    let took = started.elapsed();
    let searcher = Searcher::open(&index_path).expect("open searcher");
    let (sessions, items) = searcher.counts().expect("counts");
    let size: u64 = ["", "-wal"]
        .iter()
        .filter_map(|s| {
            let mut p = index_path.as_os_str().to_owned();
            p.push(s);
            std::fs::metadata(PathBuf::from(p)).ok()
        })
        .map(|m| m.len())
        .sum();
    println!(
        "sync: {took:.2?}; {} files seen, {} unchanged, {} appended, {} replaced, {} removed, {} failed; \
         {} items added from {:.1} MB read",
        stats.files,
        stats.unchanged,
        stats.appended,
        stats.replaced,
        stats.removed,
        stats.failed,
        stats.items,
        stats.bytes as f64 / 1e6
    );
    println!(
        "index: {sessions} sessions, {items} messages, {:.0} MB",
        size as f64 / 1e6
    );

    // Warm the page cache as a long-running chasmd would have it.
    for q in &queries {
        let _ = searcher.search(q, 30);
    }
    let mut times = Vec::new();
    let mut slowest = (0.0, String::new());
    for q in &queries {
        let chars: Vec<char> = q.chars().collect();
        for n in 1..=chars.len() {
            let prefix: String = chars[..n].iter().collect();
            let t = Instant::now();
            let hits = searcher.search(&prefix, 30).expect("search");
            let ms = t.elapsed().as_secs_f64() * 1e3;
            if ms > slowest.0 {
                slowest = (ms, format!("{prefix:?} ({} hits)", hits.len()));
            }
            times.push(ms);
        }
        let hits = searcher.search(q, 30).expect("search");
        println!(
            "{q:?}: {} hits; first: {:?}",
            hits.len(),
            hits.first().map(|h| &h.title)
        );
    }
    times.sort_by(f64::total_cmp);
    let pct = |p: f64| times[((times.len() as f64 - 1.0) * p).round() as usize];
    println!(
        "latency over {} keystrokes: p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms at {}",
        times.len(),
        pct(0.50),
        pct(0.95),
        slowest.0,
        slowest.1
    );
}
