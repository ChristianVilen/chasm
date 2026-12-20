//! Exercise the installed binaries without opening a native window.
#![cfg(target_os = "linux")]

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use support::{Chasm, text};

#[test]
fn installed_daemon_finds_new_companions_after_exchange() {
    let fixture = Chasm::prepare("install", 1);
    let home = fixture.home.path();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source = home.join("distribution");
    let dest = home.join("lib $test 50%");
    let bin = home.join(".local/bin");
    let name = format!("chasm-{}", fixture.channel);
    let app = dest.join(&name);
    let cli = bin.join(&name);
    fs::create_dir(&source).unwrap();
    fs::create_dir_all(&bin).unwrap();
    fs::rename(home.join("claude"), bin.join("claude")).unwrap();
    fs::copy(root.join("scripts/install-linux"), source.join("install")).unwrap();
    for size in [32, 48, 64, 128, 256, 512] {
        let icon = format!("chasm-{size}.png");
        fs::copy(root.join("assets/icon").join(&icon), source.join(&icon)).unwrap();
    }
    for notice in ["LICENSE", "THIRD_PARTY_LICENSES"] {
        fs::write(source.join(notice), "notice\n").unwrap();
    }
    fs::copy(
        root.join("scripts/chasm-file-picker"),
        source.join("chasm-file-picker"),
    )
    .unwrap();
    fs::copy(support::chasm_bin(), source.join("chasm")).unwrap();
    for (key, name) in [("CHASMD_BIN", "chasmd"), ("CHASM_SHIM_BIN", "chasm-shim")] {
        let (_, path) = fixture.vars.iter().find(|(k, _)| *k == key).unwrap();
        fs::copy(path, source.join(name)).unwrap();
    }
    let helper = source.join("chasm-webkit");
    fs::write(
        &helper,
        "#!/bin/sh\necho \"chasm-webkit $(\"$(dirname \"$0\")/chasm\" --version | cut -d' ' -f2-)\"\n",
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    // The installer checks the helper against the digest the app was built with.
    let digest = Command::new("sha256sum").arg(&helper).output().unwrap();
    assert!(digest.status.success(), "{}", text(&digest));
    let digest = String::from_utf8(digest.stdout).unwrap();
    let digest = digest.split_whitespace().next().unwrap();
    // A windowless launcher probe using the same sibling and channel lookup.
    let probe = source.join("chasm-app");
    fs::write(
        &probe,
        format!(
            "#!/bin/sh\ncli=\"$(dirname \"$0\")/chasm\"\n\
         if [ \"$1\" = --version ]; then echo \"chasm-app $(\"$cli\" --version | cut -d' ' -f2-)\"; exit; fi\n\
         if [ \"$1\" = --print-webkit-helper-sha256 ]; then echo {digest}; exit; fi\n\
         exec \"$cli\" ctl start\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
    let tools = home.join("tools");
    fs::create_dir(&tools).unwrap();
    for tool in ["git", "dirname", "gio", "desktop-file-validate", "tee"] {
        std::os::unix::fs::symlink(Path::new("/usr/bin").join(tool), tools.join(tool)).unwrap();
    }
    let run = |cmd: &mut Command| {
        let out = cmd
            .env_clear()
            .env("HOME", home)
            .env("PATH", &tools)
            .current_dir(&fixture.repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    let install = |args: &[&str]| {
        run(Command::new(source.join("install"))
            .args(["--channel", &fixture.channel, "--dest"])
            .arg(&dest)
            .arg("--bin-dir")
            .arg(&bin)
            .args(args))
    };
    let chasm = |args: &[&str]| run(Command::new(&cli).args(args));
    install(&[]);
    let paths = chasm(&["ctl", "channel"]);
    assert!(paths.starts_with(&format!("channel={}\n", fixture.channel)));
    let data = Path::new(
        paths
            .lines()
            .find_map(|s| s.strip_prefix("data_dir="))
            .unwrap(),
    );
    assert!(data.starts_with(home));
    let entry = home.join(format!(
        ".local/share/applications/fi.zendit.chasm.{}.desktop",
        fixture.channel
    ));
    if Path::new("/usr/bin/desktop-file-validate").exists() {
        run(Command::new("desktop-file-validate").arg(&entry));
    }
    if Path::new("/usr/bin/gio").exists() {
        run(Command::new("gio").arg("launch").arg(&entry));
    } else {
        run(&mut Command::new(app.join("chasm-app")));
    }
    let pid = |s: String| {
        s.lines()
            .find(|s| s.starts_with("pid="))
            .unwrap()
            .to_owned()
    };
    let first = pid(chasm(&["ctl", "status"]));
    assert_eq!(pid(chasm(&["ctl", "start"])), first);
    chasm(&["ctl", "project", "add", "."]);
    install(&[]);
    assert_eq!(pid(chasm(&["ctl", "status"])), first);
    let terminal = || {
        chasm(&[
            "terminal",
            "create",
            "--wait",
            "--command",
            "echo \"$SHELL\"; command -v chasm; command -v chasm-file-picker; command -v claude",
        ])
    };
    let output = terminal();
    assert!(
        output.contains(&format!(
            "\n{}/chasm\n{}/chasm-file-picker\n{}/claude\n",
            app.display(),
            app.display(),
            bin.display()
        )),
        "{output}"
    );
    assert!(Path::new(output.lines().next().unwrap()).is_file());
    chasm(&["ctl", "session", "new"]);
    for _ in 0..100 {
        if !fixture.sessions().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!fixture.sessions().is_empty());
    chasm(&["ctl", "restart"]);
    let status = chasm(&["ctl", "status"]);
    assert!(status.contains("state=attached"), "{status}");
    assert_ne!(pid(status), first);
    assert_eq!(terminal(), output);
    chasm(&["ctl", "stop"]);
    install(&["--uninstall"]);
    install(&["--uninstall"]);
    assert!(!app.exists() && !cli.is_symlink() && !entry.is_symlink());
    assert!(data.join("chasm.sqlite").is_file());
}
