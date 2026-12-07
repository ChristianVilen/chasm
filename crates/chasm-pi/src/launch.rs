//! How chasm starts `pi --mode rpc`.

/// Overrides the `pi` binary chasm runs, as `CHASM_CLAUDE_BIN` does
/// Claude's.
pub const BIN_ENV: &str = "CHASM_PI_BIN";

/// The binary chasm runs without [`BIN_ENV`].
pub const DEFAULT_BIN: &str = "pi";

/// The longest Pi session ID chasm takes. Pi's own are UUIDs.
pub const MAX_SESSION_ID: usize = 64;

/// The session a run continues.
#[derive(Clone, Copy, Debug)]
pub enum Resume<'a> {
    /// The session of this ID in the run's directory, which Pi starts
    /// afresh under the ID if it has no file of it.
    Id(&'a str),
    /// The session Pi keeps in this file.
    File(&'a str),
    /// A new session with all of the one Pi keeps in this file, which
    /// stays as it is.
    Fork(&'a str),
}

/// The arguments after the binary, for a run in the run's directory: Pi
/// continues the session `resume` names, or starts a new one. `skills`
/// are directories of skills Pi loads besides the user's own. Pi loads
/// the user's settings, extensions and skills as its own terminal UI
/// would.
pub fn args(resume: Option<Resume<'_>>, skills: &[String]) -> Vec<String> {
    let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
    match resume {
        Some(Resume::Id(id)) => args.extend(["--session-id".to_owned(), id.to_owned()]),
        Some(Resume::File(path)) => args.extend(["--session".to_owned(), path.to_owned()]),
        Some(Resume::Fork(path)) => args.extend(["--fork".to_owned(), path.to_owned()]),
        None => {}
    }
    for skill in skills {
        args.push("--skill".to_owned());
        args.push(skill.clone());
    }
    args
}

/// Whether `id` is a session ID Pi takes on its command line: letters,
/// digits, `.`, `_` and `-`, starting and ending with a letter or digit.
pub fn valid_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let edge = |b: Option<&u8>| b.is_some_and(u8::is_ascii_alphanumeric);
    id.len() <= MAX_SESSION_ID
        && edge(bytes.first())
        && edge(bytes.last())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_the_ones_pi_takes() {
        for id in ["a", "01a24d4c-ecaf-73bd-b9d4-299c1f3f428d", "a.b_c-d"] {
            assert!(valid_session_id(id), "{id}");
        }
        for id in ["", "-a", "a-", ".a", "a b", "a/b", &"a".repeat(65)] {
            assert!(!valid_session_id(id), "{id}");
        }
    }

    #[test]
    fn a_run_names_its_session_and_skills() {
        assert_eq!(
            args(Some(Resume::Id("S")), &["/d/skills".to_owned()]),
            ["--mode", "rpc", "--session-id", "S", "--skill", "/d/skills"]
        );
        assert_eq!(
            args(Some(Resume::File("/s/1_S.jsonl")), &[]),
            ["--mode", "rpc", "--session", "/s/1_S.jsonl"]
        );
        assert_eq!(
            args(Some(Resume::Fork("/s/1_S.jsonl")), &[]),
            ["--mode", "rpc", "--fork", "/s/1_S.jsonl"]
        );
        assert_eq!(args(None, &[]), ["--mode", "rpc"]);
    }
}
