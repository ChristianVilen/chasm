//! The channel's one app: a second launch, or `chasm open`, shows this
//! app's window, or hands it the links it was given, instead of starting
//! another app ([`chasm_core::app_instance`]).

use std::sync::Mutex;

use anyhow::Result;
use async_channel::{Receiver, Sender};
use chasm_core::app_instance::{self, Admission, Listener, Request};
use chasm_core::channel::ChannelPaths;
use gpui::App;

use crate::app_window;

/// This app's claim on the channel, kept to give it up for a relaunch and
/// take it back if the relaunch fails.
struct Instance {
    paths: ChannelPaths,
    requests: Sender<Request>,
    listener: Option<Listener>,
}

static INSTANCE: Mutex<Option<Instance>> = Mutex::new(None);

/// Makes this process the channel's app, before it opens anything, with
/// `first` its first request: the requests to come, or `None` once an app
/// already running took `first`. Without the socket the app still runs;
/// only a second launch can't reach it. An app that holds the channel
/// without answering is an error, as starting another beside it would
/// be, and so is one that didn't take the links of `first`.
pub fn launch(paths: &ChannelPaths, first: Request) -> Result<Option<Receiver<Request>>> {
    let (sender, requests) = async_channel::unbounded::<Request>();
    // This app opens its own links as it would another launch's, before
    // another launch's can arrive. Should another app take `first`,
    // this process ends without opening anything.
    if let Request::Open(links) = &first
        && handler(sender.clone())(Request::Open(links.clone())) == Admission::Full
    {
        anyhow::bail!("too many links at once");
    }
    let listener = match app_instance::launch(paths, &first, handler(sender.clone())) {
        Ok(Some(listener)) => Some(listener),
        Ok(None) => return Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::TimedOut => return Err(err.into()),
        Err(err) if first != Request::Show => return Err(err.into()),
        Err(err) => {
            eprintln!("chasm-app: no single-instance socket: {err}");
            None
        }
    };
    *INSTANCE.lock().unwrap() = Some(Instance {
        paths: paths.clone(),
        requests: sender,
        listener,
    });
    Ok(Some(requests))
}

/// Whether another launch reaches this app, or the one taking over from it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn reachable() -> bool {
    match INSTANCE.try_lock() {
        Ok(instance) => instance.as_ref().is_some_and(|i| i.listener.is_some()),
        // Held while [`hand_over`] starts another.
        Err(std::sync::TryLockError::WouldBlock) => true,
        Err(std::sync::TryLockError::Poisoned(_)) => false,
    }
}

/// Passes each request on, the links only if the queue has room for them;
/// links turned away still show the window, which says so.
fn handler(requests: Sender<Request>) -> impl Fn(Request) -> Admission + Send + Sync + 'static {
    move |request| {
        if let Request::Open(links) = &request {
            let admitted = crate::open_links::admit(links.len());
            if admitted == Admission::Full {
                let _ = requests.send_blocking(Request::Show);
                return admitted;
            }
        }
        let _ = requests.send_blocking(request);
        Admission::Taken
    }
}

/// Shows the window for each request [`launch`] takes, and queues the
/// links of each.
pub fn listen(requests: Receiver<Request>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(request) = requests.recv().await {
            cx.update(|cx| {
                let queue = crate::open_links::Queue::global(cx);
                match request {
                    Request::Open(links) => {
                        let targets = (links.into_iter())
                            .map(crate::open_links::Target::Link)
                            .collect();
                        queue.update(cx, |queue, cx| queue.push(targets, cx));
                    }
                    Request::Show => {
                        // Nobody looks at this app, so the one the user just
                        // started from disk can be the one that opens.
                        #[cfg(target_os = "linux")]
                        if app_window::current(cx).is_none()
                            && !crate::dev_control::enabled()
                            && crate::relaunch::replaced()
                        {
                            return crate::relaunch::yield_to_installed(show, cx);
                        }
                        // What was turned away is told.
                        queue.update(cx, |_, cx| cx.notify());
                    }
                }
                show(cx);
            });
        }
    })
    .detach();
}

/// Queues what the system asked the app to open, `application:openURLs:`
/// on macOS, if there is room, and shows the window.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn open_native(urls: Vec<String>, cx: &mut App) {
    if urls.is_empty() {
        return;
    }
    let queue = crate::open_links::Queue::global(cx);
    if crate::open_links::admit(urls.len()) == Admission::Taken {
        let targets = urls
            .iter()
            .map(|url| crate::open_links::native_target(url))
            .collect();
        queue.update(cx, |queue, cx| queue.push(targets, cx));
    } else {
        // What was turned away is told.
        queue.update(cx, |_, cx| cx.notify());
    }
    show(cx);
}

/// Gives up the socket to the app `start` starts to replace this one, and
/// takes it back if `start` fails, so a second launch still reaches this
/// app. `start` is given the channel's paths if this app claimed it.
pub fn hand_over(start: impl FnOnce(Option<&ChannelPaths>) -> Result<()>) -> Result<()> {
    let mut instance = INSTANCE.lock().unwrap();
    if let Some(listener) = instance.as_mut().and_then(|i| i.listener.take()) {
        listener.release();
    }
    let started = start(instance.as_ref().map(|i| &i.paths));
    if started.is_err()
        && let Some(instance) = instance.as_mut()
    {
        instance.listener = Listener::try_bind(&instance.paths, handler(instance.requests.clone()))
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
        let requests = launch(&paths, Request::Show).unwrap().unwrap();
        assert!(app_instance::running(&paths));
        assert!(hand_over(|_| anyhow::bail!("no app to start")).is_err());
        assert!(app_instance::show_running(&paths).unwrap());
        assert_eq!(requests.recv_blocking().unwrap(), Request::Show);
        // Links still reach it after the failed relaunch.
        let open = Request::Open(vec!["chasm://session/x".into()]);
        assert!(app_instance::ask_running(&paths, &open).unwrap());
        assert_eq!(requests.recv_blocking().unwrap(), open);
        hand_over(|_| {
            assert!(!app_instance::running(&paths));
            Ok(())
        })
        .unwrap();
        assert!(!app_instance::running(&paths));
    }
}
