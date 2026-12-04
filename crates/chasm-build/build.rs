//! Sets `CHASM_BUILD_ID` for the crate: the value of `CHASM_BUILD_ID` in the
//! build's environment if set, else the package version and a hash of the
//! workspace sources.

#[path = "src/id.rs"]
mod id;

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-env-changed=CHASM_BUILD_ID");
    let build_id = match std::env::var("CHASM_BUILD_ID") {
        Ok(build_id) if !build_id.is_empty() => build_id,
        _ => {
            let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
            let workspace = Path::new(&manifest_dir).ancestors().nth(2).unwrap();
            let inputs = id::inputs(workspace).expect("list the workspace sources");
            // `crates` itself, so a new crate is noticed.
            println!(
                "cargo:rerun-if-changed={}",
                workspace.join("crates").display()
            );
            for input in &inputs {
                println!("cargo:rerun-if-changed={}", input.display());
            }
            let hash = id::source_hash(workspace, &inputs).expect("hash the workspace sources");
            let version = std::env::var("CARGO_PKG_VERSION").unwrap();
            format!("{version}+{hash:016x}")
        }
    };
    println!("cargo:rustc-env=CHASM_BUILD_ID={build_id}");
}
