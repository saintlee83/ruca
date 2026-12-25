//! Reads the JSON an agent prints. Agents written in JavaScript cut text at UTF-16 units, so half
//! of an emoji can reach a string as a lone surrogate, which `serde_json` refuses.
use serde_json::Value;

/// Reads one event as `JSON.parse` would: what stands for no character becomes `U+FFFD`.
pub(super) fn parse(line: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice(line)
        .or_else(|_| serde_json::from_str(&whole(&String::from_utf8_lossy(line))))
}

/// Whether a line can be an event. What the agent loads or starts can print to its output too, as
/// OpenCode's plugins: text, or an object as JavaScript shows it, `{ a: 1 }`.
pub(super) fn event(line: &[u8]) -> bool {
    line.trim_ascii_start().starts_with(b"{\"")
}

/// The UTF-16 unit whose escape begins at `at`.
fn unit(text: &str, at: usize) -> Option<u16> {
    let hex = text.get(at..at + 6)?.strip_prefix("\\u")?;
    u16::from_str_radix(hex, 16).ok()
}

/// The text with the escapes of lone surrogates replaced.
fn whole(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(next) = text[at..].find('\\') {
        out.push_str(&text[at..at + next]);
        at += next;
        let length = match unit(text, at) {
            Some(0xD800..=0xDBFF) if matches!(unit(text, at + 6), Some(0xDC00..=0xDFFF)) => 12,
            Some(0xD800..=0xDFFF) => {
                out.push_str("\\ufffd");
                at += 6;
                continue;
            }
            // Two, so that an escaped backslash does not begin the next escape.
            _ => 2,
        };
        let Some(escape) = text.get(at..at + length) else {
            break;
        };
        out.push_str(escape);
        at += length;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_stands_for_no_character_is_replaced() {
        for (line, read) in [
            (&br#"["\ud83d\ude00 a\ud83d"]"#[..], "\u{1f600} a\u{fffd}"),
            (
                br#"["\ud83d\n\ude00\ud83d\ud83d\ude00"]"#,
                "\u{fffd}\n\u{fffd}\u{fffd}\u{1f600}",
            ),
            (br#"["\\ud83d \"\ud83d"]"#, "\\ud83d \"\u{fffd}"),
            (b"[\"a\xffb\"]", "a\u{fffd}b"),
        ] {
            assert_eq!(parse(line).unwrap()[0], read);
        }
        assert!(parse(br#"{"a":"\ud83d"#).unwrap_err().is_eof());
        assert!(parse("{\"a\":\"\\é\"}".as_bytes()).is_err());
    }
}
