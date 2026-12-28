//! File drops and clipboard images reach the PTY as one ordinary paste: of
//! their paths here, or for a server's terminal of their copies' there.

use std::fs;
use std::io::{BufWriter, Cursor, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_client::terminal::{MAX_INPUT_BYTES, MAX_INPUT_EVENTS, input_bytes};
use chasm_run::session_dir::{EXIT, PASTES, SessionLock};
use chasm_shim_protocol::{InputEvent, Key, KeyKind};
use gpui::{
    App, AsyncApp, ClipboardEntry, ClipboardItem, Context, DragMoveEvent, ExternalPaths,
    PlatformInput, Task, WeakEntity, Window,
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use tempfile::TempPath;

use super::{Sending, TerminalPane};

const MAX_BYTES: usize = 64 * 1024 * 1024;
/// How often the pane looks how far the files on their way are.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::clipboard_image;

/// Has files that are dragged over an element after typing be dropped on it:
/// GPUI turns a drop into mouse events only after it looked at what was used
/// last, and finds nothing under the pointer while that is the keyboard. For
/// `on_drag_move`.
pub fn file_drag(event: &DragMoveEvent<ExternalPaths>, window: &mut Window, cx: &mut App) {
    if window.last_input_was_keyboard() && event.bounds.contains(&event.event.position) {
        restore_drag_hover(window, cx);
    }
}

/// The same as a key is pressed during the drag.
pub fn restore_drag_hover(window: &Window, cx: &mut App) {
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
    /// It turned something away: nothing more is taken, so that only the
    /// end is missing.
    full: bool,
    /// Whether it is of files that go to a server first.
    to_server: bool,
    /// Those files once they are on their way, and what repaints meanwhile.
    sending: Option<(Sending, Task<()>)>,
    /// Finishes the paste. Dropped with this, it never does.
    _task: Option<Task<()>>,
}

impl Pending {
    /// How far the files for a server are, if it is of any.
    pub(super) fn sending(&self) -> Option<String> {
        let shown = |(files, _): &(Sending, _)| (files.shown)();
        (self.to_server).then(|| (self.sending.as_ref()).map_or("Sending…".into(), shown))
    }

    pub(super) fn push(&mut self, event: InputEvent) -> bool {
        let bytes = self.bytes + input_bytes(&event);
        self.full |= bytes > MAX_INPUT_BYTES || self.events.len() >= MAX_INPUT_EVENTS;
        if self.full {
            return false;
        }
        self.bytes = bytes;
        self.events.push(event);
        true
    }
}

/// Reads an image from the clipboard.
type ReadImage = Box<dyn FnOnce() -> Result<Vec<u8>, &'static str> + Send>;

/// What a terminal that takes no input yet is to be given.
pub(super) enum Held {
    Input(InputEvent),
    Files(ExternalPaths),
    Image(ReadImage),
}

/// What was typed and pasted before there was a viewer, in order.
#[derive(Default)]
pub(super) struct Ahead {
    held: Vec<Held>,
    bytes: usize,
    /// As [`Pending::full`].
    full: bool,
}

impl Ahead {
    /// Keeps `held`, within what the viewer's queue takes.
    fn push(&mut self, held: Held) -> bool {
        let bytes = match &held {
            Held::Input(event) => self.bytes + input_bytes(event),
            Held::Files(_) | Held::Image(_) => self.bytes,
        };
        self.full |= bytes > MAX_INPUT_BYTES || self.held.len() >= MAX_INPUT_EVENTS;
        if self.full {
            return false;
        }
        self.bytes = bytes;
        self.held.push(held);
        true
    }

    pub(super) fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// The text it comes to, for showing it before there is a terminal.
    pub(super) fn text(&self) -> String {
        let mut out = String::new();
        for held in &self.held {
            match held {
                Held::Input(InputEvent::Key {
                    key, text, kind, ..
                }) if *kind != KeyKind::Release => match key {
                    Key::Enter => out.push('\n'),
                    Key::Tab => out.push('\t'),
                    Key::Backspace => {
                        out.pop();
                    }
                    _ => out.push_str(text.as_deref().unwrap_or_default()),
                },
                Held::Input(InputEvent::Paste(text) | InputEvent::ImeCommit { text }) => {
                    out.push_str(text)
                }
                _ => {}
            }
        }
        out
    }
}

impl TerminalPane {
    /// Keeps `held` for when the terminal first takes input; false if it
    /// is too much.
    pub(super) fn keep_ahead(&mut self, held: Held, cx: &mut Context<Self>) -> bool {
        let kept = self.ahead.as_mut().is_some_and(|ahead| ahead.push(held));
        if !kept {
            self.show_notice("Not sent: too much input before it started".into(), cx);
        }
        kept
    }

    /// Gives the terminal, which now takes input, what was typed and pasted
    /// for it, once.
    pub(super) fn send_ahead(&mut self, cx: &mut Context<Self>) {
        let Some(ahead) = self.ahead.take() else {
            return;
        };
        for held in ahead.held {
            match held {
                Held::Input(event) => {
                    if !self.deliver(event, cx) {
                        break;
                    }
                }
                Held::Files(paths) => self.paste_paths(&paths, cx),
                Held::Image(read) => self.paste_image(read, cx),
            }
        }
    }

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
        if !self.takes_input() || paths.paths().is_empty() {
            return;
        }
        if self.ahead.is_some() {
            self.keep_ahead(Held::Files(paths.clone()), cx);
            return;
        }
        if self.endpoint.is_remote() {
            let paths = paths.paths().to_vec();
            self.paste_sent(cx, async move |pane, cx| send(&pane, paths, cx).await);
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
        if self.ahead.is_some() {
            self.keep_ahead(Held::Image(Box::new(read)), cx);
            return;
        }
        if !self.takes_input() {
            self.show_notice("Cannot paste image: terminal not ready".into(), cx);
            return;
        }
        let Some(paths) = self.endpoint.local_paths().cloned() else {
            self.paste_sent(cx, async move |pane, cx| {
                let saved = cx.background_executor().spawn(async move {
                    let bytes = read()?;
                    temporary_png(bytes)
                });
                let file = saved
                    .await
                    .map_err(|e| format!("Cannot paste image: {e}"))?;
                // Here until it has been sent.
                send(&pane, vec![file.to_path_buf()], cx).await
            });
            return;
        };
        if self.busy_pasting(cx) {
            return;
        }
        let Some((terminal, run)) = self.of else {
            return;
        };
        let dir = chasm_run::run_dir(&paths, &terminal.to_string(), &run.to_string());
        // The weak pane belongs to exactly one run. Never look up focus or
        // the terminal's current run when the background work finishes.
        let task = cx.spawn(async move |pane, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bytes = read().map_err(|e| format!("Cannot paste image: {e}"))?;
                    save_image(&dir, bytes).map_err(|e| format!("Cannot paste image: {e}"))
                })
                .await;
            pane.update(cx, |pane, cx| match result {
                Ok((mut file, word)) => {
                    if pane.finish_paste(word, cx) {
                        file.disable_cleanup(true);
                    }
                }
                Err(error) => {
                    let error = pane.drop_paste(error);
                    pane.show_notice(error, cx);
                }
            })
            .ok();
        });
        self.pending_paste = Some(Pending {
            _task: Some(task),
            ..Default::default()
        });
    }

    /// Whether an earlier paste is still on its way, which it says.
    fn busy_pasting(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending_paste.is_some() {
            self.show_notice("Wait for the previous paste".into(), cx);
        }
        self.pending_paste.is_some()
    }

    /// Pastes the paths on the server that `sent` gives once the files are
    /// there, holding later input back until then.
    fn paste_sent(
        &mut self,
        cx: &mut Context<Self>,
        sent: impl AsyncFnOnce(WeakEntity<Self>, &mut AsyncApp) -> Result<Vec<PathBuf>, String>
        + 'static,
    ) {
        if self.busy_pasting(cx) {
            return;
        }
        self.notice = None;
        self.paste_failed = None;
        let task = cx.spawn(async move |pane, cx| {
            let words = sent(pane.clone(), cx).await.and_then(|paths| {
                let words = paths.iter().map(|p| shell_path(p));
                Ok(words.collect::<Result<Vec<_>, _>>()?.join(" "))
            });
            pane.update(cx, |pane, cx| {
                let failed = match words {
                    Ok(_) if !pane.takes_input() => "The terminal lost its connection".to_owned(),
                    Ok(words) => {
                        pane.finish_paste(words, cx);
                        cx.notify();
                        return;
                    }
                    Err(error) => error,
                };
                pane.paste_failed = Some(pane.drop_paste(failed).into());
                cx.notify();
            })
            .ok();
        });
        self.pending_paste = Some(Pending {
            to_server: true,
            _task: Some(task),
            ..Default::default()
        });
        cx.notify();
    }

    /// Ends the paste under way with `word`, then sends what waited behind
    /// it. Returns whether `word` was sent.
    fn finish_paste(&mut self, word: String, cx: &mut Context<Self>) -> bool {
        let Some(pending) = self.pending_paste.take() else {
            return false;
        };
        if !self.takes_input() || !self.deliver(InputEvent::Paste(word), cx) {
            self.keyboard.reset();
            return false;
        }
        for event in pending.events {
            if !self.deliver(event, cx) {
                break;
            }
        }
        true
    }

    /// Ends the paste under way without one, for the reason `why`, which it
    /// returns with what became of the input behind it.
    pub(super) fn drop_paste(&mut self, mut why: String) -> String {
        let pending = self.pending_paste.take();
        if pending.is_some_and(|p| !p.events.is_empty()) {
            why.push_str(". Subsequent input was not sent.");
            self.keyboard.reset();
        }
        why
    }

    /// Stops the files on their way to the server.
    pub(super) fn cancel_paste(&mut self, cx: &mut Context<Self>) {
        let canceled = self.drop_paste("Canceled".into());
        self.show_notice(canceled, cx);
    }
}

/// Sends the files at `paths` to the server of `pane`, which shows how far
/// they are. Returns their paths there.
async fn send(
    pane: &WeakEntity<TerminalPane>,
    paths: Vec<PathBuf>,
    cx: &mut AsyncApp,
) -> Result<Vec<PathBuf>, String> {
    let done = pane.update(cx, |pane, cx| {
        let send = pane.send_files.clone()?;
        let mut files = send(paths, cx);
        let done = std::mem::replace(&mut files.done, Task::ready(Ok(Vec::new())));
        let look = cx.spawn(async move |pane, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_EVERY).await;
                if pane.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        pane.pending_paste.as_mut()?.sending = Some((files, look));
        cx.notify();
        Some(done)
    });
    match done {
        Ok(Some(done)) => done.await,
        _ => Err("Cannot send files to this terminal".into()),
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

/// The image in `bytes`, turned the way it is meant to be seen.
fn decode(bytes: Vec<u8>) -> Result<DynamicImage, Box<dyn std::error::Error + Send + Sync>> {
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
    Ok(image)
}

/// The image in `bytes` as a PNG that goes once the path is dropped.
fn temporary_png(bytes: Vec<u8>) -> Result<TempPath, Box<dyn std::error::Error + Send + Sync>> {
    let image = decode(bytes)?;
    let mut file = tempfile::Builder::new()
        .prefix("image-")
        .suffix(".png")
        .tempfile()?;
    write_png(&image, file.as_file_mut())?;
    Ok(file.into_temp_path())
}

fn write_png(
    image: &DynamicImage,
    file: &mut fs::File,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut writer = BufWriter::new(file);
    image.write_to(&mut writer, ImageFormat::Png)?;
    writer.flush()?;
    Ok(())
}

fn save_image(
    dir: &Path,
    bytes: Vec<u8>,
) -> Result<(TempPath, String), Box<dyn std::error::Error + Send + Sync>> {
    let image = decode(bytes)?;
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
    write_png(&image, file.as_file_mut())?;
    Ok((file.into_temp_path(), word))
}

#[cfg(test)]
mod tests;
