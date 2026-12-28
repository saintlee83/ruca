//! Text files use UTF-8 unless a byte order mark declares their encoding.
//! No heuristic decoding or replacement characters on a writable path.
use super::MAX_BYTES;
use std::{borrow::Cow, io};

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const UTF16_LE_BOM: &[u8] = b"\xff\xfe";
const UTF16_BE_BOM: &[u8] = b"\xfe\xff";

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Encoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Format {
    encoding: Encoding,
    pub crlf: bool,
}

fn utf16(bytes: &[u8], decode: fn([u8; 2]) -> u16) -> io::Result<String> {
    let invalid = || io::Error::other("This file is not valid UTF-16 text.");
    let pairs = bytes.chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return Err(invalid());
    }
    char::decode_utf16(pairs.map(|pair| decode([pair[0], pair[1]])))
        .collect::<Result<String, _>>()
        .map_err(|_| invalid())
}

impl Format {
    pub fn decode(bytes: &[u8]) -> io::Result<(String, Self)> {
        // UTF-32LE starts with the UTF-16LE mark. Check the longer signatures first.
        if bytes.starts_with(b"\xff\xfe\0\0") || bytes.starts_with(b"\0\0\xfe\xff") {
            return Err(io::Error::other(
                "UTF-32 files are not supported by the editor.",
            ));
        }
        let (raw, encoding) = if let Some(rest) = bytes.strip_prefix(UTF16_LE_BOM) {
            (utf16(rest, u16::from_le_bytes)?, Encoding::Utf16Le)
        } else if let Some(rest) = bytes.strip_prefix(UTF16_BE_BOM) {
            (utf16(rest, u16::from_be_bytes)?, Encoding::Utf16Be)
        } else {
            let (text, encoding) = match bytes.strip_prefix(UTF8_BOM) {
                Some(rest) => (rest, Encoding::Utf8Bom),
                None => (bytes, Encoding::Utf8),
            };
            let raw = std::str::from_utf8(text)
                .map_err(|_| io::Error::other("This file is not UTF-8 text."))?;
            (raw.to_owned(), encoding)
        };
        // UTF-16 contains zero bytes in ordinary characters. Test the decoded scalars.
        if raw.contains('\0') {
            return Err(io::Error::other("This file contains binary data."));
        }
        // Normalize only uniform CRLF. Leave mixed and standalone CR bytes intact.
        let crlf = raw.contains("\r\n") && !raw.replace("\r\n", "").contains(['\n', '\r']);
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        Ok((text, Self { encoding, crlf }))
    }

    pub fn name(self) -> &'static str {
        match self.encoding {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 BOM",
            Encoding::Utf16Le => "UTF-16LE",
            Encoding::Utf16Be => "UTF-16BE",
        }
    }

    pub fn encode(self, text: &str) -> io::Result<Cow<'_, [u8]>> {
        if text.contains('\0') {
            return Err(io::Error::other(
                "Save requires text without NUL characters.",
            ));
        }
        let text = if self.crlf {
            Cow::Owned(text.replace("\r\n", "\n").replace('\n', "\r\n"))
        } else {
            Cow::Borrowed(text)
        };
        let too_large = || io::Error::other("The encoded file exceeds the 4 MiB editor limit.");
        match self.encoding {
            Encoding::Utf8 | Encoding::Utf8Bom => {
                let bom = self.encoding == Encoding::Utf8Bom;
                let prefix = if bom { UTF8_BOM.len() } else { 0 };
                if text.len() + prefix > MAX_BYTES {
                    return Err(too_large());
                }
                if bom {
                    return Ok(Cow::Owned([UTF8_BOM, text.as_bytes()].concat()));
                }
                Ok(match text {
                    Cow::Borrowed(s) => Cow::Borrowed(s.as_bytes()),
                    Cow::Owned(s) => Cow::Owned(s.into_bytes()),
                })
            }
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let size = 2 + 2 * text.encode_utf16().count();
                if size > MAX_BYTES {
                    return Err(too_large());
                }
                let mut bytes = Vec::with_capacity(size);
                let little = self.encoding == Encoding::Utf16Le;
                bytes.extend_from_slice(if little { UTF16_LE_BOM } else { UTF16_BE_BOM });
                for unit in text.encode_utf16() {
                    let pair = if little {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    };
                    bytes.extend_from_slice(&pair);
                }
                Ok(Cow::Owned(bytes))
            }
        }
    }
}
