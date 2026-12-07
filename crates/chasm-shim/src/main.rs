//! `chasm-shim --agent <session-dir>` runs an agent CLI on pipes;
//! `chasm-shim --pty <session-dir>` runs a program on a PTY.

use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: chasm-shim (--agent | --pty) <session-dir>";

fn main() -> ExitCode {
    chasm_core::crash::install("chasm-shim", chasm_build::BUILD_ID);
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [mode, dir] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let result = match mode.to_str() {
        Some("--agent") => chasm_shim::agent::run(Path::new(dir)),
        Some("--pty") => chasm_shim::pty::run(Path::new(dir)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("chasm-shim: {e}");
            ExitCode::FAILURE
        }
    }
}
