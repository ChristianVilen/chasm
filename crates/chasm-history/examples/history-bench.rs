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

use chasm_history::index::{Index, Order, Searcher, SyncOptions};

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
            .expect("usage: history-bench INDEX [--readers N] [--no-sync] [QUERY...]"),
    );
    let mut readers = 4;
    let mut sync = true;
    let mut queries = Vec::new();
    while let Some(a) = args.next() {
        if a == "--readers" {
            readers = args
                .next()
                .and_then(|n| n.parse().ok())
                .expect("--readers N");
        } else if a == "--no-sync" {
            sync = false;
        } else {
            queries.push(a);
        }
    }
    if queries.is_empty() {
        queries = DEFAULT_QUERIES.iter().map(|q| (*q).to_owned()).collect();
    }

    if sync {
        sync_index(&index_path, readers);
    }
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
        "index: {sessions} sessions, {items} messages, {:.0} MB",
        size as f64 / 1e6
    );
    let keystrokes = |queries: &[String]| -> Vec<String> {
        let mut out = Vec::new();
        for q in queries {
            let chars: Vec<char> = q.chars().collect();
            out.extend((1..=chars.len()).map(|n| chars[..n].iter().collect::<String>()));
        }
        out
    };
    // Warm the page cache as a long-running chasmd would have it.
    for q in &queries {
        let _ = searcher.search(q, 30);
    }
    latency("search", &keystrokes(&queries), |q| {
        searcher.search(q, 30).expect("search").len()
    });
    for q in &queries {
        let hits = searcher.search(q, 30).expect("search");
        println!(
            "{q:?}: {} hits; first: {:?}",
            hits.len(),
            hits.first().map(|h| &h.title)
        );
    }
    let filter = chasm_history::index::Filter::default();
    latency("browse, first page of 50", &keystrokes(&queries), |q| {
        searcher
            .browse_with_titles(q, &filter, Order::Best, None, 50, &[])
            .expect("browse")
            .hits
            .len()
    });
    // Each letter, as the first key typed into History, five times over.
    let letters: Vec<String> = (0..5).flat_map(|_| ('a'..='z').map(String::from)).collect();
    latency("browse, one letter, first page of 50", &letters, |q| {
        searcher
            .browse_with_titles(q, &filter, Order::Best, None, 50, &[])
            .expect("browse")
            .hits
            .len()
    });
    // Every page of the unfiltered list.
    let t = Instant::now();
    let (mut pages, mut after) = (0, None);
    loop {
        let page = searcher.browse("", &filter, after, 50).expect("browse");
        pages += 1;
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    println!("browse: all {pages} pages of 50 in {:.1?}", t.elapsed());
}

/// Times `run` over each query, printing percentiles.
fn latency(what: &str, queries: &[String], mut run: impl FnMut(&str) -> usize) {
    let mut times = Vec::new();
    let mut slowest = (0.0, String::new());
    for q in queries {
        let t = Instant::now();
        let n = run(q);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        if ms > slowest.0 {
            slowest = (ms, format!("{q:?} ({n} hits)"));
        }
        times.push(ms);
    }
    times.sort_by(f64::total_cmp);
    let pct = |p: f64| times[((times.len() as f64 - 1.0) * p).round() as usize];
    println!(
        "{what}: latency over {} keystrokes: p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms at {}",
        times.len(),
        pct(0.50),
        pct(0.95),
        slowest.0,
        slowest.1
    );
}

fn sync_index(index_path: &std::path::Path, readers: usize) {
    let mut index = Index::open(index_path, chasm_history::adapters()).expect("open index");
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
}
