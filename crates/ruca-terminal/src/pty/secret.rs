//! Remove literal credential values before the terminal parser, screen
//! snapshots, journal and scrollback see them. PTY reads may split a value
//! at any byte. Only the suffix that can still complete a match is held.
use std::{collections::VecDeque, ffi::OsString, io};

const INVALID: &str = "A shared variable is unavailable or contains unsupported characters.";

struct Pattern {
    bytes: Vec<u8>,
    // Length of the longest proper prefix ending at this position.
    fallback: Vec<usize>,
    matched: usize,
}

impl Pattern {
    fn new(value: OsString) -> io::Result<Self> {
        let bytes = value.into_encoded_bytes();
        if bytes.is_empty() || bytes.len() > 16 * 1024 || bytes.iter().any(u8::is_ascii_control) {
            return Err(io::Error::other(INVALID));
        }
        let mut fallback = vec![0; bytes.len()];
        for i in 1..bytes.len() {
            let mut n = fallback[i - 1];
            while n != 0 && bytes[n] != bytes[i] {
                n = fallback[n - 1];
            }
            fallback[i] = n + usize::from(bytes[n] == bytes[i]);
        }
        Ok(Self {
            bytes,
            fallback,
            matched: 0,
        })
    }

    fn advance(&mut self, byte: u8) -> usize {
        while self.matched != 0 && byte != self.bytes[self.matched] {
            self.matched = self.fallback[self.matched - 1];
        }
        self.matched += usize::from(byte == self.bytes[self.matched]);
        if self.matched == self.bytes.len() {
            self.matched = self.fallback[self.matched - 1];
            self.bytes.len()
        } else {
            0
        }
    }
}

#[derive(Default)]
pub(super) struct Mask {
    patterns: Vec<Pattern>,
    held: VecDeque<Option<u8>>,
    hidden: bool,
    out: Vec<u8>,
}

impl Mask {
    pub(super) fn for_names(names: &[String]) -> io::Result<Self> {
        let mut mask = Self::default();
        if names.len() > 32 {
            return Err(io::Error::other(INVALID));
        }
        for name in names {
            if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                return Err(io::Error::other(INVALID));
            }
            let value = std::env::var_os(name).ok_or_else(|| io::Error::other(INVALID))?;
            mask.patterns.push(Pattern::new(value)?);
        }
        Ok(mask)
    }

    pub(super) fn apply<'a>(&'a mut self, bytes: &'a [u8]) -> &'a [u8] {
        if self.patterns.is_empty() {
            return bytes;
        }
        self.out.clear();
        for &byte in bytes {
            self.held.push_back(Some(byte));
            let (mut complete, mut pending) = (0, 0);
            for pattern in &mut self.patterns {
                complete = complete.max(pattern.advance(byte));
                pending = pending.max(pattern.matched);
            }
            for hidden in self.held.iter_mut().rev().take(complete) {
                *hidden = None;
            }
            self.release(self.held.len() - pending);
        }
        &self.out
    }

    fn release(&mut self, count: usize) {
        for ready in self.held.drain(..count) {
            if let Some(value) = ready {
                self.out.push(value);
                self.hidden = false;
            } else if !self.hidden {
                self.out.extend_from_slice(b"[hidden]");
                self.hidden = true;
            }
        }
    }

    /// At EOF the remaining suffix can no longer complete a match.
    pub(super) fn finish(&mut self) -> &[u8] {
        self.out.clear();
        self.release(self.held.len());
        &self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_and_overlapping_private_output_never_reaches_the_screen_or_the_log() -> io::Result<()>
    {
        let text = b"ok ababa!\r\nbaba-bab-x\r\nba";
        for split in 1..=text.len() {
            let mut mask = Mask {
                patterns: vec![Pattern::new("aba".into())?, Pattern::new("baba".into())?],
                ..Default::default()
            };
            let mut safe = Vec::new();
            for piece in text.chunks(split) {
                safe.extend_from_slice(mask.apply(piece));
            }
            safe.extend_from_slice(mask.finish());
            assert_eq!(safe, b"ok [hidden]!\r\n[hidden]-bab-x\r\nba");
        }
        Ok(())
    }

    #[test]
    fn unmasked_shells_keep_every_byte_and_unusable_values_fail_closed() {
        let probe = b"\x1b]10;?\x07";
        assert_eq!(Mask::default().apply(probe), probe);
        for value in ["", "a\r\nb", "a\x1bb"] {
            assert!(Pattern::new(value.into()).is_err());
        }
        assert!(Mask::for_names(&["bad=name".to_owned()]).is_err());
    }
}
