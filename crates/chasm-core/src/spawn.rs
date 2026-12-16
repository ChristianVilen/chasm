//! Starting child processes one at a time in a multithreaded process.
//!
//! A child started with fork holds a copy of every descriptor its parent
//! had open until it execs, and on macOS a pipe's close-on-exec flag is
//! set only after the pipe is made. So a child one thread forks while
//! another thread is starting a child with pipes can hold that child's
//! pipe ends open: briefly, until it execs, or for its whole life if the
//! fork came before the flag was set. Whoever reads the pipe then sees no
//! end of file after the child exits.
//!
//! Every child started through this module is started under one lock, and
//! [`Command::spawn`] returns only once the child has exec'd, so no child
//! started here holds the pipes [`Command`] made for another. A process
//! must start all its children here for that to hold. Descriptors made
//! elsewhere while a child starts, such as sockets, may still be inherited.

use std::io;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

/// Escape a parent's job when it allows breakaway. A restrictive job
/// can deny that flag even when ordinary child creation is allowed.
#[cfg(windows)]
pub fn detached(cmd: &mut Command) -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
    };
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
    match spawn(cmd) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            crate::os::detach(cmd);
            spawn(cmd)
        }
        result => result,
    }
}

/// Clear the inherited signal mask in the child before exec. A parent
/// that blocks stop signals for a signal thread can use this to let
/// those signals reach the child.
#[cfg(windows)]
pub fn reset_signal_mask(_: &mut Command) {}
#[cfg(unix)]
pub fn reset_signal_mask(cmd: &mut Command) {
    // SAFETY: The callback captures nothing and calls only the
    // async-signal-safe sigemptyset and sigprocmask.
    unsafe {
        cmd.pre_exec(|| {
            let mut none = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
}

/// [`Command::spawn`], with no other child of this process starting
/// meanwhile.
#[allow(clippy::disallowed_methods)]
pub fn spawn(cmd: &mut Command) -> io::Result<Child> {
    // A panic while it was held leaves nothing half done.
    let _only = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    cmd.spawn()
}

/// [`Command::output`], started as [`spawn`] starts a child: stdin is
/// `/dev/null`, and stdout and stderr are captured, whatever `cmd` set.
pub fn output(cmd: &mut Command) -> io::Result<Output> {
    spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?
    .wait_with_output()
}

/// [`Command::status`], started as [`spawn`] starts a child.
pub fn status(cmd: &mut Command) -> io::Result<ExitStatus> {
    spawn(cmd)?.wait()
}
