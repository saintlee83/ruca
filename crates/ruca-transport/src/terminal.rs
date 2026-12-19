//! Version-one terminal stream envelopes inside authenticated binary frames.
use std::io;

pub const CAPABILITY: &str = "ruca.terminal.multiplex.v1";
pub const HEADER: usize = 16;
pub const MAX_PAYLOAD: usize = 32 * 1024;
pub const OUTPUT: u8 = 1;
pub const SNAPSHOT_START: u8 = 2;
pub const SNAPSHOT_CHUNK: u8 = 3;
pub const SNAPSHOT_END: u8 = 4;
pub const RESIZED: u8 = 5;
pub const ERROR: u8 = 6;
pub const INPUT: u8 = 7;
pub const RESIZE: u8 = 8;
pub const SUBSCRIBE: u8 = 9;
pub const UNSUBSCRIBE: u8 = 10;
pub const SNAPSHOT_REQUEST: u8 = 11;
pub const ACK: u8 = 13;
pub const CLAIM_VIEWPORT: u8 = 14;
pub const PAUSE: u8 = 16;
pub const INPUT_ACK: u8 = 18;
const MAX_SEQ: u64 = (1u64 << 53) - 1;

#[derive(Debug, PartialEq)]
pub struct Frame<'a> {
    pub opcode: u8,
    pub stream: u32,
    pub seq: u64,
    pub payload: &'a [u8],
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid terminal frame")
}
impl Frame<'_> {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.seq > MAX_SEQ
            || self.payload.len() > MAX_PAYLOAD
            || !(1..=20).contains(&self.opcode)
        {
            return Err(invalid());
        }
        let mut out = Vec::with_capacity(HEADER + self.payload.len());
        out.extend_from_slice(&[0x74, 1, self.opcode, 0]);
        out.extend_from_slice(&self.stream.to_le_bytes());
        // High word first, with little-endian bytes within each word.
        out.extend_from_slice(&((self.seq >> 32) as u32).to_le_bytes());
        out.extend_from_slice(&(self.seq as u32).to_le_bytes());
        out.extend_from_slice(self.payload);
        Ok(out)
    }
    pub fn decode(data: &[u8]) -> io::Result<Frame<'_>> {
        if !(HEADER..=HEADER + MAX_PAYLOAD).contains(&data.len())
            || data[..2] != [0x74, 1]
            || data[3] != 0
            || !(1..=20).contains(&data[2])
        {
            return Err(invalid());
        }
        let word = |offset| {
            u32::from_le_bytes(
                data[offset..offset + 4]
                    .try_into()
                    .expect("validated header"),
            )
        };
        let seq = (u64::from(word(8)) << 32) | u64::from(word(12));
        if seq > MAX_SEQ {
            return Err(invalid());
        }
        Ok(Frame {
            opcode: data[2],
            stream: word(4),
            seq,
            payload: &data[HEADER..],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_one_header_uses_high_word_before_low_word() {
        let f = Frame {
            opcode: OUTPUT,
            stream: 0x1020304,
            seq: 0x00050607_08090a0b,
            payload: &[0, 255],
        };
        let encoded = f.encode().unwrap();
        assert_eq!(
            encoded,
            [0x74, 1, 1, 0, 4, 3, 2, 1, 7, 6, 5, 0, 11, 10, 9, 8, 0, 255]
        );
        assert_eq!(Frame::decode(&encoded).unwrap(), f);
        for n in 0..HEADER {
            assert!(Frame::decode(&encoded[..n]).is_err())
        }
        for (index, value) in [(0, 0), (1, 2), (2, 0), (3, 1), (11, 1)] {
            let mut bad = encoded.clone();
            bad[index] = value;
            assert!(Frame::decode(&bad).is_err())
        }
    }
}
