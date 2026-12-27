//! Prints the events a run's Claude Code stdout decodes to, one per line
//! with the `out.bin` offset of the line it came from.
//!
//! cargo run -p chasm-claude --example decode -- PATH/out.bin
//!
//! Next to an `out.bin`, `out.idx` gives each line's time, `exit.json` ends
//! the run, and the directory's name, if a number, is the run's. Without
//! `exit.json` the run is still going, and a last line without its newline
//! is left for later. Any other file, such as a captured stdout, is decoded
//! as run 1 with time 0, to the end. The output of a run that ended may be
//! compressed: `zstd -dk PATH/out.bin.zst` puts an `out.bin` beside it.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use chasm_claude::Mapper;
use chasm_model::{CanonicalEvent, RunOutcome, RunSeq};
use chasm_run::lines::{LineSplitter, Record};
use chasm_run::session_dir::{ExitInfo, IdxRecord, read_json, scan_log};

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: decode PATH/out.bin");
        return ExitCode::from(2);
    };
    match run(path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(path: PathBuf) -> std::io::Result<()> {
    let stdout = fs::read(&path)?;
    let dir = path.parent().filter(|_| path.ends_with("out.bin"));
    // Each line's time, by the offset just past it.
    let times: Vec<IdxRecord> = match dir {
        Some(dir) => scan_log(&dir.join("out.idx"))?.records,
        None => Vec::new(),
    };
    let exit: Option<ExitInfo> = match dir {
        Some(dir) => read_json(dir, "exit.json")?,
        None => None,
    };
    let run = dir
        .and_then(|dir| dir.file_name()?.to_str()?.parse().ok())
        .map_or(RunSeq(1), RunSeq);
    let time = |end: u64| {
        times
            .binary_search_by_key(&end, |record| record.out_offset)
            .map_or(0, |i| times[i].wall_ms as i64)
    };
    let print = |at: &str, events: Vec<CanonicalEvent>| {
        for event in events {
            println!(
                "{at} {}",
                serde_json::to_string(&event).expect("events serialize")
            );
        }
    };

    let mut mapper = Mapper::new(run);
    let mut splitter = LineSplitter::default();
    splitter.push(&stdout, |offset, record| match record {
        Record::Line(line) => {
            let at_ms = time(offset + line.len() as u64);
            print(&format!("out:{offset}"), mapper.line(offset, line, at_ms));
        }
        Record::Oversized { len, .. } => eprintln!("out:{offset}: {len} bytes, over the limit"),
    });
    if let Some((offset, Record::Line(tail))) = splitter.tail()
        && (dir.is_none() || exit.is_some())
    {
        let tail = tail.to_vec();
        print(&format!("out:{offset}"), mapper.line(offset, &tail, 0));
    }
    if let Some(exit) = exit {
        let outcome = RunOutcome::Exited {
            status: exit.status,
            signal: exit.signal,
        };
        print("exit", mapper.end(outcome));
    }
    Ok(())
}
