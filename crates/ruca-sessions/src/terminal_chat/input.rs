//! Observe ordinary input in the worker, including clients predating the
//! chat UI. Keep no line contents. A paste or escape sequence can span
//! several writes from an attached terminal.
#[derive(Default)]
pub(crate) struct InputLine {
    /// A key was pressed, not only the pointer moved or a window focused. Whoever reads it clears it.
    pub(crate) keys: bool,
    edited: bool,
    paste: bool,
    escape: Vec<u8>,
}

impl InputLine {
    pub(crate) fn pending(&self) -> bool {
        self.edited || self.paste || !self.escape.is_empty()
    }

    /// Changes are published alongside the worker's FIFO acknowledgement.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Option<bool> {
        let before = self.pending();
        for &byte in bytes {
            if byte == 0x1b {
                self.escape.clear();
                self.escape.push(byte);
            } else if self.escape.len() == 1 {
                if byte == b'[' {
                    self.escape.push(byte);
                } else {
                    // Includes Shift+Enter encoded as ESC CR.
                    self.escape.clear();
                    self.keys = true;
                    self.edited = true;
                }
            } else if !self.escape.is_empty() {
                match byte {
                    0x40..=0x7e => self.csi(byte),
                    0x20..=0x3f if self.escape.len() < 64 => {
                        self.escape.push(byte);
                        continue;
                    }
                    _ => self.edited = true,
                }
                self.escape.clear();
            } else if self.paste {
                self.edited = true;
            } else {
                self.keys = true;
                match byte {
                    b'\r' | 3 | 21 => self.edited = false,
                    // Ctrl+J is a new line in an agent's prompt. The controls after it bring back
                    // an earlier line or a deleted text, or paste a picture.
                    b'\n' | 14 | 16 | 18 | 22 | 25 => self.edited = true,
                    b'\t' | 0x20..=0x7e | 0x80..=0xff => self.edited = true,
                    _ => {}
                }
            }
        }
        let pending = self.pending();
        (before != pending).then_some(pending)
    }

    fn csi(&mut self, end: u8) {
        let parameters = &self.escape[2..];
        // Pointer buttons 32 and up are moves and the wheel.
        let pointer = parameters.strip_prefix(b"<").is_some_and(|report| {
            let button = report.split(|b| *b == b';').next().unwrap_or_default();
            str::from_utf8(button).is_ok_and(|n| n.parse::<u8>().is_ok_and(|n| n >= 32))
        });
        let focus = parameters.is_empty() && matches!(end, b'I' | b'O');
        self.keys |= !(pointer || focus || parameters.ends_with(b":3"));
        match (parameters, end) {
            (b"200", b'~') => self.paste = true,
            (b"201", b'~') => self.paste = false,
            _ if self.paste => self.edited = true,
            // Kitty keyboard events. A key release never changes the line.
            (_, b'u') => {
                let mut fields = parameters.split(|b| *b == b';');
                let key = fields
                    .next()
                    .unwrap_or_default()
                    .split(|b| *b == b':')
                    .next()
                    .unwrap_or_default();
                let mut mods = fields.next().unwrap_or_default().split(|b| *b == b':');
                let modifier = mods.next().unwrap_or_default();
                if mods.next() == Some(&b"3"[..]) {
                    return;
                }
                match (key, modifier) {
                    (b"13", b"" | b"1") | (b"99" | b"117", b"5") => self.edited = false,
                    _ if key.first().is_some_and(u8::is_ascii_digit) => self.edited = true,
                    _ => {}
                }
            }
            // History navigation can recall an existing command.
            (_, b'A' | b'B') => self.edited = true,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_paste_controls_and_kitty_releases_do_not_clear_unsubmitted_input() {
        let mut line = InputLine::default();
        assert_eq!(line.feed(b"\x1b[20"), Some(true));
        assert_eq!(line.feed(b"0~a\r\n\x03\x15\x1b[201~"), None);
        assert!(line.pending());
        assert_eq!(line.feed(b"\x1b[13;1:3u"), None);
        assert_eq!(line.feed(b"\x1b[13u"), Some(false));
        assert_eq!(line.feed(b"\x1b[97;1:1u"), Some(true));
        assert_eq!(line.feed(b"\x1b[13;2u"), None);
        assert_eq!(line.feed(b"\x1b[99;5u"), Some(false));
        assert_eq!(line.feed(b"\x1b[?1;2c\x1b[<0;1;2M"), None);
        assert_eq!(line.feed(b"first\rsecond"), Some(true));
        assert_eq!(line.feed(b"\x1b\r"), None);
        assert_eq!(line.feed(b"\x03"), Some(false));
        for brings in [b"\n", b"\x0e", b"\x10", b"\x12", b"\x16", b"\x19"] {
            assert_eq!(line.feed(brings), Some(true), "{brings:?}");
            assert_eq!(line.feed(b"\r"), Some(false));
        }
    }

    #[test]
    fn only_keys_and_clicks_count_as_keys() {
        for (bytes, keys) in [
            (
                &b"\x1b[I\x1b[O\x1b[<35;4;5M\x1b[<65;1;1M\x1b[13;1:3u"[..],
                false,
            ),
            (b"\x1b[<0;4;5M", true),
            (b"\x0f", true),
            (b"\x1b[Z", true),
            (b"\x1b[13u", true),
            (b"\x1b[200~x\x1b[201~", true),
        ] {
            let mut line = InputLine::default();
            line.feed(bytes);
            assert_eq!(line.keys, keys, "{bytes:?}");
        }
    }
}
