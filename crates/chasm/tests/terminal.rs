//! `chasm terminal create --wait` against a live chasmd.

mod support;

use std::time::{Duration, Instant};

use support::{Chasm, text};

fn wait(chasm: &Chasm, command: &str, more: &[&str]) -> std::process::Output {
    let mut args = vec!["terminal", "create", "--wait", "--command", command];
    args.extend(more);
    chasm.run(&args)
}

#[test]
fn create_wait_prints_the_output_and_exits_with_the_command_s_code() {
    let chasm = Chasm::start("wait", 0);
    let out = wait(&chasm, "echo out; echo err >&2; exit 7", &[]);
    assert_eq!(out.status.code(), Some(7), "{}", text(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "out\nerr\n");
    // No output is no output, not an error.
    let out = wait(&chasm, "true", &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(out.stdout.is_empty(), "{}", text(&out));
    assert!(out.stderr.is_empty(), "{}", text(&out));
    // A signal that ends it gives 128 plus its number.
    let out = wait(&chasm, "kill -TERM $$", &[]);
    assert_eq!(out.status.code(), Some(128 + 15), "{}", text(&out));
}

#[test]
fn create_wait_says_when_it_lost_output_and_exits_125() {
    let chasm = Chasm::start("lost", 0);
    // The command ends the `tee` capturing its output, a sibling under the
    // wrapper that is its shell's grandparent.
    let out = wait(
        &chasm,
        "echo one; w=$(ps -o ppid= -p $PPID | tr -d ' '); pkill -x -P \"$w\" tee; \
         sleep 0.2; echo two; exit 0",
        &[],
    );
    assert_eq!(out.status.code(), Some(125), "{}", text(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("output was lost"), "{stderr}");
}

#[test]
fn create_wait_gives_up_after_its_timeout_with_124_and_the_output_so_far() {
    let chasm = Chasm::start("timeout", 0);
    let started = Instant::now();
    let out = wait(&chasm, "echo begun; sleep 60", &["--timeout", "2s"]);
    assert_eq!(out.status.code(), Some(124), "{}", text(&out));
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "begun\n");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("timed out"), "{stderr}");
    assert!(stderr.contains("is still running"), "{stderr}");
}
