//! Ending quietly when stdout is closed, as `chasm agent list | head`
//! leaves it: chasm dies of SIGPIPE, as other CLIs do, with no message or
//! crash report. SIGPIPE stays ignored otherwise, so a write to a chasmd
//! socket whose chasmd went fails with an error instead.

use std::io;

/// Ends the process on a panic from printing to a closed stdout before
/// the hooks set so far, such as the crash report's, see it.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = (payload.downcast_ref::<&str>().copied())
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
        if message.is_some_and(|m| m.starts_with("failed printing to stdout")) && closed() {
            die();
        }
        previous(info);
    }));
}

/// Ends the process if `error` is a broken pipe and stdout is closed.
pub fn check(error: &anyhow::Error) {
    let broken = error.chain().any(|e| {
        e.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
    });
    if broken && closed() {
        die();
    }
}

/// Whether nothing reads stdout any more: a pipe or socket whose other
/// end is closed.
#[cfg(unix)]
fn closed() -> bool {
    let mut fd = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid pollfd, no wait.
    let n = unsafe { libc::poll(&mut fd, 1, 0) };
    n == 1 && fd.revents & (libc::POLLHUP | libc::POLLERR) != 0
}

#[cfg(unix)]
fn die() -> ! {
    // SAFETY: restoring the default action and raising the signal touch
    // no Rust state; the process ends at the raise.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        libc::raise(libc::SIGPIPE);
    }
    std::process::exit(128 + libc::SIGPIPE)
}
#[cfg(windows)]
fn closed() -> bool {
    false
}
#[cfg(windows)]
fn die() -> ! {
    std::process::exit(1)
}
