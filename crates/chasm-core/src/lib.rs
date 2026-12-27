//! Shared, UI-free building blocks for chasm's binaries.

// Children start through spawn (see clippy.toml), except in tests.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod app_instance;
pub mod attachments;
pub mod channel;
pub mod clock;
pub mod crash;
pub mod daemon;
pub mod fds;
pub mod files;
pub mod fuzzy;
pub mod ipc;
pub mod new_project;
pub mod os;
pub mod pictures;
pub mod project_files;
pub mod remote;
pub mod revision;
pub mod skill;
pub mod spawn;
pub mod test_time;
pub mod text;

/// Common binary entry point. `BINARY --version` prints `BINARY BUILD_ID`
/// and exits, without starting a daemon, shim or window: the Linux
/// installer and the updater probe every staged executable with it before
/// publishing it.
pub fn startup(binary: &'static str, build_id: &'static str) {
    #[cfg(windows)]
    spawn::isolate_stdio();
    if std::env::args_os().skip(1).eq(["--version"]) {
        println!("{binary} {build_id}");
        std::process::exit(0);
    }
    if let Err(e @ channel::ChannelError::StableInTest) = channel::ChannelPaths::current() {
        eprintln!("{binary}: {e}");
        std::process::exit(1);
    }
    crash::install(binary, build_id);
}

/// Linux follows the running inode through a directory exchange and reports
/// a deleted path after cleanup. Channel resolution at startup captures the
/// original pathname, where the next app and its companions will be.
pub fn executable() -> std::io::Result<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        static EXE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        if let Some(path) = EXE.get() {
            return Ok(path.clone());
        }
        let path = std::env::current_exe()?;
        Ok(EXE.get_or_init(|| path).clone())
    }
    #[cfg(not(target_os = "linux"))]
    std::env::current_exe()
}

/// Names, in an agent run's environment, the chasm session the run belongs
/// to: what `chasm agent` run by the agent marks as the caller, and names as
/// the sender of the prompts it sends.
pub const SESSION_ENV: &str = "CHASM_SESSION";
/// Names, in an agent run's environment, the worktree that owns the
/// session's directory, as git lists it: where `chasm terminal create` run by
/// the agent puts its terminal.
pub const WORKTREE_ENV: &str = "CHASM_WORKTREE";
