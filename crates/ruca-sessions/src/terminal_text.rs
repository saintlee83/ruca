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

impl Session {
    /// Up to `limit` of the last lines, and whether there were more. A full-screen program has
    /// only its screen.
    pub fn last_lines(&self, limit: usize) -> io::Result<(Vec<String>, bool)> {
        let snapshot = self.screen()?;
        let mut parser = screen(&snapshot, 0)?;
        parser.process_snapshot(&snapshot.bytes);
        let mut more = false;
        let mut shown = text(&parser);
        if !parser.screen().alternate_screen() {
            let (first, bytes, _) = self.transcript_with_cursor()?;
            let mut history = limit.max(1);
            loop {
                parser = screen(&snapshot, history)?;
                parser.process(&bytes);
                shown = text(&parser);
                let kept = parser.screen();
                more = first > 0 || kept.scrolled_rows() > kept.scrollback_len();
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
        Ok((lines, more || over > 0))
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
