use eframe::egui;
use ruca_sessions::{Info, Session, State, Store, Uuid};
use ruca_terminal::{Callbacks, Parser, Screen};
use std::{
    io,
    num::NonZeroU16,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The lines a pane keeps above its screen, upstream's default.
// shortcut: one size for every pane, make it a setting when someone needs another.
/// The rows a new pane keeps above its screen, as Orca's Scrollback rows setting gives them.
// shortcut: open panes keep the rows they started with; rebuild their parser when one is asked to change.
pub(super) static SCROLLBACK: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5_000);

pub(super) struct Attachment {
    pub session: Session,
    parser: Parser<Titles>,
    position: u64,
    revision: u64,
    requested_size: Option<(u16, u16)>,
    /// When the session last printed something that was not the echo of typing.
    pub output_at: Option<Instant>,
    input_at: Option<Instant>,
    /// Attachment, resize, input or output, including echoes that do not count as agent work.
    pub active_at: Instant,
}

/// The title the program last gave its window, as agents name their conversation, the
/// bells it rang since they were last counted, and the directory its shell last reported.
#[derive(Default)]
struct Titles(
    String,
    u32,
    Option<std::path::PathBuf>,
    Option<String>,
    /// The kitty keyboard flags the program pushed, the latest last, and whether it asked
    /// for them and waits for the answer.
    Vec<u16>,
    bool,
    /// OSC 9;4 progress: its state, 1 at work, 2 failing, 3 unknown, 4 paused, and percent.
    Option<(u8, u8)>,
);

impl Callbacks for Titles {
    fn set_window_title(&mut self, _: &mut Screen, title: &[u8]) {
        self.0 = String::from_utf8_lossy(title).trim().to_owned();
    }

    fn audible_bell(&mut self, _: &mut Screen) {
        self.1 = self.1.saturating_add(1);
    }

    /// OSC 7: the directory the shell is in, as `file://host/path`; OSC 9;4: progress, as
    /// `9;4;state;percent`, a state of 0 ending it.
    fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
        match params {
            [b"7", rest @ ..] => {
                if let Some(dir) = reported_dir(&rest.join(&b';')) {
                    self.2 = Some(dir);
                }
            }
            [b"9", b"4", state, rest @ ..] => {
                let number = |bytes: &[u8]| std::str::from_utf8(bytes).ok()?.parse::<u8>().ok();
                let percent = rest.first().and_then(|p| number(p)).unwrap_or(0).min(100);
                self.6 = match number(state) {
                    Some(state @ 1..=4) => Some((state, percent)),
                    _ => None,
                };
            }
            _ => {}
        }
    }

    /// The kitty keyboard protocol: `CSI > flags u` pushes, `CSI < n u` pops, `CSI = flags u`
    /// sets, and `CSI ? u` asks for the flags in use.
    fn unhandled_csi(
        &mut self,
        _: &mut Screen,
        i1: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if c != 'u' {
            return;
        }
        let first = params.first().and_then(|p| p.first()).copied();
        match i1 {
            Some(b'>') => self.4.push(first.unwrap_or(1)),
            Some(b'<') => {
                let n = usize::from(first.unwrap_or(1).max(1));
                let keep = self.4.len().saturating_sub(n);
                self.4.truncate(keep);
            }
            Some(b'=') => {
                let flags = first.unwrap_or(0);
                match self.4.last_mut() {
                    Some(top) => *top = flags,
                    None => self.4.push(flags),
                }
            }
            Some(b'?') => self.5 = true,
            _ => {}
        }
    }

    /// OSC 52: text a program copies, in base64.
    fn copy_to_clipboard(&mut self, _: &mut Screen, _: &[u8], data: &[u8]) {
        use base64::Engine;
        let decoded = base64::engine::general_purpose::STANDARD.decode(data);
        if let Ok(Ok(text)) = decoded.map(String::from_utf8) {
            self.3 = Some(text);
        }
    }
}

/// The directory an OSC 7 report names: a `file://` address, its host left out and its
/// escapes read.
fn reported_dir(url: &[u8]) -> Option<std::path::PathBuf> {
    let url = std::str::from_utf8(url).ok()?;
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[at], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    Some(std::path::PathBuf::from(String::from_utf8(out).ok()?))
}

impl Attachment {
    /// The title the program gave its window, empty when it gave none.
    pub fn window_title(&self) -> &str {
        &self.parser.callbacks().0
    }

    /// The progress the program last reported with OSC 9;4: state and percent.
    pub fn progress(&self) -> Option<(u8, u8)> {
        self.parser.callbacks().6
    }

    /// The kitty keyboard flags in use; none is the legacy encoding.
    pub fn kitty_flags(&self) -> u16 {
        self.parser.callbacks().4.last().copied().unwrap_or(0)
    }

    /// The answer a program's question for the kitty keyboard flags waits for, once.
    pub fn take_kitty_query(&mut self) -> Option<Vec<u8>> {
        let titles = self.parser.callbacks_mut();
        std::mem::take(&mut titles.5).then(|| {
            let flags = titles.4.last().copied().unwrap_or(0);
            format!("\x1b[?{flags}u").into_bytes()
        })
    }

    /// What a program last copied with OSC 52 and nobody has taken yet.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.parser.callbacks_mut().3.take()
    }

    /// The directory the shell last said it is in, by OSC 7.
    pub fn reported_dir(&self) -> Option<&std::path::Path> {
        self.parser.callbacks().2.as_deref()
    }

    /// Whether the program rang the bell since the last ask.
    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.parser.callbacks_mut().1) > 0
    }

    pub(super) fn new(session: Session) -> io::Result<Self> {
        let mut view = Self {
            session,
            parser: Parser::new_with_callbacks(
                NonZeroU16::new(24).unwrap(),
                NonZeroU16::new(80).unwrap(),
                SCROLLBACK.load(std::sync::atomic::Ordering::Relaxed),
                Titles::default(),
            ),
            position: 0,
            revision: u64::MAX,
            requested_size: None,
            output_at: None,
            input_at: None,
            active_at: Instant::now(),
        };
        view.update()?;
        Ok(view)
    }
    fn update(&mut self) -> io::Result<()> {
        let Some(s) = self.session.screen_since(self.revision)? else {
            return Ok(());
        };
        let size = (
            NonZeroU16::new(s.rows).ok_or_else(|| io::Error::other("invalid saved rows"))?,
            NonZeroU16::new(s.cols).ok_or_else(|| io::Error::other("invalid saved columns"))?,
        );
        let changed = self.parser.screen().size() != size;
        let scroll = self.parser.screen().scrollback();
        self.parser.screen_mut().set_scrollback(0);
        if changed {
            self.parser.set_size(size.0, size.1);
        }
        let (first, bytes) = self.session.output_between(self.position, s.position)?;
        self.parser.process(&bytes);
        // Recover exact cursor, colors and screen when reattaching or missing journal bytes.
        if self.revision == u64::MAX
            || changed
            || first != self.position
            || first + bytes.len() as u64 != s.position
        {
            self.parser.process(&s.bytes);
        }
        self.parser.screen_mut().set_scrollback(scroll);
        // What is printed right after a key press is mostly its echo, not a program at work,
        // and what was printed before this window attached is not news.
        if self.revision != u64::MAX && s.position != self.position {
            self.active_at = Instant::now();
            let typed = self
                .input_at
                .is_some_and(|at| self.active_at.duration_since(at) < Duration::from_secs(1));
            if !typed {
                self.output_at = Some(self.active_at);
            }
        }
        self.revision = s.revision;
        self.position = s.position;
        Ok(())
    }
    pub(super) fn status(&mut self) -> io::Result<Option<String>> {
        self.update()?;
        let info = self.session.info()?;
        Ok(match info.state {
            State::Running | State::Starting => None,
            _ => Some(info.error.unwrap_or_else(|| match info.exit_code {
                Some(c) => format!("exit {c}"),
                None => format!("{:?}", info.state),
            })),
        })
    }
    pub(super) fn resize(&mut self, rows: u16, cols: u16) -> io::Result<()> {
        if self.requested_size != Some((rows, cols)) {
            self.session.resize(rows, cols)?;
            self.requested_size = Some((rows, cols));
            self.active_at = Instant::now();
        }
        Ok(())
    }
    pub(super) fn with_screen<T>(&self, f: impl FnOnce(&Screen) -> T) -> T {
        f(self.parser.screen())
    }
    /// Every line kept, the oldest first: the scrollback, then the screen.
    pub(super) fn lines(&mut self) -> Vec<String> {
        all_lines(self.parser.screen_mut())
    }

    /// Scrolls so that `line` of [`Self::lines`] is in view, at the top when it can be.
    pub(super) fn show_line(&mut self, line: usize) {
        let s = self.parser.screen_mut();
        s.set_scrollback(usize::MAX);
        let oldest = s.scrollback();
        s.set_scrollback(oldest.saturating_sub(line));
    }

    pub(super) fn scroll(&mut self, lines: isize) {
        let s = self.parser.screen_mut();
        s.set_scrollback(s.scrollback().saturating_add_signed(lines));
    }
    /// Drops the output kept here and has the program draw its screen again.
    pub(super) fn clear(&mut self) -> io::Result<()> {
        // The scrollback and the screen are erased and the cursor goes home; a form feed
        // then asks a shell for its prompt and a full-screen program for its screen.
        self.parser.process(b"\x1b[3J\x1b[2J\x1b[H");
        self.send(b"\x0c")
    }
    pub(super) fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.active_at = Instant::now();
        self.input_at = Some(self.active_at);
        self.session.send(bytes)
    }
}

#[derive(Default)]
pub(super) struct History {
    path: Option<PathBuf>,
    last: Option<Instant>,
    entries: Vec<Info>,
    transcript: Option<(Uuid, String)>,
}
impl History {
    pub(super) fn refresh(&mut self) {
        self.last = None;
    }
    /// Lists the workspace's sessions; returns the one the user asked to attach.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        path: &Path,
    ) -> io::Result<Option<Uuid>> {
        if self.path.as_deref() != Some(path) {
            self.path = Some(path.into());
            self.last = None;
            self.transcript = None;
        }
        if self
            .last
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            let canonical = path.canonicalize()?;
            self.entries = sessions
                .list()?
                .into_iter()
                .filter(|i| i.cwd == canonical)
                .collect();
            self.last = Some(Instant::now());
        }
        if self.entries.is_empty() {
            return Ok(None);
        }
        ui.add_space(16.0);
        crate::controls::category(ui, "Sessions");
        let mut attach = None;
        let mut read = None;
        let mut stop = None;
        for info in &self.entries {
            ui.push_id(info.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "{} · {} · {:?}",
                        info.title,
                        &info.id.to_string()[..8],
                        info.state
                    ));
                    if info.state == State::Running {
                        if ui.button("Attach").clicked() {
                            attach = Some(info.id);
                        }
                        if ui.button("Stop").clicked() {
                            stop = Some(info.id);
                        }
                    }
                    if ui.button("Transcript").clicked() {
                        read = Some(info.id);
                    }
                })
            });
        }
        if let Some(id) = stop {
            sessions.open(id)?.stop()?;
            self.last = None;
        }
        if let Some(id) = read {
            self.transcript = Some((
                id,
                ruca_sessions::plain_transcript(&sessions.open(id)?.transcript()?),
            ));
        }
        if let Some((id, text)) = &self.transcript {
            ui.separator();
            ui.label(format!("Transcript · {}", &id.to_string()[..8]));
            egui::ScrollArea::both()
                .id_salt(id)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(text).monospace()).selectable(true),
                    );
                });
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        Ok(attach)
    }
}

/// Every line a screen keeps, the oldest first, read a screen at a time by scrolling; the
/// screen is scrolled back to where it was.
fn all_lines(s: &mut Screen) -> Vec<String> {
    let kept = s.scrollback();
    s.set_scrollback(usize::MAX);
    let oldest = s.scrollback();
    let (rows, cols) = s.size();
    let rows = usize::from(rows.get());
    let mut lines = vec![String::new(); oldest + rows];
    let mut offset = oldest;
    loop {
        s.set_scrollback(offset);
        for (row, text) in s.rows(0, cols.get()).enumerate() {
            lines[oldest - offset + row] = text;
        }
        if offset == 0 {
            break;
        }
        offset = offset.saturating_sub(rows);
    }
    s.set_scrollback(kept);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_osc_7_report_names_its_directory() {
        let dir = |url: &str| reported_dir(url.as_bytes());
        assert_eq!(
            dir("file://mac.local/Users/me/my%20repo"),
            Some("/Users/me/my repo".into())
        );
        assert_eq!(dir("file:///tmp"), Some("/tmp".into()));
        assert_eq!(dir("http://x/y"), None);
        // A report with a ; in its path arrives in pieces, put back together.
        let size = |n: u16| std::num::NonZeroU16::new(n).unwrap();
        let mut parser = Parser::new_with_callbacks(size(3), size(10), 10, Titles::default());
        parser.process(b"\x1b]7;file://h/a;b\x07");
        assert_eq!(
            parser.callbacks().2.as_deref(),
            Some(std::path::Path::new("/a;b"))
        );
        // The kitty keyboard flags are pushed, set, popped, and told when asked.
        parser.process(b"\x1b[>1u\x1b[=3u\x1b[?u");
        assert_eq!(parser.callbacks().4, [3]);
        assert!(parser.callbacks().5);
        parser.process(b"\x1b[<u");
        assert!(parser.callbacks().4.is_empty());
        // OSC 9;4 reports progress until a state of 0 ends it.
        parser.process(b"\x1b]9;4;1;42\x07");
        assert_eq!(parser.callbacks().6, Some((1, 42)));
        parser.process(b"\x1b]9;4;0\x07");
        assert_eq!(parser.callbacks().6, None);
        // OSC 52 copies the text it carries; a question for the clipboard copies nothing.
        parser.process(b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(parser.callbacks_mut().3.take().as_deref(), Some("hello"));
        parser.process(b"\x1b]52;c;?\x07");
        assert_eq!(parser.callbacks().3, None);
    }

    #[test]
    fn every_kept_line_is_read_in_order_and_the_view_stays() {
        let size = |n: u16| std::num::NonZeroU16::new(n).unwrap();
        let mut parser = Parser::new(size(3), size(10), 100);
        let output: String = (1..=8).map(|n| format!("line {n}\r\n")).collect();
        parser.process(output.as_bytes());
        parser.screen_mut().set_scrollback(2);
        let lines = all_lines(parser.screen_mut());
        let kept: Vec<&str> = lines.iter().map(|l| l.trim_end()).collect();
        assert_eq!(
            kept[..8],
            [
                "line 1", "line 2", "line 3", "line 4", "line 5", "line 6", "line 7", "line 8"
            ]
        );
        assert_eq!(parser.screen().scrollback(), 2);
    }
}
