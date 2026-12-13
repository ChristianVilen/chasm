use super::*;
use chasm_core::channel::Channel;
use chasm_model::RunSeq;
use std::{
    fs,
    os::unix::{
        fs::{MetadataExt, PermissionsExt, symlink},
        net::UnixStream,
    },
    path::PathBuf,
};
const TURN: TurnId = TurnId {
    run: RunSeq(1),
    n: 1,
};

fn registry(paths: ChannelPaths) -> Arc<Registry> {
    let r = Registry::new(paths);
    r.start(Weak::new());
    r
}

fn setup() -> (tempfile::TempDir, Arc<Registry>) {
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let mut paths = ChannelPaths::new(
        Channel::parse("test-secret").unwrap(),
        temp.path(),
        temp.path().metadata().unwrap().uid(),
    );
    paths.runtime_dir = temp.path().join("runtime").join("test");
    (temp, registry(paths))
}

fn caller() -> Caller {
    let (a, _) = UnixStream::pair().unwrap();
    Caller(Arc::new(Conn::new(a, Default::default())), FetchId(1))
}

fn start(r: &Arc<Registry>, s: &str) -> String {
    r.fetch(
        s,
        Some(TURN),
        caller(),
        Request::Start(Label {
            name: "TOKEN".into(),
            purpose: "Fixture".into(),
        }),
    );
    r.sync(s, Some(TURN)).unwrap().id
}

fn provide(id: &str) -> Request {
    Request::Provide {
        id: id.to_owned(),
        answer: Answer::try_from("  SYNTHETIC_å ".to_owned()).unwrap(),
    }
}

fn write(r: &Arc<Registry>, s: &str) -> Written {
    let id = start(r, s);
    let job = r.fetch(s, Some(TURN), caller(), provide(&id)).unwrap();
    assert!(r.fetch(s, Some(TURN), caller(), provide(&id)).is_none());
    r.write(job)
}

fn deliver(r: &Arc<Registry>, s: &str) -> PathBuf {
    let done = write(r, s);
    let path = done.file.as_ref().unwrap().path.clone();
    r.finish(s, Some(TURN), done);
    assert_eq!(fs::read(&path).unwrap(), "  SYNTHETIC_å ".as_bytes());
    assert_eq!(path.metadata().unwrap().mode() & 0o7777, 0o600);
    assert_eq!(
        path.parent().unwrap().metadata().unwrap().mode() & 0o7777,
        0o700
    );
    path
}

#[test]
fn channel_isolation_and_handoff_to_only_the_waiter() {
    let (_temp, first) = setup();
    let (_other, second) = setup();
    let path = deliver(&second, "a");
    let (writer, mut reader) = UnixStream::pair().unwrap();
    reader
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let cli = Arc::new(Conn::new(writer, Default::default()));
    first.fetch(
        "a",
        Some(TURN),
        Caller(cli.clone(), FetchId(42)),
        Request::Start(Label {
            name: "TOKEN".into(),
            purpose: "Fixture".into(),
        }),
    );
    let id = first.sync("a", Some(TURN)).unwrap().id;
    let job = first
        .fetch("a", Some(TURN), caller(), provide(&id))
        .unwrap();
    let done = first.write(job);
    let own = done.file.as_ref().unwrap().path.clone();
    first.finish("a", Some(TURN), done);
    cli.close_when_drained();
    cli.run_writer();
    assert_eq!(
        chasm_protocol::wire::read::<ServerMsg>(&mut reader).unwrap(),
        Some(ServerMsg::FetchResult {
            req: FetchId(42),
            body: Ok(FetchBody::Secret(Reply::Path(own.to_str().unwrap().into())))
        })
    );
    assert!(first.sync("a", Some(TURN)).is_none());
    assert!(own.exists() && path.exists());
    first.shutdown();
    assert!(!own.exists() && path.exists());
    second.shutdown();
    assert!(!path.exists());
}

#[test]
fn deadlines_are_independent_and_turn_replacement_is_local() {
    let (_temp, r) = setup();
    let a = deliver(&r, "a");
    let b = deliver(&r, "a");
    let other = deliver(&r, "b");
    assert_ne!(a, b);
    let id = start(&r, "a");
    assert!(r.fetch("b", Some(TURN), caller(), provide(&id)).is_none());
    {
        let mut state = r.state.lock().unwrap();
        let s = state.sessions.get_mut("a").unwrap();
        s.waiting.as_mut().unwrap().deadline.elapsed = Instant::now();
    }
    assert!(r.sync("a", Some(TURN)).is_none());
    assert!(a.exists() && b.exists());
    r.state.lock().unwrap().sessions.get_mut("a").unwrap().files[0]
        .0
        .wall = 0;
    r.sync("a", Some(TURN));
    assert!(!a.exists() && b.exists());
    let id = start(&r, "a");
    r.fetch("a", Some(TURN), caller(), Request::Decline { id });
    assert!(b.exists());
    r.sync("a", Some(TurnId { n: 2, ..TURN }));
    assert!(!b.exists() && other.exists());
    r.shutdown();
    assert!(!other.exists());
}

#[test]
fn interrupt_or_disconnected_waiter_invalidates_a_write() {
    for interrupt in [false, true] {
        let (_temp, r) = setup();
        let path = deliver(&r, "a");
        let done = write(&r, "a");
        let partial = done.file.as_ref().unwrap().path.clone();
        let id = done.id.clone();
        if interrupt {
            r.interrupt("a", TURN)();
            assert!(!path.exists());
        } else {
            r.state.lock().unwrap().sessions["a"]
                .waiting
                .as_ref()
                .unwrap()
                .cli
                .0
                .close();
        }
        r.finish("a", Some(TURN), done);
        assert!(!partial.exists());
        assert!(r.fetch("a", Some(TURN), caller(), provide(&id)).is_none());
        assert_eq!(path.exists(), !interrupt);
        r.sync("a", None);
        assert!(!path.exists());
    }
}

#[test]
fn sweep_ignores_foreign_names_and_refuses_symlinks() {
    let (temp, r) = setup();
    let a = deliver(&r, "a");
    let root = r.paths.runtime_dir.join("secrets");
    let keep = a.parent().unwrap().join("keep");
    fs::write(&keep, "fixture").unwrap();
    let link = root.join(format!("session-{}", ulid::Ulid::generate()));
    symlink(temp.path(), &link).unwrap();
    let restarted = registry(r.paths.clone());
    assert!(!restarted.state.lock().unwrap().available);
    assert!(!a.exists() && keep.exists() && link.is_symlink());
    fs::remove_file(link).unwrap();
    assert!(registry(r.paths.clone()).state.lock().unwrap().available);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let done = write(&r, "a");
    assert!(done.file.is_none());
    r.finish("a", Some(TURN), done);
    assert!(r.sync("a", Some(TURN)).is_none());
    assert!(keep.exists());
}

#[test]
fn failed_cleanup_retries_after_the_obstruction_is_removed() {
    let (_temp, r) = setup();
    let path = deliver(&r, "a");
    let held = path.with_extension("held");
    fs::rename(&path, &held).unwrap();
    fs::create_dir(&path).unwrap();
    r.sync("a", None);
    fs::remove_dir(&path).unwrap();
    fs::rename(held, &path).unwrap();
    let until = Instant::now() + Duration::from_secs(8);
    while path.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn secret_expiry_needs_no_actor_tick() {
    let (_temp, r) = setup();
    let path = deliver(&r, "a");
    r.state.lock().unwrap().sessions.get_mut("a").unwrap().files[0]
        .0
        .wall = 0;
    let until = Instant::now() + Duration::from_secs(2);
    while path.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn secret_failed_startup_retries() {
    let (_temp, r) = setup();
    let path = deliver(&r, "a");
    let dir = path.parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    let restarted = registry(r.paths.clone());
    assert!(!restarted.state.lock().unwrap().available);
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while path.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn secret_failed_creation_leaves_no_folder() {
    // Change the umask only in a dedicated subprocess.
    if std::env::var_os("CHASM_TEST_SECRET_UMASK").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "secrets::tests::secret_failed_creation_leaves_no_folder",
            ])
            .env("CHASM_TEST_SECRET_UMASK", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let (_temp, r) = setup();
    // SAFETY: umask has no pointer arguments and this process runs only this test.
    let old = unsafe { libc::umask(0o777) };
    let result = Stored::create(&r.paths);
    // SAFETY: restore the subprocess mask before dropping its tempdir.
    unsafe { libc::umask(old) };
    assert!(result.is_err());
    assert_eq!(
        fs::read_dir(r.paths.runtime_dir.join("secrets"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn unsafe_root_never_receives_bytes() {
    let (temp, r) = setup();
    let root = r.paths.runtime_dir.join("secrets");
    fs::remove_dir(&root).unwrap();
    let dest = temp.path().join("target");
    fs::create_dir(&dest).unwrap();
    symlink(&dest, &root).unwrap();
    assert!(Stored::create(&r.paths).is_err());
    assert!(fs::read_dir(dest).unwrap().next().is_none());
}
