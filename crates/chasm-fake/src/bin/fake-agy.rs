//! A scripted stand-in for `agy acp`, for tests. See [`chasm_fake::run`] for how it
//! plays its script and `chasm_fake::agy` for the script format.

fn main() {
    chasm_fake::run::main(&chasm_fake::agy::DIALECT)
}
