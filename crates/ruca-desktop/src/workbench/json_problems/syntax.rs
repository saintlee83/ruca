//! Reads JSON the way Monaco does: it goes on behind an error, to find those after it too.
//! There is no recursion, since a file can open millions of brackets.
use regex::Regex;
use std::{borrow::Cow, collections::HashSet, ops::Range, sync::LazyLock};

/// Reading ends with this many problems. The list shows no more, as Orca's does.
pub(super) const MOST: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Problem {
    /// Where it is, in bytes.
    pub at: Range<usize>,
    pub warning: bool,
    pub message: &'static str,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Token {
    /// A brace, or else a bracket.
    Open(bool),
    Close(bool),
    Comma,
    Colon,
    String,
    /// A number, `true`, `false` or `null`.
    Plain,
    Unknown,
    End,
}

/// What comes next.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    /// A value. The first one of a list can be missing.
    Value {
        first: bool,
    },
    Key {
        first: bool,
    },
    Colon,
    /// Behind a value: a comma or the end of what it is in.
    More,
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    /// Comments are allowed, and a trailing comma is only worth a warning.
    comments: bool,
    found: Vec<Problem>,
}

/// The problems of a JSON text, in its order.
pub(super) fn problems(text: &str, comments: bool) -> Vec<Problem> {
    let mut reader = Reader {
        text,
        at: 0,
        comments,
        found: vec![],
    };
    reader.read();
    let mut found = reader.found;
    found.sort_by_key(|problem| problem.at.start);
    found.truncate(MOST);
    found
}

/// The key a string stands for: `"\u0061"` is `"a"`, too.
fn key(string: &str) -> Cow<'_, str> {
    let escaped = string.contains('\\');
    let read = escaped.then(|| serde_json::from_str(string).ok()).flatten();
    read.map_or(Cow::Borrowed(string.trim_matches('"')), Cow::Owned)
}

impl<'a> Reader<'a> {
    fn problem(&mut self, at: Range<usize>, warning: bool, message: &'static str) {
        // One place has one problem, the first that was found.
        if self.found.iter().all(|known| known.at.start != at.start) {
            self.found.push(Problem {
                at,
                warning,
                message,
                detail: None,
            });
        }
    }

    fn error(&mut self, at: Range<usize>, message: &'static str) {
        self.problem(at, false, message);
    }

    fn read(&mut self) {
        // What is open, a brace or a bracket, with a number of its own.
        let mut open: Vec<(bool, u32)> = vec![];
        let mut opened = 0;
        let mut keys: HashSet<(u32, Cow<'a, str>)> = HashSet::new();
        let (mut token, mut at) = self.token();
        if token == Token::End {
            return;
        }
        let mut next = Next::Value { first: false };
        let (mut comma, mut last) = (0..0, 0..0);
        while self.found.len() < MOST {
            // What a comma leads to where we are.
            let item = |open: &[(bool, u32)]| match open.last() {
                Some((true, _)) => Next::Key { first: false },
                _ => Next::Value { first: false },
            };
            // Whether the token is dealt with, or has to be read as what comes next now.
            let done = match (next, token) {
                (Next::More, _) if open.is_empty() => {
                    if token != Token::End {
                        self.error(at, "End of file expected.");
                    }
                    return;
                }
                (_, Token::End) => {
                    let message = match (next, open.last()) {
                        (Next::Colon, _) => "Colon expected.",
                        (Next::Value { first: false }, _) => "Value expected.",
                        (Next::Key { first: false }, _) => "Property expected.",
                        (_, Some((true, _))) => "Comma or closing brace expected.",
                        _ => "Comma or closing bracket expected.",
                    };
                    self.error(last, message);
                    return;
                }
                (Next::Value { .. } | Next::Key { .. }, Token::Close(_))
                    if next == item(&open) && comma == last && !comma.is_empty() =>
                {
                    self.problem(comma.clone(), self.comments, "Trailing comma.");
                    next = Next::More;
                    false
                }
                (Next::Value { first: true } | Next::Key { first: true }, Token::Close(_)) => {
                    next = Next::More;
                    false
                }
                (Next::More, Token::Close(brace)) => {
                    if open.last().is_some_and(|(kind, _)| *kind != brace) {
                        self.error(
                            at.clone(),
                            if brace {
                                "Comma or closing bracket expected."
                            } else {
                                "Comma or closing brace expected."
                            },
                        );
                    }
                    // One that closes nothing is passed over.
                    if let Some(outer) = open.iter().rposition(|(kind, _)| *kind == brace) {
                        open.truncate(outer);
                    }
                    true
                }
                (Next::More, Token::Comma) => {
                    comma = at.clone();
                    next = item(&open);
                    true
                }
                (Next::More, _) => {
                    self.error(at.clone(), "Comma expected.");
                    // `"key": value` in a list goes on with its value.
                    let colon = token == Token::Colon;
                    next = if colon {
                        Next::Value { first: false }
                    } else {
                        item(&open)
                    };
                    colon
                }
                (Next::Value { .. }, Token::Open(brace)) => {
                    opened += 1;
                    open.push((brace, opened));
                    next = if brace {
                        Next::Key { first: true }
                    } else {
                        Next::Value { first: true }
                    };
                    true
                }
                (Next::Value { .. }, Token::String | Token::Plain) => {
                    next = Next::More;
                    true
                }
                (Next::Value { .. }, _) => {
                    self.error(at.clone(), "Value expected.");
                    let goes_on = matches!(token, Token::Comma | Token::Close(_));
                    if token != Token::Colon {
                        next = Next::More;
                    }
                    !goes_on
                }
                (Next::Key { .. }, Token::String) => {
                    let object = open.last().map_or(0, |(_, own)| *own);
                    let key = key(&self.text[at.clone()]);
                    // Files without comments have them behind this key, as often as they like.
                    if key != "//" && !keys.insert((object, key)) {
                        self.problem(at.clone(), true, "Duplicate object key.");
                    }
                    next = Next::Colon;
                    true
                }
                (Next::Key { .. }, Token::Plain | Token::Unknown) => {
                    self.error(at.clone(), "Property keys must be in double quotes.");
                    next = Next::Colon;
                    true
                }
                (Next::Key { .. }, _) => {
                    self.error(at.clone(), "Property expected.");
                    match token {
                        Token::Colon => next = Next::Value { first: false },
                        Token::Open(_) => next = Next::Value { first: false },
                        Token::Close(_) => next = Next::More,
                        _ => {}
                    }
                    !matches!(token, Token::Open(_) | Token::Close(_))
                }
                (Next::Colon, Token::Colon) => {
                    next = Next::Value { first: false };
                    true
                }
                (Next::Colon, _) => {
                    self.error(at.clone(), "Colon expected.");
                    let value = !matches!(token, Token::Comma | Token::Close(_));
                    next = if value {
                        Next::Value { first: false }
                    } else {
                        Next::More
                    };
                    false
                }
            };
            if done {
                last = at;
                (token, at) = self.token();
            }
        }
    }

    /// The next token behind spaces and comments.
    fn token(&mut self) -> (Token, Range<usize>) {
        loop {
            let rest = &self.text[self.at..];
            let space = |c: char| !matches!(c, ' ' | '\t' | '\r' | '\n');
            self.at += rest.find(space).unwrap_or(rest.len());
            let (start, rest) = (self.at, &self.text[self.at..]);
            let Some(first) = rest.chars().next() else {
                return (Token::End, start..start);
            };
            let (token, length) = match first {
                '{' | '[' => (Token::Open(first == '{'), 1),
                '}' | ']' => (Token::Close(first == '}'), 1),
                ',' => (Token::Comma, 1),
                ':' => (Token::Colon, 1),
                '"' => (Token::String, self.string()),
                '/' if rest.starts_with("//") || rest.starts_with("/*") => {
                    let end = if rest.starts_with("//") {
                        rest.find('\n')
                    } else {
                        let end = rest[2..].find("*/").map(|end| end + 4);
                        if end.is_none() {
                            self.error(start..start + 2, "This comment has no end.");
                        }
                        end
                    };
                    self.at += end.unwrap_or(rest.len());
                    if !self.comments {
                        self.error(start..self.at, "Comments are not permitted in JSON.");
                    }
                    if self.found.len() >= MOST {
                        return (Token::End, self.at..self.at);
                    }
                    continue;
                }
                _ => {
                    let own = first.len_utf8();
                    let end = rest[own..].find([
                        ' ', '\t', '\r', '\n', '{', '}', '[', ']', ',', ':', '"', '/',
                    ]);
                    let length = end.map_or(rest.len(), |end| own + end);
                    (self.word(start..start + length), length)
                }
            };
            self.at = start + length;
            return (token, start..self.at);
        }
    }

    fn word(&mut self, at: Range<usize>) -> Token {
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$")
                .expect("a valid pattern")
        });
        let word = &self.text[at.clone()];
        if matches!(word, "true" | "false" | "null") {
            return Token::Plain;
        }
        if !word.starts_with(|c: char| c == '-' || c.is_ascii_digit()) {
            return Token::Unknown;
        }
        if !NUMBER.is_match(word) {
            self.error(at, "This is not a valid number in JSON.");
        }
        Token::Plain
    }

    /// The length of the string that begins here, which ends with its line at the latest.
    fn string(&mut self) -> usize {
        let (start, rest) = (self.at, &self.text[self.at..]);
        let mut chars = rest.char_indices().skip(1);
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => return at + 1,
                '\n' => {
                    let end = at - usize::from(rest[..at].ends_with('\r'));
                    self.error(start..start + end, "This string has no end.");
                    return end;
                }
                '\\' => {
                    let escape = &rest[at + 1..];
                    let hex = |c: char| c.is_ascii_hexdigit();
                    let length = match escape.chars().next() {
                        Some('u') => {
                            let digits = escape[1..].chars().take(4).take_while(|c| hex(*c));
                            let digits = digits.count();
                            if digits < 4 {
                                let at = start + at..start + at + 2 + digits;
                                self.error(at, "Four hexadecimal digits expected after \\u.");
                            }
                            1
                        }
                        Some(c) if "\"\\/bfnrt".contains(c) => 1,
                        Some(c) if !matches!(c, '\r' | '\n') => {
                            let at = start + at..start + at + 1 + c.len_utf8();
                            self.error(at, "Invalid escape in a string.");
                            1
                        }
                        // The line ends here, and the string with it.
                        _ => 0,
                    };
                    if length > 0 {
                        chars.next();
                    }
                }
                '\r' if rest[at + 1..].starts_with('\n') => {}
                c if c < ' ' => {
                    let at = start + at..start + at + 1;
                    self.error(at, "Control characters must be escaped in a string.");
                }
                _ => {}
            }
            if self.found.len() >= MOST {
                return rest.len();
            }
        }
        self.error(start..start + rest.len(), "This string has no end.");
        rest.len()
    }
}

/// For an otherwise valid document, replace comments and trailing commas by
/// whitespace. The byte offsets stay those of the text in the editor.
pub(super) fn without_comments(text: &str) -> String {
    let mut reader = Reader {
        text,
        at: 0,
        comments: true,
        found: vec![],
    };
    let mut out = vec![b' '; text.len()];
    let mut comma = None;
    loop {
        let (token, at) = reader.token();
        if token == Token::End {
            return String::from_utf8(out).expect("whole UTF-8 tokens and spaces");
        }
        if let Some(last) = comma.take()
            && matches!(token, Token::Close(_))
        {
            out[last] = b' ';
        }
        comma = (token == Token::Comma).then_some(at.start);
        out[at.clone()].copy_from_slice(&text.as_bytes()[at]);
    }
}

/// Map JSON pointers from a schema validator to the first token of each value.
/// Called only on a document already accepted by serde_json. Keep one current
/// path rather than a copy of its ancestors on every value of a large file.
pub(super) fn locate(text: &str, wanted: &mut std::collections::HashMap<String, Range<usize>>) {
    let mut reader = Reader {
        text,
        at: 0,
        comments: true,
        found: vec![],
    };
    let mut path = String::new();
    let mut containers = Vec::<(usize, Option<usize>)>::new();
    let mut property = false;
    loop {
        let (token, at) = reader.token();
        match token {
            Token::End => break,
            Token::Close(_) => {
                containers.pop();
                property = false;
            }
            Token::Comma => {
                if let Some((end, index)) = containers.last_mut() {
                    path.truncate(*end);
                    if let Some(index) = index {
                        *index += 1;
                        path.push('/');
                        path.push_str(&index.to_string());
                    } else {
                        property = true;
                    }
                }
            }
            Token::Colon => property = false,
            Token::String if property => {
                let name = key(&text[at]);
                path.push('/');
                path.push_str(&name.replace('~', "~0").replace('/', "~1"));
            }
            _ => {
                if let Some(place) = wanted.get_mut(&path) {
                    *place = at;
                }
                if let Token::Open(object) = token {
                    containers.push((path.len(), (!object).then_some(0)));
                    property = object;
                    if !object {
                        path.push_str("/0");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is said of `text`, each with the part it is about.
    fn said(text: &str, comments: bool) -> Vec<(&str, &'static str)> {
        let found = problems(text, comments).into_iter();
        found
            .map(|problem| (&text[problem.at], problem.message))
            .collect()
    }

    #[test]
    fn what_serde_reads_has_no_problem_and_the_rest_has_one() {
        // Short texts of all that JSON is made of, in any order.
        let parts = [
            "{", "}", "[", "]", ",", ":", "\"a\"", "\"b\"", "1", "-0.5e+3", "01", "null", " ", "x",
        ];
        let mut state = 7_u64;
        let mut valid = 0;
        for round in 0..50_000 {
            let mut text = String::new();
            for _ in 0..1 + round % 9 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                text += parts[(state >> 33) as usize % parts.len()];
            }
            if text.trim().is_empty() {
                continue;
            }
            let found = problems(&text, false);
            let errors = found.iter().filter(|problem| !problem.warning).count();
            let read = serde_json::from_str::<serde::de::IgnoredAny>(&text);
            valid += usize::from(read.is_ok());
            assert_eq!(read.is_err(), errors > 0, "{text}: {found:?}");
            for problem in found {
                assert!(
                    !problem.at.is_empty() && text.get(problem.at).is_some(),
                    "{text}"
                );
            }
        }
        assert!(valid > 300, "{valid}");
    }

    #[test]
    fn each_problem_is_named_at_its_place() {
        let cases: [(&str, &[(&str, &str)]); 23] = [
            ("", &[]),
            ("\n", &[]),
            ("{\"한\": [1, \"\\u00e9\\n\", {}]}\r\n", &[]),
            ("[1, 2,]", &[(",", "Trailing comma.")]),
            ("{\"a\": 1,}", &[(",", "Trailing comma.")]),
            ("}", &[("}", "Value expected.")]),
            ("{\"a\" 1}", &[("1", "Colon expected.")]),
            ("{\"a\": }", &[("}", "Value expected.")]),
            ("{\"a\": 1 \"b\": 2}", &[("\"b\"", "Comma expected.")]),
            (
                "{\"a\": 1, \"a\": 2}",
                &[("\"a\"", "Duplicate object key.")],
            ),
            // It is what a key stands for that counts.
            (
                "{\"/\\u0061\": 1, \"\\/a\": 2, \"\\\\u0061\": 3}",
                &[("\"\\/a\"", "Duplicate object key.")],
            ),
            // How a file without comments has them.
            ("{\"//\": \"one\", \"//\": \"two\"}", &[]),
            // The same key in another object.
            ("[{\"a\": 1}, {\"a\": {\"a\": 2}}]", &[]),
            (
                "{a: 1}",
                &[("a", "Property keys must be in double quotes.")],
            ),
            ("[1, 2}", &[("}", "Comma or closing bracket expected.")]),
            // The rest is read as if the bracket were there.
            (
                "{\"a\": [1, 2}, 3",
                &[
                    ("}", "Comma or closing bracket expected."),
                    (",", "End of file expected."),
                ],
            ),
            ("[1", &[("1", "Comma or closing bracket expected.")]),
            ("{\"a\": \"b", &[("\"b", "This string has no end.")]),
            (
                "[\"a\r\n, 01, \"\\x\\u12\"]",
                &[
                    ("\"a", "This string has no end."),
                    ("01", "This is not a valid number in JSON."),
                    ("\\x", "Invalid escape in a string."),
                    ("\\u12", "Four hexadecimal digits expected after \\u."),
                ],
            ),
            (
                "[\"\t\"]",
                &[("\t", "Control characters must be escaped in a string.")],
            ),
            ("[True]", &[("True", "Value expected.")]),
            (
                "1 // one",
                &[("// one", "Comments are not permitted in JSON.")],
            ),
            ("/* a", &[("/*", "This comment has no end.")]),
        ];
        for (text, expected) in cases {
            assert_eq!(said(text, false), expected, "{text:?}");
        }
    }

    #[test]
    fn a_file_that_may_have_comments_has_them_and_trailing_commas() {
        let text = "// one\n{\"a\": /* two */ 1,\n}";
        let found = problems(text, true);
        assert_eq!(said(text, true), [(",", "Trailing comma.")]);
        assert!(found[0].warning);
        assert_eq!(said(text, false).len(), 3);
        assert!(!problems(text, false)[2].warning);
    }

    #[test]
    fn a_file_of_nothing_but_errors_or_brackets_is_read_at_once() {
        let start = std::time::Instant::now();
        assert_eq!(problems(&"x ".repeat(1 << 20), false).len(), 2);
        assert_eq!(
            problems(&format!("[{}", "x ".repeat(1 << 20)), false).len(),
            MOST
        );
        assert_eq!(problems(&"[".repeat(4 << 20), false).len(), 1);
        assert_eq!(
            problems(&"[".repeat(1 << 20).replace("[[", "[}"), false).len(),
            MOST
        );
        assert!(start.elapsed().as_secs() < 30);
    }
}
