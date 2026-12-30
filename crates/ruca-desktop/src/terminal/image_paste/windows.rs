//! A PNG registered by the producer takes precedence over Windows' DIB
//! conversions. Never ask a clipboard helper to allocate its entire payload.
use super::MAX_BYTES;
use std::io;

const BMP_HEADER: usize = 14;

/// A selection from Explorer, never a path inferred from clipboard text.
/// Keep the clipboard locked while Windows decodes its native file list.
#[cfg(all(windows, not(test)))]
pub(super) fn files() -> Option<Vec<std::path::PathBuf>> {
    use clipboard_win::{Clipboard, formats::CF_HDROP, raw};
    let version = raw::seq_num()?;
    if !raw::is_format_avail(CF_HDROP) {
        return None;
    }
    let _pinned = Clipboard::new_attempts(3).ok()?;
    super::unchanged(version, raw::seq_num, || {
        let invalid = || io::Error::other("Could not read the clipboard file selection.");
        if raw::size(CF_HDROP).is_none_or(|n| n.get() > super::MAX_HTML) {
            return Err(invalid());
        }
        let mut files = Vec::new();
        let count = raw::get_file_list_path(&mut files).map_err(|_| invalid())?;
        if count != files.len() || !local_selection(&files) {
            return Err(invalid());
        }
        Ok(files)
    })
    .ok()
}

#[cfg(windows)]
fn local_selection(files: &[std::path::PathBuf]) -> bool {
    use std::path::{Component, Prefix};
    (1..=super::MAX_FILES).contains(&files.len()) && files.iter().all(|file|{
        file.is_absolute() && matches!(file.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
    })
}

#[cfg(all(windows, test))]
#[test]
fn explorer_selection_is_whole_and_local() {
    use std::path::PathBuf;
    let one = PathBuf::from("C:/docs/Project Notes.md");
    let two = PathBuf::from("D:/work/회의.txt");
    assert!(local_selection(&[one.clone(), two.clone()]));
    for other in [
        "relative.doc",
        "Z:partial",
        "//host/docs/note",
        "//./pipe/message",
    ] {
        assert!(!local_selection(&[one.clone(), PathBuf::from(other)]));
    }
    assert!(!local_selection(&[]));
    assert!(!local_selection(&vec![two; super::MAX_FILES + 1]));
}

/// Supply the missing BITMAPFILEHEADER for a packed clipboard DIB. In
/// BITMAPINFOHEADER bitfields follow the header. V4/V5 already contain
/// those masks, so adding another 12 bytes would skip actual pixels.
fn bitmap(bytes: &mut [u8]) -> io::Result<()> {
    let invalid = || io::Error::other("Invalid clipboard bitmap.");
    let (prefix, dib) = bytes.split_at_mut(BMP_HEADER);
    if dib.len() < 40 {
        return Err(invalid());
    }
    let u32_at = |at| u32::from_le_bytes(dib[at..at + 4].try_into().unwrap());
    let header = u32_at(0) as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124) || header > dib.len() {
        return Err(invalid());
    }
    let bits = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32_at(16);
    let colors = match u32_at(32) {
        0 if bits <= 8 => 1usize << bits,
        count if count <= 256 => count as usize,
        _ => return Err(invalid()),
    };
    let masks = if header == 40 && compression == 3 {
        12
    } else {
        0
    };
    let offset = header + masks + 4 * colors;
    if offset >= dib.len() {
        return Err(invalid());
    }
    // Some producers label an alpha-bearing DIBV5 as BI_RGB. Honor
    // explicitly advertised alpha while leaving ordinary BGRX opaque.
    if header >= 56 && bits == 32 && compression == 0 && u32_at(52) == 0xff000000 {
        dib[16..20].copy_from_slice(&3u32.to_le_bytes());
        if dib[40..52].iter().all(|&b| b == 0) {
            dib[40..52].copy_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0]);
        }
    }
    prefix[..2].copy_from_slice(b"BM");
    prefix[2..6].copy_from_slice(&((BMP_HEADER + dib.len()) as u32).to_le_bytes());
    prefix[10..14].copy_from_slice(&((BMP_HEADER + offset) as u32).to_le_bytes());
    Ok(())
}

#[derive(Clone, Copy)]
enum Format {
    Png,
    Dib,
}

fn read(
    format: Format,
    size: usize,
    copy: impl FnOnce(&mut [u8]) -> io::Result<usize>,
) -> io::Result<Vec<u8>> {
    let offset = match format {
        Format::Png => 0,
        Format::Dib => BMP_HEADER,
    };
    if size == 0 || size > MAX_BYTES - offset {
        return Err(io::Error::other(
            "Invalid clipboard image size (limit 64 MiB).",
        ));
    }
    let mut bytes = vec![0; offset + size];
    if copy(&mut bytes[offset..])? != size {
        return Err(io::Error::other("Incomplete clipboard image."));
    }
    match format {
        Format::Png if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {
            return Err(io::Error::other("Invalid PNG clipboard data."));
        }
        Format::Png => (),
        Format::Dib => bitmap(&mut bytes)?,
    }
    Ok(bytes)
}

#[cfg(windows)]
pub(super) fn offer() -> io::Result<Option<super::Reader>> {
    use clipboard_win::{
        formats::{CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT},
        raw,
    };
    let text = [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT];
    if text.into_iter().any(raw::is_format_avail) {
        return Ok(None);
    }
    picture()
}

/// The picture that was copied with a text, unless it only shows that text.
#[cfg(windows)]
pub(super) fn beside() -> io::Result<Option<super::Reader>> {
    use clipboard_win::{Clipboard, formats::CF_HDROP, raw};
    let Some(read) = picture()?.filter(|_| !raw::is_format_avail(CF_HDROP)) else {
        return Ok(None);
    };
    let rich = ["HTML Format", "Rich Text Format"]
        .into_iter()
        .filter_map(raw::register_format)
        .find(|id| raw::is_format_avail(id.get()));
    if let Some(id) = rich {
        let failed = |e: clipboard_win::ErrorCode| io::Error::other(e.to_string());
        let _open = Clipboard::new_attempts(3).map_err(failed)?;
        let mut rich = vec![];
        raw::get_vec(id.get(), &mut rich).map_err(failed)?;
        if !super::has_picture(&rich) {
            return Ok(None);
        }
    }
    Ok(Some(read))
}

/// The page or the document that the text was copied from.
#[cfg(windows)]
pub(super) fn html() -> Option<Vec<u8>> {
    use clipboard_win::{Clipboard, raw};
    let format = raw::register_format("HTML Format")?.get();
    if !raw::is_format_avail(format) {
        return None;
    }
    let _open = Clipboard::new_attempts(3).ok()?;
    raw::size(format).filter(|size| size.get() <= super::MAX_HTML)?;
    let mut html = vec![];
    raw::get_vec(format, &mut html).ok()?;
    Some(markup(html))
}

/// Windows has lines about the HTML before it, which name offsets and the address of the page.
#[cfg(any(windows, test))]
fn markup(mut html: Vec<u8>) -> Vec<u8> {
    let start = html.iter().position(|byte| *byte == b'<');
    html.drain(..start.unwrap_or(html.len()));
    html
}

#[cfg(windows)]
fn picture() -> io::Result<Option<super::Reader>> {
    use clipboard_win::{
        Clipboard,
        formats::{CF_DIB, CF_DIBV5},
        raw,
    };
    let Some(version) = raw::seq_num() else {
        return Ok(None);
    };
    let png = ["PNG", "image/png"]
        .into_iter()
        .filter_map(raw::register_format)
        .map(|id| (id.get(), Format::Png));
    let Some((id, format)) = png
        .chain([(CF_DIBV5, Format::Dib), (CF_DIB, Format::Dib)])
        .find(|(id, _)| raw::is_format_avail(*id))
    else {
        return Ok(None);
    };
    Ok(Some(Box::new(move || {
        let _pinned = Clipboard::new_attempts(3).map_err(|e| io::Error::other(e.to_string()))?;
        super::unchanged(version, raw::seq_num, || {
            let size = raw::size(id)
                .ok_or_else(|| io::Error::other("Could not read the clipboard image."))?;
            read(format, size.get(), |out| {
                raw::get(id, out).map_err(|e| io::Error::other(e.to_string()))
            })
        })
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn header(length: u32, width: i32, height: i32, bits: u16) -> Vec<u8> {
        let mut bytes = vec![0; length as usize];
        bytes[..4].copy_from_slice(&length.to_le_bytes());
        bytes[4..8].copy_from_slice(&width.to_le_bytes());
        bytes[8..12].copy_from_slice(&height.to_le_bytes());
        bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
        bytes[14..16].copy_from_slice(&bits.to_le_bytes());
        bytes
    }

    fn load(data: &[u8], format: Format) -> io::Result<Vec<u8>> {
        read(format, data.len(), |out| {
            out.copy_from_slice(data);
            Ok(out.len())
        })
    }

    fn decode_dib(data: &[u8]) -> io::Result<image::DynamicImage> {
        crate::image_decode::decode(&load(data, Format::Dib)?)
    }

    #[test]
    fn bitmaps_recover_bgr_row_padding_and_top_down_alpha() -> io::Result<()> {
        let mut dib = header(40, 1, 2, 24);
        dib.extend_from_slice(&[255, 0, 0, 0, 0, 0, 255, 0]);
        let pixels = decode_dib(&dib)?.into_rgba8();
        assert_eq!(pixels.dimensions(), (1, 2));
        assert_eq!(pixels.as_raw(), &[255, 0, 0, 255, 0, 0, 255, 255]);

        let mut v5 = header(124, 1, -1, 32);
        v5[16..20].copy_from_slice(&3u32.to_le_bytes());
        for (at, mask) in [0xff0000_u32, 0xff00, 0xff, 0xff000000]
            .into_iter()
            .enumerate()
        {
            v5[40 + at * 4..44 + at * 4].copy_from_slice(&mask.to_le_bytes());
        }
        v5.extend_from_slice(&[3, 2, 1, 128]);
        assert_eq!(decode_dib(&v5)?.into_rgba8().as_raw(), &[1, 2, 3, 128]);
        v5[16..20].fill(0);
        v5[40..52].fill(0);
        assert_eq!(decode_dib(&v5)?.into_rgba8().as_raw(), &[1, 2, 3, 128]);
        Ok(())
    }

    #[test]
    fn invalid_headers_huge_and_truncated_images_are_rejected() {
        for data in [
            vec![1, 2],
            header(40, 8193, 1, 24),
            header(40, 8192, 8192, 32),
            header(40, 4, 4, 24),
            header(124, 0, 0, 32),
        ] {
            assert!(decode_dib(&data).is_err());
        }
        assert!(read(Format::Dib, MAX_BYTES + 1, |_| panic!("oversized read")).is_err());
        assert!(read(Format::Dib, 24, |_| Ok(23)).is_err());
        assert!(load(b"not PNG", Format::Png).is_err());
        let png = include_bytes!("../../../assets/ruca.png");
        assert!(matches!(load(png,Format::Png),Ok(bytes) if bytes==png));
    }

    #[test]
    fn the_lines_about_a_page_are_no_part_of_it() {
        let page =
            "Version:0.9\r\nStartHTML:0000000105\r\nSourceURL:https://a.test/\r\n<html>a < b";
        assert_eq!(markup(page.into()), b"<html>a < b");
        assert!(markup("Version:0.9".into()).is_empty());
    }

    #[test]
    fn a_late_copy_cannot_substitute_its_image_for_an_earlier_keyboard_event() {
        let version = Cell::new(1_u32);
        assert!(
            super::super::unchanged(
                0,
                || Some(version.get()),
                || -> io::Result<()> { panic!("stale") }
            )
            .is_err()
        );
        assert!(
            super::super::unchanged(
                1,
                || Some(version.get()),
                || {
                    version.set(2);
                    Ok(())
                }
            )
            .is_err()
        );
        assert!(super::super::unchanged(2, || Some(version.get()), || Ok(())).is_ok());
    }
}
