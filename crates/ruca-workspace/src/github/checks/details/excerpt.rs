//! Bound the output of a failed job while retaining earlier errors that a long cleanup could bury.
use regex_automata::meta::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

const BYTES: usize = 16 * 1024;
const MARKER: &str = "… earlier errors …";
static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i:##\[error\]|::error\b|\berror:|failed|exit code|enoent|eacces|panic:|assertionerror)",
    )
    .unwrap()
});
static CONTROL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
    r"(?s:(?:\x1b\]|\x{9d}).*?(?:\x07|\x1b\\|\x{9c})|(?:\x1b[PX^_]|[\x{90}\x{98}\x{9e}\x{9f}]).*?(?:\x1b\\|\x{9c}))|",
    r"(?:\x1b\[|\x{9b})[0-?]*[ -/]*[@-~]|\x1b[ -/]*[0-~]|[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x{9f}]|[\p{Cf}&&[^\x{200c}\x{200d}]]"
)).unwrap()
});

fn tail_bytes(s: &str, n: usize) -> &str {
    &s[s.ceil_char_boundary(s.len().saturating_sub(n))..]
}
/// Without escape sequences and characters that hide or reorder text.
pub(crate) fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut end = 0;
    for m in CONTROL.find_iter(s.as_bytes()) {
        out.push_str(&s[end..m.start()]);
        end = m.end();
    }
    out.push_str(&s[end..]);
    out
}
fn error_line(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let matches = |s: &str| {
        if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            ERROR.is_match(s)
        } else {
            // An OSC title may itself contain an error marker and embedded CSI formatting.
            ERROR.is_match(clean(s).as_str())
        }
    };
    if s.len() <= BYTES {
        return matches(s);
    }
    matches(&s[..s.floor_char_boundary(BYTES / 2)]) || matches(tail_bytes(s, BYTES / 2))
}

pub(super) fn tail(s: &str) -> String {
    let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.rsplit('\n');
    let mut recent: Vec<_> = lines.by_ref().take(100).collect();
    recent.reverse();
    let fallback: Vec<_> = lines.clone().take(100).collect();
    let mut earlier = BTreeMap::new();
    let mut newer = [None; 2];
    let mut index = 0;
    while let Some(line) = lines.next() {
        if error_line(line) {
            earlier.extend(newer.into_iter().flatten());
            earlier.insert(index, line);
            earlier.extend(
                lines
                    .clone()
                    .take(2)
                    .enumerate()
                    .map(|(i, s)| (index + 1 + i, s)),
            );
            if earlier.len() >= 30 {
                break;
            }
        }
        newer = [newer[1], Some((index, line))];
        index += 1;
    }
    if earlier.is_empty() {
        let all = fallback
            .into_iter()
            .rev()
            .chain(recent)
            .collect::<Vec<_>>()
            .join("\n");
        return clean(tail_bytes(&all, BYTES));
    }
    let prefix = earlier
        .values()
        .take(30)
        .copied()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .chain([MARKER])
        .collect::<Vec<_>>()
        .join("\n");
    if prefix.len() >= BYTES {
        return clean(tail_bytes(&prefix, BYTES));
    }
    let last = recent.join("\n");
    let tail = tail_bytes(&last, BYTES - prefix.len() - 1);
    clean(&format!("{prefix}\n{tail}"))
}
