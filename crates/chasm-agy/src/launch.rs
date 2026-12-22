//! How chasm starts `agy acp`.

use serde_json::{Value, json};

/// Overrides the `agy` binary chasm runs, as `CHASM_CLAUDE_BIN` does
/// Claude's.
pub const BIN_ENV: &str = "CHASM_AGY_BIN";

/// The binary chasm runs without [`BIN_ENV`].
pub const DEFAULT_BIN: &str = "agy";

/// Environment every agy run gets: chasm decides when agy changes, not agy
/// mid-session.
pub const ENV: &[(&str, &str)] = &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")];

/// The arguments after the binary. With `skip_permissions`, agy runs tools
/// without asking; it still asks its questions. agy reads the skills in
/// `guide`'s `.agents/skills`, as it does any workspace root's, and the
/// files in `texts` without asking, as it does only a workspace root's.
pub fn args(skip_permissions: bool, guide: Option<String>, texts: String) -> Vec<String> {
    let mut args = vec!["acp".to_owned(), "--disable-telemetry".to_owned()];
    if skip_permissions {
        args.push("--dangerously-skip-permissions".to_owned());
    }
    for dir in guide.into_iter().chain([texts]) {
        args.extend(["--add-dir".to_owned(), dir]);
    }
    args
}

/// Whether agy's `initialize` result offers to add text to the system
/// prompt of the sessions it opens.
pub fn appends_system_prompt(initialize: &Value) -> bool {
    initialize["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"] == true
}

/// The `_meta` of a `session/new`, `session/resume` or `session/fork`
/// request that adds `text` to the session's system prompt.
pub fn system_prompt_meta(text: &str) -> Value {
    json!({"antigravity": {"systemPrompt": {"append": text}}})
}
