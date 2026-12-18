//! A literal yields back to the same scanner at each executable expression.
//! Delimiters stay on the expansion stack, including across nested strings.
use super::{Plain, Syntax, formatted};

#[derive(Clone, Copy)]
pub(super) enum Literal {
    Script(u8),
    Python(u8, usize),
    CSharp { verbatim: bool },
    Raw { quotes: usize, dollars: usize },
    Swift { quotes: usize, hashes: usize },
    Here,
}

fn count(bytes: &[u8], token: u8) -> usize {
    bytes.iter().take_while(|&&b| b == token).count()
}

impl Literal {
    pub(super) fn open(syntax: Syntax, source: &str, at: usize) -> Option<(Self, usize)> {
        let (prefix, rest) = source.split_at(at);
        let first = rest.as_bytes()[0];
        // Plain text visits every quote. Never count the whole suffix
        // repeatedly for a run of quotes that does not start a literal.
        let triple = if rest.as_bytes().starts_with(&[first; 3]) {
            3
        } else {
            1
        };
        let (literal, width) = match (syntax, first) {
            (Syntax::JavaScript, b'`') | (Syntax::Shell, b'"') => (Self::Script(first), 1),
            (Syntax::Python, b'\'' | b'"') if formatted(prefix) => {
                (Self::Python(first, triple), triple)
            }
            (Syntax::CSharp, b'"')
                if triple == 3 && !prefix.ends_with('@') && !prefix.ends_with("@$") =>
            {
                let run = count(rest.as_bytes(), first);
                let dollars = prefix.bytes().rev().take_while(|&b| b == b'$').count();
                // Six adjacent quotes can also be an empty triple-quoted string.
                let quotes = if run == 6 { 3 } else { run };
                (Self::Raw { quotes, dollars }, quotes)
            }
            (Syntax::CSharp, b'"') if prefix.ends_with('$') || prefix.ends_with("$@") => (
                Self::CSharp {
                    verbatim: prefix.ends_with("@$") || prefix.ends_with("$@"),
                },
                1,
            ),
            (Syntax::Swift, b'"') => {
                let hashes = prefix.bytes().rev().take_while(|&b| b == b'#').count();
                (
                    Self::Swift {
                        quotes: triple,
                        hashes,
                    },
                    triple,
                )
            }
            _ => return None,
        };
        Some((literal, at + width))
    }

    pub(super) fn next(self, bytes: &[u8], mut at: usize) -> Result<(usize, Option<u8>), Plain> {
        let (quote, width) = match self {
            Self::Script(c) => (c, 1),
            Self::Python(c, n) => (c, n),
            Self::CSharp { .. } => (b'"', 1),
            Self::Raw { quotes, .. } | Self::Swift { quotes, .. } => (b'"', quotes),
            Self::Here => (0, 0),
        };
        let verbatim = matches!(self, Self::CSharp { verbatim: true });
        let braces = matches!(self, Self::Python(..) | Self::CSharp { .. });
        while at < bytes.len() {
            let c = bytes[at];
            let next = bytes.get(at + 1);
            if width > 0 && c == quote {
                if verbatim && next == Some(&quote) {
                    at += 2;
                    continue;
                }
                let run = count(&bytes[at..bytes.len().min(at + width)], quote);
                if run >= width {
                    let hashes = match self {
                        Self::Swift { hashes, .. } => hashes,
                        _ => 0,
                    };
                    if hashes == 0 || count(&bytes[at + width..], b'#') >= hashes {
                        return Ok((at + width + hashes, None));
                    }
                    at += 1;
                    continue;
                }
                at += run;
                continue;
            }
            match c {
                b'\n' | b'\r'
                    if matches!(
                        self,
                        Self::Python(_, 1)
                            | Self::CSharp { verbatim: false }
                            | Self::Swift { quotes: 1, .. }
                    ) =>
                {
                    return Err(Plain(at));
                }
                b'{' | b'}' if braces && next == Some(&c) => at += 2,
                b'{' if braces => return Ok((at, Some(c))),
                b'{' if matches!(self, Self::Raw { .. }) => {
                    let run = count(&bytes[at..], b'{');
                    if let Self::Raw { dollars, .. } = self
                        && dollars > 0
                        && run >= dollars
                    {
                        return Ok((at + run - dollars, Some(b'{')));
                    }
                    at += run;
                }
                b'$' if matches!(self, Self::Here | Self::Script(_)) => match next {
                    Some(b'{') => return Ok((at + 1, Some(b'{'))),
                    Some(b'(') if !matches!(self, Self::Script(b'`')) => {
                        return Ok((at + 1, Some(b'(')));
                    }
                    _ => at += 1,
                },
                b'\\' => match self {
                    Self::Swift { hashes, .. } => {
                        let n = count(&bytes[at + 1..], b'#');
                        if n == hashes && bytes.get(at + 1 + n) == Some(&b'(') {
                            return Ok((at + 1 + n, Some(b'(')));
                        }
                        at += 1 + n + usize::from(n == hashes);
                    }
                    Self::Raw { .. } | Self::CSharp { verbatim: true } => at += 1,
                    Self::Python(..) if next == Some(&b'{') => at += 1,
                    _ => at += 2,
                },
                _ => at += 1,
            }
        }
        if matches!(self, Self::Here) {
            Ok((bytes.len(), None))
        } else {
            Err(Plain(bytes.len()))
        }
    }
}

/// Quote removal affects the marker's spelling. Any quoted part prevents
/// expansion in the entire body, even when only part of the word is quoted.
pub(super) struct HereDoc {
    marker: String,
    strip_tabs: bool,
    pub expand: bool,
}

impl HereDoc {
    pub(super) fn parse(rest: &str) -> Option<(Self, usize)> {
        let tail = rest.strip_prefix("<<")?;
        if tail.starts_with('<') {
            return None;
        }
        let strip_tabs = tail.starts_with('-');
        let word = tail
            .strip_prefix('-')
            .unwrap_or(tail)
            .trim_start_matches([' ', '\t']);
        let mut chars = word.chars().peekable();
        let mut marker = String::new();
        let mut expand = true;
        let mut quote = None;
        let mut length = 0;
        while let Some(c) = chars.next() {
            if matches!(c, '\n' | '\r')
                || (quote.is_none()
                    && matches!(c, ' ' | '\t' | ';' | '|' | '&' | '(' | ')' | '<' | '>'))
            {
                break;
            }
            length += c.len_utf8();
            match c {
                q if quote == Some(q) => quote = None,
                '\'' | '"' if quote.is_none() => {
                    expand = false;
                    quote = Some(c);
                }
                '\\' if quote != Some('\'') => {
                    expand = false;
                    if quote.is_none() || matches!(chars.peek(), Some('$' | '"' | '\\' | '`')) {
                        let part = chars.next()?;
                        length += part.len_utf8();
                        marker.push(part);
                    } else {
                        marker.push(c);
                    }
                }
                _ => marker.push(c),
            }
        }
        (length > 0 && quote.is_none()).then_some((
            Self {
                marker,
                strip_tabs,
                expand,
            },
            rest.len() - word.len() + length,
        ))
    }

    pub(super) fn body(&self, source: &str) -> Option<(usize, usize)> {
        let mut end = 0;
        for row in source.split_inclusive('\n') {
            let line = row.trim_end_matches(['\r', '\n']);
            let name = if self.strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if name == self.marker {
                return Some((end, end + row.len()));
            }
            end += row.len();
        }
        None
    }
}
