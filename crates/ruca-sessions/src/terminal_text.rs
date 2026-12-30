//! What a terminal shows, as plain text for a caller outside its window. It is read from the
//! session's record: no window has to run, and none does any work for it.
use super::*;
use ruca_terminal::Parser;
use std::num::NonZeroU16;

/// How often a waiting caller looks.
const LOOK: Duration = Duration::from_millis(200);
/// How far back a waiting caller looks for the start of the line that is being printed.
const BEGUN: u64 = 4096;

/// How [`Session::wait_for`] ended.
#[derive(Debug)]
pub enum Waited {
    /// The program ended, before the text came if one was waited for.
    Ended(Info),
    /// The line that has the text.
    Found(String),
    TimeUp,
}

/// A screen of the snapshot's size that keeps `history` rows above it.
fn screen(snapshot: &Snapshot, history: usize) -> io::Result<Parser> {
    let side = |cells| NonZeroU16::new(cells).ok_or_else(|| invalid("invalid terminal size"));
    Ok(Parser::new(
        side(snapshot.rows)?,
        side(snapshot.cols)?,
        history,
    ))
}

/// Without what a terminal takes for a command, and what turns the order of the letters around.
fn clean(text: &str) -> String {
    let turns = |c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars()
        .filter(|c| (!c.is_control() || matches!(c, '\n' | '\t')) && !turns(*c))
        .collect()
}

/// `raw` with a line break wherever the program went to another line without one, as those that
/// draw a whole screen do. What they put in two places is no text in one line.
fn lines_apart(raw: &[u8]) -> Vec<u8> {
    let mut apart = Vec::with_capacity(raw.len());
    let mut at = 0;
    while let Some(&byte) = raw.get(at) {
        let sequence = raw[at..].strip_prefix(b"\x1b[");
        let end = sequence.and_then(|s| s.iter().position(|b| matches!(b, 0x40..=0x7e)));
        let moves = end.filter(|end| b"ABEFHJdf".contains(&raw[at + 2 + end]));
        apart.push(if moves.is_some() || byte == b'\r' {
            b'\n'
        } else {
            byte
        });
        at += moves.map_or(1, |end| end + 3);
    }
    apart
}

/// All rows that `parser` keeps, with wrapped ones joined.
fn text(parser: &Parser) -> String {
    let screen = parser.screen();
    let end = (usize::MAX, screen.size().1.get());
    clean(&screen.contents_between_lines((0, 0), end))
}

fn line_with(text: &str, wanted: &str) -> Option<String> {
    let mut lines = text.lines();
    let line = lines.find(|line| line.contains(wanted))?;
    Some(line.trim().to_owned())
}

/// Return the next lines and the offset in the original journal, counting a CRLF once.
/// Replaying the retained prefix keeps UTF-8 and terminal control strings intact even if
/// the application wrote half a character or escape sequence before the previous read.
fn page(raw: &[u8], offset: usize, limit: usize) -> (Vec<String>, usize) {
    let mut at = offset;
    if at > 0 && raw.get(at) == Some(&b'\n') && raw[at - 1] == b'\r' {
        at += 1;
    }
    let mut normalized = Vec::with_capacity(at + 4096);
    let mut start = 0;
    let mut left = limit;
    let mut cursor = 0;
    while cursor < raw.len() {
        let byte = raw[cursor];
        if cursor == at {
            start = normalized.len();
        }
        if byte == b'\r' && raw.get(cursor + 1) == Some(&b'\n') {
            cursor += 1;
        }
        let line = matches!(byte, b'\r' | b'\n');
        normalized.push(if line { b'\n' } else { byte });
        cursor += 1;
        if cursor > at && line {
            left -= 1;
            if left == 0 {
                break;
            }
        }
    }
    if at >= raw.len() {
        return (vec![], raw.len());
    }
    // Only switch the parser's output sink at the cursor. An incomplete
    // character from the retained prefix belongs to the page that finishes it.
    let (before, next) = normalized.split_at(start);
    let shown = ruca_terminal::printed_after(before, next);
    (clean(&shown).lines().map(str::to_owned).collect(), cursor)
}

impl Session {
    /// Up to `limit` of the last lines, and whether there were more. A full-screen program has
    /// only its screen.
    pub fn last_lines(&self, limit: usize) -> io::Result<(Vec<String>, bool)> {
        let (lines, clipped, _, _) = self.read_lines(None, limit)?;
        Ok((lines, clipped))
    }

    /// Read a screen tail or the next page of output. The cursor is an absolute
    /// byte position in this terminal. The flags report a gap and a further page.
    pub fn read_lines(
        &self,
        after: Option<u64>,
        limit: usize,
    ) -> io::Result<(Vec<String>, bool, u64, bool)> {
        if !(1..=5000).contains(&limit) {
            return Err(invalid("Choose between 1 and 5000 lines."));
        }
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let snapshot = self.screen()?;
        let cleared = self.cleared_at()?;
        let end: u64 = tx
            .query_row("SELECT coalesce(max(end),0) FROM output", [], |r| r.get(0))
            .map_err(db_err)?;
        let end = end.max(cleared).max(snapshot.position);
        if let Some(after) = after {
            if after > end {
                return Err(invalid("The cursor is beyond this terminal's output."));
            }
            if after == end {
                return Ok((vec![], false, end, false));
            }
            let (first, bytes) = self.output_between(cleared, end)?;
            tx.commit().map_err(db_err)?;
            let skip = if first > cleared {
                ruca_terminal::picture_rest(&bytes)
            } else {
                0
            };
            let first = first + skip as u64;
            let bytes = &bytes[skip..];
            let offset = after.saturating_sub(first).min(bytes.len() as u64) as usize;
            let (lines, through) = page(bytes, offset, limit);
            let next = if through == bytes.len() {
                end
            } else {
                first + through as u64
            };
            return Ok((
                lines,
                first > after || (bytes.is_empty() && after < end),
                next,
                next < end,
            ));
        }
        let mut parser = screen(&snapshot, 0)?;
        parser.process_snapshot(&snapshot.bytes);
        let mut more = false;
        if parser.screen().alternate_screen() && snapshot.position < end {
            let (first, later) = self.output_between(snapshot.position, end)?;
            if first == snapshot.position {
                parser.process(&later);
            } else {
                // The snapshot itself fell behind the retained journal.
                parser = screen(&snapshot, 0)?;
            }
        }
        let mut shown = text(&parser);
        if !parser.screen().alternate_screen() {
            let (first, bytes) = self.output_between(cleared, end)?;
            let bytes = if first > cleared {
                &bytes[ruca_terminal::picture_rest(&bytes)..]
            } else {
                &bytes[..]
            };
            let mut history = limit.max(1);
            loop {
                parser = screen(&snapshot, history)?;
                parser.process(bytes);
                shown = text(&parser);
                let kept = parser.screen();
                more = first > cleared || kept.scrolled_rows() > kept.scrollback_len();
                // A long line takes several rows.
                if shown.trim_end().lines().count() > limit || history >= kept.scrolled_rows() {
                    break;
                }
                history *= 8;
            }
        }
        let mut lines: Vec<_> = shown.trim_end().lines().map(str::trim_end).collect();
        let over = lines.len().saturating_sub(limit);
        lines.drain(..over);
        let lines = lines.into_iter().map(str::to_owned).collect();
        Ok((lines, more || over > 0, end, false))
    }

    /// Waits until the program has ended or, with `wanted`, until one line has that text: on the
    /// screen now, or in what is printed from now on, however fast it scrolls away.
    pub fn wait_for(&self, wanted: Option<&str>, limit: Duration) -> io::Result<Waited> {
        let until = Instant::now() + limit;
        let mut revision = u64::MAX;
        let mut position = 0;
        // Where the output ended when this began.
        let mut began = None;
        // The output since the last line break.
        let mut line = Vec::new();
        loop {
            // Before its output, which is then all there if it has ended.
            let info = self.info()?;
            if let Some(wanted) = wanted {
                let snapshot = self.screen_since(revision)?;
                if began.is_none()
                    && let Some(snapshot) = &snapshot
                {
                    position = snapshot.position;
                    let begun = position.saturating_sub(BEGUN);
                    line = self.output_between(begun, position)?.1;
                }
                let (first, bytes) = self.output_between(position, i64::MAX as u64)?;
                position = first + bytes.len() as u64;
                if let Some(snapshot) = snapshot {
                    revision = snapshot.revision;
                    let mut parser = screen(&snapshot, 0)?;
                    parser.process_snapshot(&snapshot.bytes);
                    if began.is_none() {
                        // The saved screen is a little behind the output. What has scrolled off
                        // the real one was there before.
                        parser.process(&bytes);
                    }
                    if snapshot.position >= began.unwrap_or_default()
                        && let Some(found) = line_with(&text(&parser), wanted)
                    {
                        return Ok(Waited::Found(found));
                    }
                }
                if !bytes.is_empty() || began.is_none() {
                    line.extend(bytes);
                    line = lines_apart(&line);
                    if began.is_some()
                        && let Some(found) = line_with(&clean(&plain_transcript(&line)), wanted)
                    {
                        return Ok(Waited::Found(found));
                    }
                    let end = line
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map_or(0, |at| at + 1);
                    line.drain(..end.max(line.len().saturating_sub(JOURNAL_LIMIT)));
                }
                began.get_or_insert(position);
            }
            if !matches!(info.state, State::Starting | State::Running) {
                return Ok(Waited::Ended(info));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(Waited::TimeUp);
            }
            thread::sleep(LOOK.min(left));
        }
    }
}

#[cfg(test)]
mod page_tests {
    use super::*;
    #[test]
    fn each_newline_including_cr_and_a_split_crlf_counts_once() {
        let raw = b"one\rtwo\r\nthree\nlast";
        assert_eq!(page(raw, 0, 1), (vec!["one".into()], 4));
        assert_eq!(page(raw, 4, 1), (vec!["two".into()], 9));
        assert_eq!(page(raw, 8, 1), (vec!["three".into()], 15));
        assert_eq!(page(raw, 9, 2), (vec!["three".into(), "last".into()], 19));
    }

    #[test]
    fn a_cursor_at_any_byte_emits_each_character_exactly_once() {
        for (raw, expected) in [
            ("A한글é🙂끝", "A한글é🙂끝"),
            ("éA한", "éA한"),
            ("ñ1🧡", "ñ1🧡"),
            ("A\x1b[31m한글\x1b[0mB", "A한글B"),
            ("A\x1b]0;이름Ü\u{9c}한🙂B", "A한🙂B"),
            ("A\x1b]8;;https://example.org\x1b\\한\x1b]8;;\x07B", "A한B"),
        ] {
            let bytes = raw.as_bytes();
            let mut assembled = String::new();
            let mut last = 0;
            for end in 1..=bytes.len() {
                let (part, through) = page(&bytes[..end], last, 1);
                assert_eq!(through, end);
                assembled.push_str(&part.concat());
                assert!(expected.starts_with(&assembled), "{assembled:?} at {end}");
                let (rest, after) = page(bytes, through, 1);
                assert_eq!(after, bytes.len());
                assert_eq!(
                    format!("{assembled}{}", rest.concat()),
                    expected,
                    "at {end}"
                );
                last = through;
            }
            assert_eq!(assembled, expected);
        }
    }

    #[test]
    fn a_read_can_continue_in_the_middle_of_a_character_or_colour_sequence() {
        let raw = "A한글".as_bytes();
        assert_eq!(page(&raw[..2], 0, 1).0, ["A"]);
        assert_eq!(page(raw, 2, 1).0, ["한글"]);
        assert_eq!(page(b"before\x1b[31mred\x1b[0m", 9, 1).0, ["red"]);
    }
}
