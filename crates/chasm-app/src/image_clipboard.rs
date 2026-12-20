//! Puts an image file's pixels on the clipboard as PNG, which pastes into
//! other apps as an image. gpui writes an image entry on macOS; on Linux,
//! where gpui offers only text, `wl-copy` or `xclip` holds it.

use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};

use gpui::{App, AppContext as _, Task};

/// The largest image file copied.
const MAX_FILE: u64 = 64 * 1024 * 1024;

/// Copies the image file at `path`, saying why when it can't.
pub fn copy(path: PathBuf, cx: &App) -> Task<Result<(), String>> {
    let read = cx.background_spawn(async move { read_png(&path) });
    cx.spawn(async move |cx| {
        let png = read.await?;
        write(png, cx).await
    })
}

/// Copies the image `bytes` of a file hold, saying why when it can't.
pub fn copy_bytes(bytes: Vec<u8>, cx: &App) -> Task<Result<(), String>> {
    let read = cx.background_spawn(async move { png(bytes) });
    cx.spawn(async move |cx| {
        let png = read.await?;
        write(png, cx).await
    })
}

/// The file at `path` as PNG: its own bytes if it is one, else its first
/// frame encoded.
fn read_png(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("Can't read the image: {e}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Can't read the image: {e}"))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("The image is too large to copy".into());
    }
    png(bytes)
}

/// `bytes` of an image as PNG.
fn png(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    let unreadable = || "Can't copy this kind of image".to_owned();
    match image::guess_format(&bytes).map_err(|_| unreadable())? {
        image::ImageFormat::Png => Ok(bytes),
        _ => {
            let image = image::load_from_memory(&bytes).map_err(|_| unreadable())?;
            let mut out = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
                .map_err(|_| unreadable())?;
            Ok(out)
        }
    }
}

/// Tests read it back from gpui's clipboard on every platform.
#[cfg(any(not(target_os = "linux"), test))]
async fn write(png: Vec<u8>, cx: &mut gpui::AsyncApp) -> Result<(), String> {
    let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png);
    cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image)));
    Ok(())
}

/// Hands `png` to the session's clipboard tool, which serves it after
/// it returns.
#[cfg(all(target_os = "linux", not(test)))]
async fn write(png: Vec<u8>, cx: &mut gpui::AsyncApp) -> Result<(), String> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    cx.background_spawn(async move { pipe(wayland, &png) })
        .await
}

#[cfg(all(target_os = "linux", not(test)))]
fn pipe(wayland: bool, png: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let (program, args): (&str, &[&str]) = match wayland {
        true => ("wl-copy", &["--type", "image/png"]),
        false => (
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-i"],
        ),
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| format!("Copying an image needs {program}"))?;
    let written = child.stdin.take().map(|mut stdin| stdin.write_all(png));
    let status = child.wait().map_err(|e| format!("{program} failed: {e}"))?;
    match written {
        Some(Ok(())) if status.success() => Ok(()),
        _ => Err(format!("{program} couldn't copy the image")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(format: image::ImageFormat) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(3, 2, image::Rgb([200, 30, 30]));
        let mut out = Vec::new();
        image.write_to(&mut Cursor::new(&mut out), format).unwrap();
        out
    }

    #[test]
    fn a_png_is_copied_as_it_is() {
        let bytes = encoded(image::ImageFormat::Png);
        assert_eq!(png(bytes.clone()), Ok(bytes));
    }

    #[test]
    fn other_formats_are_copied_as_png_of_the_same_size() {
        for format in [image::ImageFormat::Jpeg, image::ImageFormat::Bmp] {
            let out = png(encoded(format)).unwrap();
            assert_eq!(image::guess_format(&out).unwrap(), image::ImageFormat::Png);
            let decoded = image::load_from_memory(&out).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (3, 2));
        }
    }

    #[test]
    fn what_is_no_image_is_refused() {
        assert!(png(b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()).is_err());
        assert!(read_png(Path::new("/nonexistent/x.png")).is_err());
    }
}
