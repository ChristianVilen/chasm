//! Desktop requests can outlive the click or the window. Keep service
//! discovery and launcher waits off the UI thread.
use std::path::Path;
use std::time::Duration;

use ashpd::desktop::open_uri::{OpenDirectoryRequest, OpenFileRequest};
use futures_lite::future::block_on;
use gpui::App;

const WAIT: Duration = Duration::from_secs(5);

fn dispatch(cx: &App, request: impl FnOnce() -> Result<(), String> + Send + 'static) {
    let window = cx
        .active_window()
        .into_iter()
        .chain(cx.windows())
        .find_map(|w| w.downcast::<super::Root>());
    let (done, opened) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = done.send_blocking(request());
    });
    cx.spawn(async move |cx| {
        if let Ok(Err(message)) = opened.recv().await {
            eprintln!("chasm-app: {message}");
            if let Some(window) = window {
                let _ = window.update(cx, |root, _, cx| {
                    root.shell().update(cx, |shell, cx| {
                        shell.notice = Some(super::Notice::Failed(message));
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

fn session() -> Option<zbus::Connection> {
    let builder = zbus::connection::Builder::session().ok()?;
    block_on(builder.method_timeout(WAIT).build()).ok()
}

// The portal acknowledges the method before the user answers a chooser.
// Bound the separate response wait without opening a second handler if
// the first request could still succeed.
fn portal(
    request: impl Future<Output = Result<ashpd::desktop::Request<()>, ashpd::Error>>,
    timeout: Duration,
) -> Result<bool, String> {
    block_on(futures_lite::future::or(
        async { Ok(handled(request.await.and_then(|r| r.response()))) },
        async {
            async_io::Timer::after(timeout).await;
            Err("The desktop portal didn't respond. Check for an open chooser.".into())
        },
    ))
}

const CHOOSER_WAIT: Duration = Duration::from_secs(120);

fn handled(result: Result<(), ashpd::Error>) -> bool {
    matches!(
        result,
        Ok(())
            | Err(ashpd::Error::Response(
                ashpd::desktop::ResponseError::Cancelled
            ))
    )
}

pub(crate) fn open_url(url: &str, cx: &App) {
    if cx.is_test() {
        return cx.open_url(url);
    }
    let url = url.to_owned();
    dispatch(cx, move || {
        let uri = ashpd::Uri::parse(&url).map_err(|_| "Invalid link".to_owned())?;
        if open::that_detached_with_timeout(uri.as_str(), WAIT).is_ok() {
            return Ok(());
        }
        if let Some(connection) = session()
            && portal(
                OpenFileRequest::default()
                    .connection(Some(connection))
                    .send_uri(&uri),
                CHOOSER_WAIT,
            )?
        {
            return Ok(());
        }
        Err(
            "Can't open link. Check the default application, xdg-utils or the desktop portal."
                .into(),
        )
    });
}

pub(super) fn reveal(path: &Path, cx: &App) {
    let path = path.to_owned();
    dispatch(cx, move || {
        show(&path, session(), |dir| {
            open::that_detached_with_timeout(dir, WAIT)
        })
    });
}

/// FileManager1 and OpenDirectory select the item. Ordinary launchers must
/// receive only a directory, never a file (which could be executable).
fn show(
    path: &Path,
    bus: Option<zbus::Connection>,
    open: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let failed = |e| format!("Can't reveal {}: {e}", path.display());
    let path = std::path::absolute(path).map_err(failed)?;
    let metadata = path.metadata().map_err(failed)?;
    if let Some(connection) = bus {
        if let Ok(uri) = url::Url::from_file_path(&path)
            && block_on(connection.call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &([uri.as_str()].as_slice(), ""),
            ))
            .is_ok()
        {
            return Ok(());
        }
        if (metadata.is_file() || metadata.is_dir())
            && let Ok(file) = std::fs::File::open(&path)
            && portal(
                OpenDirectoryRequest::default()
                    .connection(Some(connection))
                    .send(&file),
                CHOOSER_WAIT,
            )?
        {
            return Ok(());
        }
    }
    let directory = if metadata.is_dir() {
        path.as_path()
    } else {
        path.parent()
            .ok_or_else(|| format!("No parent folder for {}", path.display()))?
    };
    open(directory).map_err(|_| {
        format!(
            "Can't reveal {}. Check your file manager and xdg-utils.",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fallback_opens_only_directories_and_reports_missing_services() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("my worktree");
        std::fs::create_dir(&worktree).unwrap();
        let file = worktree.join("a #1.txt");
        std::fs::write(&file, "").unwrap();
        for path in [&file, &worktree] {
            show(path, None, |target| {
                assert_eq!(target, worktree);
                Ok(())
            })
            .unwrap();
        }
        assert!(
            show(&file, None, |_| Err(std::io::ErrorKind::NotFound.into()))
                .unwrap_err()
                .contains("xdg-utils")
        );
    }

    #[test]
    fn a_missing_response_times_out() {
        assert!(portal(std::future::pending(), Duration::ZERO).is_err());
    }

    #[test]
    fn cancellation_finishes_the_request() {
        assert!(handled(Err(ashpd::Error::Response(
            ashpd::desktop::ResponseError::Cancelled
        ))));
        assert!(!handled(Err(ashpd::Error::Response(
            ashpd::desktop::ResponseError::Other
        ))));
    }
}
