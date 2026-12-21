//! The environment direnv gives a folder reaches the agents and commands
//! chasmd starts there, under what chasm sets, and its values stay out of
//! what chasm records.

use crate::support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use chasm_client::View;
use chasm_client::ctl::{Request as Ctl, Response};
use chasm_fake::claude;
use chasm_protocol::{FetchBody, FetchReq};
use chasm_run::session_dir::{INTENT, Intent};
use support::app::App;
use support::live::Live;
use support::wait_until;

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const SECRET: &str = "postgres://acme:hunter2@db.example.com/app";

fn script() -> String {
    format!(
        ">>> {INIT}\n{}\n",
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{}}}"#
    )
}

/// A directory holding a `direnv` that exports `json` and records each
/// call's directory in `calls`.
fn fake_direnv(json: &str) -> (tempfile::TempDir, &'static str) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("direnv");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\npwd >> '{}/calls'\ncat <<'__END__'\n{json}\n__END__\n",
            dir.path().display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", dir.path().display());
    (dir, Box::leak(path.into_boxed_str()))
}

fn exports() -> String {
    serde_json::json!({
        "GH_HOST": "ghe.example.com",
        "DATABASE_URL": SECRET,
        "CLAUDE_CONFIG_DIR": "/spoofed",
        "CHASM_SESSION": "spoofed",
        "DIRENV_DIFF": "blob",
    })
    .to_string()
}

fn calls(dir: &Path) -> usize {
    fs::read_to_string(dir.join("calls")).map_or(0, |c| c.lines().count())
}

/// A chasmd whose claude records its environment as `KEY=value` lines in
/// `env` of the fake directory, then plays the init exchange. The file
/// appears whole, so a reader that waits for it never sees it empty.
fn live(config: &str, path: &'static str) -> Live {
    let live = Live::with_config(&[&script()], &[("PATH", path)], config);
    let fake = live.fake.path().display();
    live.replace_claude(&format!(
        "#!/bin/sh\n\
         if [ -z \"$CHASM_SIGN_IN_CHECK\" ]; then\n\
             env | sort > '{fake}/env.part' && mv '{fake}/env.part' '{fake}/env'\n\
         fi\n\
         FAKE_CLAUDE_DIR='{fake}' exec '{}' \"$@\"\n",
        claude::fake_claude().display()
    ));
    live
}

fn recorded(live: &Live) -> String {
    let file = live.fake.path().join("env");
    wait_until("the agent's environment", || file.exists());
    fs::read_to_string(file).unwrap()
}

fn start(live: &Live, cwd: PathBuf) -> String {
    match live.ctl(Ctl::SessionNew {
        cwd,
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) {
        Response::SessionStarted { session_id, .. } => session_id,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

fn project(live: &Live) -> PathBuf {
    let cwd = live.env.home.path().join("acme");
    fs::create_dir(&cwd).unwrap();
    fs::canonicalize(cwd).unwrap()
}

fn info(live: &Live, session: &str) -> String {
    let mut app = App::new(live);
    // A fetch needs a connection that has been welcomed.
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    app.wait("the index", |app| {
        (app.store.get(index)).is_some_and(|t| t.is_current() && !matches!(t.view, View::Empty))
    });
    let got = app.fetch(FetchReq::SessionInfo {
        session: session.parse().unwrap(),
    });
    let Ok(FetchBody::SessionInfo { info }) = got else {
        panic!("no info: {got:?}");
    };
    info.to_lines()
}

#[test]
fn an_agent_gets_direnv_s_variables_under_what_chasm_sets() {
    let (bin, path) = fake_direnv(&exports());
    let live = live("terminal: { shell: /bin/sh }\n", path);
    let cwd = project(&live);
    let session = start(&live, cwd.clone());

    let env = recorded(&live);
    assert!(env.contains("GH_HOST=ghe.example.com\n"), "{env}");
    assert!(env.contains(&format!("DATABASE_URL={SECRET}\n")), "{env}");
    // chasm's variables stay its own, and direnv's bookkeeping is dropped.
    assert!(env.contains(&format!("CHASM_SESSION={session}\n")), "{env}");
    assert!(!env.contains("DIRENV_DIFF"), "{env}");
    assert_eq!(calls(bin.path()), 1);
    let ran_in = fs::read_to_string(bin.path().join("calls")).unwrap();
    assert_eq!(fs::canonicalize(ran_in.trim()).unwrap(), cwd);

    // Only names are recorded.
    let raw = fs::read_to_string(live.dir(&session, "1").join(INTENT)).unwrap();
    assert!(
        !raw.contains("hunter2") && !raw.contains("ghe.example.com"),
        "{raw}"
    );
    let intent: Intent = serde_json::from_str(&raw).unwrap();
    assert!(intent.direnv_keys.contains(&"GH_HOST".to_owned()));
    assert!(intent.direnv_keys.contains(&"DATABASE_URL".to_owned()));
    assert!(!intent.direnv_keys.contains(&"CHASM_SESSION".to_owned()));

    // Session info lists the names, never a value.
    let lines = info(&live, &session);
    assert!(lines.contains("direnv variables: "), "{lines}");
    assert!(lines.contains("GH_HOST"), "{lines}");
    assert!(
        !lines.contains("hunter2") && !lines.contains("ghe.example.com"),
        "{lines}"
    );
    assert!(!live.log().contains("hunter2"));
}

#[test]
fn agents_direnv_off_runs_no_direnv() {
    let (bin, path) = fake_direnv(&exports());
    let live = live(
        "terminal: { shell: /bin/sh }\nagents: { direnv: false }\n",
        path,
    );
    let session = start(&live, project(&live));
    let env = recorded(&live);
    assert!(!env.contains("GH_HOST"), "{env}");
    assert_eq!(calls(bin.path()), 0);
    assert!(info(&live, &session).contains("direnv variables: none"));
}

#[test]
fn a_profile_s_variables_win_over_direnv() {
    let (_bin, path) = fake_direnv(&exports());
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    fs::create_dir_all(base.join(".claude-work")).unwrap();
    fs::create_dir_all(base.join("work/app")).unwrap();
    let config = format!(
        "terminal:\n  shell: /bin/sh\nprofiles:\n  work:\n    default: true\n    roots: ['{b}/work']\n    claude_dir: '{b}/.claude-work'\n",
        b = base.display()
    );
    let live = live(&config, path);
    start(&live, base.join("work/app"));
    let env = recorded(&live);
    assert!(
        env.contains(&format!(
            "CLAUDE_CONFIG_DIR={}/.claude-work\n",
            base.display()
        )),
        "{env}"
    );
    assert!(env.contains("GH_HOST=ghe.example.com\n"), "{env}");
}

#[test]
fn a_blocked_envrc_does_not_stop_the_launch() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("direnv");
    fs::write(
        &bin,
        "#!/bin/sh\necho 'direnv: error /x/.envrc is blocked. Run `direnv allow`' >&2\n",
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let path: &'static str =
        Box::leak(format!("{}:/usr/bin:/bin", dir.path().display()).into_boxed_str());
    let live = live("terminal: { shell: /bin/sh }\n", path);
    start(&live, project(&live));
    let env = recorded(&live);
    assert!(!env.contains("GH_HOST"), "{env}");
    wait_until("the skip to be logged", || {
        live.log().contains("is blocked")
    });
}
