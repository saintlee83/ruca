//! AppKit pasteboard access stays on the main thread.
use super::{MAX_BYTES, route::snapshot};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSArray, ns_string};
use std::io;

#[cfg(not(test))]
pub(super) fn has_files() -> bool {
    // SAFETY: this AppKit symbol is available on all supported macOS versions.
    let file = unsafe { objc2_app_kit::NSPasteboardTypeFileURL };
    NSPasteboard::generalPasteboard()
        .availableTypeFromArray(&NSArray::from_slice(&[file]))
        .is_some()
}

pub(super) fn version() -> Option<isize> {
    let board = NSPasteboard::generalPasteboard();
    let change = board.changeCount();
    board.availableTypeFromArray(&formats()).map(|_| change)
}

fn formats() -> objc2::rc::Retained<NSArray<objc2_foundation::NSString>> {
    // SAFETY: both constants are available on supported macOS versions.
    unsafe {
        NSArray::from_slice(&[
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
            ns_string!("public.jpeg"),
        ])
    }
}

pub(super) fn read(expected: Option<isize>) -> io::Result<Option<Vec<u8>>> {
    // Headless UI tests supply snapshots directly, never use the desktop pasteboard.
    if cfg!(test) {
        return Ok(None);
    }
    let board = NSPasteboard::generalPasteboard();
    snapshot(expected, || board.changeCount(), || read_image(&board))
}

fn read_image(pasteboard: &NSPasteboard) -> io::Result<Option<Vec<u8>>> {
    // SAFETY: the string type is available on supported macOS versions.
    let text = unsafe { NSPasteboardTypeString };
    let Some(format) = pasteboard.availableTypeFromArray(&formats()) else {
        return Ok(None);
    };
    if pasteboard
        .stringForType(text)
        .is_some_and(|s| s.length() != 0)
    {
        return Ok(None);
    }
    let data = pasteboard
        .dataForType(&format)
        .ok_or_else(|| io::Error::other("Could not read the clipboard image."))?;
    if data.length() > MAX_BYTES {
        return Err(io::Error::other("The clipboard image exceeds 64 MiB."));
    }
    Ok(Some(data.to_vec()))
}
