//! What chasmd logs, which goes to a file.

/// As std's, but a line that can't be written, as on a full disk, is lost
/// rather than a panic of the thread that logged it.
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}
