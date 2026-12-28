//! AppKit pasteboard access stays on the main thread.
use super::{MAX_BYTES, MAX_HTML, has_picture, route::snapshot};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSArray, NSFileManager, NSString, ns_string};
use std::{
    io,
    path::{Path, PathBuf},
};

/// The files that were copied in the Finder.
#[cfg(not(test))]
pub(super) fn files() -> Vec<PathBuf> {
    files_on(&NSPasteboard::generalPasteboard())
}

/// The full paths, as winit reads them for a drop: AppKit makes the list from every item.
fn files_on(board: &NSPasteboard) -> Vec<PathBuf> {
    let list = board.propertyListForType(ns_string!("NSFilenamesPboardType"));
    let list = list.and_then(|list| list.downcast::<NSArray>().ok());
    let names = list.iter().flat_map(|list| list.iter());
    let names = names.filter_map(|name| name.downcast::<NSString>().ok());
    names.map(|name| PathBuf::from(name.to_string())).collect()
}

/// The name the Finder shows for a file: maybe without its ending, and that of some folders in
/// the language of the user.
pub(super) fn shown_name(file: &Path) -> String {
    let path = NSString::from_str(&file.to_string_lossy());
    NSFileManager::defaultManager()
        .displayNameAtPath(&path)
        .to_string()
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
    // SAFETY: the string type is available on supported macOS versions.
    let text = unsafe { NSPasteboardTypeString };
    let alone = || board.stringForType(text).is_none_or(|s| s.length() == 0);
    snapshot(
        expected,
        || board.changeCount(),
        || match alone() {
            true => read_image(&board),
            false => Ok(None),
        },
    )
}

/// The state of the pasteboard if it has a picture that belongs beside its text.
pub(super) fn beside() -> Option<isize> {
    let board = NSPasteboard::generalPasteboard();
    let change = board.changeCount();
    is_beside(&board).then_some(change)
}

pub(super) fn read_beside(expected: isize) -> io::Result<Option<Vec<u8>>> {
    let board = NSPasteboard::generalPasteboard();
    snapshot(
        Some(expected),
        || board.changeCount(),
        || read_image(&board),
    )
}

/// A file has its icon as a picture, and a copied table or page one of its own words.
fn is_beside(board: &NSPasteboard) -> bool {
    let rich = [ns_string!("public.html"), ns_string!("public.rtf")];
    let rich = || rich.iter().find_map(|name| board.dataForType(name));
    board.availableTypeFromArray(&formats()).is_some()
        && files_on(board).is_empty()
        && rich().is_none_or(|data| has_picture(&data.to_vec()))
}

/// The page or the document that the text was copied from.
pub(super) fn html() -> Option<Vec<u8>> {
    html_on(&NSPasteboard::generalPasteboard())
}

fn html_on(board: &NSPasteboard) -> Option<Vec<u8>> {
    let data = board.dataForType(ns_string!("public.html"))?;
    (data.length() <= MAX_HTML).then(|| data.to_vec())
}

fn read_image(pasteboard: &NSPasteboard) -> io::Result<Option<Vec<u8>>> {
    let Some(format) = pasteboard.availableTypeFromArray(&formats()) else {
        return Ok(None);
    };
    let data = pasteboard
        .dataForType(&format)
        .ok_or_else(|| io::Error::other("Could not read the clipboard image."))?;
    if data.length() > MAX_BYTES {
        return Err(io::Error::other("The clipboard image exceeds 64 MiB."));
    }
    Ok(Some(data.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::NSPasteboardWriting;
    use objc2_foundation::{NSData, NSURL};

    #[test]
    fn a_picture_comes_with_the_words_unless_it_only_shows_them() {
        // A pasteboard of its own. The user's is never touched.
        let board = NSPasteboard::pasteboardWithUniqueName();
        let picture = NSData::with_bytes(include_bytes!("../../../assets/ruca.png"));
        // SAFETY: the types are available on supported macOS versions.
        let (png, text) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeString) };
        let mut told = vec![];
        for (rich, content) in [
            (None, ""),
            (Some("public.html"), "<p>See <IMG src=\"a.png\"></p>"),
            (Some("public.html"), "<table><td>1</td></table>"),
            (Some("public.rtf"), r"{\rtf1 {\pict\pngblip 00}}"),
            (Some("public.rtf"), r"{\rtf1 words}"),
        ] {
            board.clearContents();
            board.setString_forType(ns_string!("See"), text);
            board.setData_forType(Some(&picture), png);
            if let Some(rich) = rich {
                let content = NSData::with_bytes(content.as_bytes());
                board.setData_forType(Some(&content), &NSString::from_str(rich));
            }
            told.push(is_beside(&board));
        }
        board.clearContents();
        board.setString_forType(ns_string!("See"), text);
        told.push(is_beside(&board));
        // SAFETY: nothing uses this pasteboard after it.
        unsafe { objc2::msg_send![&board, releaseGlobally] }
        assert_eq!(told, [true, true, false, true, false, false]);
    }

    #[test]
    fn the_page_of_a_copied_text_is_read_unless_it_is_huge() {
        // A pasteboard of its own. The user's is never touched.
        let board = NSPasteboard::pasteboardWithUniqueName();
        let mut told = vec![];
        for page in ["", "<a href=\"b\">c</a>", &"x".repeat(MAX_HTML + 1)] {
            board.clearContents();
            if !page.is_empty() {
                let page = NSData::with_bytes(page.as_bytes());
                board.setData_forType(Some(&page), ns_string!("public.html"));
            }
            told.push(html_on(&board));
        }
        // SAFETY: nothing uses this pasteboard after it.
        unsafe { objc2::msg_send![&board, releaseGlobally] }
        assert_eq!(told, [None, Some(b"<a href=\"b\">c</a>".to_vec()), None]);
    }

    #[test]
    fn every_copied_file_is_read_with_its_full_name() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let files = [
            "it's a \"note\".txt",
            "\u{1112}\u{1161}\u{11ab}.txt",
            "one\ntwo",
            "folder",
            "gone?#%20.png",
        ]
        .map(|name| root.path().join(name));
        for file in &files[..3] {
            std::fs::write(file, "")?;
        }
        std::fs::create_dir(&files[3])?;
        // A pasteboard of its own. The user's is never touched.
        let board = NSPasteboard::pasteboardWithUniqueName();
        let urls = files.clone().map(|file| {
            let path = NSString::from_str(file.to_str().unwrap());
            ProtocolObject::<dyn NSPasteboardWriting>::from_retained(NSURL::fileURLWithPath(&path))
        });
        board.clearContents();
        let wrote = board.writeObjects(&NSArray::from_retained_slice(&urls));
        let read = files_on(&board);
        board.clearContents();
        let text = ProtocolObject::from_retained(NSString::from_str("/etc/hosts"));
        let wrote = wrote && board.writeObjects(&NSArray::from_retained_slice(&[text]));
        let text = files_on(&board);
        // SAFETY: nothing uses this pasteboard after it.
        unsafe { objc2::msg_send![&board, releaseGlobally] }
        assert!(wrote);
        assert_eq!(read, files);
        assert!(text.is_empty());
        assert_eq!(
            shown_name(&files[1]),
            files[1].file_name().unwrap().to_string_lossy()
        );
        Ok(())
    }
}
