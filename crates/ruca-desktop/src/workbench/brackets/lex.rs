//! Only code delimiters reach the bracket index. Keep lexical state across
//! lines without a second syntax-highlighting pass over the whole document.
use std::path::Path;

#[derive(Clone, Copy, Default, Hash, PartialEq)]
pub(super) enum Syntax {
    #[default]
    Plain,
    Rust,
    C,
    JavaScript,
    Go,
    Json,
    Python,
    Hash,
    Toml,
    Sql,
    Markup,
    Css,
}

impl Syntax {
    pub fn for_file(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" => {
                Self::JavaScript
            }
            "go" => Self::Go,
            "json" | "jsonl" => Self::Json,
            "py" | "pyw" | "pyi" => Self::Python,
            "toml" => Self::Toml,
            "sh" | "bash" | "zsh" | "fish" | "ps1" | "rb" | "r" | "yaml" | "yml" => Self::Hash,
            "sql" => Self::Sql,
            "html" | "htm" | "xml" | "md" | "markdown" => Self::Markup,
            "css" => Self::Css,
            "c" | "h" | "cc" | "cpp" | "hpp" | "cxx" | "m" | "mm" | "cs" | "java" | "kt"
            | "kts" | "swift" | "scala" | "dart" | "php" | "zig" | "jsonc" | "json5" | "scss"
            | "less" => Self::C,
            _ => Self::Plain,
        }
    }

    fn skip(self, source: &str, at: usize) -> usize {
        let rest = &source[at..];
        let bytes = rest.as_bytes();
        let c = bytes[0];
        let slash = matches!(self, Self::C | Self::Rust | Self::Go | Self::JavaScript);
        match c {
            b'/' if (slash || matches!(self, Self::Css | Self::Sql)) && rest.starts_with("/*") => {
                block_comment(bytes, matches!(self, Self::Rust | Self::Sql))
            }
            b'/' if slash && rest.starts_with("//") => line(rest),
            b'#' if matches!(self, Self::Hash | Self::Python | Self::Toml) => line(rest),
            b'-' if self == Self::Sql && rest.starts_with("--") => line(rest),
            b'<' if self == Self::Markup && rest.starts_with("<!--") => {
                rest.find("-->").map_or(rest.len(), |n| n + 3)
            }
            b'r' if self == Self::Rust => raw_string(rest),
            b'\'' if self == Self::Rust && lifetime(rest) => 0,
            b'\'' if self == Self::Json => 0,
            b'\'' | b'"' if !matches!(self, Self::Plain | Self::Markup) => {
                let triple =
                    matches!(self, Self::Python | Self::Toml) && bytes.starts_with(&[c; 3]);
                let length = if triple { 3 } else { 1 };
                let multiline = triple || matches!(self, Self::Rust | Self::Hash | Self::Sql);
                quoted(
                    bytes,
                    &bytes[..length],
                    multiline,
                    !(self == Self::Toml && c == b'\''),
                )
            }
            b'`' if self == Self::Go => quoted(bytes, &bytes[..1], true, false),
            b'`' if self == Self::Markup => code_span(bytes),
            b'/' if self == Self::JavaScript && can_start_regex(&source[..at]) => regex(bytes),
            _ => 0,
        }
    }

    pub fn scan(self, source: &str, mut emit: impl FnMut(u32, u8)) {
        let bytes = source.as_bytes();
        let (mut at, mut character) = (0, 0);
        let mut braces = 0usize;
        let mut templates = Vec::new();
        let mut resume = false;
        while at < bytes.len() {
            let c = bytes[at];
            if self == Self::JavaScript && (resume || c == b'`') {
                let start = at + usize::from(!resume);
                let (end, interpolation) = template(bytes, start);
                resume = false;
                if interpolation {
                    templates.push(braces);
                }
                character += source[at..end].chars().count() as u32;
                at = end;
                continue;
            }
            match c {
                b'(' | b')' | b'[' | b']' | b'{' | b'}' => {
                    emit(character, c);
                    if c == b'{' {
                        braces += 1;
                    } else if c == b'}' && braces > 0 {
                        braces -= 1;
                        if templates.last() == Some(&braces) {
                            templates.pop();
                            resume = true;
                        }
                    }
                }
                b'/' | b'#' | b'-' | b'<' | b'r' | b'\'' | b'"' | b'`' if self != Self::Plain => {
                    let skipped = self.skip(source, at);
                    if skipped > 0 {
                        character += source[at..at + skipped].chars().count() as u32;
                        at += skipped;
                        continue;
                    }
                }
                _ => {}
            }
            character += u32::from(c & 0xc0 != 0x80);
            at += 1;
        }
    }
}

fn line(rest: &str) -> usize {
    rest.find(['\r', '\n']).unwrap_or(rest.len())
}

fn block_comment(bytes: &[u8], nested: bool) -> usize {
    let (mut at, mut depth) = (2, 1);
    while at + 1 < bytes.len() {
        if bytes[at..].starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else if nested && bytes[at..].starts_with(b"/*") {
            depth += 1;
            at += 2;
        } else {
            at += 1;
        }
    }
    bytes.len()
}

fn lifetime(rest: &str) -> bool {
    let mut chars = rest[1..].chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic()) && chars.next() != Some('\'')
}

fn raw_string(rest: &str) -> usize {
    let hashes = rest[1..].bytes().take_while(|&c| c == b'#').count();
    if rest.as_bytes().get(1 + hashes) != Some(&b'"') {
        return 0;
    }
    let start = hashes + 2;
    for (i, _) in rest[start..].match_indices('"') {
        let end = start + i + 1;
        if rest[end..].starts_with(&rest[1..1 + hashes]) {
            return end + hashes;
        }
    }
    rest.len()
}

// Compare runs once, even for a long, unterminated Markdown fence.
fn code_span(bytes: &[u8]) -> usize {
    let ticks = |s: &[u8]| s.iter().take_while(|&&c| c == b'`').count();
    let n = ticks(bytes);
    let mut at = n;
    while at < bytes.len() {
        if bytes[at] == b'`' {
            let count = ticks(&bytes[at..]);
            at += count;
            if count == n || (n >= 3 && count > n) {
                return at;
            }
        } else {
            at += 1;
        }
    }
    bytes.len()
}

fn quoted(bytes: &[u8], delimiter: &[u8], multiline: bool, escapes: bool) -> usize {
    let mut at = delimiter.len();
    while at < bytes.len() {
        if !multiline && matches!(bytes[at], b'\r' | b'\n') {
            return at;
        }
        if bytes[at..].starts_with(delimiter) {
            return at + delimiter.len();
        }
        at += if escapes && bytes[at] == b'\\' { 2 } else { 1 };
    }
    bytes.len()
}

// A template's literal parts are opaque. Its interpolations can themselves
// contain objects and further templates, without recursive calls.
fn template(bytes: &[u8], mut at: usize) -> (usize, bool) {
    while at < bytes.len() {
        match bytes[at] {
            b'`' => return (at + 1, false),
            b'$' if bytes.get(at + 1) == Some(&b'{') => return (at + 1, true),
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
    (bytes.len(), false)
}

fn can_start_regex(before: &str) -> bool {
    let prefix = before.trim_end();
    prefix.is_empty()
        || prefix.ends_with(['=', '(', '[', '{', ':', ',', ';', '?', '!', '&', '|', '>'])
        || prefix.ends_with("return")
        || prefix.ends_with("throw")
}

fn regex(bytes: &[u8]) -> usize {
    let mut at = 1;
    let mut class = false;
    while at < bytes.len() {
        match bytes[at] {
            b'\n' | b'\r' => return at,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => return at + 1,
            b'\\' => at += 1,
            _ => {}
        }
        at += 1;
    }
    bytes.len()
}
