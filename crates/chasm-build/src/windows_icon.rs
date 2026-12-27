use std::path::Path;

/// The artwork's directory: `chasm.rc` declares `chasm.ico` as icon
/// resource 1, the ID gpui loads for its window class. It is found from the
/// crate whose build script runs. Built in, this checkout's path would keep
/// every crate that uses this one from sharing builds with other checkouts.
fn icon_dir() -> String {
    std::env::var("CARGO_MANIFEST_DIR").expect("a build script calls this") + "/../../assets/icon"
}

/// Links the Chasm icon into the crate's binaries `bins` when the build
/// script targets Windows, so Explorer, shortcuts, the taskbar and the
/// window title bar show it. Call it from a build script. A release build
/// (`CHASM_RELEASE=1`) fails without a resource compiler: `rc.exe` from
/// the Windows SDK, or `llvm-rc` or `windres` when cross-compiling; other
/// builds go without the icon.
pub fn embed_windows_icon(bins: &[&str]) {
    let dir = icon_dir();
    let dir = Path::new(&dir);
    let rc = dir.join("chasm.rc");
    println!("cargo:rerun-if-changed={}", rc.display());
    println!("cargo:rerun-if-changed={}", dir.join("chasm.ico").display());
    println!("cargo:rerun-if-env-changed=CHASM_RELEASE");
    let result = embed_resource::compile_for(&rc, bins, embed_resource::ParamsIncludeDirs([dir]));
    let result = if std::env::var("CHASM_RELEASE").as_deref() == Ok("1") {
        result.manifest_required()
    } else {
        result.manifest_optional()
    };
    if let Err(err) = result {
        panic!("embedding the Windows icon: {err}");
    }
}
