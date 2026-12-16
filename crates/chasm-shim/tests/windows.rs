#![cfg(windows)]

#[test]
fn unsupported_modes_leave_the_session_untouched() {
    for mode in ["--agent", "--pty"] {
        let dir = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_chasm-shim"))
            .arg(mode)
            .arg(dir.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("{mode} is not supported on Windows yet")),
            "{stderr}"
        );
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
