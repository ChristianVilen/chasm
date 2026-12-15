//! The system's dialog for choosing a folder: NSOpenPanel on macOS, the
//! desktop portal's file chooser on Linux.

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
