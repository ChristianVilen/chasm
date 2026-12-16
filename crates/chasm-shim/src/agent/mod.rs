#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::run;

#[cfg(windows)]
pub fn run(_: &std::path::Path) -> Result<(), String> {
    Err("--agent is not supported on Windows yet".into())
}
