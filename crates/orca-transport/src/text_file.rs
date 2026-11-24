//! Process lossless UTF-8 text in bounded memory, including code points split across reads.
use std::io::{self, Read};

pub fn read(mut input: impl Read, limit: u64, mut segment: impl FnMut(&str)) -> io::Result<u64> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected UTF-8 text without NUL",
        )
    };
    let mut buf = [0u8; 32 * 1024];
    let mut carry = 0;
    let mut bytes = 0;
    loop {
        let read = match input.read(&mut buf[carry..]) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            r => r?,
        };
        if read == 0 {
            return if carry == 0 {
                Ok(bytes)
            } else {
                Err(invalid())
            };
        }
        bytes += read as u64;
        if bytes > limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "Text file exceeds the byte limit",
            ));
        }
        let all = &buf[..carry + read];
        if all.contains(&0) {
            return Err(invalid());
        }
        let valid = match std::str::from_utf8(all) {
            Ok(s) => s,
            Err(e) if e.error_len().is_none() => {
                std::str::from_utf8(&all[..e.valid_up_to()]).map_err(|_| invalid())?
            }
            Err(_) => return Err(invalid()),
        };
        segment(valid);
        let consumed = valid.len();
        carry = all.len() - consumed;
        buf.copy_within(consumed..consumed + carry, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{DiskSignature, disk_signature};
    #[test]
    fn incremental_text_preserves_split_scalars_and_rejects_invalid_or_oversized_inputs()
    -> io::Result<()> {
        let text = format!("{}🦋한글", "a".repeat(32767));
        let mut state = DiskSignature::default();
        assert_eq!(
            read(text.as_bytes(), text.len() as u64, |part| state
                .update(part))?,
            text.len() as u64
        );
        assert_eq!(state.finish(), disk_signature(&text));
        for input in [&b"\xf0\x9f"[..], &b"data\0end"[..], &b"x\xff"[..]] {
            assert_eq!(
                read(input, 50, |_| {}).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert_eq!(
            read(&b"1234"[..], 3, |_| {}).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        Ok(())
    }
}
