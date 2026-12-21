//! The system's dialog for choosing a folder or files: NSOpenPanel on
//! macOS, the desktop portal's file chooser on Linux.

use std::future::Future;
use std::path::PathBuf;

use gpui::{App, PathPromptOptions};

/// Asks the user for a folder, the dialog's button saying `prompt`: the
/// folder chosen, `None` if cancelled, `Err` if the dialog failed. `None`
/// at once where it can't open: in a controlled demo, which never shows
/// a window of the system's.
pub fn choose(
    prompt: &'static str,
    cx: &App,
) -> Option<impl Future<Output = Result<Option<PathBuf>, ()>> + use<>> {
    if crate::dev_control::enabled() {
        return None;
    }
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    Some(async move {
        match chosen.await {
            Ok(Ok(paths)) => Ok(paths.and_then(|p| p.into_iter().next())),
            Ok(Err(e)) => {
                eprintln!("chasm-app: the folder dialog failed: {e:#}");
                Err(())
            }
            Err(_) => Err(()),
        }
    })
}

/// Asks the user for files, several at once: those chosen, empty if
/// cancelled, `Err` if the dialog failed. In a controlled demo, which
/// never shows a window of the system's, it answers with the files its
/// `pick` command queued, or `None` at once without any.
pub fn choose_files(cx: &App) -> Option<impl Future<Output = Result<Vec<PathBuf>, ()>> + use<>> {
    let picked = match crate::dev_control::enabled() {
        true => Some(crate::dev_control::take_picked()?),
        false => None,
    };
    let chosen = picked.is_none().then(|| {
        cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        })
    });
    Some(async move {
        let Some(chosen) = chosen else {
            return Ok(picked.unwrap_or_default());
        };
        match chosen.await {
            Ok(Ok(paths)) => Ok(paths.unwrap_or_default()),
            Ok(Err(e)) => {
                eprintln!("chasm-app: the file dialog failed: {e:#}");
                Err(())
            }
            Err(_) => Err(()),
        }
    })
}

/// Asks the user for one file, the dialog's button saying `prompt`: the
/// file chosen, `None` if cancelled, `Err` if the dialog failed, as where
/// Linux has no desktop portal for it. In a controlled demo it answers with
/// the first file its `pick` command queued, or `None` at once without any.
pub fn choose_file(
    prompt: &'static str,
    cx: &App,
) -> Option<impl Future<Output = Result<Option<PathBuf>, ()>> + use<>> {
    let picked = match crate::dev_control::enabled() {
        true => Some(crate::dev_control::take_picked()?),
        false => None,
    };
    let chosen = picked.is_none().then(|| {
        cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        })
    });
    Some(async move {
        let Some(chosen) = chosen else {
            return Ok(picked.unwrap_or_default().into_iter().next());
        };
        match chosen.await {
            Ok(Ok(paths)) => Ok(paths.and_then(|p| p.into_iter().next())),
            Ok(Err(e)) => {
                eprintln!("chasm-app: the file dialog failed: {e:#}");
                Err(())
            }
            Err(_) => Err(()),
        }
    })
}
