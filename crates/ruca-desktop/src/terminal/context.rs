//! Copy the selected pane's rendered text, without replaying the PTY journal
//! or attaching any instructions for a new agent.
use super::{Screen, Terminal, egui};
use std::collections::VecDeque;

const HISTORY_ROWS: usize = 800;
const LIMIT: usize = 36_000;
const RAW_LIMIT: usize = LIMIT * 4;

impl Terminal {
    pub(crate) fn copy_context(&mut self, ctx: &egui::Context) {
        if let Some(text) = self.session.with_screen(transcript) {
            ctx.copy_text(text);
            crate::toast::info(ctx, "Context copied");
        } else {
            crate::toast::info(ctx, "No terminal context to copy");
        }
        self.grab_focus();
    }
}

/// Keep the raw text bounded even for a single very long soft-wrapped line.
/// The exact UTF-16 limit is applied before cleanup.
fn append(out: &mut VecDeque<char>, chars: impl Iterator<Item = char>) {
    for ch in chars {
        if out.len() == RAW_LIMIT {
            out.pop_front();
        }
        out.push_back(ch);
    }
}

fn buffer(out: &mut VecDeque<char>, rows: impl Iterator<Item = (String, Option<u16>)>) {
    // Delay spaces until the continuation has text. Hard breaks discard
    // trailing padding. Empty rows below the last text never enter the tail.
    let mut spaces = VecDeque::new();
    let mut breaks = 0;
    for (row, wrap) in rows {
        let text = row.trim_end();
        if !text.is_empty() {
            append(out, std::iter::repeat_n('\n', breaks));
            append(out, spaces.drain(..));
            append(out, text.chars());
            breaks = 0;
        }
        if let Some(padding) = wrap {
            append(&mut spaces, row[text.len()..].chars());
            append(&mut spaces, std::iter::repeat_n(' ', usize::from(padding)));
        } else {
            spaces.clear();
            breaks += 1;
        }
    }
}

/// Orca counts JavaScript string units. Cut only between complete scalars.
fn tail(text: &str, mut units: usize) -> &str {
    for (at, ch) in text.char_indices().rev() {
        if ch.len_utf16() > units {
            return &text[at + ch.len_utf8()..];
        }
        units -= ch.len_utf16();
    }
    text
}

fn transcript(screen: &Screen) -> Option<String> {
    let mut raw = VecDeque::new();
    buffer(&mut raw, screen.retained_rows(false, HISTORY_ROWS));
    if screen.alternate_screen() {
        append(&mut raw, std::iter::once('\n'));
        buffer(&mut raw, screen.retained_rows(true, 0));
    }
    let raw: String = raw.into_iter().collect();
    // Cells already exclude ANSI styling, cursor movement and OSC payloads.
    let mut clean = String::new();
    let mut newlines = 0;
    for ch in tail(&raw, RAW_LIMIT).chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines <= 3 {
                clean.push(ch);
            }
        } else if !ch.is_control() {
            clean.push(ch);
            newlines = 0;
        }
    }
    let text = clean.trim();
    if text.is_empty() {
        return None;
    }
    let units = text.encode_utf16().count();
    if units <= LIMIT {
        return Some(text.to_owned());
    }
    let mut result = format!(
        "\n\n[Earlier terminal output omitted: {} characters]\n\n",
        units - LIMIT
    );
    result.push_str(tail(text, LIMIT - result.len()));
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruca_terminal::Parser;
    use std::num::NonZeroU16;

    fn parser(cols: u16) -> Parser {
        Parser::new(
            NonZeroU16::new(4).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            1000,
        )
    }

    fn copied(text: &str, cols: u16) -> String {
        let mut p = parser(cols);
        p.process(text.as_bytes());
        transcript(p.screen()).unwrap()
    }

    #[test]
    fn copy_context_joins_soft_wraps_keeps_gaps_and_discards_terminal_commands() {
        for (text, cols, expected) in [
            ("abcde xyz", 6, "abcde xyz"),
            ("abcd가나", 5, "abcd가나"),
            ("abcd\r\n가나", 5, "abcd\n가나"),
            ("abc\x1b[1C가", 5, "abc 가"),
            ("한글\x1b[2C테스트", 32, "한글  테스트"),
            ("key\tvalue\t한국어", 32, "key     value   한국어"),
            (
                "\x1b]0;private title\x07 \x1b[31mred\x1b[m \r\n   indented   ",
                32,
                "red\n   indented",
            ),
            ("a\r\n\r\n\r\n\r\n\r\nb", 10, "a\n\n\nb"),
        ] {
            assert_eq!(copied(text, cols), expected, "{text:?}");
        }
    }

    #[test]
    fn copy_context_reads_normal_history_and_only_the_active_fullscreen_buffer() {
        let mut p = parser(12);
        p.process(b"normal\r\n\x1b[?1049h\x1b[Habcdefghij");
        assert_eq!(
            transcript(p.screen()).as_deref(),
            Some("normal\nabcdefghij")
        );
        assert!(p.screen().alternate_screen());
        p.set_size(NonZeroU16::new(4).unwrap(), NonZeroU16::new(6).unwrap());
        assert_eq!(transcript(p.screen()).as_deref(), Some("normal\nabcdef"));
        p.process(b"\x1b[?1049l");
        assert_eq!(transcript(p.screen()).as_deref(), Some("normal"));
    }

    #[test]
    fn copy_context_limits_history_independently_of_viewport_and_preserves_cursor() {
        let mut p = parser(12);
        for n in 0..900 {
            p.process(format!("row {n}\r\n").as_bytes());
        }
        p.screen_mut().set_scrollback(871);
        let before = (
            p.screen().contents(),
            p.screen().cursor_position(),
            p.screen().scrollback(),
        );
        let text = transcript(p.screen()).unwrap();
        assert_eq!(text.lines().count(), HISTORY_ROWS + 3);
        assert_eq!(text.lines().next(), Some("row 97"));
        assert_eq!(text.lines().last(), Some("row 899"));
        assert_eq!(
            (
                p.screen().contents(),
                p.screen().cursor_position(),
                p.screen().scrollback()
            ),
            before
        );
    }

    #[test]
    fn copy_context_uses_utf16_bounds_without_cutting_astral_characters() {
        assert_eq!(tail("a😀bc", 3), "bc");
        assert_eq!(tail("a😀bc", 4), "😀bc");
        let text = copied(&"😀".repeat(90_000), 320);
        assert!(text.starts_with("\n\n[Earlier terminal output omitted: 108000 characters]\n\n"));
        assert!(!text.contains('\u{fffd}'));
        assert!(text.ends_with("😀"));
        assert!((LIMIT - 1..=LIMIT).contains(&text.encode_utf16().count()));
    }
}
