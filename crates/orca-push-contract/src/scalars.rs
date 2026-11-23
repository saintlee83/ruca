use crate::limits::PUSH_HOST_FINGERPRINT_LENGTH;
use serde::{Deserialize, Serialize};
use serde_json::Number;

pub(crate) fn text_len(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.encode_utf16().count())
}

fn base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')
}

fn base64url(s: &str, length: usize) -> bool {
    s.len() == length
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn ciphertext(s: &str) -> bool {
    let data = s.trim_end_matches('=');
    !s.is_empty()
        && s.len() <= 16 * 1024
        && s.len().is_multiple_of(4)
        && s.len() - data.len() <= 2
        && data.bytes().all(base64_byte)
}

macro_rules! string_scalar {
    ($name:ident, $valid:expr) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);
        impl TryFrom<String> for $name {
            type Error = &'static str;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                if ($valid)(&value) {
                    Ok(Self(value))
                } else {
                    Err(concat!("Invalid ", stringify!($name)))
                }
            }
        }
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

string_scalar!(Base64Url32Byte, |s: &str| base64url(s, 43));
string_scalar!(Base6432Byte, |s: &str| s.len() == 44
    && s.strip_suffix('=')
        .is_some_and(|s| s.bytes().all(base64_byte)));
string_scalar!(Base64Raw24Byte, |s: &str| s.len() == 32
    && s.bytes().all(base64_byte));
string_scalar!(PushHostFingerprint, |s: &str| base64url(
    s,
    PUSH_HOST_FINGERPRINT_LENGTH
));
string_scalar!(OpaqueId, |s: &str| text_len(s, 1, 128));
string_scalar!(BoundedCiphertext, ciphertext);

pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Number")]
pub struct WireInteger<const MIN: u64, const MAX: u64>(u64);

impl<const MIN: u64, const MAX: u64> WireInteger<MIN, MAX> {
    pub fn get(self) -> u64 {
        self.0
    }
}

impl<const MIN: u64, const MAX: u64> TryFrom<Number> for WireInteger<MIN, MAX> {
    type Error = &'static str;
    fn try_from(value: Number) -> Result<Self, Self::Error> {
        // JSON.parse stores all numbers as binary64, including 1e0 and -0.
        let n = value.as_f64().ok_or("Invalid number")?;
        if n.fract() != 0.0 || n < MIN as f64 || n > MAX.min(MAX_SAFE_INTEGER) as f64 {
            return Err("Invalid or out-of-range integer");
        }
        Ok(Self(n as u64))
    }
}

pub type Version = WireInteger<1, 1>;
pub type EpochMs = WireInteger<0, MAX_SAFE_INTEGER>;
pub type Sequence = WireInteger<0, MAX_SAFE_INTEGER>;
