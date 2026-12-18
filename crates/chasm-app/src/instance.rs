//! The channel's one app: a second launch, or `chasm open`, shows this
//! app's window instead of starting another app
//! ([`chasm_core::app_instance`]).

use std::sync::Mutex;

use anyhow::Result;
use async_channel::{Receiver, Sender};
use chasm_core::app_instance::{self, Listener};
use chasm_core::channel::ChannelPaths;
use gpui::App;

use crate::app_window;

/// This app's claim on the channel, kept to give it up for a relaunch and
/// take it back if the relaunch fails.
struct Instance {
    paths: ChannelPaths,
    shown: Sender<()>,
    listener: Option<Listener>,
}

static INSTANCE: Mutex<Option<Instance>> = Mutex::new(None);

/// Makes this process the channel's app, before it opens anything: the
/// requests to show its window, or `None` once an app already running
/// showed its own. Without the socket the app still runs; only a second
/// launch can't reach it. An app that holds the channel without answering
/// is an error, as starting another beside it would be.
pub fn launch(paths: &ChannelPaths) -> Result<Option<Receiver<()>>> {
    let (shown, requests) = async_channel::unbounded::<()>();
    let listener = match app_instance::launch(paths, request(shown.clone())) {
        Ok(Some(listener)) => Some(listener),
        Ok(None) => return Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::TimedOut => return Err(err.into()),
        Err(err) => {
            eprintln!("chasm-app: no single-instance socket: {err}");
            None
        }
    };
    *INSTANCE.lock().unwrap() = Some(Instance {
        paths: paths.clone(),
        shown,
        listener,
    });
    Ok(Some(requests))
}

fn request(shown: Sender<()>) -> impl Fn() + Send + Sync + 'static {
    move || {
        let _ = shown.send_blocking(());
    }
}

/// Shows the window for each request [`launch`] takes.
pub fn listen(requests: Receiver<()>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while requests.recv().await.is_ok() {
            cx.update(show);
        }
    })
    .detach();
}

/// Gives up the socket to the app `start` starts to replace this one, and
/// takes it back if `start` fails, so a second launch still reaches this
/// app.
pub fn hand_over(start: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut instance = INSTANCE.lock().unwrap();
    if let Some(listener) = instance.as_mut().and_then(|i| i.listener.take()) {
        listener.release();
    }
    let started = start();
    if started.is_err()
        && let Some(instance) = instance.as_mut()
    {
        instance.listener = Listener::try_bind(&instance.paths, request(instance.shown.clone()))
            .unwrap_or_else(|err| {
                eprintln!("chasm-app: no single-instance socket: {err}");
                None
            });
    }
    started
}

/// Shows the window, opening one if none is open, and brings the app to
/// the front; a controlled app stays where it is.
fn show(cx: &mut App) {
    let Some(window) = app_window::show(cx) else {
        return;
    };
    if crate::dev_control::enabled() {
        return;
    }
    cx.activate(true);
    let _ = window.update(cx, |_, window, _| window.activate_window());
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use chasm_core::channel::Channel;

    #[test]
    fn a_failed_relaunch_keeps_the_app_reachable() {
        let tmp = tempfile::tempdir().unwrap();
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let mut paths =
            ChannelPaths::new(Channel::parse("test-instance").unwrap(), tmp.path(), uid);
        paths.runtime_dir = tmp.path().join("run");
        std::fs::create_dir_all(&paths.runtime_dir).unwrap();
        let requests = launch(&paths).unwrap().unwrap();
        assert!(app_instance::running(&paths));
        assert!(hand_over(|| anyhow::bail!("no app to start")).is_err());
        assert!(app_instance::show_running(&paths).unwrap());
        requests.recv_blocking().unwrap();
        hand_over(|| {
            assert!(!app_instance::running(&paths));
            Ok(())
        })
        .unwrap();
        assert!(!app_instance::running(&paths));
    }
}
