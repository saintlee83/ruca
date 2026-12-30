mod directory;
mod reader;
use crate::job::Job;
pub(crate) use directory::decode as decode_uri_path;
use eframe::egui;
#[cfg(test)]
pub(crate) use reader::READS;
pub(crate) use reader::Reader;
use reader::{Cursor, Followed, Read, Told};
use ruca_sessions::{Info, Session, State, Store, Uuid, agent_report};
use ruca_terminal::{Callbacks, KeyboardModes, Parser, PictureString, Pictures, Screen, View};
use std::{
    collections::VecDeque,
    io,
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) const DEFAULT_SCROLLBACK: usize = 5_000;
pub(super) const SCROLLBACK_RANGE: std::ops::RangeInclusive<usize> = 1_000..=50_000;

pub(super) fn scrollback_rows(rows: usize) -> usize {
    rows.clamp(*SCROLLBACK_RANGE.start(), *SCROLLBACK_RANGE.end())
}

/// How long one frame may put the output of the terminals in view through their emulators, and that
/// of all the others. By time, not size: an optimized build takes in 30 to 60 MiB of usual
/// output in a second, but only 2 MiB of lines with a single letter.
pub(super) const IN_VIEW: Duration = Duration::from_millis(10);
pub(super) const OUT_OF_VIEW: Duration = Duration::from_millis(4);
/// How much goes through before the next look at the clock.
const PART: usize = 4096;

pub(super) struct Attachment {
    session: Arc<Followed>,
    parser: Parser<Titles>,
    position: u64,
    revision: u64,
    reset_at: Option<u64>,
    cleared_at: Option<u64>,
    /// What was read and is not all on the screen yet, and how long one look may work on it.
    coming: Option<Coming>,
    pub time: Duration,
    /// Counts the changes of the screen.
    changes: u64,
    /// How the session stood once all that was read by then was on the screen.
    state: Result<Info, String>,
    owner_keyboard: Option<u8>,
    /// What a running session says about output it cannot save now.
    pub unsaved: Option<String>,
    requested_size: Option<(u16, u16)>,
    /// What the session was told of how it is shown.
    told: View,
    /// When the session last printed something that was not the echo of typing.
    pub output_at: Option<Instant>,
    input_at: Option<Instant>,
}

/// A read on its way through the emulator.
struct Coming {
    screen: ruca_sessions::Snapshot,
    first: u64,
    bytes: Vec<u8>,
    /// Where the output was reset or, for true, cleared.
    changes: VecDeque<(u64, bool)>,
    done: usize,
    /// The owner's screen is taken over at the end, whatever its output makes of this one.
    whole: bool,
    info: Result<Info, String>,
}

/// What a program copied with OSC 52.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Copied {
    Text(String),
    /// More than the terminal takes: nothing of it was kept.
    TooLarge,
}

/// The title the program last gave its window, as agents name their conversation, the
/// bells it rang since they were last counted, and the directory its shell last reported.
#[derive(Clone, Default)]
struct Titles(
    String,
    u32,
    directory::Directory,
    Option<Copied>,
    /// Legacy workers rely on the desktop to track modes and answer live queries.
    KeyboardModes,
    Vec<u8>,
    /// OSC 9;4 progress: its state, 1 at work, 2 failing, 3 unknown, 4 paused, and percent.
    Option<(u8, u8)>,
    /// OSC 7501: what an agent says it is doing, and whether that is news.
    Option<(agent_report::State, bool)>,
    /// Whether a program follows the focus (1004) or the colors (2031), or may do so.
    bool,
    Pictures,
    /// Whether the shell of `after_setup` said that the script is over and the agent begins.
    bool,
);

impl Callbacks for Titles {
    fn terminal_reset(&mut self, _: &mut Screen) {
        self.4 = KeyboardModes::default();
        self.8 = false;
        self.9.reset();
    }

    /// The session's owner answers what the program asks.
    fn picture(&mut self, screen: &mut Screen, kind: PictureString, data: Vec<u8>) {
        self.9.print(screen, kind, data);
    }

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
                self.2.report(&rest.join(&b';'));
            }
            [b"9", b"4", state, rest @ ..] => {
                let number = |bytes: &[u8]| std::str::from_utf8(bytes).ok()?.parse::<u8>().ok();
                let percent = rest.first().and_then(|p| number(p)).unwrap_or(0).min(100);
                self.6 = match number(state) {
                    Some(state @ 1..=4) => Some((state, percent)),
                    _ => None,
                };
            }
            [b"7501", b"setup=over"] => self.10 = true,
            [b"7501", body] => {
                if let Some(state) = agent_report::from_terminal(body) {
                    self.7 = state.map(|state| (state, true));
                }
            }
            _ => {}
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut Screen,
        prefix: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if c == 'u'
            && second.is_none()
            && let Some(flags) = self.4.command(screen.alternate_screen(), prefix, params)
            && self.5.len() < 256
        {
            self.5
                .extend_from_slice(format!("\x1b[?{flags}u").as_bytes());
        }
        self.9.csi(screen, prefix, second, params, c);
        if prefix == Some(b'?')
            && matches!(c, 'h' | 'l')
            && params.iter().any(|mode| matches!(mode, [1004 | 2031]))
        {
            self.8 = c == 'h';
        }
    }

    /// OSC 52: text a program copies, in base64.
    fn copy_to_clipboard(&mut self, _: &mut Screen, _: &[u8], data: &[u8]) {
        use base64::Engine;
        let decoded = base64::engine::general_purpose::STANDARD.decode(data);
        if let Ok(Ok(text)) = decoded.map(String::from_utf8) {
            self.3 = Some(Copied::Text(text));
        }
    }

    fn copy_too_large(&mut self, _: &mut Screen) {
        self.3 = Some(Copied::TooLarge);
    }
}

fn reset_modes(parser: &mut Parser<Titles>) {
    ruca_terminal::reset_input_modes(parser);
    // Kitty state lives in our callbacks, outside the VT grid.
    let state = parser.callbacks_mut();
    state.4 = KeyboardModes::default();
    state.5.clear();
    state.8 = false;
}

/// Only old workers and ended sessions need an immediate local reset.
/// A live owner may have unread TUI output before its reset marker. Keep
/// the alternate grid active until replay actually reaches that boundary.
fn after_reset_request(parser: &mut Parser<Titles>, owner_accepted: bool) {
    if !owner_accepted {
        reset_modes(parser);
    }
}

impl Coming {
    /// Every reset matters. Otherwise shell lines between two interrupted TUIs
    /// land on the alternate screen, where they never enter normal scrollback.
    /// Of the clears only the last one leaves a trace.
    fn new(read: ruca_sessions::Replay, cleared: Option<u64>, info: Result<Info, String>) -> Self {
        let resets = read.resets.iter().map(|&at| (at, false));
        let mut changes: Vec<_> = resets.chain(cleared.map(|at| (at, true))).collect();
        changes.sort_unstable();
        Self {
            screen: read.screen,
            first: read.first,
            bytes: read.bytes,
            changes: changes.into(),
            done: 0,
            whole: false,
            info,
        }
    }

    /// Goes on with at most `room` bytes. Whether that was all.
    fn replay(&mut self, parser: &mut Parser<Titles>, room: usize) -> bool {
        let stop = self.done.saturating_add(room).min(self.bytes.len());
        while let Some(&(at, clear)) = self.changes.front() {
            let end = at.saturating_sub(self.first).min(self.bytes.len() as u64) as usize;
            if end > stop {
                break;
            }
            parser.process(&self.bytes[self.done..end]);
            if clear {
                ruca_terminal::clear(parser);
            } else {
                reset_modes(parser);
            }
            self.done = end;
            self.changes.pop_front();
        }
        parser.process(&self.bytes[self.done..stop]);
        self.done = stop;
        stop == self.bytes.len()
    }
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

    /// What the session's agent last said with OSC 7501, and whether that is news since the
    /// last ask.
    pub fn take_said(&mut self) -> Option<(agent_report::State, bool)> {
        let (state, new) = self.parser.callbacks_mut().7.as_mut()?;
        Some((*state, std::mem::take(new)))
    }

    /// The state [`Self::take_said`] has to tell, news or not.
    pub fn said(&self) -> Option<agent_report::State> {
        self.parser.callbacks().7.map(|(state, _)| state)
    }

    /// Whoever said it is gone, or was not that agent.
    pub fn forget_said(&mut self) {
        self.parser.callbacks_mut().7 = None;
    }

    /// Whether a setup script ran to its end here and its agent began.
    pub fn setup_over(&self) -> bool {
        self.parser.callbacks().10
    }

    /// Prefer the owner's current state over the limited replay horizon.
    pub fn kitty_flags(&self) -> u8 {
        self.owner_keyboard.unwrap_or_else(|| {
            self.parser
                .callbacks()
                .4
                .flags(self.parser.screen().alternate_screen())
        })
    }

    pub fn take_kitty_query(&mut self) -> Option<Vec<u8>> {
        let answers = &mut self.parser.callbacks_mut().5;
        (!answers.is_empty()).then(|| std::mem::take(answers))
    }

    /// What a program last copied with OSC 52 and nobody has taken yet.
    pub fn take_clipboard(&mut self) -> Option<Copied> {
        self.parser.callbacks_mut().3.take()
    }

    /// The directory the shell last said it is in, by OSC 7.
    pub fn reported_dir(&self) -> Option<&std::path::Path> {
        self.parser.callbacks().2.current.as_deref()
    }

    /// Whether the program rang the bell since the last ask.
    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.parser.callbacks_mut().1) > 0
    }

    pub(super) fn new(session: Session, rows: usize, cwd: &Path) -> io::Result<Self> {
        let mut view = Self::over(Followed::open(session), rows, cwd);
        view.update()?;
        Ok(view)
    }
    /// Stands for a session that is not read yet.
    pub(super) fn unread(id: Uuid, cwd: &Path) -> Self {
        Self::over(Followed::unread(id), 0, cwd)
    }
    fn over(session: Arc<Followed>, rows: usize, cwd: &Path) -> Self {
        let titles = Titles {
            2: directory::Directory::new(cwd),
            9: Pictures::for_window(),
            ..Default::default()
        };
        Self {
            session,
            parser: Parser::new_with_callbacks(
                NonZeroU16::new(24).unwrap(),
                NonZeroU16::new(80).unwrap(),
                scrollback_rows(rows),
                titles,
            ),
            position: 0,
            revision: u64::MAX,
            reset_at: None,
            cleared_at: None,
            coming: None,
            time: Duration::MAX,
            changes: 0,
            state: Err("The session was not read yet.".into()),
            owner_keyboard: None,
            unsaved: None,
            requested_size: None,
            told: View::default(),
            output_at: None,
            input_at: None,
        }
    }
    pub(super) fn id(&self) -> Uuid {
        self.session.id
    }
    /// Asks something of the session itself, or has it do something.
    pub(super) fn with<T>(&self, f: impl FnOnce(&mut Session) -> io::Result<T>) -> io::Result<T> {
        self.session.with(f)
    }
    /// What the session's agent reported since the last ask, looked for `now` or as the reader
    /// found it.
    pub(super) fn follow_codex_threads(&self, enabled: bool) {
        self.session
            .codex_threads
            .store(enabled, std::sync::atomic::Ordering::Release);
    }

    pub(super) fn told(&self, now: bool) -> Option<Told> {
        self.session.told(now)
    }
    /// From now on `reader` looks for output, and this only takes what it found.
    pub(super) fn follow(&self, reader: &Arc<Reader>) {
        self.session.follow(reader, self.cursor());
    }
    /// It is on the screen in this pass, as itself or as a chat that shows what waits to be sent.
    pub(super) fn drawn(&self, ctx: &egui::Context, chat: bool) {
        self.session.drawn(ctx.cumulative_pass_nr(), chat);
    }
    pub(super) fn in_view(&self, ctx: &egui::Context) -> bool {
        self.session.in_view(ctx.cumulative_pass_nr())
    }
    /// Whether something was read that is not on the screen yet.
    pub(super) fn behind(&self) -> bool {
        self.coming.is_some() || self.session.waiting()
    }
    fn cursor(&self) -> Cursor {
        Cursor {
            revision: self.revision,
            position: self.position,
            reset_at: self.reset_at,
        }
    }
    fn update(&mut self) -> io::Result<()> {
        if self.coming.is_none() {
            let read = match self.session.take(self.cursor()) {
                Some(read) => read,
                None if self.session.followed() => return Ok(()),
                None => self.session.read(self.cursor()),
            };
            if let Err(e) = self.begin(read) {
                self.state = Err(e.to_string());
                self.session.went_on(self.cursor());
                return Err(e);
            }
        }
        self.go_on();
        if self.coming.is_none() {
            self.session.went_on(self.cursor());
        }
        Ok(())
    }
    /// All that was printed and reported until now is taken in, for what is decided by it.
    pub(super) fn catch_up(&mut self) -> io::Result<()> {
        self.session.ask();
        let time = std::mem::replace(&mut self.time, Duration::MAX);
        let mut done = self.update();
        if self.session.followed() {
            done = self.begin(self.session.read(self.cursor()));
            self.go_on();
            self.session.went_on(self.cursor());
        }
        self.time = time;
        done
    }
    fn begin(&mut self, read: Read) -> io::Result<()> {
        let info = read.info.map_err(|e| e.to_string());
        let Some(replay) = read.replay? else {
            self.state = info;
            return Ok(());
        };
        let s = &replay.screen;
        let size = [s.rows, s.cols].map(|side| NonZeroU16::new(side).unwrap_or(NonZeroU16::MIN));
        let size = (size[0], size[1]);
        let changed = self.parser.screen().size() != size;
        if changed {
            self.parser.set_size(size.0, size.1);
        }
        let known = self.parser.callbacks_mut();
        known.9.set_cell(s.cell);
        let missing = replay.first != self.position;
        if missing {
            // Output is missing, and with it perhaps the answer and the rest of a copy.
            (known.7, known.8) = (None, true);
            known.9.drop_partial();
            self.parser.drop_partial_sequence(&replay.bytes);
        }
        let cleared = s.cleared_at.filter(|at| Some(*at) > self.cleared_at);
        // Recover exact cursor, colors and screen when reattaching or missing journal bytes.
        let whole = self.revision == u64::MAX
            || changed
            || missing
            || replay.first + replay.bytes.len() as u64 != s.position
            // The line that was kept came from this screen, not from the owner's.
            || cleared.is_some();
        // What was printed before this window attached is not news.
        if self.revision != u64::MAX && s.position != self.position {
            self.printed();
        }
        self.coming = Some(Coming {
            whole,
            ..Coming::new(replay, cleared, info)
        });
        Ok(())
    }
    /// What is printed right after a key press is mostly its echo, not a program at work.
    fn printed(&mut self) {
        let now = Instant::now();
        let typed = self
            .input_at
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(1));
        if !typed {
            self.output_at = Some(now);
        }
    }
    fn go_on(&mut self) {
        let Some(mut coming) = self.coming.take() else {
            return;
        };
        self.changes += 1;
        // Live owners answer in the PTY reader. Never type a historical query
        // answer on attach, and never duplicate a worker's reply.
        let answered = coming.screen.keyboard_flags.is_some()
            || self.revision == u64::MAX
            || coming.first != self.position;
        let began = Instant::now();
        while !coming.replay(&mut self.parser, PART) {
            if began.elapsed() >= self.time {
                if answered {
                    self.parser.callbacks_mut().5.clear();
                }
                self.coming = Some(coming);
                self.printed();
                return;
            }
        }
        let Coming {
            screen: s,
            whole,
            info,
            ..
        } = coming;
        let pictures = self.parser.callbacks_mut().9.take_came();
        if self.revision == u64::MAX {
            // Said, rung and copied before this window followed the session.
            let past = self.parser.callbacks_mut();
            if let Some((_, new)) = &mut past.7 {
                *new = false;
            }
            past.1 = 0;
            past.3 = None;
        }
        self.reset_at = s.reset_at;
        self.cleared_at = s.cleared_at;
        if whole
            // The owner says how many rows they took.
            || pictures && self.parser.screen().state_formatted().as_bytes() != s.bytes
            // The screen goes on while its output cannot be saved.
            || info.as_ref().is_ok_and(|info| info.error.is_some())
        {
            self.parser.process_snapshot(&s.bytes);
        }
        self.owner_keyboard = s.keyboard_flags;
        if answered {
            self.parser.callbacks_mut().5.clear();
        }
        self.revision = s.revision;
        self.position = s.position;
        self.state = info;
    }
    pub(super) fn status(&mut self) -> io::Result<Option<String>> {
        self.update()?;
        let info = self.state.as_ref();
        let info = info.map_err(|e| io::Error::other(e.clone()))?;
        self.unsaved = None;
        Ok(match info.state {
            State::Running | State::Starting => {
                self.unsaved = info.error.clone();
                None
            }
            _ => Some(info.error.clone().unwrap_or_else(|| match info.exit_code {
                Some(c) => format!("exit {c}"),
                None => format!("{:?}", info.state),
            })),
        })
    }
    pub(super) fn resize(&mut self, rows: u16, cols: u16) -> io::Result<()> {
        if self.requested_size != Some((rows, cols)) {
            self.with(|session| session.resize(rows, cols))?;
            self.requested_size = Some((rows, cols));
            self.session.stir(false);
        }
        Ok(())
    }
    pub(super) fn tell_view(&mut self, view: View) -> io::Result<()> {
        if self.told != view {
            self.with(|session| session.set_view(&view))?;
            self.session.stir(false);
            if self.told != View::default() && self.parser.callbacks().8 {
                // What the program draws anew for it is not work either. Out of sight that is
                // seen a second later, at the next look.
                self.input_at = Some(Instant::now() + Duration::from_secs(1));
            }
            self.told = view;
        }
        Ok(())
    }
    pub(super) fn with_screen<T>(&self, f: impl FnOnce(&Screen) -> T) -> T {
        f(self.parser.screen())
    }
    pub(super) fn with_pictures<T>(&self, f: impl FnOnce(&Screen, &Pictures) -> T) -> T {
        f(self.parser.screen(), &self.parser.callbacks().9)
    }
    /// Discard old rows in place. Replaying the PTY journal could repeat a
    /// bell or clipboard action and lose a partially received escape sequence.
    pub(super) fn set_scrollback_rows(&mut self, rows: usize) -> usize {
        self.parser
            .screen_mut()
            .set_scrollback_capacity(scrollback_rows(rows))
    }

    #[cfg(test)]
    pub(crate) fn feed_find_fixture(&mut self, text: &str) {
        self.parser.process(text.as_bytes());
    }

    /// Another number after each change of what the screen holds.
    pub(super) fn screen_revision(&self) -> u64 {
        self.changes
    }

    pub(super) fn visit_lines(&self, visit: &mut dyn FnMut(&str)) {
        visit_lines(self.parser.screen(), visit);
    }

    /// Keep a visible match in place and scroll only to reveal an offscreen row.
    pub(super) fn show_line(&mut self, line: usize) {
        let screen = self.parser.screen_mut();
        let oldest = screen.scrollback_len();
        let first = oldest.saturating_sub(screen.scrollback());
        let height = usize::from(screen.size().0.get());
        if line < first {
            screen.set_scrollback(oldest.saturating_sub(line));
        } else if line >= first + height {
            screen.set_scrollback(oldest.saturating_sub(line + 1 - height));
        }
    }

    pub(super) fn scroll(&mut self, lines: isize) {
        let s = self.parser.screen_mut();
        s.set_scrollback(s.scrollback().saturating_add_signed(lines));
    }
    pub(super) fn reset_input_modes(&mut self) -> io::Result<()> {
        let accepted = self.with(|session| session.request_input_mode_reset())?;
        after_reset_request(&mut self.parser, accepted);
        self.session.stir(false);
        Ok(())
    }
    /// Drops the output here at once, and has the session's owner drop what it keeps for a new
    /// size of the pane, another window and the next start.
    pub(super) fn clear(&mut self) -> io::Result<()> {
        ruca_terminal::clear(&mut self.parser);
        self.session.stir(false);
        self.with(|session| session.request_clear()).map(drop)
    }
    pub(super) fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.input_at = Some(Instant::now());
        let sent = self.with(|session| session.send(bytes));
        self.session.stir(true);
        sent
    }
    /// Something else was sent, whose answer is to show soon.
    pub(super) fn sent(&self) {
        self.session.stir(true);
    }
}

impl Drop for Attachment {
    /// A program that runs on without a window does not have the keyboard.
    fn drop(&mut self) {
        if self.told.focused == Some(true) {
            let focused = Some(false);
            // The next window to show the session tells it again.
            let _ = self.tell_view(View {
                focused,
                ..self.told
            });
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    path: Option<PathBuf>,
    last: Option<Instant>,
    entries: Vec<Info>,
    reading: Option<Job<Vec<Info>>>,
    transcript: Option<(Uuid, String)>,
}
impl History {
    pub(super) fn refresh(&mut self) {
        self.last = None;
        self.reading = None;
    }
    /// Lists the workspace's sessions; returns the one the user asked to attach.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        path: &Path,
        owners: impl FnOnce() -> crate::terminal_owners::Owners,
    ) -> io::Result<Option<Uuid>> {
        if self.path.as_deref() != Some(path) {
            self.path = Some(path.into());
            self.refresh();
            self.entries.clear();
            self.transcript = None;
        }
        if let Some(read) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.entries = read?;
        }
        if self.reading.is_none()
            && self
                .last
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            let (owners, sessions, path) = (owners(), sessions.clone(), path.to_owned());
            self.reading = Some(Job::start(ui.ctx(), move || {
                owners.in_workspace(&sessions, &path)
            }));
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
                        if ui.button("End").clicked() {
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
            self.refresh();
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

/// Find counts physical rows in the active buffer. It never scrolls the pane
/// while indexing the retained text.
fn visit_lines(s: &Screen, visit: &mut dyn FnMut(&str)) {
    for (text, _) in s.retained_rows(s.alternate_screen(), usize::MAX) {
        visit(&text);
    }
}

#[cfg(test)]
fn all_lines(s: &Screen) -> Vec<String> {
    let mut rows = Vec::new();
    visit_lines(s, &mut |text| rows.push(text.to_owned()));
    rows
}

#[cfg(test)]
mod tests {
    /// In pieces, which must make no difference.
    fn replay(
        parser: &mut Parser<Titles>,
        first: u64,
        bytes: &[u8],
        resets: &[u64],
        cleared: Option<u64>,
    ) {
        let screen = ruca_sessions::Snapshot {
            revision: 0,
            position: 0,
            reset_at: None,
            cleared_at: None,
            keyboard_flags: None,
            cell: None,
            rows: 24,
            cols: 80,
            bytes: vec![],
        };
        let read = ruca_sessions::Replay {
            screen,
            first,
            bytes: bytes.to_vec(),
            resets: resets.to_vec(),
        };
        let mut coming = Coming::new(read, cleared, Err(String::new()));
        while !coming.replay(parser, 7) {}
    }

    use super::*;

    #[test]
    fn session_history_only_collects_owners_when_refreshing() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let sessions = Store::at(&cwd.join("profile"))?;
        let ctx = egui::Context::default();
        let mut history = History::default();
        let mut reads = 0;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                history.refresh();
                let initial = reads;
                for offset in [1, 1, 2] {
                    if offset == 2 {
                        history.refresh();
                    }
                    history
                        .show(ui, &sessions, &cwd, || {
                            reads += 1;
                            crate::terminal_owners::Owners::default()
                        })
                        .unwrap();
                    assert_eq!(reads, initial + offset);
                }
            });
        });
        assert!(reads >= 2);
        Ok(())
    }

    /// A session whose worker is the test: it writes to the database, and holds the lock.
    pub(super) fn own_session(
        cwd: &Path,
    ) -> io::Result<(Session, rusqlite::Connection, std::fs::File)> {
        let sessions = Store::at(&cwd.join("profile"))?;
        assert!(sessions.start(cwd, &[], cwd).is_err());
        let id = sessions.list()?[0].id;
        let folder = cwd.join("profile/sessions").join(id.to_string());
        let db =
            rusqlite::Connection::open(folder.join("session.sqlite3")).map_err(io::Error::other)?;
        let owner = std::fs::File::open(folder.join("owner.lock"))?;
        // Not `try_lock`: a program another test starts right now holds a copy of the worker's for a moment.
        owner.lock()?;
        db.execute_batch("UPDATE session SET state='running',stop=0,error=NULL")
            .map_err(io::Error::other)?;
        Ok((sessions.open(id)?, db, owner))
    }

    #[test]
    fn what_a_program_draws_for_a_new_view_is_no_work() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let (session, db, _owner) = own_session(&cwd)?;
        let mut pane = Attachment::new(session, 100, &cwd)?;
        let view = |focused| View {
            focused: Some(focused),
            ..View::default()
        };
        let print = |text: &str| {
            db.execute_batch(&format!(
                "UPDATE session SET position=position+length('{text}'),revision=revision+1;
                 INSERT INTO output SELECT position,CAST('{text}' AS BLOB) FROM session"
            ))
            .map_err(io::Error::other)
        };
        // The first word of a new window reaches programs that were at work before.
        for (mode, focused, work) in [
            ("\x1b[?1004h", false, true),
            ("", false, true),
            ("", true, false),
            ("", false, false),
            // Nobody asked for it, so what comes is something else.
            ("\x1b[?1004l", true, true),
            ("\x1b[?2031h", false, false),
        ] {
            print(&format!("{mode}."))?;
            pane.status()?;
            (pane.output_at, pane.input_at) = (None, None);
            pane.tell_view(view(focused))?;
            // Out of sight the pane is looked at once a second.
            let later = Duration::from_millis(1_100);
            pane.input_at = pane.input_at.and_then(|at| at.checked_sub(later));
            print("drawn")?;
            pane.status()?;
            assert_eq!(pane.output_at.is_some(), work, "{mode:?} {focused}");
        }
        Ok(())
    }

    #[test]
    fn text_stands_where_the_owner_has_it_after_a_picture_that_only_it_knows() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let (session, db, _owner) = own_session(&cwd)?;
        let mut pane = Attachment::new(session, 100, &cwd)?;
        // The image itself came before the output that is still there.
        let output = "\x1b_Ga=p,i=1,c=2,r=3\x1b\\prompt";
        let screen = "\x1b[H\x1b[J\r\n\r\n  prompt";
        db.execute(
            "UPDATE session SET picture_cell='[10.0,20.0]',screen=CAST(?1 AS BLOB),
             position=position+length(CAST(?2 AS BLOB)),revision=revision+1",
            [screen, output],
        )
        .and(db.execute(
            "INSERT INTO output SELECT position,CAST(?1 AS BLOB) FROM session",
            [output],
        ))
        .map_err(io::Error::other)?;
        pane.status()?;
        let contents = pane.with_screen(|screen| screen.contents());
        assert_eq!(contents, "\n\n  prompt");
        Ok(())
    }

    #[test]
    fn a_window_follows_a_session_that_cannot_save_its_output() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let (session, db, _owner) = own_session(&cwd)?;
        let change = |sql: &str| db.execute_batch(sql).map_err(io::Error::other);
        // Nor can the window say that the pane got the keyboard.
        change(
            "CREATE TRIGGER full BEFORE INSERT ON view BEGIN SELECT RAISE(ABORT,'no room'); END",
        )?;
        let mut pane = crate::Terminal::attach(session)?;
        // As the worker does it: the screen goes on while the journal stays where it is.
        change(
            "UPDATE session SET screen=CAST('goes on' AS BLOB),revision=revision+1,error='disk full'",
        )?;
        assert!(!pane.poll() && !pane.ended);
        pane.select_all();
        assert_eq!(pane.selected_text().unwrap().trim(), "goes on");
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 400.0))
            .build_ui(move |ui| {
                pane.show(ui);
            });
        let notice = "disk full. The program goes on. Free some disk space.";
        h.run_steps(2);
        h.get_by_label(notice);
        // The user did nothing that failed.
        assert!(h.query_by_label("Dismiss").is_none());
        change("UPDATE session SET revision=revision+1,error=NULL;DROP TRIGGER full")?;
        h.run_steps(2);
        assert!(h.query_by_label(notice).is_none());
        let shown = db.query_row("SELECT shown FROM view", [], |row| row.get::<_, String>(0));
        assert!(shown.unwrap().contains("\"focused\":true"));
        Ok(())
    }

    #[test]
    fn session_history_is_read_beside_the_frames() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let sessions = Store::at(&cwd.join("profile"))?;
        // A directory cannot be run, which leaves a record.
        assert!(sessions.start(&cwd, &[], &cwd).is_err());
        // While another process holds the record, a read of it waits.
        let id = sessions.list()?[0].id;
        let file = cwd.join(format!("profile/sessions/{id}/session.sqlite3"));
        let other = rusqlite::Connection::open(file).unwrap();
        other
            .execute_batch(
                "PRAGMA locking_mode=EXCLUSIVE; PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE",
            )
            .unwrap();
        let mut history = History::default();
        let mut h = egui_kittest::Harness::new_ui(move |ui| {
            let owners = crate::terminal_owners::Owners::default;
            history.show(ui, &sessions, &cwd, owners).unwrap();
        });
        h.run_steps(2);
        assert!(h.query_by_label("Transcript").is_none());
        drop(other);
        let deadline = Instant::now() + Duration::from_secs(30);
        while h.query_by_label("Transcript").is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
            h.run_steps(1);
        }
        Ok(())
    }

    #[test]
    fn split_titles_keep_the_next_bell_and_the_first_colored_character() {
        let n = |size| NonZeroU16::new(size).unwrap();
        // These characters contain 0x9c in the middle or at the end of
        // their UTF-8 encoding. They are part of the title.
        let title = "한글 Ü ✓ ¢ 시계";
        for ending in [&b"\x07"[..], b"\x1b\\", b"\xc2\x9c", b"\x9c"] {
            let stream = [
                b"\x07\x1b]2;".as_slice(),
                title.as_bytes(),
                ending,
                b"X\x07\x1b(B\x1b[31mR\x1b[0m",
            ]
            .concat();
            for split in 0..=stream.len() {
                let mut parser = Parser::new_with_callbacks(n(3), n(40), 12, Titles::default());
                parser.process(&stream[..split]);
                let first = std::mem::take(&mut parser.callbacks_mut().1);
                parser.process(&stream[split..]);
                assert_eq!(parser.callbacks().0, title, "{ending:?}, split {split}");
                assert_eq!(first + parser.callbacks().1, 2, "{ending:?}, split {split}");
                assert_eq!(parser.screen().contents(), "XR");
                assert_eq!(
                    parser.screen().cell(0, 1).unwrap().fgcolor(),
                    ruca_terminal::Color::Idx(1)
                );
                assert_eq!(ruca_sessions::plain_transcript(&stream), "XR");
            }
        }
    }

    #[test]
    fn a_stream_of_bells_and_interrupted_titles_preserves_unicode_and_query_boundaries() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = Parser::new_with_callbacks(n(3), n(40), 12, Titles::default());
        for (chunk, title, bells) in [
            ("\x07\x07\x1b]0;첫", "", 2),
            ("번째\x07", "첫번째", 0),
            ("\x07\x1b]2;Ü✓¢\x1b", "Ü✓¢", 1),
            ("\\\x1b]2;한글\u{9c}", "한글", 0),
            ("\x07\x1b]2;partial", "한글", 1),
            ("\x1b[0m\x07", "partial", 1),
            ("\x1b]2;?u\u{9c}Ü✓¢\x1b[?u", "?u", 0),
        ] {
            for byte in chunk.bytes() {
                parser.process(&[byte]);
                parser.process(&[]);
            }
            assert_eq!(parser.callbacks().0, title);
            assert_eq!(std::mem::take(&mut parser.callbacks_mut().1), bells);
        }
        assert_eq!(parser.screen().contents(), "Ü✓¢");
        assert_eq!(parser.callbacks().5, b"\x1b[?0u");
    }

    #[test]
    fn an_osc_7_report_names_its_directory() {
        let dir = |url: &str| {
            let mut reported = directory::Directory::default();
            reported.report(url.as_bytes());
            reported.current
        };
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
            parser.callbacks().2.current.as_deref(),
            Some(std::path::Path::new("/a;b"))
        );
        // The kitty keyboard flags are pushed, set, popped, and told when asked.
        parser.process(b"\x1b[>1u\x1b[=3u\x1b[?u");
        assert_eq!(
            parser
                .callbacks()
                .4
                .flags(parser.screen().alternate_screen()),
            3
        );
        assert_eq!(parser.callbacks().5, b"\x1b[?3u");
        parser.process(b"\x1b[<u");
        assert!(parser.callbacks().4.flags(false) == 0);
        // OSC 9;4 reports progress until a state of 0 ends it.
        parser.process(b"\x1b]9;4;1;42\x07");
        assert_eq!(parser.callbacks().6, Some((1, 42)));
        parser.process(b"\x1b]9;4;0\x07");
        assert_eq!(parser.callbacks().6, None);
        // OSC 52 copies the text it carries; a question for the clipboard copies nothing.
        parser.process(b"\x1b]52;c;aGVsbG8=\x07");
        let copied = parser.callbacks_mut().3.take();
        assert_eq!(copied, Some(Copied::Text("hello".into())));
        parser.process(b"\x1b]52;c;?\x07");
        assert_eq!(parser.callbacks().3, None);
    }

    #[test]
    fn a_long_copy_arrives_whole_or_not_at_all() {
        use base64::Engine;
        let n = |size| NonZeroU16::new(size).unwrap();
        let make = || Parser::new_with_callbacks(n(3), n(24), 12, Titles::default());
        let copy = |text: &str| {
            let data = base64::engine::general_purpose::STANDARD.encode(text);
            format!("\x1b]52;cp;{data}\x07").into_bytes()
        };
        let long = "긴 텍스트\n".repeat(30_000);
        let mut parser = make();
        for chunk in copy(&long).chunks(8192) {
            parser.process(chunk);
        }
        let copied = parser.callbacks_mut().3.take();
        assert!(copied == Some(Copied::Text(long.clone())));

        // Three bytes make four characters of base64: this one is just over the limit.
        for (size, whole) in [(786_425, true), (786_429, false)] {
            let text = "x".repeat(size);
            for chunk in copy(&text).chunks(8192) {
                parser.process(chunk);
            }
            let copied = parser.callbacks_mut().3.take();
            let expected = if whole {
                Copied::Text(text)
            } else {
                Copied::TooLarge
            };
            assert!(copied == Some(expected), "{size}");
        }
        assert_eq!(parser.screen().contents(), "");

        // A snapshot in the middle of a copy neither cuts nor prints it.
        let bytes = copy(&long);
        let (start, end) = bytes.split_at(40_009);
        parser.process(start);
        parser.process_snapshot(make().screen().state_formatted().as_bytes());
        assert_eq!(parser.callbacks().3, None);
        parser.process(end);
        assert!(parser.callbacks_mut().3.take() == Some(Copied::Text(long)));
        assert_eq!(parser.screen().contents(), "");
        // A copy whose rest was missed is dropped, and what follows is ordinary output.
        parser.process(start);
        parser.drop_partial_sequence(b"next one\x07");
        parser.process(b"next one\x07");
        assert_eq!(parser.callbacks().3, None);
        assert_eq!(parser.screen().contents(), "next one");
    }

    #[test]
    fn a_title_that_never_ends_stays_short() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = Parser::new_with_callbacks(n(3), n(24), 12, Titles::default());
        parser.process(b"\x1b]2;");
        for _ in 0..100 {
            parser.process("한글 제목 ".repeat(100).as_bytes());
        }
        parser.process(b"\x07done");
        let title = &parser.callbacks().0;
        assert!(title.starts_with("한글") && title.len() <= 1024 + 3);
        assert_eq!(parser.screen().contents(), "done");
    }

    #[test]
    fn legacy_worker_probes_see_the_mode_at_each_query_and_reset() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = Parser::new_with_callbacks(n(3), n(22), 12, Titles::default());
        parser.process(b"\x1b[>1u\x1b[?u\x1b[?1049h\x1b[>3u\x1b[?u");
        parser.process(b"\x1bc\x1b[?u\x1b[?1049h\x1b[?u");
        assert_eq!(parser.callbacks().5, b"\x1b[?1u\x1b[?3u\x1b[?0u\x1b[?0u");
        assert_eq!(parser.callbacks().4.flags(false), 0);
        assert_eq!(parser.callbacks().4.flags(true), 0);
    }

    #[test]
    fn live_scrollback_limits_keep_the_active_grid_and_partial_decoder() {
        let mut parser = Parser::new_with_callbacks(
            NonZeroU16::new(3).unwrap(),
            NonZeroU16::new(18).unwrap(),
            9,
            Titles::default(),
        );
        parser.process(b"\x1b]2;terminal-title\x07\x1b[?2004h\x1b[>2u\x1b[31m");
        for n in 0..11 {
            parser.process(format!("line{n}\r\n").as_bytes());
        }
        assert_eq!(parser.screen().scrollback_len(), 9);
        let cursor = parser.screen().cursor_position();
        let live = parser.screen().contents();
        parser.screen_mut().set_scrollback(6);
        let scrolled = parser.screen().contents();
        assert_eq!(parser.screen_mut().set_scrollback_capacity(7), 2);
        assert_eq!(parser.screen().scrollback(), 6);
        assert_eq!(parser.screen().contents(), scrolled);
        assert_eq!(parser.screen_mut().set_scrollback_capacity(3), 4);
        assert_eq!(parser.screen().scrollback(), 3);
        assert_eq!(
            all_lines(parser.screen()),
            ["line6", "line7", "line8", "line9", "line10", ""]
        );
        parser.screen_mut().set_scrollback(0);
        assert_eq!(parser.screen().contents(), live);
        assert_eq!(parser.screen().cursor_position(), cursor);
        // A capacity increase neither restores discarded bytes nor interrupts a
        // UTF-8 sequence split between PTY reads.
        let glyph = "한".as_bytes();
        parser.process(&glyph[..1]);
        assert_eq!(parser.screen_mut().set_scrollback_capacity(8), 0);
        parser.process(&glyph[1..]);
        assert_eq!(parser.screen().cell(2, 0).unwrap().contents(), "한");
        assert_eq!(
            parser.screen().cell(2, 0).unwrap().fgcolor(),
            ruca_terminal::Color::Idx(1)
        );
        assert_eq!(parser.screen().scrollback_len(), 3);
        assert!(parser.screen().bracketed_paste());
        assert_eq!(parser.callbacks().0, "terminal-title");
        assert_eq!(
            parser
                .callbacks()
                .4
                .flags(parser.screen().alternate_screen()),
            2
        );
        parser.process(b"\r\nline12\r\n");
        assert_eq!(parser.screen().scrollback_len(), 5);
    }

    #[test]
    fn changing_history_inside_a_tui_also_trims_the_hidden_normal_grid() {
        let mut parser = Parser::new_with_callbacks(
            NonZeroU16::new(2).unwrap(),
            NonZeroU16::new(24).unwrap(),
            6,
            Titles::default(),
        );
        parser.process(b"1\r\n2\r\n3\r\n4\r\n5\r\n6");
        let primary = parser.screen().contents();
        parser
            .process(b"\x1b[?1049h\x1b[?25l\x1b[?1002h\x1b[?2004h\x1b[HTUI\x1b]52;c;YQ==\x07\x07");
        let alternate = parser.screen().contents();
        let copied = parser.callbacks_mut().3.take();
        assert_eq!(copied, Some(Copied::Text("a".into())));
        assert_eq!(std::mem::take(&mut parser.callbacks_mut().1), 1);
        parser.process(b"\x1b[38;2;5;");
        assert_eq!(parser.screen_mut().set_scrollback_capacity(2), 2);
        assert_eq!(parser.screen().scrollback_capacity(), 0);
        assert_eq!(parser.screen().contents(), alternate);
        assert!(parser.screen().alternate_screen());
        assert!(parser.screen().hide_cursor());
        assert!(parser.screen().bracketed_paste());
        assert_eq!(
            parser.screen().mouse_protocol_mode(),
            ruca_terminal::MouseProtocolMode::ButtonMotion
        );
        parser.process(b"6;7m");
        assert_eq!(
            parser.screen().fgcolor(),
            ruca_terminal::Color::Rgb(5, 6, 7)
        );
        parser.process(b"\x1b[?1049l");
        assert_eq!(parser.screen().contents(), primary);
        assert_eq!(parser.screen().scrollback_capacity(), 2);
        assert_eq!(all_lines(parser.screen()), ["3", "4", "5", "6"]);
        assert_eq!(parser.callbacks().1, 0);
        assert!(parser.callbacks().3.is_none());
        parser.set_size(NonZeroU16::new(4).unwrap(), NonZeroU16::new(24).unwrap());
        assert_eq!(parser.screen().contents(), "3\n4\n5\n6");
    }

    #[test]
    fn reset_leaves_normal_text_history_and_title_but_releases_tui_modes() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = Parser::new_with_callbacks(n(3), n(22), 100, Titles::default());
        parser.process(b"\x1b]2;my shell\x07a\r\nb\r\nc\r\nd\r\n$ ");
        let cursor = parser.screen().cursor_position();
        let kept = all_lines(parser.screen());
        parser.screen_mut().set_scrollback_capacity(50);
        parser.process(b"\x1b[?1049hTUI\x1b[?25l\x1b[?1003;1006h\x1b[?2004h\x1b[?1h\x1b=\x1b[>3u\x1b[?u\x1b[31m");
        assert!(parser.screen().alternate_screen() && parser.screen().hide_cursor());
        assert!(parser.screen().bracketed_paste() && parser.screen().application_cursor());
        assert!(parser.screen().application_keypad() && !parser.callbacks().5.is_empty());
        assert_eq!(
            parser
                .callbacks()
                .4
                .flags(parser.screen().alternate_screen()),
            3
        );
        // An interrupted OSC must not write to the clipboard on reset.
        parser.process(b"\x1b]52;c;aGVsbG8=");
        reset_modes(&mut parser);
        assert_eq!(parser.callbacks().0, "my shell");
        assert!(parser.callbacks().3.is_none());
        assert!(parser.callbacks().4.flags(false) == 0 && parser.callbacks().5.is_empty());
        assert_eq!(parser.screen().cursor_position(), cursor);
        assert!(!parser.screen().alternate_screen() && !parser.screen().hide_cursor());
        assert!(parser.screen().bracketed_paste() && !parser.screen().application_cursor());
        assert!(!parser.screen().application_keypad());
        assert_eq!(
            parser.screen().mouse_protocol_mode(),
            ruca_terminal::MouseProtocolMode::None
        );
        assert_eq!(
            parser.screen().mouse_protocol_encoding(),
            ruca_terminal::MouseProtocolEncoding::Default
        );
        assert_eq!(all_lines(parser.screen()), kept);
        assert_eq!(parser.screen().scrollback_capacity(), 50);
        // Already on the normal screen: no jump to a previously saved cursor.
        parser.process(b"next");
        let cursor = parser.screen().cursor_position();
        parser.screen_mut().set_scrollback(1);
        reset_modes(&mut parser);
        assert_eq!(parser.screen().scrollback(), 1);
        parser.screen_mut().set_scrollback(0);
        assert_eq!(parser.screen().cursor_position(), cursor);
        assert_eq!(
            parser.screen().cell(2, 2).unwrap().fgcolor(),
            ruca_terminal::Color::Default
        );
    }

    #[test]
    fn replay_resets_at_the_recorded_offset_and_accepts_new_modes() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = Parser::new_with_callbacks(n(3), n(22), 100, Titles::default());
        let before = b"hello\x1b[?1049h\x1b[?1003h\x1b[>3u";
        let after = b"!\x1b[?2004h\x1b[>1u";
        let bytes = [before.as_slice(), after.as_slice()].concat();
        replay(&mut parser, 100, &bytes, &[100 + before.len() as u64], None);
        assert_eq!(parser.screen().contents().trim(), "hello!");
        assert!(!parser.screen().alternate_screen());
        assert_eq!(
            parser.screen().mouse_protocol_mode(),
            ruca_terminal::MouseProtocolMode::None
        );
        assert!(parser.screen().bracketed_paste());
        assert_eq!(
            parser
                .callbacks()
                .4
                .flags(parser.screen().alternate_screen()),
            1
        );
        // A marker older than the retained journal still precedes all retained bytes.
        replay(&mut parser, 300, b"\x1b[>2u", &[100], None);
        assert_eq!(
            parser
                .callbacks()
                .4
                .flags(parser.screen().alternate_screen()),
            2
        );
        assert!(parser.screen().bracketed_paste());
        parser.process(b"\x1b[?2004l");
        assert!(!parser.screen().bracketed_paste());
    }

    #[test]
    fn what_the_owner_cleared_does_not_come_back_with_a_new_size_or_a_new_window() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let sessions = ruca_sessions::Store::at(&root.path().join("profile"))?;
        // A folder as the worker starts nothing: this test is the owner.
        assert!(sessions.start(root.path(), &[], root.path()).is_err());
        let id = sessions.list()?[0].id;
        let path = root.path().join("profile/sessions").join(id.to_string());
        let db = rusqlite::Connection::open(path.join("session.sqlite3")).unwrap();
        db.execute_batch("UPDATE session SET state='running',stop=0,clear_requests=0")
            .unwrap();
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut owner = Parser::new_with_callbacks(n(5), n(20), 0, Titles::default());
        let show = |owner: &Parser<Titles>| {
            let (rows, cols) = owner.screen().size();
            db.execute(
                "UPDATE session SET revision=revision+1,rows=?,cols=?,screen=?,position=(SELECT max(end) FROM output)",
                (rows.get(), cols.get(), owner.screen().state_formatted().into_bytes()),
            )
            .unwrap();
        };
        let print = |owner: &mut Parser<Titles>, text: &str| {
            owner.process(text.as_bytes());
            db.execute(
                "INSERT INTO output(end,data) SELECT coalesce(max(end),0)+length(?1),?1 FROM output",
                [text.as_bytes()],
            )
            .unwrap();
            show(owner);
        };
        let lines = |view: &Attachment| {
            let mut lines = all_lines(view.parser.screen());
            lines.truncate(
                lines
                    .iter()
                    .rposition(|l| !l.is_empty())
                    .map_or(0, |at| at + 1),
            );
            lines
        };
        print(
            &mut owner,
            &format!("\x1b]0;agent\x07{}$ ls", "old\r\n".repeat(9)),
        );
        let mut view = Attachment::new(sessions.open(id)?, 1_000, root.path())?;
        assert_eq!(lines(&view).len(), 10);
        view.clear()?;
        assert_eq!(lines(&view), ["$ ls"]);
        let asked = "SELECT clear_requests FROM session";
        assert_eq!(db.query_row(asked, [], |r| r.get(0)), Ok(1));

        // It printed something that this window had not read yet when it cleared.
        print(&mut owner, "\r\nlate\r\n$ ls");
        ruca_terminal::clear(&mut owner);
        db.execute_batch("UPDATE session SET cleared_at=position")
            .unwrap();
        print(&mut owner, "\r\nfile");
        view.update()?;
        assert_eq!(lines(&view), ["$ ls", "file"]);
        owner.set_size(n(9), n(30));
        show(&owner);
        view.update()?;
        assert_eq!(lines(&view), ["$ ls", "file"]);
        let after = Attachment::new(sessions.open(id)?, 1_000, root.path())?;
        assert_eq!(lines(&after), ["$ ls", "file"]);
        assert_eq!(after.window_title(), "agent");
        Ok(())
    }

    #[test]
    fn pending_tui_output_stays_on_the_alternate_grid_until_the_owner_resets() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let make = || Parser::new_with_callbacks(n(3), n(24), 24, Titles::default());
        let mut clicked = make();
        let mut worker = make();
        let start = b"history\r\nshell\r\n$ \x1b[?1049h\x1b[?25l";
        let pending = b"tui 1\r\ntui 2\r\ntui 3\r\ntui 4\r\n";
        let after = b"normal\r\n\x1b[?2004h";
        worker.process(start);
        clicked.process(start);
        worker.process(pending);
        after_reset_request(&mut clicked, true);
        assert!(clicked.screen().alternate_screen());
        reset_modes(&mut worker);
        worker.process(after);
        let offset = start.len() as u64;
        let bytes = [pending.as_slice(), after.as_slice()].concat();
        replay(
            &mut clicked,
            offset,
            &bytes,
            &[offset + pending.len() as u64],
            None,
        );
        assert_eq!(
            clicked.screen().state_formatted(),
            worker.screen().state_formatted()
        );
        let history = all_lines(clicked.screen());
        assert_eq!(history, all_lines(worker.screen()));
        assert!(!history.iter().any(|line| line.contains("tui")));
        assert!(clicked.screen().bracketed_paste());
        // No marker will arrive for a legacy worker.
        clicked.process(b"\x1b[?1049h\x1b[?25l");
        after_reset_request(&mut clicked, false);
        assert!(!clicked.screen().alternate_screen());
        assert!(!clicked.screen().hide_cursor());
        assert_eq!(all_lines(clicked.screen()), history);
    }

    #[test]
    fn reconnect_keeps_shell_history_between_two_unclosed_tuis() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let parser = || Parser::new_with_callbacks(n(3), n(22), 12, Titles::default());
        let first = b"initial\r\n\x1b[?1049hfirst TUI";
        let second =
            b"shell 1\r\nshell 2\r\nshell 3\r\nshell 4\r\nshell 5\r\n\x1b[?1049hsecond TUI";
        let mut live = parser();
        for part in [first.as_slice(), second.as_slice()] {
            live.process(part);
            reset_modes(&mut live);
        }
        let mut attached = parser();
        let bytes = [first.as_slice(), second.as_slice()].concat();
        replay(
            &mut attached,
            0,
            &bytes,
            &[first.len() as u64, bytes.len() as u64],
            None,
        );
        attached.process(live.screen().state_formatted().as_bytes());
        assert_eq!(all_lines(attached.screen()), all_lines(live.screen()));
    }

    #[test]
    fn a_snapshot_alone_continues_a_full_screen_program_with_a_status_line() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let make = || Parser::new_with_callbacks(n(5), n(16), 24, Titles::default());
        // A program that keeps its first and last rows, and draws them before it scrolls the rest.
        let start = b"$ tui\r\n\x1b[?1049h\x1b[H\x1b[31mtop\x1b[5;1Hstatus\x1b[2;4r\x1b[2;1Hone\r\ntwo\r\nthree";
        let after = b"\r\nfour\r\nfive";
        for origin in [&b""[..], b"\x1b[?6h\x1b[3;2H"] {
            let mut worker = make();
            worker.process(start);
            worker.process(origin);
            // The window missed the bytes that set all this, and holds the region of another time.
            let mut attached = make();
            attached.process(b"\x1b[1;2r\x1b(0\x1b[2;1H");
            attached.process(worker.screen().state_formatted().as_bytes());
            assert!(attached.screen().alternate_screen());
            for _ in 0..2 {
                assert_eq!(attached.screen().contents(), worker.screen().contents());
                assert_eq!(
                    attached.screen().cursor_position(),
                    worker.screen().cursor_position()
                );
                assert_eq!(attached.screen().fgcolor(), worker.screen().fgcolor());
                worker.process(after);
                attached.process(after);
            }
            assert!(worker.screen().contents().starts_with("top\n"));
            assert!(worker.screen().contents().ends_with("\nstatus"));
        }
    }

    #[test]
    fn a_line_that_is_just_full_wraps_after_a_snapshot_too() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let make = || Parser::new_with_callbacks(n(4), n(5), 24, Titles::default());
        // Whole screen or a region, then a letter, a wide one or nothing in the last column.
        // The last one has a full line in the region too, and the cursor below it.
        for (region, line) in [
            "\x1b[?6h",
            "\x1b[2;3r\x1b[?6h",
            "\x1b[2;3r\x1b[2H",
            "\x1b[2;3r\x1b[2Habcde\x1b[4H",
        ]
        .into_iter()
        .flat_map(|r| ["ab\x1b[31mcde\x1b[32m", "abc한", "abcde\x1b[1K"].map(|l| (r, l)))
        {
            let (mut worker, mut attached) = (make(), make());
            // The program's own saved cursor stays what it was.
            worker.process(format!("\x1b[1;2H\x1b7{region}{line}").as_bytes());
            attached.process(worker.screen().state_formatted().as_bytes());
            for after in ["", "X", "X", "\x1b8Y"] {
                worker.process(after.as_bytes());
                attached.process(after.as_bytes());
                assert_eq!(
                    attached.screen().contents_formatted(),
                    worker.screen().contents_formatted(),
                    "{region:?} {line:?} {after:?}"
                );
            }
        }
    }

    #[test]
    fn a_snapshot_has_what_a_program_saved_with_the_cursor() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let make = || Parser::new_with_callbacks(n(4), n(12), 24, Titles::default());
        let start = "\x1b(0q\x1b(Bq\x1b[2;3r";
        for saved in [
            "",
            "\x1b[2;4H\x1b[31m\x1b(0\x1b7",
            "\x1b)0\x0e\x1b[?6h\x1b[2;2H\x1b7",
            "\x1b[2;1Habcdefghijkl\x1b7",
        ] {
            let (mut worker, mut attached) = (make(), make());
            worker.process(format!("{start}{saved}\x1b[m\x1b(B\x0f\x1b[?6l\x1b[4;5Hq").as_bytes());
            attached.process(b"\x1b[3;3H\x1b)0\x0e\x1b[32m\x1b7");
            attached.process(worker.screen().state_formatted().as_bytes());
            for after in ["q", "\x1b8q", "\x1b[2;1Hx"] {
                worker.process(after.as_bytes());
                attached.process(after.as_bytes());
                assert_eq!(
                    attached.screen().contents_formatted(),
                    worker.screen().contents_formatted(),
                    "{saved:?} {after:?}"
                );
            }
        }
    }

    #[test]
    fn line_drawing_programs_get_lines_and_ordinary_text_stays() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let make = || Parser::new_with_callbacks(n(3), n(24), 24, Titles::default());
        let mut parser = make();
        // What terminfo's smacs and rmacs send for xterm-256color, then screen's SO and SI.
        parser.process(b"\x1b(0lqk\x1b(Blqk\r\n\x1b)0\x0ex\x0fx\x0e");
        assert_eq!(parser.screen().contents(), "┌─┐lqk\n│x");
        let mut attached = make();
        attached.process(parser.screen().state_formatted().as_bytes());
        attached.process(b"q\x1bcq");
        assert_eq!(attached.screen().contents(), "q");
        parser.process(b"q");
        assert_eq!(parser.screen().contents(), "┌─┐lqk\n│x─");
        // A program that died in this mode must not leave the shell unreadable.
        reset_modes(&mut parser);
        parser.process(b"q");
        assert_eq!(parser.screen().contents(), "┌─┐lqk\n│x─q");
        // CSI s and u save and restore the cursor.
        parser.process(b"\x1b[H\x1b[s\x1b[3;5H\x1b[uX");
        assert!(parser.screen().contents().starts_with("X─┐"));
    }

    #[test]
    fn every_kept_line_is_read_in_order_and_the_view_stays() {
        let size = |n: u16| std::num::NonZeroU16::new(n).unwrap();
        let mut parser = Parser::new(size(3), size(10), 100);
        let output: String = (1..=8).map(|n| format!("line {n}\r\n")).collect();
        parser.process(output.as_bytes());
        parser.screen_mut().set_scrollback(2);
        let lines = all_lines(parser.screen());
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
