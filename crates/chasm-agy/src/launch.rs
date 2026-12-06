//! How chasm starts `agy acp`.

/// Overrides the `agy` binary chasm runs, as `CHASM_CLAUDE_BIN` does
/// Claude's.
pub const BIN_ENV: &str = "CHASM_AGY_BIN";

/// The binary chasm runs without [`BIN_ENV`].
pub const DEFAULT_BIN: &str = "agy";

/// Environment every agy run gets: chasm decides when agy changes, not agy
/// mid-session.
pub const ENV: &[(&str, &str)] = &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")];

/// The arguments after the binary. With `skip_permissions`, agy runs tools
/// without asking; it still asks its questions.
pub fn args(skip_permissions: bool) -> Vec<String> {
    let mut args = vec!["acp".to_owned(), "--disable-telemetry".to_owned()];
    if skip_permissions {
        args.push("--dangerously-skip-permissions".to_owned());
    }
    args
}
