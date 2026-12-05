//! Records the frames the `replay` example paints: VT specimens fed through
//! the shim's terminal, one frame per line of JSON in `fixtures/`.
//!
//! `cargo run -p chasm-terminal-view --example record`

use std::fmt::Write as _;
use std::path::Path;

use chasm_shim::frames::{ClientFrames, Snapshot};
use chasm_shim::vt::Core;

/// A label column, then the sample, then a bar at a fixed column: a sample
/// that drifts off the grid moves its bar.
fn line(out: &mut String, label: &str, sample: &str) {
    write!(out, "\x1b[0m{label:<8}{sample}\x1b[0m\x1b[71G|\r\n").unwrap();
}

fn specimen() -> Vec<Vec<u8>> {
    let mut s = String::new();
    s.push_str("\x1b[1mchasm terminal-view specimen\x1b[0m\r\n");
    line(
        &mut s,
        "ascii",
        "The quick brown fox jumps over the lazy dog 0123456789",
    );
    line(&mut s, "box", "┌──────┬──────┐ ╔═══╗ ╭───╮ ░▒▓█ ▁▂▃▄▅▆▇█");
    line(&mut s, "", "│ grid │ 格子 │ ║ ║ ║ │   │ ━━━ ┃┃");
    line(&mut s, "", "└──────┴──────┘ ╚═══╝ ╰───╯");
    line(&mut s, "cjk", "中文字符 日本語のテキスト 한국어");
    line(
        &mut s,
        "combine",
        "e\u{301} a\u{308} n\u{303} o\u{302}\u{323} Z\u{335} ก\u{e34}\u{e48} x\u{20db}",
    );
    line(&mut s, "emoji", "😀 🚀 👍 ❤\u{fe0f} 🦀 ✅ ⭐ 🎉");
    line(
        &mut s,
        "nerd",
        "\u{e0a0} \u{f07b} \u{e7a8} \u{f489} \u{f120} \u{f0e7} \u{e702} \u{f09b} \u{f0c7}",
    );
    let mut ansi = String::new();
    for i in 0..16 {
        write!(ansi, "\x1b[48;5;{i}m  ").unwrap();
    }
    for i in 232..=255 {
        write!(ansi, "\x1b[48;5;{i}m ").unwrap();
    }
    line(&mut s, "256", &ansi);
    let mut cube = String::new();
    for i in (16..232).step_by(4) {
        write!(cube, "\x1b[48;5;{i}m ").unwrap();
    }
    line(&mut s, "cube", &cube);
    let mut rgb = String::new();
    for i in 0..62u32 {
        let (r, g, b) = (255 - i * 4, 40 + i * 3, i * 4);
        write!(rgb, "\x1b[48;2;{r};{g};{b}m ").unwrap();
    }
    line(&mut s, "rgb", &rgb);
    line(
        &mut s,
        "attrs",
        "\x1b[1mbold\x1b[0m \x1b[3mitalic\x1b[0m \x1b[1;3mboth\x1b[0m \x1b[2mdim\x1b[0m \
         \x1b[7minverse\x1b[0m \x1b[9mstrike\x1b[0m [\x1b[8mhidden\x1b[0m] \
         \x1b[7;38;5;33mblue inv\x1b[0m",
    );
    line(
        &mut s,
        "fg",
        "\x1b[31mred \x1b[32mgreen \x1b[94mbright \x1b[38;5;208m208 \
         \x1b[38;2;180;120;255mtruecolor \x1b[1;38;2;255;210;0mbold-rgb",
    );
    line(
        &mut s,
        "under",
        "\x1b[4msingle\x1b[0m \x1b[4:2mdouble\x1b[0m \x1b[4:3mcurl\x1b[0m \
         \x1b[4:4mdotted\x1b[0m \x1b[4:5mdashed\x1b[0m \x1b[4;58;5;46mgreen line\x1b[0m",
    );
    line(
        &mut s,
        "curl",
        "\x1b[4:3;58:2::255:80:80merror\x1b[0m \x1b[4:3;58:5:214mwarning\x1b[0m \
         \x1b[4:3;58:2::80:160:255minfo   spans\x1b[0m \
         \x1b[4:3;48;5;52;58:2::255:200:0mon bg\x1b[0m \x1b[4:3;58:2::255:80:80m中文\x1b[0m",
    );
    line(&mut s, "delta", "this row is rewritten by the next frame");
    s.push_str("cursor  中文 \x1b[9G");

    let rewrite =
        "\x1b[17;1H\x1b[2K\x1b[0mdelta   rewritten: one row changed \u{2713}\x1b[71G|\x1b[18;9H";
    // Palette entry 1 (red) turned orange.
    let palette = "\x1b]4;1;rgb:ff/99/33\x1b\\";
    vec![s.into_bytes(), rewrite.into(), palette.into()]
}

/// One small screen, its cursor on a wide cell in each cursor shape, then
/// a block on inverse text.
fn cursors() -> Vec<Vec<u8>> {
    vec![
        "ab中c\x1b[7mde\x1b[0m\x1b[3G\x1b[2 q".into(),
        "\x1b[4 q".into(),
        "\x1b[6 q".into(),
        "\x1b[2 q\x1b[6G".into(),
    ]
}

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
    record("specimen.jsonl", (80, 19), specimen());
    record("cursors.jsonl", (8, 1), cursors());
}
