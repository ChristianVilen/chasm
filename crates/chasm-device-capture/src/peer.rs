//! Whether the process at the other end is part of this Chasm.
//!
//! The rule:
//!
//! - The other process runs as the same user, always.
//! - A program signed by a team, as releases are, talks only to programs
//!   signed by the same team.
//! - A program without a team (built from source, signed ad hoc or with a
//!   local certificate) has nothing to hold another to. It accepts any
//!   program that has no team either and isn't Apple's, which keeps other
//!   vendors' software out but not other local builds.
//!
//! The signature is read from the kernel, which keeps what it checked when
//! the program started. The Security framework would look at the program's
//! file instead, and rejects a process whose bundle an update has replaced,
//! which is what a device shim older than the app always is. The kernel ends
//! a program at launch if its signature claims a team without proof.
//!
//! This keeps mistakes and other vendors out. It isn't a secret kept from the
//! user's own processes: any of them can run `simctl io screenshot`.

use std::ffi::{c_int, c_uint, c_void};

use mach2::message::audit_token_t;

const CS_OPS_STATUS: c_uint = 0;
const CS_OPS_TEAMID: c_uint = 14;
const CS_VALID: u32 = 0x1;
const CS_PLATFORM_BINARY: u32 = 0x0400_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    uid: u32,
    /// The kernel still vouches for the program's pages.
    valid: bool,
    apple: bool,
    team: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PeerError {
    #[error("the process belongs to another user")]
    User,
    #[error("the process has no valid code signature")]
    Invalid,
    #[error("the process is signed by {found}, not by {expected}")]
    Team { found: String, expected: String },
}

/// Whether this process may talk to the one that sent a message.
pub fn check(sender: &audit_token_t) -> Result<(), PeerError> {
    judge(&Identity::own(), &Identity::of(sender))
}

fn judge(own: &Identity, peer: &Identity) -> Result<(), PeerError> {
    if peer.uid != own.uid {
        return Err(PeerError::User);
    }
    if !peer.valid {
        return Err(PeerError::Invalid);
    }
    if own.team == peer.team && !peer.apple {
        return Ok(());
    }
    let name = |identity: &Identity| match &identity.team {
        _ if identity.apple => "Apple".to_owned(),
        Some(team) => format!("team {team}"),
        None => "no team".to_owned(),
    };
    Err(PeerError::Team {
        found: name(peer),
        expected: name(own),
    })
}

impl Identity {
    fn of(token: &audit_token_t) -> Self {
        // `audit_token_to_euid` and `audit_token_to_pid`.
        let (uid, pid) = (token.val[1], token.val[5] as c_int);
        Self::read(uid, |op, data, len| {
            // SAFETY: a buffer of `len` bytes; the token names one process
            // for good, however pids are reused.
            unsafe { csops_audittoken(pid, op, data, len, token) == 0 }
        })
    }

    fn own() -> Self {
        // SAFETY: no preconditions; `csops` gets a buffer of `len` bytes.
        unsafe {
            Self::read(libc::geteuid(), |op, data, len| {
                csops(libc::getpid(), op, data, len) == 0
            })
        }
    }

    fn read(uid: u32, query: impl Fn(c_uint, *mut c_void, usize) -> bool) -> Self {
        let mut flags = 0u32;
        let known = query(CS_OPS_STATUS, (&raw mut flags).cast(), size_of::<u32>());
        // The answer is a blob: a type and a big-endian length, then a string.
        let mut blob = [0u8; 128];
        let team = query(CS_OPS_TEAMID, blob.as_mut_ptr().cast(), blob.len())
            .then(|| blob[8..].split(|b| *b == 0).next().unwrap_or_default())
            .filter(|team| !team.is_empty())
            .map(|team| String::from_utf8_lossy(team).into_owned());
        Self {
            uid,
            valid: known && flags & CS_VALID != 0,
            apple: flags & CS_PLATFORM_BINARY != 0,
            team,
        }
    }
}

unsafe extern "C" {
    fn csops(pid: c_int, op: c_uint, data: *mut c_void, len: usize) -> c_int;
    fn csops_audittoken(
        pid: c_int,
        op: c_uint,
        data: *mut c_void,
        len: usize,
        token: *const audit_token_t,
    ) -> c_int;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(team: Option<&str>) -> Identity {
        Identity {
            uid: 501,
            valid: true,
            apple: false,
            team: team.map(str::to_owned),
        }
    }

    #[test]
    fn teams_talk_among_themselves_and_local_builds_among_themselves() {
        let (ours, theirs, local) = (
            identity(Some("OURS")),
            identity(Some("THEIRS")),
            identity(None),
        );
        assert_eq!(judge(&ours, &ours), Ok(()));
        assert_eq!(judge(&local, &local), Ok(()));
        for (own, peer) in [(&ours, &theirs), (&ours, &local), (&local, &ours)] {
            assert!(matches!(judge(own, peer), Err(PeerError::Team { .. })));
        }
    }

    #[test]
    fn another_user_an_invalid_signature_and_apples_tools_are_refused() {
        let own = identity(None);
        let other_user = Identity {
            uid: 502,
            ..own.clone()
        };
        assert_eq!(judge(&own, &other_user), Err(PeerError::User));
        let invalid = Identity {
            valid: false,
            ..own.clone()
        };
        assert_eq!(judge(&own, &invalid), Err(PeerError::Invalid));
        let apple = Identity {
            apple: true,
            ..own.clone()
        };
        assert!(matches!(judge(&own, &apple), Err(PeerError::Team { .. })));
    }

    #[test]
    fn the_kernel_knows_this_process() {
        let own = Identity::own();
        assert!(own.valid);
        assert!(!own.apple);
    }
}
