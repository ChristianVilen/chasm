//! Making, ending and deleting runs.

use std::fs;
use std::path::Path;
use std::time::Duration;

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_device_protocol::run::{self, *};
use chasm_run::session_dir::{SessionLock, write_json_atomic};

fn paths(home: &Path) -> ChannelPaths {
    ChannelPaths::new(Channel::parse("test-runs").unwrap(), home, 0)
}

fn make(paths: &ChannelPaths, run_id: &str) -> std::path::PathBuf {
    let intent = Intent {
        device_id: "d-1".into(),
        run_id: run_id.into(),
        channel: "test-runs".into(),
        backend: BackendIntent::IosSimulator {
            udid: "U".into(),
            device_set: None,
        },
        limits: Limits::default(),
        user_away_ms: run::user_away_ms(),
        fresh: false,
        locked: false,
        about: About::default(),
    };
    let dir = create(paths, &intent).unwrap();
    fs::create_dir(dir.join(MEDIA_DIR)).unwrap();
    fs::write(dir.join(MEDIA_DIR).join("v.mp4"), "video").unwrap();
    dir
}

fn end(dir: &Path, wall_ms: u64) {
    let ended = Ended {
        cause: EndCause::Finished,
        wall_ms,
    };
    write_json_atomic(dir, EXIT, &ended).unwrap();
}

#[test]
fn only_ended_runs_are_pruned_the_oldest_first() {
    let home = tempfile::tempdir().unwrap();
    let paths = paths(home.path());
    for (i, id) in ["a", "b", "c", "d"].into_iter().enumerate() {
        end(&make(&paths, id), 1000 * i as u64);
    }
    // One that crashed, one being served, and one just made.
    let crashed = make(&paths, "crashed");
    let served = make(&paths, "served");
    let lock = SessionLock::try_acquire(&served).unwrap().unwrap();
    let runs = runs_dir(&paths, "d-1").unwrap();
    // What a deletion cut short left.
    fs::create_dir_all(runs.join(".deleted-x/media")).unwrap();

    let keep = |runs, age| Retention {
        runs,
        age: Duration::from_millis(age),
    };
    assert_eq!(prune(&runs, keep(3, 10_000), 3000).unwrap(), ["a"]);
    assert!(!runs.join(".deleted-x").exists());
    assert_eq!(prune(&runs, keep(3, 1500), 3000).unwrap(), ["b"]);
    assert_eq!(prune(&runs, keep(0, 0), 3000).unwrap(), ["d", "c"]);
    assert_eq!(fs::read_dir(&runs).unwrap().count(), 2);

    assert_eq!(status(&crashed).unwrap(), Status::Unserved);
    assert_eq!(status(&served).unwrap(), Status::Served(None));
    assert!(!end_dead(&served).unwrap() && !delete(&served).unwrap());
    assert!(served.join(INTENT).exists());
    drop(lock);
    assert!(end_dead(&crashed).unwrap());
    let Status::Ended(ended) = status(&crashed).unwrap() else {
        panic!("not ended");
    };
    assert_eq!(ended.cause, EndCause::Abandoned);
    assert!(delete(&crashed).unwrap());
    assert!(!crashed.exists());
    assert_eq!(
        prune(&home.path().join("none"), keep(0, 0), 0).unwrap(),
        [""; 0]
    );
}

#[test]
fn an_id_that_leaves_its_directory_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let paths = paths(home.path());
    for bad in ["", ".", "..", "../x", "a/b", ".deleted-x", "a\\b", "a\0"] {
        assert!(run::run_dir(&paths, bad, "r").is_err(), "{bad:?}");
        assert!(run::run_dir(&paths, "d", bad).is_err(), "{bad:?}");
    }
    assert!(run::run_dir(&paths, "01JF-0a_b.c", "r").is_ok());
}

#[test]
fn a_devices_socket_isnt_an_agents() {
    let paths = paths(Path::new("/h"));
    let device = socket_path(&paths, "x", "r").unwrap();
    assert_ne!(device, paths.shim_socket_path("x", "r").unwrap());
    assert_ne!(device, socket_path(&paths, "x", "r2").unwrap());
}

#[test]
fn all_runs_together_keep_within_a_size() {
    let home = tempfile::tempdir().unwrap();
    let paths = paths(home.path());
    for (i, id) in ["a", "b", "c"].into_iter().enumerate() {
        let dir = make(&paths, id);
        fs::write(dir.join(MEDIA_DIR).join("v.mp4"), vec![0; 100_000]).unwrap();
        end(&dir, 1000 * i as u64);
    }
    let served = make(&paths, "served");
    let ids = || -> Vec<_> { kept(&paths).into_iter().map(|k| k.run_id).collect() };
    make_room(&paths, 310_000).unwrap();
    assert_eq!(ids(), ["served", "c", "b", "a"]);
    make_room(&paths, 250_000).unwrap();
    assert_eq!(ids(), ["served", "c", "b"]);
    make_room(&paths, 0).unwrap();
    assert_eq!(ids(), ["served", "c"]);
    assert!(kept(&paths)[1].bytes > 100_000);
    assert_eq!(kept(&paths)[0].ended, None);
    assert!(served.exists());
}
