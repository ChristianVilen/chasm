//! File drops and clipboard images reach the PTY as one ordinary paste.

use std::fs;
use std::io::{BufWriter, Cursor, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use chasm_client::terminal::{MAX_INPUT_BYTES, MAX_INPUT_EVENTS, Status, input_bytes};
use chasm_run::session_dir::{EXIT, PASTES, SessionLock};
use chasm_shim_protocol::InputEvent;
use gpui::{
    App, ClipboardEntry, ClipboardItem, Context, DragMoveEvent, ExternalPaths, PlatformInput,
    Window,
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use tempfile::TempPath;

use super::TerminalPane;

const MAX_BYTES: usize = 64 * 1024 * 1024;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::clipboard_image;

// GPUI turns FileDrop into mouse events *after* checking input modality.
// Restore hover after typing before or during a drag so on_drop can hit-test.
pub(super) fn file_drag(event: &DragMoveEvent<ExternalPaths>, window: &mut Window, cx: &mut App) {
    if window.last_input_was_keyboard() && event.bounds.contains(&event.event.position) {
        restore_drag_hover(window, cx);
    }
}

pub(super) fn restore_drag_hover(window: &Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        if cx.has_active_drag() && window.last_input_was_keyboard() {
            window.dispatch_event(
                PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position: window.mouse_position(),
                    pressed_button: Some(gpui::MouseButton::Left),
                    modifiers: window.modifiers(),
                }),
                cx,
            );
        }
    });
}

/// Keep later input, especially Enter, behind the path the user pasted.
#[derive(Default)]
pub(super) struct Pending {
    events: Vec<InputEvent>,
    bytes: usize,
}

impl Pending {
    pub(super) fn push(&mut self, event: InputEvent) -> bool {
        let bytes = self.bytes + input_bytes(&event);
        if bytes > MAX_INPUT_BYTES || self.events.len() >= MAX_INPUT_EVENTS {
            return false;
        }
        self.bytes = bytes;
        self.events.push(event);
        true
    }
}

impl TerminalPane {
    pub(crate) fn paste_item(&mut self, mut item: ClipboardItem, cx: &mut Context<Self>) {
        // Finder can supply the files' icons as well as their paths.
        if let Some(paths) = item.entries().iter().find_map(|e| match e {
            ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => Some(paths),
            _ => None,
        }) {
            self.paste_paths(paths, cx);
        } else if let Some(image) = item.entries.iter_mut().find_map(|e| match e {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        }) {
            let bytes = std::mem::take(&mut image.bytes);
            self.paste_image(move || Ok(bytes), cx);
        } else if let Some(text) = item.text() {
            self.paste_text(text, cx);
        }
    }

    pub(super) fn drop_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.paste_paths(paths, cx);
    }

    fn paste_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if self.endpoint.is_remote() {
            self.show_notice(
                "Cannot paste local file paths into a remote terminal".into(),
                cx,
            );
            return;
        }
        if !self.takes_input() {
            return;
        }
        let words = paths
            .paths()
            .iter()
            .map(|p| shell_path(p))
            .collect::<Result<Vec<_>, _>>();
        match words {
            Ok(words) => self.paste_text(words.join(" "), cx),
            Err(error) => self.show_notice(error.into(), cx),
        }
    }

    pub(super) fn paste_image(
        &mut self,
        read: impl FnOnce() -> Result<Vec<u8>, &'static str> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(paths) = self.endpoint.local_paths().cloned() else {
            self.show_notice(
                "Cannot paste local images into a remote terminal".into(),
                cx,
            );
            return;
        };
        if !self
            .viewer
            .as_ref()
            .is_some_and(|v| matches!(v.status(), Status::Ready(_)))
        {
            self.show_notice("Cannot paste image: terminal not ready".into(), cx);
            return;
        }
        if self.pending_image.is_some() {
            self.show_notice("Still saving the previous image".into(), cx);
            return;
        }
        self.pending_image = Some(Pending::default());
        let dir = chasm_run::run_dir(&paths, &self.terminal.to_string(), &self.run.to_string());
        // The weak pane belongs to exactly one run. Never look up focus or
        // the terminal's current run when the background work finishes.
        cx.spawn(async move |pane, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bytes = read().map_err(|e| format!("Cannot paste image: {e}"))?;
                    save_image(&dir, bytes).map_err(|e| format!("Cannot paste image: {e}"))
                })
                .await;
            pane.update(cx, |pane, cx| {
                let pending = pane.pending_image.take().unwrap();
                match result {
                    Ok((mut file, word)) => {
                        if pane.takes_input() && pane.deliver(InputEvent::Paste(word), cx) {
                            file.disable_cleanup(true);
                            for event in pending.events {
                                if !pane.deliver(event, cx) {
                                    break;
                                }
                            }
                        }
                    }
                    Err(mut error) => {
                        if !pending.events.is_empty() {
                            error.push_str(". Subsequent input was not sent.");
                            pane.keyboard.reset();
                        }
                        pane.show_notice(error, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

fn shell_path(path: &Path) -> Result<String, &'static str> {
    let path = path.to_str().ok_or("Cannot paste a non-UTF-8 path")?;
    // Shell quotes cannot protect controls from the terminal line
    // discipline. In particular an unbracketed LF becomes Enter.
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err("Cannot paste an empty path or a path with control characters");
    }
    let mut word = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_whitespace() || (c.is_ascii_punctuation() && !"-_./:@%+,".contains(c)) {
            word.push('\\');
        }
        word.push(c);
    }
    Ok(word)
}

fn save_image(
    dir: &Path,
    bytes: Vec<u8>,
) -> Result<(TempPath, String), Box<dyn std::error::Error>> {
    if bytes.len() > MAX_BYTES {
        return Err("image exceeds 64 MiB".into());
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);

    if dir.join(EXIT).try_exists()? {
        return Err("terminal ended".into());
    }
    let pastes = dir.join(PASTES);
    if let Err(e) = chasm_core::os::private_dir().create(&pastes)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let meta = fs::symlink_metadata(&pastes)?;
    #[cfg(unix)]
    let private = meta.permissions().mode() & 0o077 == 0;
    #[cfg(windows)]
    let private = true;
    if !meta.is_dir() || !private {
        return Err("insecure paste directory".into());
    }
    let mut file = tempfile::Builder::new()
        .prefix("image-")
        .suffix(".png")
        .tempfile_in(&pastes)?;
    let word = shell_path(file.path())?;
    // Check *after* creation. If the run ends later, cleanup can unlink
    // the open file and writing through its descriptor won't recreate it.
    if dir.join(EXIT).try_exists()? || SessionLock::try_acquire(dir)?.is_some() {
        drop(file);
        let _ = fs::remove_dir(pastes);
        return Err("terminal ended".into());
    }
    let mut writer = BufWriter::new(file.as_file_mut());
    image.write_to(&mut writer, ImageFormat::Png)?;
    writer.flush()?;
    drop(writer);
    Ok((file.into_temp_path(), word))
}

#[cfg(test)]
mod tests;
