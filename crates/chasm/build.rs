fn main() {
    chasm_build::embed_windows_icon(&["chasm"]);
    // Debug builds of the CLI can exhaust the default MSVC main stack
    // when dispatching control requests with large protocol messages.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=chasm=/STACK:8388608");
    }
}
