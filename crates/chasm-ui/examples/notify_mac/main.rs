//! Exercises `chasm_ui::notify` by hand: opt in, post, click, and set the
//! Dock badge. Notifications need an app bundle; `scripts/dev-bundle
//! notify-example` builds one and opens it. Run unbundled with
//! `cargo run -p chasm-ui --example notify_mac` to check the fallback.
//!
//! Every event is also appended to `~/Library/Logs/chasm-notify-mac.log`,
//! where a click that cold-launched the app can be checked.

#[cfg(target_os = "macos")]
mod probe;

#[cfg(target_os = "macos")]
fn main() {
    probe::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("notify_mac needs macOS");
}
