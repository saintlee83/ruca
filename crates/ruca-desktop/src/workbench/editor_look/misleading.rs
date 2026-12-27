//! Characters that mislead in code, as Monaco marks them: ones that nobody sees, and ones that
//! look like another. Writing that needs them is left alone.
use super::around;
use crate::chat::hidden::{self, Kind};
use std::{fmt, ops::Range};
use unicode_normalization::UnicodeNormalization as _;

/// How much of a line is read on both sides, in bytes, to tell what a character is there for.
const MARGIN: usize = 200;
/// How far around a fullwidth sign a letter of Chinese, Japanese or Korean is looked for, also in
/// other lines: `10：00～12：00` has none of its own.
const NEAR: usize = 1000;

// The letters of a script in one row, and what each looks like below it.
const CYRILLIC: [&str; 2] = [
    "АВСЕНІЈКМОРЅТХУҮԌԚԜЗасеіјорѕхуһԁԛԝѵӏ",
    "ABCEHIJKMOPSTXYYGQW3aceijopsxyhdqwvl",
];
const GREEK: [&str; 2] = ["ΑΒΕΖΗΙΚΜΝΟΡΤΥΧϹαγινορυϲϳ", "ABEZHIKMNOPTYXCayivopucj"];
const ARMENIAN: [&str; 2] = ["ՕՍօսոհցզ", "OUounhgq"];

enum Why {
    Hidden(Kind),
    Space(&'static str),
    /// It looks like this character, but is that one.
    Like(char, &'static str),
}

pub(super) struct Mark {
    /// Where it is in the text, in bytes.
    pub at: usize,
    pub char: char,
    why: Why,
}

fn like(c: char) -> Option<(char, &'static str)> {
    let letter = |[letters, latin]: [&str; 2], name| {
        let at = letters.chars().position(|letter| letter == c)?;
        Some((latin.chars().nth(at)?, name))
    };
    Some(match c {
        '\u{37E}' => (';', "Greek question mark"),
        '\u{1C0}' => ('|', "dental click letter"),
        '\u{1C3}' => ('!', "retroflex click letter"),
        '\u{251}' => ('a', "Latin letter alpha"),
        '\u{261}' => ('g', "Latin letter script g"),
        '\u{370}'..='\u{3FF}' => return letter(GREEK, "Greek letter"),
        '\u{400}'..='\u{52F}' => return letter(CYRILLIC, "Cyrillic letter"),
        '\u{530}'..='\u{58F}' => return letter(ARMENIAN, "Armenian letter"),
        '\u{2010}' => ('-', "hyphen"),
        '\u{2011}' => ('-', "no-break hyphen"),
        '\u{2024}' => ('.', "one dot leader"),
        '\u{2044}' => ('/', "fraction slash"),
        '\u{212A}' => ('K', "Kelvin sign"),
        '\u{2212}' => ('-', "minus sign"),
        '\u{2215}' => ('/', "division slash"),
        '\u{2223}' => ('|', "divides sign"),
        '\u{2236}' => (':', "ratio sign"),
        '\u{A789}' => (':', "modifier letter colon"),
        '\u{FF01}'..='\u{FF5E}' => (c.nfkc().next()?, "fullwidth character"),
        '\u{1D400}'..='\u{1D7FF}' => {
            let plain = c.nfkc().next().filter(char::is_ascii)?;
            (plain, "mathematical character")
        }
        _ => return None,
    })
}

fn space(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{A0}' => "no-break space",
        '\u{1680}' => "Ogham space",
        '\u{2000}' | '\u{2002}' => "en space",
        '\u{2001}' | '\u{2003}' => "em space",
        '\u{2004}'..='\u{2006}' => "part of an em space",
        '\u{2007}' => "figure space",
        '\u{2008}' => "punctuation space",
        '\u{2009}' => "thin space",
        '\u{200A}' => "hair space",
        '\u{202F}' => "narrow no-break space",
        '\u{205F}' => "mathematical space",
        '\u{2800}' => "empty Braille pattern",
        '\u{3000}' => "ideographic space",
        _ => return None,
    })
}

/// A line break that breaks no line here.
fn line_break(c: char) -> bool {
    matches!(c, '\r' | '\u{2028}' | '\u{2029}')
}

fn hidden(c: char, kind: Kind) -> &'static str {
    match c {
        '\0' => "null character",
        '\r' => "carriage return",
        '\u{1B}' => "escape character",
        '\u{AD}' => "soft hyphen",
        '\u{61C}' => "Arabic letter mark",
        '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}' => "Hangul filler",
        '\u{200B}' => "zero-width space",
        '\u{200C}' => "zero-width non-joiner",
        '\u{200D}' => "zero-width joiner",
        '\u{200E}' => "left-to-right mark",
        '\u{200F}' => "right-to-left mark",
        '\u{2028}' => "line separator",
        '\u{2029}' => "paragraph separator",
        '\u{202A}' => "left-to-right embedding",
        '\u{202B}' => "right-to-left embedding",
        '\u{202C}' => "end of a direction",
        '\u{202D}' => "left-to-right override",
        '\u{202E}' => "right-to-left override",
        '\u{2060}' => "word joiner",
        '\u{2066}' => "left-to-right isolate",
        '\u{2067}' => "right-to-left isolate",
        '\u{2068}' => "first strong isolate",
        '\u{2069}' => "end of a direction isolate",
        '\u{FEFF}' => "byte order mark",
        _ => match kind {
            Kind::Tag => "Unicode tag",
            Kind::ZeroWidth => "zero-width character",
            Kind::Direction => "text direction control",
            Kind::VariationSelector => "stray variation selector",
            Kind::Control => "control character",
            Kind::Other => "invisible character",
        },
    }
}

impl fmt::Display for Mark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "U+{:04X} ", self.char as u32)?;
        match self.why {
            Why::Hidden(kind @ Kind::Direction) => {
                let name = hidden(self.char, kind);
                write!(f, "{name}: it can show text in another order than it has")
            }
            Why::Hidden(kind) => write!(f, "{}: it cannot be seen", hidden(self.char, kind)),
            Why::Space(name) => write!(f, "{name}: it is not an ordinary space"),
            Why::Like(like, name) => {
                write!(f, "{name}: it looks like {like} (U+{:04X})", like as u32)
            }
        }
    }
}

/// Chinese, Japanese and Korean, whose writing has wide spaces, signs and letters of its own.
fn wide(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{2E80}'..='\u{2FFF}'
            | '\u{3001}'..='\u{A4CF}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{AC00}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FE30}'..='\u{FE4F}'
            | '\u{FF61}'..='\u{FFDC}'
            | '\u{20000}'..='\u{3FFFF}'
    )
}

/// The characters that mislead in `part` of a text, in their order. Those that only look like
/// others are left out without `alike`.
pub(super) fn find(text: &str, part: Range<usize>, alike: bool) -> Vec<Mark> {
    let suspect = |c: char| {
        !(' '..='~').contains(&c)
            && (hidden::invisible(c) || line_break(c) || space(c).is_some() || like(c).is_some())
    };
    if !text[part.clone()].contains(suspect) {
        return vec![];
    }
    let near = text.floor_char_boundary(part.start.saturating_sub(NEAR))
        ..text.ceil_char_boundary((part.end + NEAR).min(text.len()));
    // A row can end with its line break, behind which another line begins.
    let end = part.end - usize::from(text[part.clone()].ends_with('\n'));
    let line = around(text, part.start..end, MARGIN);
    let (whole, from, text) = (text, line.start, &text[line]);
    let near = whole[near].contains(wide);
    let wide = text.contains(wide) || !text.contains(|c: char| c.is_ascii_alphanumeric());
    // Letters that no Latin one looks like: words beside them are written in that script.
    let cyrillic = |c: char| matches!(c, '\u{400}'..='\u{52F}') && like(c).is_none();
    let cyrillic = text.contains(cyrillic);
    let hidden = hidden::places(text).into_iter();
    let mut found: Vec<_> = hidden.map(|(at, kind)| (at, Why::Hidden(kind))).collect();
    let (mut end, mut latin) = (0, false);
    for (at, c) in text.char_indices() {
        if at >= end {
            let word = &text[at..];
            let ends = word.find(|c: char| !c.is_alphanumeric() && c != '_');
            let word = &word[..ends.unwrap_or(word.len())];
            latin = word.contains(|c: char| c.is_ascii_alphabetic());
            end = at + word.len().max(c.len_utf8());
        }
        let why = if line_break(c) {
            let ends_line = c == '\r' && whole[from + at + 1..].starts_with('\n');
            (!ends_line).then_some(Why::Hidden(Kind::Control))
        } else if let Some(name) = space(c) {
            (c != '\u{3000}' || !wide).then_some(Why::Space(name))
        } else if alike && let Some((like, name)) = like(c) {
            let misleads = match c {
                '\u{FF01}'..='\u{FF5E}' => !wide && !near,
                // The character sets of the three languages have these signs, too.
                '\u{2010}' | '\u{2212}' | '\u{2215}' | '\u{2223}' | '\u{2236}' => !wide,
                '\u{400}'..='\u{52F}' => latin || !cyrillic,
                '\u{370}'..='\u{58F}' if c.is_alphabetic() => latin,
                _ => true,
            };
            misleads.then_some(Why::Like(like, name))
        } else {
            None
        };
        found.extend(why.map(|why| (at, why)));
    }
    found.sort_by_key(|(at, _)| *at);
    let marks = found.into_iter().filter_map(|(at, why)| {
        let char = text[at..].chars().next()?;
        let at = from + at;
        part.contains(&at).then_some(Mark { at, char, why })
    });
    marks.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is said of `text`, whose lines are read one by one, each with its line break.
    fn said(text: &str, alike: bool) -> Vec<String> {
        let mut at = 0;
        let rows = text.split_inclusive('\n').flat_map(|line| {
            at += line.len();
            find(text, at - line.len()..at, alike)
        });
        rows.map(|mark| {
            assert!(text[mark.at..].starts_with(mark.char));
            mark.to_string()
        })
        .collect()
    }

    #[test]
    fn ordinary_writing_has_no_marks() {
        for [letters, latin] in [CYRILLIC, GREEK, ARMENIAN] {
            assert_eq!(letters.chars().count(), latin.len());
        }
        for text in [
            "let 값 = \"한글, 띄어쓰기\"; // 주석입니다.",
            // The same syllables, taken apart as macOS does in file names.
            "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}.txt",
            "調用（foo）　次の行：「カタカナ」、ＡＢＣ！",
            "ＡＢＣ　１２３",
            "# 予定\n10：00～12：00\nTEL：03‐1234−5678、比分 3∶2",
            "ok: 'OK！',\ncancel: '취소',",
            "👨\u{200D}👩\u{200D}👧 👩🏽\u{200D}💻 🏳\u{FE0F}\u{200D}🌈 1\u{FE0F}\u{20E3} ❤\u{FE0F} 🇰🇷",
            "// Сообщение о росте, а также HTTP-запрос",
            "Δx = α + β·ν, μs, π, λ",
            "می\u{200C}خواهم \u{200F}שלום",
            "naïve café – “quoted” … ½ × 3² → ½",
            "a\tb\r\nc\r\n",
        ] {
            assert_eq!(said(text, true), [""; 0], "{text:?}");
        }
    }

    #[test]
    fn what_misleads_is_found_and_named() {
        for (text, name) in [
            ("a\u{200B}b", "U+200B zero-width space: it cannot be seen"),
            (
                "a\u{202E}b",
                "U+202E right-to-left override: it can show text in another order than it has",
            ),
            ("x\u{E0069}", "U+E0069 Unicode tag: it cannot be seen"),
            ("a\rb", "U+000D carriage return: it cannot be seen"),
            ("한\u{3164}글", "U+3164 Hangul filler: it cannot be seen"),
            (
                "a\u{A0}= 1",
                "U+00A0 no-break space: it is not an ordinary space",
            ),
            (
                "if a\u{3000}{",
                "U+3000 ideographic space: it is not an ordinary space",
            ),
            (
                "p\u{430}ypal",
                "U+0430 Cyrillic letter: it looks like a (U+0061)",
            ),
            // A whole word of such letters, with none beside it that only Cyrillic has.
            (
                "\u{441} = 1",
                "U+0441 Cyrillic letter: it looks like c (U+0063)",
            ),
            // The Russian is in the line below.
            (
                "\u{441} = 1\n// имя",
                "U+0441 Cyrillic letter: it looks like c (U+0063)",
            ),
            // In code a wide space is one, whatever the lines beside it are written in.
            (
                "a =\u{3000}1;\n// 주석",
                "U+3000 ideographic space: it is not an ordinary space",
            ),
            (
                "a \u{2212} 1;\n// 주석",
                "U+2212 minus sign: it looks like - (U+002D)",
            ),
            ("f\u{3BF}o", "U+03BF Greek letter: it looks like o (U+006F)"),
            (
                "a \u{2212} b",
                "U+2212 minus sign: it looks like - (U+002D)",
            ),
            (
                "a\u{37E}",
                "U+037E Greek question mark: it looks like ; (U+003B)",
            ),
            (
                "foo()\u{FF1B}",
                "U+FF1B fullwidth character: it looks like ; (U+003B)",
            ),
            (
                "\u{1D41A}b",
                "U+1D41A mathematical character: it looks like a (U+0061)",
            ),
        ] {
            assert_eq!(said(text, true), [name], "{text:?}");
            let hidden = !name.contains("looks like");
            assert_eq!(said(text, false).len(), usize::from(hidden), "{text:?}");
        }
    }

    #[test]
    fn a_part_is_read_with_the_line_around_it() {
        let text = format!("한글 \u{2212}{}\nfoo\u{FF08}\u{200B}", " ".repeat(NEAR));
        let marks = |part: Range<usize>| find(&text, part, true).len();
        // The Hangul is in the line of the first one, and far from the second.
        assert_eq!(marks(7..10), 0);
        let foo = 11 + NEAR;
        assert_eq!(marks(foo..foo + 6), 1);
        assert_eq!(marks(foo + 6..foo + 9), 1);
        assert_eq!(marks(foo..foo + 9), 2);
    }
}
