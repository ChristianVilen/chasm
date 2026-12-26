/// Writes a line to the shim's stderr, which is `shim.log` in the run's
/// directory. Unlike `eprintln!`, never panics. Never give it what a client
/// or the device sent: that may hold a secret.
macro_rules! log {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "chasm-device-shim: {}", format_args!($($arg)*));
    }};
}
