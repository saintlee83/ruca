//! Copy the selected pane's rendered text, without replaying the PTY journal
//! or attaching any instructions for a new agent.
use super::{Screen, Terminal, egui, pictures};
use std::collections::VecDeque;

const HISTORY_ROWS: usize = 800;
const LIMIT: usize = 36_000;
const RAW_LIMIT: usize = LIMIT * 4;

impl Terminal {
    pub(crate) fn fork_provider(
        &self,
        installed: &[ruca_terminal::agents::Agent],
    ) -> Option<ruca_sessions::chat::Provider> {
        if self.ended {
            return None;
        }
        if let Some(source) = self.chat_source() {
            return Some(source.provider());
        }
        // Only an actual launch in this window carries the complete argv.
        // Never infer a fork from a PTY title or text on its screen.
        let program = ruca_terminal::agents::program(self.argv.as_deref()?)?;
        let agent = installed
            .iter()
            .find(|agent| agent.executable.as_os_str() == program)?;
        crate::chat::provider_of(agent.id)
    }

    pub(crate) fn captured_context(&self) -> Option<String> {
        let text = self.session.with_screen(transcript);
        text.map(pictures::without_places)
    }

    pub(crate) fn copy_context(&mut self, ctx: &egui::Context) {
        if let Some(text) = self.captured_context() {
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

pub(super) fn transcript(screen: &Screen) -> Option<String> {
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

    fn retained(text: &str, cols: u16) -> Parser {
        let mut p = parser(cols);
        p.process(text.as_bytes());
        p.process(b"\r\none\r\ntwo\r\nthree\r\nfour");
        assert!(p.screen().scrollback_len() >= 2);
        p
    }

    fn resize(p: &mut Parser, cols: u16) {
        p.set_size(NonZeroU16::new(4).unwrap(), NonZeroU16::new(cols).unwrap());
    }

    #[test]
    fn copy_context_retains_the_original_width_of_each_history_wrap() {
        let command = format!("{}{}tail", "a".repeat(80), "b".repeat(80));
        let mut p = retained(&command, 80);
        let expected = format!("{command}\none\ntwo\nthree\nfour");
        assert_eq!(transcript(p.screen()).as_deref(), Some(expected.as_str()));
        resize(&mut p, 120);
        assert_eq!(transcript(p.screen()).as_deref(), Some(expected.as_str()));
        // New output wraps at the new width; both widths coexist in history.
        let wider = format!("{}end", "c".repeat(120));
        p.process(format!("\r\n{wider}\r\n1\r\n2\r\n3\r\n4").as_bytes());
        resize(&mut p, 144);
        assert_eq!(
            transcript(p.screen()).unwrap(),
            format!("{expected}\n{wider}\n1\n2\n3\n4")
        );
    }

    #[test]
    fn copy_context_scrolling_resized_history_cannot_rewrite_its_wrap_boundaries() {
        let mut p = retained("abcdefghij", 6);
        resize(&mut p, 12);
        // Visiting a retained row grows its backing cells to the viewport width.
        p.screen_mut().set_scrollback(usize::MAX);
        let before = (p.screen().scrollback(), p.screen().contents());
        assert_eq!(
            transcript(p.screen()).unwrap(),
            "abcdefghij\none\ntwo\nthree\nfour"
        );
        assert_eq!((p.screen().scrollback(), p.screen().contents()), before);
        resize(&mut p, 4);
        assert_eq!(
            transcript(p.screen()).unwrap(),
            "abcdefghij\none\ntwo\nthree\nfour"
        );
        resize(&mut p, 16);
        assert!(transcript(p.screen()).unwrap().starts_with("abcdefghij\n"));
    }

    #[test]
    fn copy_context_preserves_visible_rows_and_respects_writes_past_an_old_wrap() {
        let mut p = parser(5);
        p.process(b"abcdef");
        resize(&mut p, 10);
        let visible = p.screen().contents_formatted();
        assert_eq!(transcript(p.screen()).as_deref(), Some("abcdef"));
        assert_eq!(p.screen().contents_formatted(), visible);
        p.process(b"\x1b[1;8HZ");
        assert_eq!(transcript(p.screen()).as_deref(), Some("abcde  Z\nf"));
    }

    #[test]
    fn copy_context_distinguishes_wide_padding_from_spaces_after_history_resize() {
        for (raw, first) in [
            ("abcd한", "abcd한"),
            ("abc\x1b[1C한", "abc 한"),
            ("abc  한", "abc  한"),
            ("abcd\r\n한", "abcd\n한"),
        ] {
            let mut p = retained(raw, 5);
            resize(&mut p, 11);
            p.screen_mut().set_scrollback(usize::MAX);
            assert_eq!(
                transcript(p.screen()).unwrap(),
                format!("{first}\none\ntwo\nthree\nfour")
            );
        }
    }

    #[test]
    fn copy_context_preserves_emoji_presentation_wraps_and_real_line_breaks() {
        for (raw, expected) in [
            ("abcd❤\u{fe0f}x", "abcd❤\u{fe0f}x"),
            ("abcd❤\u{fe0f}", "abcd❤\u{fe0f}"),
            ("abc\x1b[1C❤\u{fe0f}x", "abc ❤\u{fe0f}x"),
            ("abcd\r\n❤\u{fe0f}x", "abcd\n❤\u{fe0f}x"),
        ] {
            assert_eq!(copied(raw, 5), expected);
            let mut p = retained(raw, 5);
            resize(&mut p, 12);
            p.screen_mut().set_scrollback(usize::MAX);
            assert_eq!(
                transcript(p.screen()).unwrap(),
                format!("{expected}\none\ntwo\nthree\nfour")
            );
        }
    }

    #[test]
    fn copy_context_emoji_presentation_wraps_across_a_bottom_row_scroll() {
        for height in [1, 4] {
            let mut p = Parser::new(
                NonZeroU16::new(height).unwrap(),
                NonZeroU16::new(5).unwrap(),
                20,
            );
            p.process(b"\r\n\r\n\r\nabcd");
            // The selector may arrive after a separate PTY read.
            p.process("❤".as_bytes());
            p.process("\u{fe0f}x".as_bytes());
            assert_eq!(transcript(p.screen()).as_deref(), Some("abcd❤\u{fe0f}x"));
            assert_eq!(
                p.screen().cell(height - 1, 0).unwrap().contents(),
                "❤\u{fe0f}"
            );
            assert!(
                p.screen()
                    .cell(height - 1, 1)
                    .unwrap()
                    .is_wide_continuation()
            );
        }
    }

    #[test]
    fn copy_context_respects_a_one_column_pane_during_emoji_presentation() {
        assert_eq!(copied("❤\u{fe0f}", 1), "❤\u{fe0f}");
    }

    #[test]
    fn copy_context_keeps_wide_text_through_one_column_resize() {
        for glyph in ["한", "😀", "❤\u{fe0f}"] {
            let mut p = parser(6);
            p.process(glyph.as_bytes());
            assert!(p.screen().cell(0, 0).unwrap().is_wide());
            resize(&mut p, 1);
            assert_eq!(transcript(p.screen()).as_deref(), Some(glyph));
            assert!(!p.screen().cell(0, 0).unwrap().is_wide());
            p.process(b"\r\n");
            p.process(glyph.as_bytes());
            p.process(b"x");
            assert_eq!(
                transcript(p.screen()).unwrap(),
                format!("{glyph}\n{glyph}x")
            );
            resize(&mut p, 6);
            p.process(b"\r\n");
            p.process(glyph.as_bytes());
            assert!(p.screen().cell(3, 0).unwrap().is_wide());
            assert!(p.screen().cell(3, 1).unwrap().is_wide_continuation());
        }
    }

    #[test]
    fn copy_context_keeps_utf8_in_flight_during_a_one_column_resize() {
        for glyph in ["한", "😀", "❤\u{fe0f}"] {
            let mut p = parser(6);
            let (first, rest) = glyph.as_bytes().split_at(1);
            p.process(first);
            resize(&mut p, 1);
            p.process(rest);
            assert_eq!(transcript(p.screen()).as_deref(), Some(glyph));
            let mut p = Parser::new(NonZeroU16::MIN, NonZeroU16::new(5).unwrap(), 12);
            let text = format!("abcd{glyph}x");
            p.process(text.as_bytes());
            assert_eq!(transcript(p.screen()).as_deref(), Some(text.as_str()));
            assert!(p.screen().cell(0, 1).unwrap().is_wide_continuation());
        }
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
