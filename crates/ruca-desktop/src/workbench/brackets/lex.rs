//! Only code delimiters reach the bracket index. Keep lexical state across
//! lines without a second syntax-highlighting pass over the whole document.
use std::path::Path;

#[derive(Clone, Copy, Default, Hash, PartialEq)]
pub(super) enum Syntax {
    #[default]
    Plain,
    Rust,
    Swift,
    Cpp,
    CSharp,
    JavaScript,
    Go,
    Json,
    Python,
    Shell,
    Yaml,
    Toml,
    Sql,
    Markup,
    Css,
}

// A speculative literal reached this boundary without a terminator.
// Scan its punctuation as plain text, without looking ahead over it again.
struct Plain(usize);

impl Syntax {
    pub fn for_file(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" => Self::JavaScript,
            "go" => Self::Go,
            "json" | "jsonl" => Self::Json,
            "py" | "pyw" | "pyi" => Self::Python,
            "toml" => Self::Toml,
            "sh" | "bash" | "zsh" | "ksh" => Self::Shell,
            "yaml" | "yml" => Self::Yaml,
            "sql" => Self::Sql,
            "md" | "markdown" => Self::Markup,
            "css" => Self::Css,
            "c" | "h" | "cc" | "cpp" | "hpp" | "cxx" => Self::Cpp,
            "cs" => Self::CSharp,
            "swift" => Self::Swift,
            // Avoid guessing another language's quote or comment rules.
            _ => Self::Plain,
        }
    }

    fn skip(self, source: &str, at: usize) -> Result<usize, Plain> {
        let rest = &source[at..];
        let bytes = rest.as_bytes();
        let c = bytes[0];
        let slash = matches!(
            self,
            Self::Swift | Self::Cpp | Self::CSharp | Self::Rust | Self::Go | Self::JavaScript
        );
        Ok(match c {
            b'/' if (slash || matches!(self, Self::Css | Self::Sql)) && rest.starts_with("/*") => {
                block_comment(bytes, matches!(self, Self::Rust | Self::Swift | Self::Sql))
            }
            b'/' if slash && rest.starts_with("//") => line(rest),
            b'#' if matches!(self, Self::Python | Self::Toml) => line(rest),
            // In a shell # begins a comment only at a new word. It is also
            // a parameter, a prefix operator, or just part of an argument.
            b'#' if self == Self::Shell && shell_word_start(&source[..at]) => line(rest),
            b'\\' if self == Self::Shell => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            b'\'' if self == Self::Shell => {
                quoted(bytes, &bytes[..1], true, source[..at].ends_with('$'))?
            }
            b'R' if self == Self::Cpp => cpp_raw_string(rest),
            b'"' if self == Self::CSharp
                && (source[..at].ends_with('@') || source[..at].ends_with("@$")) =>
            {
                doubled_quoted(bytes)?
            }
            b'#' if self == Self::Yaml
                && (at == 0 || source[..at].ends_with(char::is_whitespace)) =>
            {
                line(rest)
            }
            b'\'' | b'"' if self == Self::Yaml => {
                if !yaml_scalar_start(&source[..at]) {
                    0
                } else if c == b'\'' {
                    doubled_quoted(bytes)?
                } else {
                    quoted(bytes, &bytes[..1], true, true)?
                }
            }
            b'\'' | b'"' if self == Self::Sql => doubled_quoted(bytes)?,
            b'-' if self == Self::Sql && rest.starts_with("--") => line(rest),
            b'<' if self == Self::Markup && rest.starts_with("<!--") => {
                rest.find("-->").map_or(rest.len(), |n| n + 3)
            }
            b'r' if self == Self::Rust => raw_string(rest),
            b'\'' if self == Self::Rust && lifetime(rest) => 0,
            b'\'' if matches!(self, Self::Json | Self::Swift) => 0,
            b'\'' | b'"' if !matches!(self, Self::Plain | Self::Markup) => {
                let triple = matches!(self, Self::Python | Self::Toml | Self::Swift)
                    && bytes.starts_with(&[c; 3]);
                let length = if triple { 3 } else { 1 };
                let multiline = triple || self == Self::Rust;
                quoted(
                    bytes,
                    &bytes[..length],
                    multiline,
                    !(self == Self::Toml && c == b'\''),
                )?
            }
            b'`' if self == Self::Go => quoted(bytes, &bytes[..1], true, false)?,
            b'`' if self == Self::Markup => code_span(bytes),
            b'/' if self == Self::JavaScript && can_start_regex(&source[..at]) => regex(bytes)?,
            _ => 0,
        })
    }

    pub fn scan(self, source: &str, mut emit: impl FnMut(u32, u8)) {
        let bytes = source.as_bytes();
        let (mut at, mut character) = (0, 0);
        let mut expansions = Vec::new();
        let mut resume = None;
        let mut heredocs = Vec::new();
        let mut arithmetic = 0usize;
        let mut plain_until = 0;
        while at < bytes.len() {
            let c = bytes[at];
            // Consume C/C++ numeric literals in one run, including hexadecimal
            // digits and apostrophe separators. A byte character such as
            // u8'a' starts with an identifier and keeps its normal quotes.
            if self == Self::Cpp
                && c.is_ascii_digit()
                && (at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_'))
            {
                let start = at;
                while at < bytes.len()
                    && (bytes[at].is_ascii_alphanumeric()
                        || matches!(bytes[at], b'_' | b'.')
                        || (bytes[at] == b'\''
                            && bytes.get(at + 1).is_some_and(u8::is_ascii_hexdigit)))
                {
                    at += 1;
                }
                character += (at - start) as u32;
                continue;
            }
            if at >= plain_until && self == Self::Shell && resume.is_none() {
                match c {
                    b'(' if arithmetic > 0 || bytes.get(at + 1) == Some(&b'(') => arithmetic += 1,
                    b')' => arithmetic = arithmetic.saturating_sub(1),
                    b'<' if arithmetic == 0 && (at == 0 || bytes[at - 1] != b'<') => {
                        if let Some(marker) = heredoc(&source[at..]) {
                            heredocs.push(marker);
                        }
                    }
                    b'\n' if !heredocs.is_empty() => {
                        if let Some(end) = heredoc_end(source, at + 1, &mut heredocs) {
                            character += source[at..end].chars().count() as u32;
                            at = end;
                            continue;
                        }
                        plain_until = bytes.len();
                    }
                    _ => {}
                }
            }
            if at >= plain_until && (resume.is_some() || matches!(c, b'`' | b'\'' | b'"')) {
                let literal = resume.take().map(|delimiter| (delimiter, at)).or_else(|| {
                    let width = match (self, c) {
                        (Self::JavaScript, b'`') | (Self::Shell, b'"') => 1,
                        (Self::Python, b'\'' | b'"') if formatted(&source[..at]) => {
                            if bytes[at..].starts_with(&[c; 3]) {
                                3
                            } else {
                                1
                            }
                        }
                        _ => return None,
                    };
                    Some(((c, width), at + width))
                });
                if let Some((delimiter, start)) = literal {
                    match template(bytes, start, delimiter, self) {
                        Ok((end, opening)) => {
                            if let Some(opening) = opening {
                                expansions.push((opening, 0usize, delimiter));
                            }
                            character += source[at..end].chars().count() as u32;
                            at = end;
                            continue;
                        }
                        Err(Plain(end)) => plain_until = end,
                    }
                }
            }
            match c {
                b'(' | b')' | b'[' | b']' | b'{' | b'}' => {
                    emit(character, c);
                    if let Some((opening, depth, delimiter)) = expansions.last_mut() {
                        if c == *opening {
                            *depth += 1;
                        } else if matches!((*opening, c), (b'{', b'}') | (b'(', b')')) {
                            *depth -= 1;
                            if *depth == 0 {
                                resume = Some(*delimiter);
                                expansions.pop();
                            }
                        }
                    }
                }
                b'/' | b'#' | b'-' | b'<' | b'r' | b'R' | b'\\' | b'\'' | b'"' | b'`'
                    if at >= plain_until && self != Self::Plain =>
                {
                    match self.skip(source, at) {
                        Ok(0) => {}
                        Ok(skipped) => {
                            character += source[at..at + skipped].chars().count() as u32;
                            at += skipped;
                            continue;
                        }
                        Err(Plain(scanned)) => plain_until = at + scanned,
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

fn shell_word_start(before: &str) -> bool {
    before.is_empty()
        || (before.ends_with([' ', '\t', '\n', '\r', ';', '|', '&', '(', ')', '<', '>'])
            && before.as_bytes()[..before.len() - 1]
                .iter()
                .rev()
                .take_while(|&&b| b == b'\\')
                .count()
                .is_multiple_of(2))
}

fn cpp_raw_string(rest: &str) -> usize {
    let Some(after) = rest.strip_prefix("R\"") else {
        return 0;
    };
    let delimiter = after.bytes().take(17).position(|c| c == b'(');
    let Some(size) = delimiter else { return 0 };
    let tag = &after[..size];
    if tag.contains([' ', '\t', '\r', '\n', ')', '\\']) {
        return 0;
    }
    let start = 3 + size;
    let end = format!("){tag}\"");
    rest[start..]
        .find(&end)
        .map_or(rest.len(), |at| start + at + end.len())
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
        if n < 3 && matches!(bytes[at], b'\n' | b'\r') {
            return n;
        }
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
    if n < 3 { n } else { bytes.len() }
}

fn quoted(bytes: &[u8], delimiter: &[u8], multiline: bool, escapes: bool) -> Result<usize, Plain> {
    let mut at = delimiter.len();
    while at < bytes.len() {
        if !multiline && matches!(bytes[at], b'\r' | b'\n') {
            return Err(Plain(at));
        }
        if bytes[at..].starts_with(delimiter) {
            return Ok(at + delimiter.len());
        }
        at += if escapes && bytes[at] == b'\\' { 2 } else { 1 };
    }
    Err(Plain(bytes.len()))
}

// Python uses f, fr or rf as a complete, case-insensitive string prefix.
fn formatted(before: &str) -> bool {
    let n = match before.as_bytes() {
        [.., b'f' | b'F', b'r' | b'R'] | [.., b'r' | b'R', b'f' | b'F'] => 2,
        [.., b'f' | b'F'] => 1,
        _ => return false,
    };
    !before[..before.len() - n].ends_with(|c: char| c.is_alphanumeric() || c == '_')
}

// Stop at the opening bracket so the ordinary code scanner can process
// the expression. Its closing bracket resumes this exact string delimiter.
fn template(
    bytes: &[u8],
    mut at: usize,
    (quote, width): (u8, usize),
    language: Syntax,
) -> Result<(usize, Option<u8>), Plain> {
    let python = language == Syntax::Python;
    while at < bytes.len() {
        match bytes[at] {
            c if c == quote && bytes[at..].starts_with(&[quote; 3][..width]) => {
                return Ok((at + width, None));
            }
            b'\n' | b'\r' if python && width == 1 => return Err(Plain(at)),
            c @ (b'{' | b'}') if python && bytes.get(at + 1) == Some(&c) => at += 2,
            b'{' if python => return Ok((at, Some(b'{'))),
            b'$' if !python => match bytes.get(at + 1) {
                Some(b'{') => return Ok((at + 1, Some(b'{'))),
                Some(b'(') if language == Syntax::Shell => return Ok((at + 1, Some(b'('))),
                _ => at += 1,
            },
            b'\\' if python && bytes.get(at + 1) == Some(&b'{') => at += 1,
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
    Err(Plain(bytes.len()))
}

// A shell reads heredocs after the rest of the command, in declaration order.
// Here strings (<<<) and arithmetic shifts have no following document.
fn heredoc(rest: &str) -> Option<(&str, bool)> {
    let tail = rest.strip_prefix("<<")?;
    if tail.starts_with('<') {
        return None;
    }
    let tabs = tail.starts_with('-');
    let word = tail
        .strip_prefix('-')
        .unwrap_or(tail)
        .trim_start_matches([' ', '\t']);
    let marker = match word.chars().next()? {
        q @ ('\'' | '"') => word[1..].split([q, '\r', '\n']).next()?,
        _ => word
            .strip_prefix('\\')
            .unwrap_or(word)
            .split([' ', '\t', '\r', '\n', ';', '|', '&', '(', ')', '<', '>'])
            .next()?,
    };
    (!marker.is_empty()).then_some((marker, tabs))
}

fn heredoc_end(source: &str, mut at: usize, markers: &mut Vec<(&str, bool)>) -> Option<usize> {
    let mut lines = source[at..].split_inclusive('\n');
    for (marker, tabs) in markers.drain(..) {
        lines.find(|line| {
            at += line.len();
            let line = line.trim_end_matches(['\r', '\n']);
            (if tabs {
                line.trim_start_matches('\t')
            } else {
                line
            }) == marker
        })?;
    }
    Some(at)
}

// A quote in a YAML plain scalar is ordinary text. Only recognize quoted
// scalars at line starts, mapping/sequence indicators and flow boundaries.
fn yaml_scalar_start(before: &str) -> bool {
    let prefix = before.trim_end_matches([' ', '\t']);
    prefix.is_empty()
        || prefix.ends_with(['\r', '\n', '\u{feff}', '[', '{', ',', ':'])
        || prefix
            .strip_suffix(['-', '?'])
            .is_some_and(|head| head.is_empty() || head.ends_with(char::is_whitespace))
}

// SQL literals and identifiers, YAML single quotes, and C# verbatim strings
// double a quote to escape it. A backslash is ordinary text.
fn doubled_quoted(bytes: &[u8]) -> Result<usize, Plain> {
    let quote = bytes[0];
    let mut at = 1;
    while at < bytes.len() {
        if bytes[at] == quote {
            if bytes.get(at + 1) != Some(&quote) {
                return Ok(at + 1);
            }
            at += 1;
        }
        at += 1;
    }
    Err(Plain(bytes.len()))
}

fn can_start_regex(before: &str) -> bool {
    // Unary ! preserves an expression-start context. TypeScript's postfix
    // non-null assertion preserves the preceding operand instead.
    let prefix = before.trim_end_matches(|c: char| c.is_whitespace() || c == '!');
    if prefix.is_empty()
        || prefix.ends_with("=>")
        || prefix.ends_with(['=', '(', '[', '{', ':', ',', ';', '?', '&', '|'])
    {
        return true;
    }
    // A keyword opens an expression; an identifier suffix or a member named
    // return/throw is an operand. Ignore spaces and comments after a dot.
    let Some(head) = prefix
        .strip_suffix("return")
        .or_else(|| prefix.strip_suffix("throw"))
    else {
        return false;
    };
    if !head.is_empty()
        && !head.ends_with(char::is_whitespace)
        && !head.ends_with(['{', '}', ';', ':', ')', '/'])
    {
        return false;
    }
    let mut head = head.trim_end();
    while let Some(comment) = head.strip_suffix("*/")
        && let Some((before, _)) = comment.rsplit_once("/*")
    {
        head = before.trim_end();
    }
    !head.ends_with('.')
}

fn regex(bytes: &[u8]) -> Result<usize, Plain> {
    let mut at = 1;
    let mut class = false;
    while at < bytes.len() {
        match bytes[at] {
            b'\n' | b'\r' => return Err(Plain(at)),
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => return Ok(at + 1),
            b'\\' if matches!(bytes.get(at + 1), Some(b'\n' | b'\r')) => return Err(Plain(at + 1)),
            b'\\' => at += 1,
            _ => {}
        }
        at += 1;
    }
    Err(Plain(bytes.len()))
}
