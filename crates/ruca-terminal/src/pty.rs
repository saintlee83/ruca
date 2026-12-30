use crate::view::{Reader, Watch};
use crate::{KeyboardModes, Pictures, View, foreground_command};
use portable_pty::PtySize;
#[cfg(unix)]
use portable_pty::{Child, CommandBuilder, MasterPty, native_pty_system};
mod secret;
#[cfg(windows)]
mod windows;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;

/// A queued answer is for a particular VT client. It must not become
/// keyboard input if that client exits before the writer catches up.
struct Input {
    bytes: Vec<u8>,
    #[cfg(windows)]
    answer_to: Option<i32>,
}

impl Input {
    fn keys(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            #[cfg(windows)]
            answer_to: None,
        }
    }

    fn answer(bytes: Vec<u8>, _reader: &Reader) -> Option<Self> {
        Some(Self {
            bytes,
            #[cfg(windows)]
            answer_to: Some(_reader()?),
        })
    }
}

pub struct PtySession {
    #[cfg(unix)]
    master: Box<dyn MasterPty + Send>,
    #[cfg(windows)]
    master: windows::Console,
    #[cfg(unix)]
    child: Box<dyn Child + Send + Sync>,
    #[cfg(windows)]
    child: windows::Process,
    input: SyncSender<Input>,
    screen: Arc<Mutex<vt100::Parser<Replies>>>,
    io_error: Arc<Mutex<Option<String>>>,
    closing: Arc<AtomicBool>,
    output_finished: Arc<AtomicBool>,
}

/// Recover the normal screen after a TUI has left stale input modes behind.
/// Keep the grid, cursor and scrollback. A new decoder drops a partial escape
/// sequence without completing a truncated title or clipboard write.
pub fn reset_input_modes<C: vt100::Callbacks + Clone>(parser: &mut vt100::Parser<C>) {
    let mut fresh = vt100::Parser::new_with_callbacks(
        NonZeroU16::MIN,
        NonZeroU16::MIN,
        0,
        parser.callbacks().clone(),
    );
    std::mem::swap(parser.screen_mut(), fresh.screen_mut());
    *parser = fresh;
    // Save first: leaving the alternate screen restores the normal screen's
    // saved cursor even when the normal screen was already visible.
    parser.process(b"\x1b7\x1b[?1049l\x1b[?9;1000;1002;1003;1005;1006l");
    // Reset only the emulator. The shell still expects the paste framing
    // it last requested. Keep that state until the child changes mode 2004.
    parser.process(b"\x1b(B\x1b)B\x0f\x1b[?1l\x1b>\x1b[?25h\x1b[0 q\x1b]8;;\x1b\\\x1b[0m\x1b7");
}

/// Drops the output on the screen and above it. As in Orca, the line of the cursor moves to the
/// top: a shell does not print its prompt again.
pub fn clear<C: vt100::Callbacks>(parser: &mut vt100::Parser<C>) {
    let screen = parser.screen_mut();
    screen.set_scrollback(0);
    screen.clear_pictures();
    let (row, column) = screen.cursor_position();
    // Wider than the row, so that it is written as one that does not go on from another.
    let line = screen.rows_formatted(0, u16::MAX).nth(row.into());
    let bytes = format!(
        "\x1b[m\x1b[H\x1b[2J\x1b[3J{}\x1b[1;{}H{}",
        line.unwrap_or_default(),
        column + 1,
        screen.attributes_formatted()
    );
    parser.process_snapshot(bytes.as_bytes());
}

/// What [`PtySession::with_screen_state`] does to the screen before it is captured.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Change {
    ResetInputModes,
    /// Not while a full-screen program shows its own screen, which is not output to drop.
    Clear,
}

#[derive(Clone)]
struct Replies {
    /// The answers to one read of output, in order. They go out together: a program may ask for
    /// every color at once, and only a few inputs can wait.
    answer: Vec<u8>,
    keyboard: Option<KeyboardModes>,
    watch: Watch,
    /// Which cells they take. What they show is not kept here.
    pictures: Pictures,
}

impl Replies {
    fn new(keyboard: bool, view: View, reader: Reader) -> Self {
        let mut pictures = Pictures::default();
        pictures.set_cell(view.cell);
        Self {
            answer: Vec::new(),
            keyboard: keyboard.then(KeyboardModes::default),
            watch: Watch::new(view, reader),
            pictures,
        }
    }

    /// As with the view, only a program that reads key by key asked for it.
    fn tell(&mut self, answer: &str) {
        if !answer.is_empty() && (self.watch.reader)().is_some() {
            self.answer.extend(answer.bytes());
        }
    }
}

impl vt100::Callbacks for Replies {
    fn terminal_reset(&mut self, _: &mut vt100::Screen) {
        if let Some(modes) = &mut self.keyboard {
            *modes = KeyboardModes::default();
        }
        self.watch.forget();
        self.pictures.reset();
    }

    fn picture(&mut self, screen: &mut vt100::Screen, kind: vt100::PictureString, data: Vec<u8>) {
        let answer = self.pictures.print(screen, kind, data);
        self.tell(&answer);
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        self.answer.extend(self.watch.osc(params).bytes());
        self.tell(&self.pictures.osc(params));
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        prefix: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        op: char,
    ) {
        // Applications probe ?u and then device attributes in the same read.
        // The PTY owner must answer both in order, even when the tab is hidden.
        if op == 'u' && second.is_none() {
            if let Some(keyboard) = &mut self.keyboard
                && let Some(flags) = keyboard.command(screen.alternate_screen(), prefix, params)
            {
                self.answer.extend(format!("\x1b[?{flags}u").bytes());
            }
            return;
        }
        let answer = self.pictures.csi(screen, prefix, second, params, op);
        self.tell(&answer);
        if prefix == Some(b'?') {
            self.answer
                .extend(self.watch.csi(second, params, op).bytes());
            return;
        }
        let param = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let reply = match (prefix, param, op) {
            (None, 5, 'n') => b"\x1b[0n".to_vec(),
            (None, 6, 'n') => {
                let (row, col) = screen.cursor_position();
                format!("\x1b[{};{}R", row + 1, col + 1).into_bytes()
            }
            // The 4 is for Sixel.
            (None, 0, 'c') if self.watch.view.cell.is_some() => b"\x1b[?1;2;4c".to_vec(),
            (None, 0, 'c') => b"\x1b[?1;2c".to_vec(),
            _ => return,
        };
        self.answer.extend(reply);
    }
}

impl PtySession {
    /// The child whose executable is attached to this PTY.
    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Whether typed keys go to this process: its group is the one in the foreground.
    #[cfg(unix)]
    pub fn reads(&self, pid: u32) -> bool {
        // SAFETY: only looks up a process.
        let group = unsafe { libc::getpgid(pid as libc::pid_t) };
        group > 0 && self.master.process_group_leader() == Some(group)
    }
    // shortcut: a Windows console names no foreground program, and no agent's hooks run there
    // yet. Find another proof when they do.
    #[cfg(windows)]
    pub fn reads(&self, _: u32) -> bool {
        false
    }

    pub fn open(
        cwd: &Path,
        argv: &[OsString],
        updated: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::open_recording(cwd, argv, |_| Ok(()), updated)
    }

    pub fn open_recording(
        cwd: &Path,
        argv: &[OsString],
        record: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static,
        updated: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::open_recording_with_keyboard(cwd, argv, false, View::default(), record, updated)
    }

    /// Only owners that also publish the negotiated flags should answer probes. A program may
    /// ask for the `view` with its first output.
    pub fn open_recording_with_keyboard(
        cwd: &Path,
        argv: &[OsString],
        keyboard: bool,
        view: View,
        record: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static,
        updated: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::open_masked(cwd, argv, keyboard, view, &[], record, updated)
    }

    /// Mask the literal values of named variables in this worker's environment
    /// before parsing or saving output. Only approved project terminals name any.
    pub fn open_masked(
        cwd: &Path,
        argv: &[OsString],
        keyboard: bool,
        view: View,
        private_names: &[String],
        mut record: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static,
        updated: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let mut mask = secret::Mask::for_names(private_names)?;
        #[cfg(unix)]
        let inherit_cwd = cwd == Path::new(".");
        let command = foreground_command(cwd, argv)?;
        // The user's shell, also as the desktop starts it after a setup script.
        let shell = match argv {
            [] => true,
            [sh, c, _, name] => sh == "/bin/sh" && c == "-c" && name == "sh",
            _ => false,
        };
        let size = pty_size(24, 80, &view);
        let closing = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        let (master, child, mut reader, mut writer) = windows::open(&command, size)?;
        #[cfg(windows)]
        let keys = windows::view::reader(&child, shell);
        #[cfg(unix)]
        let (master, child, mut reader, mut writer, keys) = {
            let cwd = command.get_current_dir().unwrap_or(cwd);
            let mut builder = {
                // portable-pty falls back to HOME if cwd disappears. Fail closed in the child.
                let mut builder = CommandBuilder::new("/bin/sh");
                if inherit_cwd {
                    // The detached worker already holds the launch directory, even across a rename.
                    builder.cwd(".");
                    builder.args(["-c", r#"exec "$@""#, "orca"]);
                    builder.arg(
                        argv.first()
                            .map_or(command.get_program(), |program| program.as_os_str()),
                    );
                } else {
                    builder.cwd("/");
                    builder.args(["-c", r#"cd "$1" || exit 1; shift; exec "$@""#, "orca"]);
                    builder.arg(cwd);
                    builder.arg(command.get_program());
                }
                builder
            };
            builder.args(command.get_args());
            for (key, val) in command.get_envs() {
                if let Some(val) = val {
                    builder.env(key, val);
                }
            }
            builder.env("TERM", "xterm-256color");
            builder.env("COLORTERM", "truecolor");
            let pair = native_pty_system()
                .openpty(size)
                .map_err(io::Error::other)?;
            let (reader, writer, keys) = unix::streams(&*pair.master, &closing)?;
            let child = pair
                .slave
                .spawn_command(builder)
                .map_err(io::Error::other)?;
            (pair.master, child, reader, writer, keys)
        };
        // That shell does not ask. What comes while it reads was printed before by a program that
        // is over, such as `cat`, or comes from one in the background: at its prompt an answer
        // would stand there as if it was typed.
        let shell = child.process_id().filter(|_| shell);
        let keys: Reader = Arc::new(move || keys().filter(|group| shell != Some(*group as u32)));
        #[cfg(windows)]
        let recipient = keys.clone();
        let (input, rx) = mpsc::sync_channel::<Input>(16);
        let parser = vt100::Parser::new_with_callbacks(
            NonZeroU16::new(size.rows).unwrap(),
            NonZeroU16::new(size.cols).unwrap(),
            500,
            Replies::new(keyboard, view, keys),
        );
        let answers = input.clone();
        let screen = Arc::new(Mutex::new(parser));
        let io_error = Arc::new(Mutex::new(None));
        let output_finished = Arc::new(AtomicBool::new(false));
        let session = Self {
            master,
            child,
            input,
            screen: screen.clone(),
            io_error: io_error.clone(),
            closing,
            output_finished: output_finished.clone(),
        };
        let updated = Arc::new(updated);
        let writer_updated = updated.clone();
        let write_error = io_error.clone();
        thread::Builder::new()
            .name("ruca-pty-input".into())
            .spawn(move || {
                for input in rx {
                    #[cfg(windows)]
                    if input.answer_to.is_some() && input.answer_to != recipient() {
                        continue;
                    }
                    match writer.write_all(&input.bytes) {
                        Ok(()) => {}
                        // The program is ending or closed its terminal: what was typed is
                        // lost, but the session ends with the program's own exit code.
                        #[cfg(unix)]
                        Err(err) if err.raw_os_error() == Some(libc::EIO) => {}
                        Err(err) => {
                            *write_error.lock().unwrap() = Some(err.to_string());
                            writer_updated();
                            break;
                        }
                    }
                }
            })?;
        thread::Builder::new()
            .name("ruca-pty-output".into())
            .spawn(move || {
                let mut buf = [0; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(n) => {
                            let mut bytes = if n == 0 {
                                mask.finish()
                            } else {
                                mask.apply(&buf[..n])
                            };
                            if bytes.is_empty() {
                                if n == 0 {
                                    break;
                                }
                                continue;
                            }
                            let mut parser = screen.lock().unwrap();
                            let reset;
                            let cursor = &mut parser.callbacks_mut().watch.cursor;
                            if cursor.is_some_and(ended)
                                && let Some(with) = with_own_cursor(bytes)
                            {
                                *cursor = None;
                                reset = with;
                                bytes = &reset;
                            }
                            let style = parser.screen().cursor_style();
                            parser.process(bytes);
                            let now = parser.screen().cursor_style();
                            let replies = parser.callbacks_mut();
                            if now != style {
                                let set = now != vt100::CursorStyle::Default;
                                replies.watch.cursor =
                                    set.then(|| (replies.watch.reader)()).flatten();
                            }
                            let answer = std::mem::take(&mut replies.answer);
                            if !answer.is_empty()
                                && let Some(answer) = Input::answer(answer, &replies.watch.reader)
                            {
                                let _ = answers.try_send(answer);
                            }
                            if let Err(err) = record(bytes) {
                                *io_error.lock().unwrap() = Some(err.to_string());
                                break;
                            }
                            if n == 0 {
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            *io_error.lock().unwrap() = Some(err.to_string());
                            break;
                        }
                    }
                    updated();
                }
                output_finished.store(true, Ordering::Release);
                updated();
            })?;
        Ok(session)
    }

    pub fn send(&self, input: &[u8]) -> io::Result<()> {
        if input.len() > 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "terminal input exceeds 1 MiB",
            ));
        }
        self.queue(Input::keys(input.to_owned()))
    }

    fn queue(&self, input: Input) -> io::Result<()> {
        self.input.try_send(input).map_err(|err| match err {
            TrySendError::Full(_) => {
                io::Error::new(io::ErrorKind::WouldBlock, "terminal input buffer is full")
            }
            TrySendError::Disconnected(_) => {
                io::Error::new(io::ErrorKind::BrokenPipe, "terminal input closed")
            }
        })
    }

    /// Takes over how the terminal is shown now, and tells a program that follows it. Where the
    /// program does not read its input, nothing changes and this can be tried again.
    pub fn set_view(&self, view: View) -> io::Result<()> {
        let mut parser = self.screen.lock().unwrap();
        let (rows, cols) = parser.screen().size();
        let replies = parser.callbacks_mut();
        let news = replies.watch.news(&view);
        if !news.is_empty()
            && let Some(report) = Input::answer(news.into_bytes(), &replies.watch.reader)
        {
            self.queue(report)?;
        }
        if replies.watch.view.cell != view.cell {
            replies.pictures.set_cell(view.cell);
            // Only the size of a picture depends on it. A Windows console does not tell programs,
            // and would print its screen again.
            if cfg!(unix) {
                let _ = self.master.resize(pty_size(rows.get(), cols.get(), &view));
            }
        }
        replies.watch.view = view;
        Ok(())
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> io::Result<()> {
        let rows = NonZeroU16::new(rows.clamp(1, 200)).unwrap();
        let cols = NonZeroU16::new(cols.clamp(1, 400)).unwrap();
        if self.with_screen(|screen| screen.size()) != (rows, cols) {
            let view = self.screen.lock().unwrap().callbacks().watch.view;
            self.master
                .resize(pty_size(rows.get(), cols.get(), &view))
                .map_err(io::Error::other)?;
            self.screen.lock().unwrap().set_size(rows, cols);
        }
        Ok(())
    }

    pub fn with_screen<T>(&self, f: impl FnOnce(&vt100::Screen) -> T) -> T {
        f(self.screen.lock().unwrap().screen())
    }

    /// Reset the emulator and read its resulting grid under the output lock.
    pub fn reset_input_modes<T>(&self, capture: impl FnOnce(&vt100::Screen) -> T) -> T {
        self.with_screen_state(Some(Change::ResetInputModes), |screen, _| capture(screen))
    }

    /// Capture the screen, keyboard flags and output offset under one lock.
    pub fn with_screen_state<T>(
        &self,
        change: Option<Change>,
        capture: impl FnOnce(&vt100::Screen, Option<u8>) -> T,
    ) -> T {
        let mut parser = self.screen.lock().unwrap();
        match change {
            Some(Change::ResetInputModes) => {
                reset_input_modes(&mut parser);
                let replies = parser.callbacks_mut();
                if let Some(modes) = &mut replies.keyboard {
                    *modes = KeyboardModes::default();
                }
                replies.watch.forget();
            }
            Some(Change::Clear) if !parser.screen().alternate_screen() => clear(&mut parser),
            _ => (),
        }
        let keyboard = parser
            .callbacks()
            .keyboard
            .as_ref()
            .map(|modes| modes.flags(parser.screen().alternate_screen()));
        capture(parser.screen(), keyboard)
    }

    pub fn scroll(&self, delta: isize) {
        let mut parser = self.screen.lock().unwrap();
        let screen = parser.screen_mut();
        screen.set_scrollback(screen.scrollback().saturating_add_signed(delta));
    }

    pub fn status(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
        self.child.try_wait()
    }

    pub fn take_io_error(&self) -> Option<String> {
        self.io_error.lock().unwrap().take()
    }

    pub fn output_finished(&self) -> bool {
        self.output_finished.load(Ordering::Acquire)
    }
}

/// The size that programs read from the terminal, with that of a cell for those that show pictures.
fn pty_size(rows: u16, cols: u16, view: &View) -> PtySize {
    let [width, height] = view
        .cell
        .unwrap_or_default()
        .map(|side| side.round() as u16);
    PtySize {
        rows,
        cols,
        pixel_width: cols.saturating_mul(width),
        pixel_height: rows.saturating_mul(height),
    }
}

/// The output with the user's own cursor back in it. The shell that goes on after a killed editor
/// does not reset it, but may give it a shape of its own, which has to come later. What the
/// program was cut off in ends at the first control character, or is not over yet. A bell can be
/// that end, and would ring behind the reset.
fn with_own_cursor(output: &[u8]) -> Option<Vec<u8>> {
    let at = output.iter().position(|byte| *byte < b' ')?;
    let at = at + usize::from(output[at] == 7);
    Some([&output[..at], b"\x1b[0 q", &output[at..]].concat())
}

/// ConPTY has no Unix-style foreground group. Only speak to one
/// unambiguous raw input client, never to a shell or a background sibling.
#[cfg(any(windows, test))]
fn console_reader(
    clients: &[u32],
    worker: u32,
    root: u32,
    own_shell: bool,
    raw: bool,
    shell: impl Fn(u32) -> Option<bool>,
) -> Option<i32> {
    if !raw || worker == root || !clients.contains(&worker) || !clients.contains(&root) {
        return None;
    }
    let candidate = match (clients.len(), own_shell || shell(root)?) {
        (2, false) => root,
        (3, true) => {
            let other = *clients.iter().find(|&&pid| pid != worker && pid != root)?;
            if shell(other)? {
                return None;
            }
            other
        }
        _ => return None,
    };
    i32::try_from(candidate).ok().filter(|&pid| pid > 1)
}

#[test]
fn a_console_report_has_one_raw_client_and_never_the_shell() {
    let client = |ids: &[u32], own_shell: bool, raw: bool| {
        console_reader(ids, 42, 10, own_shell, raw, |id| match id {
            11 => Some(true),
            12 => None,
            _ => Some(false),
        })
    };
    assert_eq!(client(&[42, 10], false, true), Some(10));
    assert_eq!(client(&[42, 10], true, true), None);
    assert_eq!(client(&[10, 42, 13], true, true), Some(13));
    assert_eq!(client(&[10, 42, 13], true, false), None);
    for ids in [
        &[10, 42, 11][..],
        &[10, 42, 12],
        &[10, 42, 13, 14],
        &[42, 13],
        &[10, 13],
    ] {
        assert_eq!(client(ids, true, true), None, "{ids:?}");
    }
    assert_eq!(client(&[10, 42, 13], false, true), None);
}

/// Whether nothing is left of a process group.
#[cfg(unix)]
fn ended(group: i32) -> bool {
    // SAFETY: without a signal this only looks the group up.
    let found = unsafe { libc::kill(-group, 0) } == 0;
    !found && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(windows)]
fn ended(pid: i32) -> bool {
    windows::view::ended(pid)
}

/// Whether this child has ended. It is not reaped, so its number stays its own, as does that of
/// its group.
#[cfg(unix)]
fn child_over(pid: i32) -> bool {
    // SAFETY: only looks at a child of this process. Where none has ended, the zeros stay.
    unsafe {
        let mut found: libc::siginfo_t = std::mem::zeroed();
        let how = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        libc::waitid(libc::P_PID, pid as libc::id_t, &mut found, how) != 0 || found.si_pid() != 0
    }
}

/// Waits until this is over, but no longer than `most`.
#[cfg(unix)]
fn give(most: std::time::Duration, over: impl Fn() -> bool) {
    let until = std::time::Instant::now() + most;
    while !over() && std::time::Instant::now() < until {
        thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// How long a shell can write down its history once its terminal closes. With what follows, this
/// stays below the time that a stop of the session waits.
#[cfg(unix)]
const SHELL_SAVES: std::time::Duration = std::time::Duration::from_millis(1500);

impl Drop for PtySession {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            #[cfg(unix)]
            let shell = self.child.process_id().map(|pid| pid as i32);
            #[cfg(unix)]
            let mut told = false;
            #[cfg(unix)]
            if let Some(group) = self
                .master
                .process_group_leader()
                .filter(|id| *id > 1 && *id != unsafe { libc::getpgrp() })
            {
                // A foreground job can own a different process group from its shell.
                // Give it a chance to save, then stop programs that ignore the hangup.
                if unsafe { libc::kill(-group, libc::SIGHUP) } == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    told = shell == Some(group);
                    // The terminal can name a group of which nothing is left.
                    let gone = || ended(group) || self.master.process_group_leader() != Some(group);
                    if told {
                        give(SHELL_SAVES, || child_over(group));
                    } else {
                        give(std::time::Duration::from_millis(400), gone);
                    }
                    // The unreaped child reserves its PID. For other groups recheck foreground
                    // ownership before sending another signal to this numeric group ID.
                    if told || !gone() {
                        unsafe { libc::kill(-group, libc::SIGKILL) };
                    }
                }
            }
            // The shell behind a job gets the same time.
            // SAFETY: the unreaped child reserves its number.
            #[cfg(unix)]
            if let Some(shell) = shell.filter(|_| !told)
                && unsafe { libc::kill(shell, libc::SIGHUP) } == 0
            {
                give(SHELL_SAVES, || child_over(shell));
            }
            if self.child.kill().is_ok() {
                // On macOS it ends only once its output was read, so the reader closes after it.
                #[cfg(windows)]
                let _ = self.child.wait();
                // What Ctrl+S holds back is never read: then it ends as the terminal closes.
                #[cfg(unix)]
                let ended = (0..50).any(|_| {
                    let over = !matches!(self.child.try_wait(), Ok(None));
                    if !over {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    over
                });
                #[cfg(unix)]
                if !ended && let Some(pid) = self.child.process_id() {
                    // Nothing else waits for it any more, so the number stays its own.
                    let reap = move || unsafe {
                        libc::waitpid(pid as i32, std::ptr::null_mut(), 0);
                    };
                    let _ = std::thread::Builder::new().spawn(reap);
                }
            }
        }
        self.closing.store(true, Ordering::Release);
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::File;
    use std::mem::MaybeUninit;
    use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};

    pub(super) struct Stream {
        file: File,
        closing: Arc<AtomicBool>,
    }

    pub(super) fn streams(
        master: &dyn MasterPty,
        closing: &Arc<AtomicBool>,
    ) -> io::Result<(Stream, Stream, Reader)> {
        let fd = master
            .as_raw_fd()
            .ok_or_else(|| io::Error::other("PTY master file descriptor unavailable"))?;
        // A subprocess may keep the slave open after its shell exits. Cancellable
        // workers release their own master handles when this pane closes.
        let fd = unsafe { BorrowedFd::borrow_raw(fd) };
        let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
        if flags < 0
            || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let stream = || -> io::Result<Stream> {
            Ok(Stream {
                file: fd.try_clone_to_owned()?.into(),
                closing: closing.clone(),
            })
        };
        let terminal = fd.try_clone_to_owned()?;
        let keys: Reader = Arc::new(move || reads_keys(&terminal));
        Ok((stream()?, stream()?, keys))
    }

    /// The process group in the foreground of the terminal, if it reads it key by key.
    fn reads_keys(terminal: &OwnedFd) -> Option<i32> {
        let mut mode = MaybeUninit::<libc::termios>::uninit();
        // SAFETY: the descriptor is open, and the settings are read only if they were written.
        let mode = unsafe {
            if libc::tcgetattr(terminal.as_raw_fd(), mode.as_mut_ptr()) != 0 {
                return None;
            }
            mode.assume_init()
        };
        // SAFETY: the descriptor is open.
        let group = unsafe { libc::tcgetpgrp(terminal.as_raw_fd()) };
        (mode.c_lflag & libc::ICANON == 0 && group > 1).then_some(group)
    }

    impl Stream {
        fn transfer(
            &mut self,
            events: i16,
            mut transfer: impl FnMut(&mut File) -> io::Result<usize>,
        ) -> io::Result<usize> {
            while !self.closing.load(Ordering::Acquire) {
                match transfer(&mut self.file) {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        let mut poll = libc::pollfd {
                            fd: self.file.as_raw_fd(),
                            events,
                            revents: 0,
                        };
                        if unsafe { libc::poll(&mut poll, 1, 250) } < 0 {
                            let err = io::Error::last_os_error();
                            if err.kind() != io::ErrorKind::Interrupted {
                                return Err(err);
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    result => return result,
                }
            }
            Ok(0)
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.transfer(libc::POLLIN, |f| f.read(buf)) {
                Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(0),
                result => result,
            }
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.transfer(libc::POLLOUT, |f| f.write(buf))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[test]
fn a_keyboard_reply_echoed_by_the_child_is_not_another_query() {
    let bytes = b"\x1b[?u\x1b[?0u\x1b[>3u\x1b[?00u\x1b[?u\x1b[?3u\x1b[c";
    for chunk in 1..=bytes.len() {
        let mut parser = vt100::Parser::new_with_callbacks(
            NonZeroU16::MIN,
            NonZeroU16::MIN,
            0,
            Replies::new(true, View::default(), Arc::new(|| None)),
        );
        for part in bytes.chunks(chunk) {
            parser.process(part);
        }
        let answer = String::from_utf8_lossy(&parser.callbacks().answer);
        assert_eq!(answer, "\x1b[?0u\x1b[?3u\x1b[?1;2c");
    }
}

#[test]
fn keyboard_queries_keep_control_and_text_boundaries_across_reads() {
    let mut parser = vt100::Parser::new_with_callbacks(
        NonZeroU16::MIN,
        NonZeroU16::new(20).unwrap(),
        0,
        Replies::new(true, View::default(), Arc::new(|| None)),
    );
    // Ordinary text and an OSC title can also contain "?u". Only VTE
    // dispatches a query. NUL inside a CSI does not end its parameter.
    for &byte in "한?u\x1b]2;?u\x07\x1b[?\0u\x1b[?0\0u\x1b[>8u\x1b[?u끝".as_bytes() {
        parser.process(&[byte]);
    }
    assert_eq!(parser.screen().contents(), "한?u끝");
    assert_eq!(parser.callbacks().answer, b"\x1b[?0u\x1b[?8u");
}

#[test]
fn the_user_s_cursor_comes_back_between_two_sequences() {
    for (output, expected) in [
        ("\x1b[5 q$ ", Some("\x1b[0 q\x1b[5 q$ ")),
        // The first read ended in a color.
        ("1mred\r\n$ ", Some("1mred\x1b[0 q\r\n$ ")),
        // Or in a title.
        ("tle\x07$ ", Some("tle\x07\x1b[0 q$ ")),
        ("한", None),
    ] {
        let expected = expected.map(|text| text.as_bytes().to_vec());
        assert_eq!(with_own_cursor(output.as_bytes()), expected);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn native_shell_keeps_the_platform_and_distinct_prompt_icons() -> io::Result<()> {
        // Powerlevel10k uses uname for its OS segment. The Apple and Linux
        // icons in Nerd Font mode must survive the PTY as distinct code points.
        #[cfg(target_os = "macos")]
        let (shell, flags, kernel) = ("/bin/zsh", "-fc", "Darwin");
        #[cfg(target_os = "linux")]
        let (shell, flags, kernel) = ("/bin/sh", "-c", "Linux");
        let icons = "\u{f179} \u{f17c}";
        // Start the right prompt at column 72 of the default 80-column PTY.
        let clock = "\u{e0b2}\u{f017} 12:34";
        let argv = [
            shell.into(),
            flags.into(),
            r#"printf '%s|%s|%s|%s\033[1;72H%s' "$(uname)" "$TERM" "$COLORTERM" "$1" "$2""#.into(),
            "prompt".into(),
            icons.into(),
            clock.into(),
        ];
        let dir = tempfile::tempdir()?;
        let (updates, updated) = mpsc::channel();
        let mut session = PtySession::open(dir.path(), &argv, move || {
            let _ = updates.send(());
        })?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session.output_finished() {
            updated
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("shell did not finish publishing its prompt");
        }
        assert_eq!(session.child.wait()?.exit_code(), 0);
        assert_eq!(
            session.with_screen(|s| s.contents_between(0, 0, 0, 71)),
            format!("{kernel}|xterm-256color|truecolor|{icons}")
        );
        assert_eq!(
            session.with_screen(|s| s.contents_between(0, 71, 0, 79)),
            clock
        );
        Ok(())
    }

    #[test]
    fn interactive_child_sees_tty_resize_and_input() {
        let (updates, updated) = mpsc::channel();
        let mut session = PtySession::open(Path::new("/"), &[
            "/bin/sh".into(), "-c".into(),
            r#"test -t 0 && test -t 1 && stty -echo && echo READY && IFS= read -r input && stty size && printf 'reply=%s' "$input" && exit 17"#.into(),
        ], move || { let _ = updates.send(()); }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let wait = |session: &PtySession, text: &str| {
            while !session.with_screen(|s| s.contents().contains(text)) {
                updated
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("PTY output");
            }
        };
        wait(&session, "READY");
        session.resize(32, 96).unwrap();
        session.send(b"hello world\r").unwrap();
        wait(&session, "reply=hello world");
        assert!(session.with_screen(|s| s.contents().contains("32 96")));
        assert_eq!(session.child.wait().unwrap().exit_code(), 17);
    }

    #[test]
    fn a_program_that_still_prints_ends_with_its_terminal() {
        let print = "while :; do echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done";
        let argv = ["/bin/sh".into(), "-c".into(), print.into()];
        let (updates, updated) = mpsc::channel();
        let session = PtySession::open(Path::new("/"), &argv, move || {
            let _ = updates.send(());
        })
        .unwrap();
        updated.recv_timeout(Duration::from_secs(10)).unwrap();
        let (gone, ended) = mpsc::channel();
        thread::spawn(move || {
            drop(session);
            gone.send(()).unwrap();
        });
        ended.recv_timeout(Duration::from_secs(20)).unwrap();
    }

    #[test]
    fn a_program_whose_output_is_held_ends_with_its_terminal() {
        let print = "while :; do echo x; sleep 0.1; done";
        let argv = ["/bin/sh".into(), "-c".into(), print.into()];
        let (updates, updated) = mpsc::channel();
        let session = PtySession::open(Path::new("/"), &argv, move || {
            let _ = updates.send(());
        })
        .unwrap();
        updated.recv_timeout(Duration::from_secs(60)).unwrap();
        // Ctrl+S: the terminal holds what is printed from then on.
        session.send(b"\x13").unwrap();
        thread::sleep(Duration::from_millis(500));
        let pid = session.process_id().unwrap() as i32;
        let (gone, ended) = mpsc::channel();
        thread::spawn(move || {
            drop(session);
            gone.send(()).unwrap();
        });
        ended.recv_timeout(Duration::from_secs(60)).unwrap();
        // Nothing is left of it, not even an entry that waits to be asked after.
        let until = Instant::now() + Duration::from_secs(60);
        // SAFETY: without a signal this only looks the process up.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(Instant::now() < until, "the program goes on");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_shell_can_save_its_history_as_its_terminal_closes() {
        let trap = r#"trap 'sleep 0.5; echo saved >"$0"; exit' HUP"#;
        let rest = "while :; do sleep 0.05; done";
        for script in [
            format!("{trap}; echo READY; {rest}"),
            // Behind a job with a group of its own.
            format!("set -m; {trap}; /bin/sh -c 'echo READY; exec sleep 100'; {rest}"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("history");
            let argv = [
                "/bin/sh".into(),
                "-c".into(),
                script.into(),
                file.clone().into(),
            ];
            let session = PtySession::open(Path::new("/"), &argv, || {}).unwrap();
            let until = Instant::now() + Duration::from_secs(60);
            while !session.with_screen(|s| s.contents().contains("READY")) {
                assert!(Instant::now() < until, "the shell did not start");
                thread::sleep(Duration::from_millis(10));
            }
            drop(session);
            assert_eq!(std::fs::read_to_string(file).unwrap(), "saved\n");
        }
    }

    #[test]
    fn programs_that_ignore_the_hangup_end_while_a_stop_still_waits() {
        let deaf = r#"trap "" HUP; echo "pid=$$;"; while :; do sleep 0.05; done"#;
        for script in [
            deaf.to_owned(),
            format!("set -m; trap '' HUP; /bin/sh -c '{deaf}'; {deaf}"),
        ] {
            let argv = ["/bin/sh".into(), "-c".into(), script.into()];
            let session = PtySession::open(Path::new("/"), &argv, || {}).unwrap();
            let until = Instant::now() + Duration::from_secs(60);
            let job: i32 = loop {
                let shown = session.with_screen(|s| s.contents());
                let pid = shown
                    .split_once("pid=")
                    .and_then(|(_, pid)| pid.split_once(';'));
                if let Some((pid, _)) = pid {
                    break pid.parse().unwrap();
                }
                assert!(Instant::now() < until, "the program did not start");
                thread::sleep(Duration::from_millis(10));
            };
            let shell = session.process_id().unwrap() as i32;
            let closed = Instant::now();
            drop(session);
            let took = closed.elapsed();
            // `Store::stop_exact` waits this long, and for more than this.
            assert!(took < Duration::from_secs(5), "{took:?}");
            for pid in [shell, job] {
                // SAFETY: without a signal this only looks the process up.
                while unsafe { libc::kill(pid, 0) } == 0 {
                    assert!(Instant::now() < until, "a program goes on");
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
}
