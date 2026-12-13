//! GPUI copies and hashes image bytes synchronously. Inspect only the
//! offered types on the UI thread, then read the same pasteboard revision
//! on the worker. Finder files and plain text follow GPUI's usual path.

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSPasteboard;
use objc2_foundation::NSString;

use super::MAX_BYTES;

pub(in crate::pane) fn clipboard_image(
    cx: &gpui::App,
) -> Option<impl FnOnce() -> Result<Vec<u8>, &'static str> + use<>> {
    if cx.is_test()
        || cx
            .try_global::<chasm_editor::ClipboardOverride>()
            .is_some_and(|o| o.0.is_some())
    {
        return None;
    }
    image_reader(&NSPasteboard::generalPasteboard())
}

fn image_reader(
    board: &NSPasteboard,
) -> Option<impl FnOnce() -> Result<Vec<u8>, &'static str> + use<>> {
    let revision = board.changeCount();
    let types = board.types()?;
    let offers = |kind| types.containsObject(&NSString::from_str(kind));
    if offers("public.file-url") || offers("NSFilenamesPboardType") {
        return None;
    }
    let kind = [
        "public.png",
        "public.jpeg",
        "org.webmproject.webp",
        "com.compuserve.gif",
        "com.microsoft.bmp",
        "public.tiff",
        "com.microsoft.ico",
        "public.pbm",
    ]
    .into_iter()
    .find(|kind| offers(kind))?;
    let name = board.name().to_string();
    Some(move || {
        autoreleasepool(|_| {
            let board = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
            if board.changeCount() != revision {
                return Err("clipboard changed");
            }
            let data = board
                .dataForType(&NSString::from_str(kind))
                .ok_or("image unavailable")?;
            if board.changeCount() != revision {
                return Err("clipboard changed");
            }
            if data.length() > MAX_BYTES {
                return Err("image exceeds 64 MiB");
            }
            Ok(data.to_vec())
        })
    })
}

#[test]
fn reads_only_the_requested_image_without_changing_the_pasteboard() {
    use objc2_foundation::NSData;
    autoreleasepool(|_| {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let image = NSData::with_bytes(b"synthetic");
        assert!(board.setData_forType(Some(&image), &NSString::from_str("public.png")));
        let revision = board.changeCount();
        let read = image_reader(&board).unwrap();
        assert_eq!(
            std::thread::spawn(read).join().unwrap().unwrap(),
            b"synthetic"
        );
        assert_eq!(board.changeCount(), revision);
        let stale = image_reader(&board).unwrap();
        board.clearContents();
        assert!(stale().is_err());
    });
}
