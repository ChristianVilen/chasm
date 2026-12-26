//! Telling apart why `ssh` couldn't log in to a server, from what it
//! printed.

/// Why `ssh`, run without prompts and with strict host key checking,
/// couldn't log in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshFailure {
    /// No known_hosts file has a key for the server.
    UnknownHostKey,
    /// The server's key isn't the one known_hosts has for it, under the
    /// name `host` if `ssh` said which.
    HostKeyChanged { host: Option<String> },
    /// The server takes keys, but none that `ssh` could use. A key locked
    /// by a passphrase looks the same as one the server doesn't know.
    KeyRefused,
    /// The server takes no keys, only a password.
    PasswordOnly,
    /// The server, or one on the way to it, couldn't be reached.
    Unreachable,
}

impl SshFailure {
    /// What the `ssh` that printed `stderr` failed for, if it says.
    pub fn of(stderr: &str) -> Option<Self> {
        let lines = || stderr.lines().map(str::trim);
        // A changed and an unknown key both end in "Host key verification
        // failed.", so that line alone says neither. It must come last,
        // but for what follows a jump host's: a server whose key was fine
        // can print anything before the login fails.
        let unverified = lines()
            .rfind(|l| !l.is_empty() && !l.starts_with("Connection closed by UNKNOWN port "))
            == Some("Host key verification failed.");
        if unverified && lines().any(|l| l.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")) {
            let host = lines().find_map(|l| {
                let (_, rest) = l.split_once("ost key for ")?;
                let (host, _) = rest.split_once(" has changed and you have requested")?;
                Some(host.to_owned())
            });
            return Some(Self::HostKeyChanged { host });
        }
        if unverified && lines().any(|l| l.contains(" host key is known for ")) {
            return Some(Self::UnknownHostKey);
        }
        // `user@host: Permission denied (publickey,password).` lists what
        // the server still takes. A remote command's own "Permission
        // denied" has no list.
        if let Some(methods) = lines().find_map(|l| {
            let (_, rest) = l.split_once(": Permission denied (")?;
            rest.strip_suffix(").")
        }) {
            // The key was right, and the server wants more than that.
            if lines().any(|l| l.contains("with partial success")) {
                return None;
            }
            let takes = |method| methods.split(',').any(|m| m == method);
            if takes("publickey") {
                return Some(Self::KeyRefused);
            }
            return (takes("password") || takes("keyboard-interactive"))
                .then_some(Self::PasswordOnly);
        }
        let unreachable = lines().any(|l| {
            l.starts_with("ssh: Could not resolve hostname ")
                || l.starts_with("ssh: connect to host ")
                || l == "stdio forwarding failed"
                || l.starts_with("Connection timed out during banner exchange")
        });
        unreachable.then_some(Self::Unreachable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Printed by OpenSSH 10.5 on macOS and 10.6 on Linux, run with the
    // options of `build_ssh_command` against an sshd on loopback, with
    // paths and the account renamed.
    const UNKNOWN: &str = "No ED25519 host key is known for [127.0.0.1]:42731 and you have requested strict checking.\r\nHost key verification failed.\r\n";
    const CHANGED: &str = "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r
@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r
IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\r
Someone could be eavesdropping on you right now (man-in-the-middle attack)!\r
It is also possible that a host key has just been changed.\r
The fingerprint for the ED25519 key sent by the remote host is
SHA256:LMVF0Rk93UwgSHeLzezX44NKX2wg5e8Rz8PWh8UTWco.\r
Please contact your system administrator.\r
Add correct host key in /home/dev/.ssh/known_hosts to get rid of this message.\r
Offending ED25519 key in /home/dev/.ssh/known_hosts:1\r
Host key for [127.0.0.1]:42731 has changed and you have requested strict checking.\r
Host key verification failed.\r
";
    const REVOKED: &str = "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r
@       WARNING: REVOKED HOST KEY DETECTED!               @\r
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r
The ED25519 host key for [127.0.0.1]:42731 is marked as revoked.\r
This could mean that a stolen key is being used to\r
impersonate this host.\r
ED25519 host key for [127.0.0.1]:42731 was revoked and you have requested strict checking.\r
Host key verification failed.\r
";
    /// The same for a key the server doesn't know and one locked by a
    /// passphrase.
    const KEY_REFUSED: &str = "dev@127.0.0.1: Permission denied (publickey).\r\n";
    const PASSWORD_ONLY: &str = "dev@127.0.0.1: Permission denied (password).\r\n";
    const UNREACHABLE: [&str; 7] = [
        "ssh: connect to host 127.0.0.1 port 42739: Connection refused\r\n",
        "ssh: connect to host 192.0.2.1 port 22: Operation timed out\r\n",
        "ssh: connect to host 192.0.2.1 port 22: Connection timed out\r\n",
        "ssh: Could not resolve hostname no-such-host.invalid: nodename nor servname provided, or not known\r\n",
        "ssh: Could not resolve hostname no-such-host.invalid: Name or service not known\r\n",
        "ssh: Could not resolve hostname no-such-jump.invalid: Name or service not known\r\nConnection closed by UNKNOWN port 65535\r\n",
        "channel 0: open failed: connect failed: Connection refused\r\nstdio forwarding failed\r\nConnection closed by UNKNOWN port 65535\r\n",
    ];

    #[test]
    fn each_failure_is_told_from_the_others() {
        assert_eq!(SshFailure::of(UNKNOWN), Some(SshFailure::UnknownHostKey));
        assert_eq!(
            SshFailure::of(CHANGED),
            Some(SshFailure::HostKeyChanged {
                host: Some("[127.0.0.1]:42731".into())
            })
        );
        assert_eq!(SshFailure::of(KEY_REFUSED), Some(SshFailure::KeyRefused));
        assert_eq!(
            SshFailure::of(PASSWORD_ONLY),
            Some(SshFailure::PasswordOnly)
        );
        for stderr in UNREACHABLE {
            assert_eq!(SshFailure::of(stderr), Some(SshFailure::Unreachable));
        }
    }

    #[test]
    fn anything_else_is_left_unexplained() {
        assert_eq!(SshFailure::of(REVOKED), None);
        assert_eq!(SshFailure::of("Host key verification failed.\r\n"), None);
        assert_eq!(SshFailure::of("sh: 1: /x: Permission denied\n"), None);
        assert_eq!(SshFailure::of(""), None);
        let gssapi = "dev@build: Permission denied (gssapi-with-mic).\r\n";
        assert_eq!(SshFailure::of(gssapi), None);
        let second_factor = "Authenticated with partial success.\r\ndev@build: Permission denied (keyboard-interactive).\r\n";
        assert_eq!(SshFailure::of(second_factor), None);
    }

    #[test]
    fn a_banner_can_t_pass_for_a_changed_key() {
        assert_eq!(
            SshFailure::of(&format!("{CHANGED}{KEY_REFUSED}")),
            Some(SshFailure::KeyRefused)
        );
        let closed = format!("{CHANGED}Connection closed by 192.0.2.1 port 22\r\n");
        assert_eq!(SshFailure::of(&closed), None);
        // A jump host's own key, though, can have changed.
        let jump = format!("{CHANGED}Connection closed by UNKNOWN port 65535\r\n");
        assert!(matches!(
            SshFailure::of(&jump),
            Some(SshFailure::HostKeyChanged { .. })
        ));
    }

    #[test]
    fn only_a_changed_key_is_an_identity_mismatch() {
        let detect = super::super::detect_host_key_mismatch;
        assert_eq!(
            detect(CHANGED).as_deref(),
            Some(
                "Host key for [127.0.0.1]:42731 has changed and you have requested strict checking."
            )
        );
        for stderr in [UNKNOWN, REVOKED, KEY_REFUSED, UNREACHABLE[0]] {
            assert_eq!(detect(stderr), None, "{stderr}");
        }
    }
}
