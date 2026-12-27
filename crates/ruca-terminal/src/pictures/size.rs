//! The size of a picture file from its header. What follows can still be broken.
use std::io::{self, Cursor, Read};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn be16(bytes: &[u8]) -> u32 {
    u32::from(bytes[0]) << 8 | u32::from(bytes[1])
}

fn le(bytes: &[u8]) -> u32 {
    let byte = |sum, b: &u8| sum << 8 | u32::from(*b);
    bytes.iter().rev().fold(0, byte)
}

/// The size of a PNG, or without `png_only` also of a JPEG, GIF or WebP, as it is shown.
pub(super) fn of(mut file: impl Read, png_only: bool) -> Option<[u32; 2]> {
    let mut head = [0; 30];
    let mut got = 0;
    while got < head.len() {
        match file.read(&mut head[got..]) {
            Ok(0) | Err(_) => break,
            Ok(read) => got += read,
        }
    }
    let head = &head[..got];
    if head.starts_with(PNG) && got >= 24 {
        return (&head[12..16] == b"IHDR")
            .then(|| [16, 20].map(|at| be16(&head[at..]) << 16 | be16(&head[at + 2..])));
    }
    if png_only {
        return None;
    }
    if head.starts_with(b"GIF8") && got >= 10 {
        return Some([le(&head[6..8]), le(&head[8..10])]);
    }
    if head.starts_with(b"\xff\xd8") {
        return jpeg(Cursor::new(&head[2..]).chain(file)).ok();
    }
    if head.starts_with(b"RIFF") && got == 30 && &head[8..12] == b"WEBP" {
        return match &head[12..16] {
            b"VP8X" => Some([le(&head[24..27]) + 1, le(&head[27..30]) + 1]),
            b"VP8L" if head[20] == 0x2f => {
                let bits = le(&head[21..25]);
                Some([(bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1])
            }
            b"VP8 " if head[23..26] == [0x9d, 1, 0x2a] => {
                Some([le(&head[26..28]) & 0x3fff, le(&head[28..30]) & 0x3fff])
            }
            _ => None,
        };
    }
    None
}

fn jpeg(mut file: impl Read) -> io::Result<[u32; 2]> {
    let mut sideways = false;
    loop {
        let mut byte = [0];
        file.read_exact(&mut byte)?;
        while byte[0] == 0xff {
            file.read_exact(&mut byte)?;
        }
        let mut length = [0; 2];
        file.read_exact(&mut length)?;
        let length = u64::from(be16(&length)).saturating_sub(2);
        let mut part = file.by_ref().take(length);
        match byte[0] {
            0xc0..=0xcf if !matches!(byte[0], 0xc4 | 0xc8 | 0xcc) => {
                let mut frame = [0; 5];
                part.read_exact(&mut frame)?;
                let (height, width) = (be16(&frame[1..]), be16(&frame[3..]));
                return Ok(if sideways {
                    [height, width]
                } else {
                    [width, height]
                });
            }
            // The data starts, or this is no marker.
            0xda | 0..=0xbf => return Err(io::ErrorKind::InvalidData.into()),
            0xe1 => {
                let mut exif = Vec::new();
                part.read_to_end(&mut exif)?;
                if let Some(turned) = orientation(&exif) {
                    sideways = matches!(turned, 5..=8);
                }
            }
            _ => {
                io::copy(&mut part, &mut io::sink())?;
            }
        }
    }
}

/// The orientation of a photo, from 1 to 8. From 5 on it lies on its side.
fn orientation(exif: &[u8]) -> Option<u32> {
    let tiff = exif.strip_prefix(b"Exif\0\0")?;
    let big = tiff.starts_with(b"MM");
    let number = |at: usize, length: usize| {
        let bytes = tiff.get(at..at.checked_add(length)?)?;
        Some(if big {
            bytes.iter().fold(0, |sum, b| sum << 8 | u32::from(*b))
        } else {
            le(bytes)
        })
    };
    let entries = number(4, 4)? as usize;
    let count = number(entries, 2)? as usize;
    (0..count)
        .map(|entry| entries + 2 + entry * 12)
        .find(|at| number(*at, 2) == Some(0x112))
        .and_then(|at| number(at + 8, 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of_bytes(file: &[u8]) -> Option<[u32; 2]> {
        for cut in 0..file.len().min(200) {
            of(&file[..cut], false);
        }
        of(file, false)
    }

    #[test]
    fn the_header_of_each_format_tells_the_size() {
        let png = [PNG, b"\0\0\0\rIHDR", &[0, 1, 0, 2, 0, 0, 0, 3]].concat();
        assert_eq!(of_bytes(&png), Some([0x10002, 3]));
        assert_eq!(of(&png[..], true), Some([0x10002, 3]));
        assert_eq!(of_bytes(b"GIF89a\x05\x01\x07\0"), Some([261, 7]));
        assert_eq!(of(&b"GIF89a\x05\x01\x07\0"[..], true), None);
        let webp = |kind: &[u8], rest: &[u8]| {
            of_bytes(&[b"RIFF\0\0\0\0WEBP", kind, b"\0\0\0\0", rest].concat())
        };
        let vp8x = [0, 0, 0, 0, 9, 1, 0, 4, 0, 0];
        assert_eq!(webp(b"VP8X", &vp8x), Some([266, 5]));
        // 266 and 5, less one, in 14 bits each.
        let bits = (265u32 | 4 << 14).to_le_bytes();
        let vp8l = [&[0x2f][..], &bits, &[0; 5]].concat();
        assert_eq!(webp(b"VP8L", &vp8l), Some([266, 5]));
        let vp8 = [0, 0, 0, 0x9d, 1, 0x2a, 10, 1, 5, 0];
        assert_eq!(webp(b"VP8 ", &vp8), Some([266, 5]));
        assert_eq!(webp(b"VP9 ", &vp8), None);
        assert_eq!(of_bytes(b"no picture, only some text here"), None);
        assert_eq!(of_bytes(b""), None);
    }

    #[test]
    fn a_photo_is_as_wide_as_it_is_shown() {
        let photo = |turned: u8, big: bool| {
            let tiff = if big {
                [
                    b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0",
                    &[turned, 0, 0][..],
                ]
                .concat()
            } else {
                [
                    b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0",
                    &[turned, 0, 0, 0][..],
                ]
                .concat()
            };
            let exif = [b"Exif\0\0", &tiff[..]].concat();
            let part = |kind: u8, data: &[u8]| {
                let length = (data.len() as u16 + 2).to_be_bytes();
                [&[0xff, kind], &length[..], data].concat()
            };
            [
                &b"\xff\xd8"[..],
                &part(0xe0, b"JFIF\0"),
                &part(0xe1, &exif),
                &part(0xc4, &[7; 40]),
                b"\xff",
                &part(0xc2, &[8, 0, 30, 1, 0, 3]),
            ]
            .concat()
        };
        for (turned, size) in [
            (1, [256, 30]),
            (3, [256, 30]),
            (6, [30, 256]),
            (8, [30, 256]),
        ] {
            assert_eq!(of_bytes(&photo(turned, true)), Some(size), "{turned}");
            assert_eq!(of_bytes(&photo(turned, false)), Some(size), "{turned}");
        }
    }
}
