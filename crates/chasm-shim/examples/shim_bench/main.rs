#[cfg(unix)]
mod unix;

#[cfg(unix)]
use unix::main;

#[cfg(windows)]
fn main() -> Result<(), &'static str> {
    Err("shim_bench is not supported on Windows yet")
}
