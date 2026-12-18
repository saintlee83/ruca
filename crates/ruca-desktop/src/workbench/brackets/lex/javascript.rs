//! Decide whether a slash can begin an expression using the preceding
//! significant token. Whitespace and comments preserve this state.
use super::{Plain, regex};

#[derive(Default)]
pub(super) struct Context {
    operand: bool,
    member: bool,
    control: bool,
    parens: Vec<bool>,
    type_depth: usize,
}

impl Context {
    pub(super) fn string(&mut self) {
        self.operand = true;
        self.member = false;
        self.control = false;
    }

    pub(super) fn token(&mut self, rest: &str) -> Result<usize, Plain> {
        let bytes = rest.as_bytes();
        let c = bytes[0];
        if c.is_ascii_whitespace() || rest.starts_with("//") || rest.starts_with("/*") {
            return Ok(0);
        }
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
            let word = &rest[..end];
            self.control = !self.member
                && matches!(word, "if" | "while" | "for" | "with" | "switch" | "catch");
            self.operand = self.member
                || !matches!(
                    word,
                    "return"
                        | "throw"
                        | "yield"
                        | "await"
                        | "void"
                        | "delete"
                        | "typeof"
                        | "case"
                        | "in"
                        | "instanceof"
                        | "else"
                        | "do"
                        | "new"
                        | "default"
                        | "extends"
                );
            self.member = false;
            return Ok(end);
        }
        let control = std::mem::take(&mut self.control);
        self.member = false;
        let after = self.operand;
        self.operand = false;
        match c {
            b'/' if !after => {
                self.operand = true;
                return regex(bytes);
            }
            b'(' => self.parens.push(control),
            b')' => self.operand = !self.parens.pop().unwrap_or(false),
            b']' | b'}' | b'\'' | b'"' => self.operand = true,
            b'.' if rest.starts_with("...") => return Ok(3),
            b'.' => self.member = true,
            b'+' | b'-' if bytes.get(1) == Some(&c) => {
                // Postfix increments leave a value, prefix increments do not.
                self.operand = after;
                return Ok(2);
            }
            b'!' => self.operand = after, // includes a TypeScript postfix assertion
            b'<' if after
                && bytes
                    .get(1)
                    .is_some_and(|n| n.is_ascii_alphabetic() || *n == b'_') =>
            {
                self.type_depth += 1;
            }
            b'>' if self.type_depth > 0 => {
                self.type_depth -= 1;
                self.operand = true;
            }
            b';' | b'=' | b'{' => self.type_depth = 0,
            // Operators, commas, spread and control headers expect a new
            // operand. Their punctuation must still reach the bracket index.
            _ => {}
        }
        Ok(0)
    }
}
