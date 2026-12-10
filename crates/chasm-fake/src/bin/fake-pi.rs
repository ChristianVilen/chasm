//! A scripted stand-in for `pi --mode rpc`, for tests. See [`chasm_fake::run`] for how it
//! plays its script and `chasm_fake::pi` for the script format.

fn main() {
    chasm_fake::run::main(&chasm_fake::pi::DIALECT)
}
