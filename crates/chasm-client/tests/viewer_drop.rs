//! Dropping a viewer takes its wake callback back from the viewer's thread.

use std::sync::mpsc;
use std::thread::{self, ThreadId};
use std::time::Duration;

use chasm_client::terminal::{Target, Viewer};

/// Reports the thread it is dropped on.
struct Owned(mpsc::Sender<ThreadId>);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = self.0.send(thread::current().id());
    }
}

#[test]
fn dropping_a_viewer_drops_its_wake_there_while_its_thread_still_runs() {
    let target = Target {
        channel: "test".into(),
        session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        run_id: "1".into(),
    };
    let (connecting, started) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (dropped, dropped_on) = mpsc::channel();
    let owned = Owned(dropped);
    let viewer = Viewer::attach(
        target,
        move |_: &Target| {
            let _ = connecting.send(());
            // Keeps the viewer's thread here until the test lets go.
            let _ = released.recv();
            Err(std::io::ErrorKind::NotConnected.into())
        },
        move || {
            let _ = &owned;
        },
    );
    started
        .recv_timeout(Duration::from_secs(10))
        .expect("the viewer's thread connects");
    drop(viewer);
    assert_eq!(dropped_on.try_recv(), Ok(thread::current().id()));
    drop(release);
}
