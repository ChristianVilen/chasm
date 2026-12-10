//! A scripted stand-in for `codex app-server`, for tests. See [`chasm_fake::run`] for how it
//! plays its script and `chasm_fake::codex` for the script format.

fn main() {
    chasm_fake::run::main(&chasm_fake::codex::DIALECT)
}
