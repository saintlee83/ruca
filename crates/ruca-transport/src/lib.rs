//! Compression used inside Orca's paired runtime frames and mobile bundle windows.
pub mod catalog;
pub mod offer;
pub mod paired;
pub mod terminal;
use brotli_decompressor::{BrotliDecoderParameter, Decompressor};
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use std::io::{self, Read, Write};

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Inflate at most `limit` bytes. A shorter result has passed single-member, CRC and size checks.
/// Callers verifying a declared size must request one byte more than that size.
pub fn gunzip(input: &[u8], limit: usize) -> io::Result<Vec<u8>> {
    let mut decoder = GzDecoder::new(input);
    let mut output = Vec::new();
    decoder
        .by_ref()
        .take(limit as u64)
        .read_to_end(&mut output)?;
    if output.len() < limit && !decoder.get_ref().is_empty() {
        return Err(invalid("data after gzip member"));
    }
    Ok(output)
}

/// Inflate one mobile bundle asset up to the caller's output budget.
pub fn brotli_decompress(input: &[u8], limit: usize) -> io::Result<Vec<u8>> {
    if limit == 0 || input.is_empty() {
        return Err(invalid("empty Brotli input or output limit"));
    }
    let mut decoder = Decompressor::new(input, 4096);
    decoder.set_parameter(BrotliDecoderParameter::BROTLI_DECODER_PARAM_LARGE_WINDOW, 0);
    let mut output = Vec::new();
    decoder.take(limit as u64).read_to_end(&mut output)?;
    Ok(output)
}

pub fn decode_utf8(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|s| !s.starts_with('\u{feff}'))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
}

const TEXT: u8 = 1;
const BINARY: u8 = 2;
const TEXT_LIMIT: usize = 4 * 1024 * 1024;
const BINARY_LIMIT: usize = 8 * 1024 * 1024;

impl Frame {
    pub fn compress(&self) -> io::Result<Vec<u8>> {
        let (kind, data, limit) = match self {
            Self::Text(text) => (TEXT, text.as_bytes(), TEXT_LIMIT),
            Self::Binary(bytes) => (BINARY, bytes.as_slice(), BINARY_LIMIT),
        };
        if data.len() > limit {
            return Err(invalid("frame exceeds the host's outbound limit"));
        }
        let mut frame = vec![0x7a, kind];
        frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
        let mut gzip = GzEncoder::new(frame, Compression::fast());
        gzip.write_all(data)?;
        gzip.finish()
    }

    /// Returns None for other frame types so they can be dispatched separately.
    pub fn inflate(frame: &[u8]) -> io::Result<Option<Self>> {
        let [0x7a, kind @ (TEXT | BINARY), a, b, c, d, gzip @ ..] = frame else {
            return Ok(None);
        };
        let length = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
        let limit = if *kind == TEXT {
            TEXT_LIMIT
        } else {
            BINARY_LIMIT
        };
        if length > limit {
            return Err(invalid(
                "declared frame length exceeds the host's outbound limit",
            ));
        }
        let bytes = gunzip(gzip, length + 1)?;
        if bytes.len() != length {
            return Err(invalid("inflated frame length differs from header"));
        }
        if *kind == BINARY {
            return Ok(Some(Self::Binary(bytes)));
        }
        // TextDecoder ignores a leading BOM and replaces ill-formed sequences.
        let payload = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
        Ok(Some(Self::Text(
            String::from_utf8_lossy(payload).into_owned(),
        )))
    }
}

pub mod text_file;
