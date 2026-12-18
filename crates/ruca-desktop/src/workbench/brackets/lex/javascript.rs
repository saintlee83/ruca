//! A slash may open a regular expression at a statement or expression
//! boundary. Preserve the lexical context through comments, control
//! headers and nested blocks without rescanning preceding source.
use super::{Plain, regex};

#[derive(Clone, Copy, Default, PartialEq)]
enum Next {
    #[default]
    Statement,
    Expression,
    AfterValue,
    Member,
}

#[derive(Clone, Copy)]
enum Header {
    Control,
    Function(Next),
    Other,
}

#[derive(Default)]
pub(super) struct Context {
    next: Next,
    header: Option<Header>,
    parens: Vec<Header>,
    // A statement block ends at a fresh statement boundary. Closing an
    // object literal or a function/class expression produces an operand.
    braces: Vec<Next>,
    body: Option<Next>,
    class: Option<(usize, Next)>,
    type_depth: usize,
    restricted: bool,
}

impl Context {
    pub(super) fn string(&mut self) {
        self.next = Next::AfterValue;
        self.header = None;
        self.body = None;
        self.restricted = false;
    }

    fn word(&mut self, word: &str) {
        let prev = self.next;
        self.next = Next::AfterValue;
        if prev == Next::Member {
            return;
        }
        let after = if prev == Next::Statement {
            Next::Statement
        } else {
            Next::AfterValue
        };
        match word {
            "if" | "while" | "for" | "with" | "switch" | "catch" => {
                self.header = Some(Header::Control)
            }
            "else" | "do" | "try" | "finally" => self.next = Next::Statement,
            "export" | "async" | "declare" | "abstract" if prev == Next::Statement => {
                self.next = Next::Statement
            }
            "default" if prev == Next::Statement => self.next = Next::Statement,
            "function" => self.header = Some(Header::Function(after)),
            "class" => self.class = Some((self.parens.len(), after)),
            "return" | "yield" | "break" | "continue" => {
                self.next = Next::Expression;
                self.restricted = true;
            }
            "throw" | "await" | "void" | "delete" | "typeof" | "case" | "in" | "instanceof"
            | "new" | "default" | "extends" => self.next = Next::Expression,
            _ => {}
        }
    }

    pub(super) fn token(&mut self, rest: &str) -> Result<usize, Plain> {
        use Next::*;
        let bytes = rest.as_bytes();
        let c = bytes[0];
        if c.is_ascii_whitespace() || rest.starts_with("//") || rest.starts_with("/*") {
            if self.restricted && matches!(c, b'\n' | b'\r') {
                self.next = Statement;
                self.restricted = false;
            }
            return Ok(0);
        }
        self.restricted = false;
        let body = self.body.take();
        if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$') || !c.is_ascii() {
            let end = rest
                .find(|ch: char| {
                    if ch.is_ascii() {
                        !ch.is_alphanumeric() && !matches!(ch, '$' | '_')
                    } else {
                        ch.is_whitespace()
                    }
                })
                .unwrap_or(rest.len());
            if end == 0 {
                return Ok(rest.chars().next().unwrap().len_utf8());
            }
            self.word(&rest[..end]);
            return Ok(end);
        }
        let before = std::mem::replace(&mut self.next, Expression);
        let header = self.header.take();
        match c {
            b'/' if matches!(before, Statement | Expression) => {
                self.next = AfterValue;
                return regex(bytes);
            }
            b'(' => self.parens.push(header.unwrap_or(Header::Other)),
            b')' => match self.parens.pop().unwrap_or(Header::Other) {
                Header::Control => self.next = Statement,
                Header::Function(after) => self.body = Some(after),
                Header::Other => {
                    self.next = AfterValue;
                    // Method definitions have an argument list and a body.
                    self.body = Some(Statement);
                }
            },
            b'{' => {
                let class = self.class.filter(|(depth, _)| *depth == self.parens.len());
                if class.is_some() {
                    self.class = None;
                }
                let after = class.map(|(_, after)| after).or(body).or_else(|| {
                    (before == Statement || matches!(header, Some(Header::Control)))
                        .then_some(Statement)
                });
                self.braces.push(after.unwrap_or(AfterValue));
                self.next = if after.is_some() {
                    Statement
                } else {
                    Expression
                };
                self.type_depth = 0;
            }
            b'}' => self.next = self.braces.pop().unwrap_or(Statement),
            b'=' if rest.starts_with("=>") => {
                self.body = Some(AfterValue);
                self.type_depth = 0;
                return Ok(2);
            }
            b']' | b'\'' | b'"' => self.next = AfterValue,
            b'.' if rest.starts_with("...") => return Ok(3),
            b'.' => self.next = Member,
            b'+' | b'-' if bytes.get(1) == Some(&c) => {
                self.next = before;
                return Ok(2);
            }
            b'!' => self.next = before, // includes TypeScript postfix assertions
            b'*' if matches!(header, Some(Header::Function(_))) => self.header = header,
            b'<' if before == AfterValue
                && bytes
                    .get(1)
                    .is_some_and(|n| n.is_ascii_alphabetic() || *n == b'_') =>
            {
                self.type_depth += 1;
            }
            b'>' if self.type_depth > 0 => {
                self.type_depth -= 1;
                self.next = AfterValue;
            }
            b';' => {
                self.class = None;
                self.next = Statement;
                self.type_depth = 0;
            }
            b'=' | b':' => {
                self.class = None;
                self.type_depth = 0;
            }
            _ => {}
        }
        Ok(0)
    }
}
