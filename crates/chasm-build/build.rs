//! Sets `CHASM_BUILD_ID` for the crate: the value of `CHASM_BUILD_ID` in the
//! build's environment if set, else the package version and a hash of the
//! workspace sources. Sets `CHASM_BUILD_SEQ` likewise: the environment's
//! release ordinal, else the build's Unix time in seconds. Sets
//! `CHASM_RELEASE` to `1` for a release build (`CHASM_RELEASE=1` in the
//! environment), which must name its version in `CHASM_BUILD_ID`.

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
    // The release ordinal, or the time of this build: the script reruns
    // whenever the build ID's inputs change, so every binary built from the
    // same sources gets the same value.
    println!("cargo:rerun-if-env-changed=CHASM_BUILD_SEQ");
    let build_seq = match std::env::var("CHASM_BUILD_SEQ") {
        Ok(seq) if !seq.is_empty() => seq
            .parse::<u64>()
            .unwrap_or_else(|e| panic!("CHASM_BUILD_SEQ={seq:?}: {e}")),
        _ => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock is after 1970")
            .as_secs(),
    };
    println!("cargo:rustc-env=CHASM_BUILD_SEQ={build_seq}");
    println!("cargo:rerun-if-env-changed=CHASM_RELEASE");
    let release = match std::env::var("CHASM_RELEASE").as_deref() {
        Ok("1") => true,
        Ok("" | "0") | Err(_) => false,
        Ok(other) => panic!("CHASM_RELEASE={other:?}: expected 1 or 0"),
    };
    if release {
        // What the updater compares: a plain version, no source hash.
        let core = build_id
            .split_once('-')
            .map_or(&*build_id, |(core, _)| core);
        let plain = !build_id.contains('+')
            && core.split('.').count() == 3
            && core
                .split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        assert!(
            plain,
            "CHASM_RELEASE=1 needs CHASM_BUILD_ID set to the release's version, X.Y.Z, not {build_id:?}"
        );
    }
    println!("cargo:rustc-env=CHASM_RELEASE={}", u8::from(release));
}
