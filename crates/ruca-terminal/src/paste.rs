/// What a terminal types for pasted text, framed when its program asked for that.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    // Clipboard control bytes must never be able to end a bracketed paste.
    let mut bytes = Vec::new();
    if bracketed {
        bytes.extend_from_slice(b"\x1b[200~");
    }
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\n' | '\r' => bytes.push(b'\r'),
            '\t' => bytes.push(b'\t'),
            c if !c.is_control() => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            _ => {}
        }
    }
    if bracketed {
        bytes.extend_from_slice(b"\x1b[201~");
    }
    bytes
}
