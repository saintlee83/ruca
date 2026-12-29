//! What a terminal shows, as plain text for a caller outside its window. It is read from the
//! session's record: no window has to run, and none does any work for it.
use super::*;
use ruca_terminal::Parser;
use std::num::NonZeroU16;

/// How often a waiting caller looks.
const LOOK: Duration = Duration::from_millis(200);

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

/// All rows that `parser` keeps, with wrapped ones joined and nothing in them that a terminal
/// takes for a command.
fn text(parser: &Parser) -> String {
    let screen = parser.screen();
    let end = (usize::MAX, screen.size().1.get());
    screen
        .contents_between_lines((0, 0), end)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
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
        if !parser.screen().alternate_screen() {
            let (first, bytes, _) = self.transcript_with_cursor()?;
            parser = screen(&snapshot, limit)?;
            parser.process(&bytes);
            let kept = parser.screen();
            more = first > 0 || kept.scrolled_rows() > kept.scrollback_len();
        }
        let text = text(&parser);
        let mut lines: Vec<_> = text.trim_end().lines().map(str::trim_end).collect();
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
                if !bytes.is_empty() {
                    let ends = bytes.iter().map(|&b| if b == b'\r' { b'\n' } else { b });
                    line.extend(ends);
                    if began.is_some()
                        && let Some(found) = line_with(&plain_transcript(&line), wanted)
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
