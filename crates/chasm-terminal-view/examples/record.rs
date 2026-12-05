//! Records the frames the `replay` example paints: VT specimens fed through
//! the shim's terminal, one frame per line of JSON in `fixtures/`.
//!
//! `cargo run -p chasm-terminal-view --example record`

use std::path::Path;

use chasm_shim::frames::{ClientFrames, Snapshot};
use chasm_shim::vt::Core;

mod specimens;

fn record(name: &str, (cols, rows): (u16, u16), steps: Vec<Vec<u8>>) {
    let mut core = Core::new(cols, rows);
    let mut client = ClientFrames::default();
    let mut out = String::new();
    for bytes in steps {
        core.feed(&bytes, &mut Vec::new());
        let frame = client
            .frame(&Snapshot::of(&mut core), || 1)
            .expect("each step changes the screen");
        out.push_str(&serde_json::to_string(&frame).unwrap());
        out.push('\n');
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    std::fs::write(&path, out).unwrap();
    println!("wrote {}", path.display());
}

fn main() {
    record("specimen.jsonl", specimens::SPECIMEN, specimens::specimen());
    record("cursors.jsonl", specimens::CURSORS, specimens::cursors());
}
