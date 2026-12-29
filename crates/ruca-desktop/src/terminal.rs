mod agent_chat;
mod agent_state;
mod braille;
mod cells;
pub(crate) mod claude_panel;
mod context;
mod contrast;
mod cursor;
pub(crate) mod feel;
mod following;
mod fonts;
pub(crate) mod image_paste;
pub(crate) use image_paste::{finish_paste_frame, install_image_paste};
mod keyboard;
mod ligatures;
mod links;
#[cfg(all(test, unix))]
mod live;
pub(crate) mod opening;
mod pictures;
pub(crate) mod preview;
mod prompt_title;
mod search;
mod selection;
mod session_title;
mod work;
use crate::job::Job;
use crate::shortcuts;
use crate::terminal_session::{Attachment, Copied};
use crate::theme;
pub(crate) use agent_state::{AgentSession, LAPSE};
pub(crate) use claude_panel::open_regular;
use eframe::egui::{self, Color32, Event, FontId, Key, Modifiers, Pos2, Rect, Ui, Vec2};
pub(crate) use feel::Feel;
pub(crate) use session_title::{clean as clean_title, home_folder};
pub(crate) use work::{Work, tells_work};

pub(crate) use fonts::{Ligatures, MONO, font_preview, primary_family, register_fonts};
pub(crate) use ligatures::{MAX_RUN, Shaper, Style, has_ligatures};
pub(crate) use links::{
    Place as LinkedPlace, Position as SourcePosition, Source, Workspace as LinkWorkspace,
    diagnostic as source_diagnostic,
};
use ruca_sessions::agent_report::State;
use ruca_terminal::agents::Agent;
use ruca_terminal::{Color, MouseProtocolEncoding, MouseProtocolMode, Screen, paste};
use search::Found;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// A session that printed this recently counts as at work.
pub(crate) const WORKING: Duration = Duration::from_millis(2500);

type CellPos = (u16, u16);

/// A cell by its row counted from the first one printed, so that it stays on its text as rows
/// scroll away.
type Place = (usize, u16);

struct Chip {
    path: std::path::PathBuf,
    preview: Option<egui::TextureHandle>,
}

pub struct Terminal {
    session: Attachment,
    /// Its session is still read: all the rest only stands for it.
    opening: Option<opening::Opening>,
    /// Where the paths it printed lead.
    paths: links::Paths,
    /// Only a known Continue in CLI handoff can supply this provider ID.
    pub(crate) provider_session: Option<ruca_sessions::Uuid>,
    linked_chat: Option<Box<agent_chat::LinkedChat>>,
    /// Its worker can hand a chat message to an agent that was started by hand.
    takes_messages: bool,
    claude_panel: Option<Box<claude_panel::Notice>>,
    session_title: Option<Box<session_title::Follow>>,
    /// The conversation the agent last said it has open.
    told: Option<ruca_sessions::Uuid>,
    /// Set while the program still has the conversation its command named.
    conversation: bool,
    typed: session_title::Typed,
    /// Made from the conversation's first prompt sent here.
    prompt: Option<String>,
    /// What it was asked first, for the window to name an unnamed workspace after.
    asked: work::Asked,
    /// The comments that prompt quotes, until the agent is there to read it.
    quoted: Option<crate::pulls::Held>,
    /// The program the session was started with.
    pub title: String,
    /// The name the user gave the pane, shown in place of the program's.
    pub name: Option<String>,
    /// The name while it is typed in the pane's bar.
    pub naming: Option<String>,
    /// The pane takes the whole tab; the others of its split wait behind it.
    pub expanded: bool,
    /// Where the session runs: relative paths it prints resolve against this.
    cwd: std::path::PathBuf,
    /// When the session was started, which orders panes of the same name.
    pub created_ms: u64,
    /// The find bar's text while the bar is open.
    pub find: Option<String>,
    pub(crate) find_focus: bool,
    /// The command the session was started with here; `None` for one found running.
    argv: Option<Vec<OsString>>,
    /// What that command found in its environment beside the usual.
    variables: Vec<(OsString, OsString)>,
    /// The last pass it was drawn in.
    drawn: Option<u64>,
    /// As of the last frame it was shown.
    pub ended: bool,
    /// Its agent says it works, or else the session is printing: a program is at work in it.
    pub working: bool,
    /// Its agent asks for permission or an answer, and nobody has typed since.
    pub waiting: bool,
    reported: agent_state::Reported,
    /// It went quiet while out of sight: it holds output nobody has looked at.
    pub unseen: bool,
    /// Its program rang the bell, and nobody has clicked or typed in it since.
    pub rung: bool,
    /// It rang or its agent finished, and nobody has used it since: Orca's Terminal attention.
    pub attention: bool,
    /// When its program last went quiet, while it stays so: what Orca's cache timer counts from.
    pub idle_since: Option<Instant>,
    /// When it last began to work, finished or asked, if that is known.
    pub changed_ms: Option<u64>,
    shown_at: Option<Instant>,
    pub focused: bool,
    /// Keep the tab's choice while a sidebar, popup or other group has the keyboard.
    pub last_active: bool,
    focus: bool,
    /// Its edge lights up when next drawn: it took the keyboard without a click in it.
    pub flash: bool,
    selection: Option<(Place, Place)>,
    drag: Option<selection::Drag>,
    /// The cell last reported to a program that follows a drag.
    dragged: Option<CellPos>,
    preedit: String,
    keyboard: keyboard::Keyboard,
    feel: feel::State,
    /// A preview of the pane draws them too.
    pictures: std::cell::RefCell<pictures::Shown>,
    error: Option<String>,
    /// What the error's row asked for: true runs the command again, false closes the pane.
    pub retry: Option<bool>,
    /// Orca's line over a pane that came back, or started fresh in place of one, and when.
    pub note: Option<(&'static str, Instant)>,
    /// Recent pasted and dropped images, newest last.
    images: Vec<Chip>,
    /// Pictures whose paths were typed, which are still read.
    previews: Vec<Job<Vec<std::path::PathBuf>>>,
    pasted: Option<Box<image_paste::Images>>,
    /// Orca's search choices: Case sensitive and Regex.
    pub find_case: bool,
    pub find_regex: bool,
    /// The lines that match, for the text, choices and output they were found in.
    found: Option<Found>,
    /// The match the search is on, by its place among them.
    find_at: Option<usize>,
}

/// Shells by the name their process goes by.
const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "tcsh",
    "csh",
    "nu",
    "pwsh",
    "powershell",
    "elvish",
    "xonsh",
];

/// The shell a title names and nothing more, such as `zsh` or `-bash` or `/bin/sh`.
fn bare_shell(title: &str) -> Option<&str> {
    let name = title.trim().trim_start_matches('-');
    let name = name.rsplit('/').next().unwrap_or(name);
    SHELLS.contains(&name).then_some(name)
}

/// Whether this file is a shell, by its name or because it is the user's own.
fn is_shell(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // `zsh-5.9`, and `bash (deleted)` once an update replaced it.
    bare_shell(name.split(['-', ' ']).next().unwrap_or_default()).is_some()
        || ruca_terminal::default_shell()
            .canonicalize()
            .is_ok_and(|own| own == path)
}

/// Orca's stripLeadingShellSpinner: the glyph or `* ` a program puts before its title goes.
pub(crate) fn strip_spinner(title: &str) -> &str {
    let title = title.trim();
    if let Some(rest) = title.strip_prefix("* ") {
        return rest.trim();
    }
    title
        .trim_start_matches(|c: char| {
            matches!(
                c,
                '\u{2733}' | '\u{2726}' | '\u{23F2}' | '\u{25C7}' | '\u{270B}' | '\u{25B2}'
            ) || ('\u{2800}'..='\u{28FF}').contains(&c)
                || ('\u{25D0}'..='\u{25D3}').contains(&c)
        })
        .trim()
}

/// Orca's pane header title and the line beside it: the name the user gave, else a title the
/// program set that says more than its shell or the agent's name, else the agent, else the
/// folder. Beside it the agent, or for a shell its folder then the shell, unless that is the
/// title already.
pub(crate) fn header_title(
    name: Option<&str>,
    set: &str,
    agent: Option<&str>,
    folder: &str,
    program: &str,
) -> (String, String) {
    let set = strip_spinner(set);
    let agent_name = agent.map(crate::onboarding::named);
    let says_more = |title: &str| {
        let lower = title.to_lowercase();
        let numbered = lower
            .strip_prefix("terminal")
            .is_some_and(|rest| rest.is_empty() || rest.trim_start().parse::<u32>().is_ok());
        !title.is_empty()
            && bare_shell(title).is_none()
            && !numbered
            && agent.is_none_or(|id| lower != id)
    };
    let title = name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| says_more(set).then(|| set.to_owned()))
        .or_else(|| agent_name.clone())
        .or_else(|| (!folder.is_empty()).then(|| folder.to_owned()))
        .unwrap_or_else(|| "Terminal".to_owned());
    let shell = bare_shell(program).or(bare_shell(set)).unwrap_or("");
    let beside = match &agent_name {
        Some(agent) => vec![agent.as_str()],
        None => vec![folder, shell],
    };
    let beside = beside
        .into_iter()
        .find(|line| !line.is_empty() && !line.eq_ignore_ascii_case(&title))
        .unwrap_or_default()
        .to_owned();
    (title, beside)
}

/// What a terminal is drawn on: the terminal theme's background, or the app's.
pub fn background(ctx: &egui::Context) -> egui::Color32 {
    match theme::terminal_prefs(ctx).palette {
        Some(palette) => rgb(palette.background),
        None => theme::palette(ctx).background,
    }
}

/// Orca's empty prompt line: the cursor is behind the sign that ends a prompt, with nothing after
/// it. PowerShell goes on with a command behind `>>`.
fn at_empty_prompt(screen: &Screen) -> bool {
    let (row, column) = screen.cursor_position();
    let line = |width| screen.rows(0, width).nth(row.into()).unwrap_or_default();
    let (before, all) = (line(column), line(u16::MAX));
    let before = before.trim_end();
    before == all.trim_end() && before.ends_with(['>', '$', '#', '%']) && !before.ends_with(">>")
}

impl Terminal {
    pub fn open(
        sessions: &ruca_sessions::Store,
        workspace: &Path,
        cwd: &Path,
        argv: &[OsString],
        variables: &[(OsString, OsString)],
        scrollback: usize,
    ) -> io::Result<Self> {
        let named = session_title::with_id(argv);
        let launch = named.as_deref().unwrap_or(argv);
        let mut terminal = Self::attach_with_scrollback(
            sessions.start_for_desktop(
                workspace,
                cwd,
                launch,
                variables,
                &ruca_workspace::program::path()?,
            )?,
            scrollback,
        )?;
        // Started again, it is a new conversation and needs another ID.
        terminal.started_with(argv);
        terminal.variables = variables.to_vec();
        terminal.session_title = session_title::Follow::launched(launch);
        Ok(terminal)
    }

    pub(crate) fn started_with(&mut self, argv: &[OsString]) {
        self.argv = Some(argv.to_vec());
        self.conversation = !argv.is_empty();
        self.prompt = ruca_terminal::agents::prompt(argv).and_then(prompt_title::derive);
        self.launched_for(argv);
    }

    /// The startup directory comes from the session record, independent of OSC 7 reports.
    pub(crate) fn startup_cwd(&self) -> &Path {
        &self.cwd
    }

    /// The same for the agent of a chat that was started here to go on with it.
    pub(crate) fn started_with_chat(mut self) -> Self {
        self.conversation = true;
        self
    }

    /// The variables that `argv` needs if it is the command of this terminal, started again.
    pub(crate) fn variables_for(&self, argv: &[OsString]) -> Vec<(OsString, OsString)> {
        if self.argv.as_deref() == Some(argv) {
            self.variables.clone()
        } else {
            vec![]
        }
    }

    /// The command that starts the session again.
    pub fn restart_argv(&self, agents: &[Agent]) -> Vec<OsString> {
        restart_argv(self.argv.as_deref(), &self.title, agents)
    }
    #[cfg(test)]
    pub(super) fn attach(session: ruca_sessions::Session) -> io::Result<Self> {
        Self::attach_with_scrollback(session, crate::terminal_session::DEFAULT_SCROLLBACK)
    }

    pub(super) fn attach_with_scrollback(
        session: ruca_sessions::Session,
        rows: usize,
    ) -> io::Result<Self> {
        let info = session.info()?;
        let source = session.terminal_chat().ok().flatten();
        let takes_messages = session.typed_line().is_ok_and(|line| line.is_some());
        let session = Attachment::new(session, rows, &info.cwd)?;
        Ok(Self {
            provider_session: source.map(|s| s.thread()),
            linked_chat: source.map(agent_chat::LinkedChat::new),
            takes_messages,
            session_title: source
                .and_then(|s| session_title::Follow::new(s.provider(), s.thread())),
            ..Self::over(session, info.cwd, info.created_ms, info.title)
        })
    }

    fn over(session: Attachment, cwd: std::path::PathBuf, created_ms: u64, title: String) -> Self {
        Self {
            cwd,
            created_ms,
            opening: None,
            find: None,
            find_focus: false,
            title,
            name: None,
            naming: None,
            expanded: false,
            session,
            paths: Default::default(),
            provider_session: None,
            linked_chat: None,
            takes_messages: false,
            claude_panel: None,
            session_title: None,
            told: None,
            conversation: false,
            typed: Default::default(),
            prompt: None,
            asked: work::Asked::Over,
            quoted: None,
            argv: None,
            variables: vec![],
            ended: false,
            working: false,
            waiting: false,
            reported: Default::default(),
            unseen: false,
            rung: false,
            attention: false,
            idle_since: None,
            changed_ms: None,
            shown_at: None,
            focused: false,
            last_active: false,
            focus: true,
            flash: false,
            selection: None,
            drag: None,
            drawn: None,
            dragged: None,
            preedit: String::new(),
            keyboard: keyboard::Keyboard::default(),
            feel: Default::default(),
            pictures: Default::default(),
            error: None,
            retry: None,
            note: None,
            images: vec![],
            previews: vec![],
            pasted: None,
            find_case: false,
            find_regex: false,
            found: None,
            find_at: None,
        }
    }
    pub(crate) fn set_scrollback_rows(&mut self, rows: usize) {
        if self.session.set_scrollback_rows(rows) > 0 {
            // Search results are indexed relative to the oldest retained row.
            self.found = None;
            self.find_at = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn scrollback_capacity(&self) -> usize {
        self.session.with_screen(Screen::scrollback_capacity)
    }

    pub(super) fn stop(&self) -> io::Result<()> {
        self.session.with(|session| session.stop())
    }
    /// A session keeps its input widget as the surrounding panel moves or collapses.
    pub(crate) fn input_id(&self) -> egui::Id {
        let name = if self.keeps_chat() {
            "terminal-chat-input"
        } else {
            "terminal-input"
        };
        egui::Id::new((name, self.id()))
    }

    /// An inactive strip can also be visible while its terminal finishes starting.
    pub(crate) fn defer_focus(&mut self) {
        self.keyboard.clear();
        self.focus = false;
    }

    /// Takes the keyboard the next time the terminal is shown.
    pub fn grab_focus(&mut self) {
        self.focus = true;
    }

    pub fn grabs_focus(&self) -> bool {
        self.focus
    }

    /// The name the user gave the pane, else the conversation's own title, else one made from
    /// its first prompt.
    fn given_title(&self) -> Option<&str> {
        let own = prompt_title::program_names(self.agent(), self.session.window_title());
        let prompt = self.prompt.as_deref().filter(|_| !self.ended && !own);
        self.name.as_deref().or(self.session_title()).or(prompt)
    }

    /// What the pane is called: the title given above, else the title its program set, else the
    /// program.
    pub fn label(&self) -> &str {
        let set = Some(self.session.window_title()).filter(|title| !title.is_empty());
        self.given_title().or(set).unwrap_or(&self.title)
    }

    /// Orca's pane header: the pane's title and the line beside it.
    pub fn header(&self) -> (String, String) {
        let folder = self.reported_dir().unwrap_or_else(|| self.cwd.clone());
        let folder = folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        header_title(
            self.given_title(),
            self.session.window_title(),
            self.agent(),
            &folder,
            &self.title,
        )
    }

    /// What Orca's strip calls the pane's tab: its header title, and whether that is only the
    /// folder a plain shell runs in, which another tab may share.
    pub fn tab_name(&self) -> (String, bool) {
        let (title, _) = self.header();
        let folder = self.name.is_none()
            && self.agent().is_none()
            && self
                .reported_dir()
                .unwrap_or_else(|| self.cwd.clone())
                .file_name()
                .is_some_and(|name| name.to_string_lossy() == title);
        (title, folder)
    }

    /// The id of the agent the session runs, such as `claude`, when it runs one.
    pub fn agent(&self) -> Option<&'static str> {
        let program = self
            .argv
            .as_deref()
            .and_then(ruca_terminal::agents::program);
        program
            .and_then(ruca_terminal::agents::agent_id)
            .or_else(|| ruca_terminal::agents::agent_id(std::ffi::OsStr::new(&self.title)))
    }

    /// Whether there is output of this pane to clear. The other screen of a full-screen
    /// program keeps none, and what it shows is the program's.
    pub fn can_clear(&self) -> bool {
        !self.ended && !self.chat_visible() && !self.session.with_screen(Screen::alternate_screen)
    }

    /// `terminal.clear`: drops the output kept in the pane, but for the line of the cursor.
    pub fn clear(&mut self) {
        self.arrive(true);
        if !self.can_clear() {
            return;
        }
        self.selection = None;
        self.drag = None;
        self.found = None;
        self.find_at = None;
        let mut done = self.session.clear();
        if self.redraws() {
            done = done.and(self.session.send(b"\x0c"));
        }
        if let Err(err) = done {
            self.error = Some(err.to_string());
        }
    }

    /// Whether what reads the keys is known to answer Control+L by drawing its screen again, and
    /// to do nothing else: Claude Code, Codex, and the pane's shell while it runs no program.
    /// Droid lets its agent do more on that key, another one opens a dialog, and `cat` or a
    /// password prompt would take it for a part of the text.
    fn redraws(&self) -> bool {
        // Line editors and agents have pastes framed while they read what is typed.
        let framed = self.session.with_screen(Screen::bracketed_paste);
        if let Some(agent) = self.running_agent() {
            return framed && matches!(agent, "claude" | "codex");
        }
        // Bash 3.2, which macOS has, and PowerShell do not ask for that.
        let prompt = || {
            ["bash", "powershell.exe"]
                .iter()
                .any(|shell| ruca_terminal::default_shell().ends_with(shell))
                && self.session.with_screen(at_empty_prompt)
        };
        self.title == "Shell" && (framed || prompt()) && self.runs_nothing()
    }

    /// Whether the pane's program is known to have started none that still runs.
    fn runs_nothing(&self) -> bool {
        self.session
            .with(|session| session.inspect_process(true))
            .is_ok_and(|process| process.child_process_evidence == "no-children")
    }

    /// Whether nobody but the pane's shell reads what is pasted. One that became another program,
    /// as with `exec tmux` in its start file, is no shell any more.
    fn only_shell_left(&self) -> bool {
        let program = || {
            self.session
                .with(|session| Ok(ruca_sessions::resources::own_program(session)))
                .ok()
                .flatten()
        };
        self.title == "Shell" && self.runs_nothing() && program().is_none_or(|path| is_shell(&path))
    }

    /// Orca's Set Title: the title in a field, unless it is being edited already.
    pub fn edit_title(&mut self) {
        if self.naming.is_none() {
            self.naming = Some(self.header().0);
        }
    }

    /// Whether a text field is a part of this pane: the message of its chat or its search.
    pub(crate) fn owns_field(&self, field: egui::Id) -> bool {
        let input = self.input_id();
        field == input
            || ["find", "chat-find"]
                .iter()
                .any(|find| field == input.with(find))
    }

    pub(super) fn reset_input_modes(&mut self) {
        self.arrive(true);
        self.keyboard.clear();
        self.dragged = None;
        self.preedit.clear();
        self.selection = None;
        self.drag = None;
        self.found = None;
        self.find_at = None;
        if let Err(error) = self.session.reset_input_modes() {
            self.error = Some(error.to_string());
        }
    }

    /// What the user sent, by a key, a paste, a drop or a command of the window: the pane goes
    /// to its newest output, where the result appears.
    fn send_input(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.type_in(bytes)?;
        self.feel.sent = true;
        Ok(())
    }

    fn type_in(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.reported.typed = Some(Instant::now());
        self.note_input(bytes);
        if let Some(images) = &mut self.pasted
            && let Some(result) = images.defer(bytes)
        {
            return result;
        }
        self.session.send(bytes)
    }

    /// What `ruca terminal send` types, in one write. As in Orca, text goes to the program as
    /// it is, except a prompt submitted to an agent: that is pasted, so its lines stay
    /// together and it cannot press other keys.
    pub(crate) fn type_from_cli(
        &mut self,
        text: &str,
        enter: bool,
        interrupt: bool,
    ) -> io::Result<()> {
        let prompt = enter && !interrupt && !text.is_empty() && self.agent().is_some();
        let mut bytes = if prompt {
            paste(text, self.session.with_screen(|s| s.bracketed_paste()))
        } else {
            text.as_bytes().to_vec()
        };
        if enter {
            bytes.push(b'\r');
        }
        if interrupt {
            bytes.push(3);
        }
        // Another program sent it: whoever reads further up here stays there.
        let sent = self.type_in(&bytes);
        self.work_is_not_the_user_s();
        sent
    }

    /// The pane that requested a paste owns its image, including in a split.
    pub(crate) fn request_paste(&mut self, ctx: &egui::Context) {
        if self.ended || self.chat_visible() {
            return;
        }
        // A platform text paste arrives on a later frame. Transfer focus now
        // so a sibling drawn first cannot also receive the text.
        ctx.memory_mut(|memory| memory.request_focus(self.input_id()));
        self.grab_focus();
        if self.explicit_image(ctx) {
            return;
        }
        // This pane was maybe drawn without the keyboard, but takes copied files too.
        image_paste::arm(ctx, self.input_id());
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }

    /// Types a command into the session and runs it.
    pub fn run(&mut self, command: &str) {
        self.arrive(true);
        if let Err(err) = self.send_input(format!("{command}\r").as_bytes()) {
            self.error = Some(err.to_string());
        }
    }
    /// Types a quick command's text: pasted whole, so a prompt of several lines stays one, then
    /// Enter when it asks for it.
    pub fn quick(&mut self, text: &str, enter: bool) {
        if enter && !text.contains('\n') {
            self.run(text);
            return;
        }
        self.paste(text);
        if enter && let Err(err) = self.send_input(b"\r") {
            self.error = Some(err.to_string());
        }
    }

    /// Only the terminal under an internal file drop may receive these
    /// words. Reject the whole drop if a name could type a control key.
    pub(crate) fn paste_paths(
        &mut self,
        root: &Path,
        paths: &[std::path::PathBuf],
    ) -> io::Result<()> {
        let words = drop_words(root, paths)?;
        self.arrive(true);
        let bracketed = self.session.with_screen(|s| s.bracketed_paste());
        self.send_input(&paste(&words, bracketed))
    }

    /// Types the full paths of files from another app, dropped here or copied there. One whose
    /// name is not safe to type is left out, and the others go.
    fn type_files(&mut self, ctx: &egui::Context, paths: &[std::path::PathBuf]) {
        let words: Vec<String> = paths.iter().filter_map(|path| safe_word(path)).collect();
        self.error = (words.len() < paths.len()).then(|| {
            "A path was not typed: its name holds characters that are not safe in a shell.".into()
        });
        self.preview_images(ctx, paths);
        if !words.is_empty() {
            self.paste(&(words.join(" ") + " "));
        }
    }

    /// Pastes text at the program's prompt without running it.
    pub fn paste(&mut self, text: &str) {
        self.arrive(true);
        let bracketed = self.session.with_screen(|s| s.bracketed_paste());
        if let Err(err) = self.send_input(&paste(text, bracketed)) {
            self.error = Some(err.to_string());
        }
    }

    pub fn id(&self) -> ruca_sessions::Uuid {
        self.session.id()
    }

    pub(crate) fn last_output(&self) -> Option<Instant> {
        self.session.output_at
    }

    /// It is on screen. Behind another program's window nobody sees what happens in it.
    fn look(&mut self, ctx: &egui::Context) {
        if crate::status_bar::foreground(ctx) {
            self.shown_at = Some(Instant::now());
            self.unseen = false;
        }
    }

    /// Reads what the session printed since the last look, shown or not, and tells whether a
    /// program is at work in it. Reports an agent that finished, or without its word a session
    /// that just went quiet, out of sight.
    pub fn poll(&mut self) -> bool {
        self.finish_image();
        match self.follow() {
            Ok(exit) => self.ended = exit.is_some(),
            Err(err) => self.error = Some(err.to_string()),
        }
        let reported = self.reported();
        let began = matches!(reported, Some((state, true)) if state != State::Idle);
        if began {
            self.set_to_work();
        }
        self.let_go();
        let working = match reported {
            Some((state, _)) => state == State::Working,
            None => {
                let printed = self.session.output_at;
                !self.ended && printed.is_some_and(|at| at.elapsed() < WORKING)
            }
        };
        let seen = self.shown_at.is_some_and(|at| at.elapsed() < WORKING);
        let finished = !seen
            && match reported {
                Some((state, new)) => new && state == State::Done,
                None => self.working && !working,
            };
        let waiting = matches!(reported, Some((State::Waiting, _)));
        if waiting && !self.waiting && matches!(reported, Some((_, true))) {
            self.ask();
            self.unseen |= !seen;
        }
        let moved = (working, waiting) != (self.working, self.waiting);
        self.waiting = waiting;
        // Told once: the pane stays unseen until someone looks at it.
        let news = finished && !self.unseen;
        self.time_news(news, moved, reported);
        if working {
            self.idle_since = None;
        } else if self.working {
            self.idle_since = Some(Instant::now());
        }
        self.working = working;
        self.unseen |= finished;
        news
    }

    /// Reads new output and keeps the selection on the text it was made on.
    fn follow(&mut self) -> io::Result<Option<String>> {
        let place = |s: &Screen| (s.size(), s.alternate_screen(), s.scrolled_rows());
        let before = self.session.with_screen(place);
        // Rows that left the screen do not change any more.
        let text = self.text_since(before.2);
        let status = self.session.status();
        self.pictures.get_mut().forget();
        let after = self.session.with_screen(place);
        if before != after {
            let (selection, drag) = (self.selection.take(), self.drag.take());
            if (before.0, before.1) == (after.0, after.1)
                && let Some(up) = after.2.checked_sub(before.2)
            {
                self.drag = drag;
                if let Some((from, to)) = selection {
                    // Rows below a part of the screen that scrolls stand still.
                    let kept = [0, up]
                        .into_iter()
                        .filter(|up| *up == 0 || from.0 >= before.2)
                        .find(|up| {
                            self.selection = Some(((from.0 + up, from.1), (to.0 + up, to.1)));
                            self.text_since(before.2 + up) == text
                        });
                    match (kept, &mut self.drag) {
                        (Some(up), Some(drag)) => {
                            drag.from.0.0 += up;
                            drag.from.1.0 += up;
                        }
                        (Some(_), None) => {}
                        (None, _) => self.selection = None,
                    }
                }
            }
        }
        // Without the rows that are no longer kept.
        let oldest = self
            .session
            .with_screen(|s| s.scrolled_rows() - s.scrollback_len());
        self.selection = self
            .selection
            .filter(|(_, to)| to.0 >= oldest)
            .map(|(from, to)| (from.max((oldest, 0)), to));
        status
    }

    /// Tells the session how it is shown, for the programs that ask or follow it.
    pub(crate) fn follow_view(&mut self, ctx: &egui::Context) {
        let pass = ctx.cumulative_pass_nr();
        // Behind another tab it is not drawn, and keeps what it last had.
        let drawn = self.drawn.is_some_and(|last| last + 1 >= pass);
        if !drawn {
            self.pictures.get_mut().hide();
        }
        let view = view(ctx, Some(self.focused && drawn && ctx.input(|i| i.focused)));
        if !self.ended && !self.is_opening() {
            // What cannot be written now is tried again. It is nothing that the user did, and
            // what they type says what is wrong.
            if self.session.tell_view(view).is_err() {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
    }

    /// OSC 52: what a program copies goes to the clipboard, when the settings allow it. What it
    /// copied out of sight does not: the user may have copied something else since.
    fn copy_for_program(&mut self, ctx: &egui::Context) {
        let pass = ctx.cumulative_pass_nr();
        let seen = self.drawn.is_some_and(|last| last + 1 >= pass);
        self.drawn = Some(pass);
        if let Some(copied) = self.session.take_clipboard()
            && seen
            && theme::terminal_prefs(ctx).osc52
        {
            match copied {
                Copied::Text(text) => ctx.copy_text(text),
                Copied::TooLarge => crate::toast::card(
                    ctx,
                    "osc52-too-large",
                    "Terminal copy is too large",
                    "A program tried to copy more than 768 KiB of text. The clipboard was not \
                     changed. Copy a smaller part, or save the text to a file.",
                    None,
                    Default::default(),
                    12.0,
                ),
            }
        }
    }

    /// Whether a program runs in the pane's shell, however quiet it is. An agent the pane was
    /// started with has helpers of its own while it waits.
    pub(crate) fn runs_command(&self) -> bool {
        self.agent().is_none()
            && self
                .session
                .with(|session| session.inspect_process(true))
                .is_ok_and(|process| process.has_child_processes)
    }

    /// Finds out whether the program works, for a pane attached only to act on it: `poll` tells
    /// that from what is printed while the window watches. Not knowing counts as working.
    pub(crate) fn examine(&mut self) -> io::Result<()> {
        self.session.catch_up()?;
        self.poll();
        if let Some(e) = self.error.take() {
            return Err(io::Error::other(e));
        }
        if !self.ended && self.reported().is_none() {
            let quiet = self.session.with(|session| session.quiet_for())?;
            self.working = quiet.is_none_or(|quiet| quiet < WORKING);
        }
        Ok(())
    }

    /// The progress the pane's program reports with OSC 9;4, while it is not over.
    pub fn progress(&self) -> Option<(u8, u8)> {
        if self.ended {
            None
        } else {
            self.session.progress()
        }
    }

    /// The directory the pane's shell last reported it is in, by OSC 7.
    pub fn reported_dir(&self) -> Option<std::path::PathBuf> {
        self.session.reported_dir().map(std::path::Path::to_owned)
    }

    /// Whether the pane's program rang the terminal bell since the last ask.
    pub fn rang(&mut self) -> bool {
        self.session.take_bell()
    }

    #[cfg(test)]
    pub fn show(&mut self, ui: &mut Ui) -> (Option<(Link, LinkClick)>, egui::Response) {
        self.show_in(ui, None, &[])
    }

    /// Paints the terminal and handles its input. Returns the link the user opened, if any,
    /// and the response of the terminal's surface. Paths lead into `workspace` and, while the
    /// command key is held, into the `others`.
    pub fn show_in(
        &mut self,
        ui: &mut Ui,
        workspace: Option<&Path>,
        others: &[std::path::PathBuf],
    ) -> (Option<(Link, LinkClick)>, egui::Response) {
        if self.is_opening() {
            return (None, self.stand_in(ui));
        }
        self.finish_image();
        self.look(ui.ctx());
        self.session.drawn(ui.ctx(), false);
        // The bell is answered by using the pane.
        if (self.rung || self.attention)
            && self.focused
            && ui.input(|i| {
                i.pointer.any_pressed()
                    || i.events.iter().any(|e| {
                        matches!(
                            e,
                            egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)
                        )
                    })
            })
        {
            self.rung = false;
            self.attention = false;
        }
        let mut exited = None;
        let running = match self.follow() {
            Ok(Some(exit)) => {
                exited = Some(exit);
                false
            }
            Ok(None) => true,
            Err(err) => {
                self.error = Some(err.to_string());
                false
            }
        };
        self.ended = !running;
        if self.session.behind() {
            // The rest of what was printed goes on in the next frame.
            ui.ctx().request_repaint();
        }
        // A notice may wrap onto more lines, but cannot widen the PTY.
        let pane_size = ui.available_size();
        if let Some(err) = self.error.clone() {
            ui.horizontal_wrapped(|ui| {
                let message = egui::RichText::new(&err).color(ui.visuals().error_fg_color);
                ui.add(egui::Label::new(message).truncate());
                // Orca's terminal error: run it again, close the pane, or take the details. Only
                // an ended session runs again: a live one would be left behind.
                if !running && ui.small_button("Retry").clicked() {
                    self.error = None;
                    self.retry = Some(true);
                }
                if ui.small_button("Close Pane").clicked() {
                    self.retry = Some(false);
                }
                if ui.small_button("Copy error details").clicked() {
                    crate::toast::copy(ui.ctx(), err.clone(), "error details");
                }
                if ui.small_button("Dismiss").clicked() {
                    self.error = None;
                }
            });
        }
        if let Some(unsaved) = &self.session.unsaved {
            let text = format!("{unsaved}. The program goes on. Free some disk space.");
            let text = egui::RichText::new(text).color(ui.visuals().warn_fg_color);
            ui.add(egui::Label::new(text).truncate());
        }
        let font = theme::terminal_font(ui.ctx());
        let colors = terminal_colors(ui);
        let cell = pictures::cell(ui.ctx());
        if running && !claude_panel::seen(ui.ctx()) && self.agent() == Some("claude") {
            let cols = ((ui.available_width() - 8.0) / cell.x) as u16;
            let panel = self.claude_panel.get_or_insert_with(Default::default);
            let revision = self.session.screen_revision();
            self.session.with_screen(|screen| {
                panel.show(ui, screen, revision, cols, self.argv.as_deref());
            });
        }
        let available = ui.available_size().min(pane_size);
        let (_, rect) = ui.allocate_space(available);
        let response = ui.interact(rect, self.input_id(), egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0, colors.background);
        let area = rect.shrink(4.0);
        let rows = ((area.height() / cell.y) as u16).clamp(1, 200);
        let cols = ((area.width() / cell.x) as u16).clamp(1, 400);
        if let Err(err) = self.session.resize(rows, cols) {
            self.error = Some(err.to_string());
        }
        // A full-screen program gets the wheel and plain clicks itself: as mouse reports when it
        // asked for them, the wheel otherwise as arrow keys. Shift keeps both for this pane.
        let (mouse, sgr, alternate, application_cursor) = self.session.with_screen(|s| {
            (
                s.mouse_protocol_mode() != MouseProtocolMode::None,
                s.mouse_protocol_encoding() == MouseProtocolEncoding::Sgr,
                s.alternate_screen(),
                s.application_cursor(),
            )
        });
        let shift = ui.input(|i| i.modifiers.shift);
        // Shift goes on with the selection from where it started. Where a program has the mouse,
        // Shift is what starts one, so that only a single click goes on.
        let several = response.double_clicked() || response.triple_clicked();
        let extends = shift
            && !ui.input(|i| i.modifiers.command)
            && self.drag.is_some()
            && (!mouse || response.clicked() && !several);
        if response.clicked() || response.drag_started() || std::mem::take(&mut self.focus) {
            response.request_focus();
            if !extends {
                self.selection = None;
                self.drag = None;
            }
        }
        // A program that follows the pointer while a button is held gets the drag itself; Shift
        // keeps it for a selection in this pane.
        let drags = self.session.with_screen(|s| {
            matches!(
                s.mouse_protocol_mode(),
                MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion
            )
        }) && !shift;
        // Not Enter or Space, which egui takes for a click on what has the keyboard.
        let clicked = response.clicked_by(egui::PointerButton::Primary);
        let selects = clicked && (!mouse || shift);
        if response.dragged() && !drags || selects {
            self.drag_selection(ui, &response, area, cell, (rows, cols));
        }
        // Orca's copy on select: the selection goes to the clipboard as the drag ends.
        if (response.drag_stopped() || selects)
            && theme::terminal_prefs(ui.ctx()).copy_on_select
            && let Some(text) = self.copied_text(ui.ctx())
        {
            ui.ctx().copy_text(text);
        }
        let cell_at = |point: Pos2| {
            (
                (((point.x - area.left()) / cell.x) as u16).min(cols - 1),
                (((point.y - area.top()) / cell.y) as u16).min(rows - 1),
            )
        };
        let mut report = Vec::new();
        let prefs = theme::terminal_prefs(ui.ctx());
        if response.hovered() {
            let taken = running && mouse && !shift;
            let speed = prefs.feel.wheel(taken, ui.input(|i| i.modifiers.alt));
            let turned = self.feel.rows(ui, area.height(), cell.y, speed);
            let lines = turned.unsigned_abs();
            if taken {
                let at = cell_at(response.hover_pos().unwrap_or(area.min));
                let wheel = if turned > 0 { 64 } else { 65 };
                for _ in 0..lines {
                    report.extend(mouse_report(sgr, wheel, at, true));
                }
            } else if running && alternate && !shift {
                let key = if turned > 0 {
                    Key::ArrowUp
                } else {
                    Key::ArrowDown
                };
                for _ in 0..lines {
                    report.extend(key_input(key, Modifiers::NONE, application_cursor));
                }
            } else {
                self.session.scroll(turned);
            }
        }
        if running
            && mouse
            && !shift
            && response.clicked()
            && !ui.input(|i| i.modifiers.command)
            && let Some(pos) = response.interact_pointer_pos()
        {
            report.extend(mouse_report(sgr, 0, cell_at(pos), true));
            report.extend(mouse_report(sgr, 0, cell_at(pos), false));
        }
        // Orca's selection by click: a word on a double click, the whole line on a triple.
        if (!mouse || shift)
            && several
            && !extends
            && let Some(pos) = response.interact_pointer_pos()
        {
            let (col, row) = cell_at(pos);
            let line = self
                .session
                .with_screen(|s| cells::Line::read(s, row, cols));
            let (start, end) = if response.triple_clicked() {
                (0, cols - 1)
            } else {
                let (start, end) = line.word_bounds(usize::from(col), &prefs.word_separators);
                (start as u16, end as u16)
            };
            let row = self.view_top() + usize::from(row);
            self.select_from_click((row, start), (row, end));
            if prefs.copy_on_select
                && let Some(text) = self.copied_text(ui.ctx())
            {
                ui.ctx().copy_text(text);
            }
        }
        self.copy_for_program(ui.ctx());
        // A program that asks for the kitty keyboard flags hears them.
        if let Some(answer) = self.session.take_kitty_query()
            && let Err(err) = self.session.send(&answer)
        {
            self.error = Some(err.to_string());
        }
        // A drag is a press where it starts, a move for every cell it crosses, and a release.
        if running && drags {
            let origin = ui.input(|i| i.pointer.press_origin());
            if response.drag_started()
                && let Some(start) = origin
            {
                self.dragged = Some(cell_at(start));
                report.extend(mouse_report(sgr, 0, cell_at(start), true));
            }
            let at = response.interact_pointer_pos().map(cell_at);
            if let (Some(last), Some(at)) = (self.dragged, at) {
                if response.dragged() && at != last {
                    self.dragged = Some(at);
                    report.extend(mouse_report(sgr, 32, at, true));
                }
                if response.drag_stopped() {
                    self.dragged = None;
                    report.extend(mouse_report(sgr, 0, at, false));
                }
            }
        }
        if !report.is_empty()
            && let Err(err) = self.session.send(&report)
        {
            self.error = Some(err.to_string());
        }
        let focused = response.has_focus();
        self.focused = focused;
        self.follow_view(ui.ctx());
        if !focused {
            self.keyboard.clear();
            self.preedit.clear();
        }
        let dropped = ui.input(|i| i.raw.dropped_files.clone());
        // Where the system tells nothing of the pointer during a drop from another app, the last
        // known place decides. What lies over the pane, as a dialog, keeps the drop from it.
        let here = ui
            .ctx()
            .pointer_latest_pos()
            .map_or(focused, |_| ui.rect_contains_pointer(rect));
        if running && here && !dropped.is_empty() {
            let paths = dropped.into_iter().filter_map(|file| file.path);
            self.type_files(ui.ctx(), &paths.collect::<Vec<_>>());
        }
        if focused {
            keyboard::ime::before_input(ui.ctx(), Some(response.id));
            self.hold_keys(ui, response.id);
            let (application_cursor, bracketed) = self
                .session
                .with_screen(|s| (s.application_cursor(), s.bracketed_paste()));
            let mode = keyboard::Mode {
                flags: self.session.kitty_flags(),
                application_cursor,
                option_as_alt: cfg!(target_os = "macos") && prefs.option_as_alt,
            };
            let mut events = ui.input(|i| i.events.clone()).into_iter().peekable();
            while let Some(event) = events.next() {
                let bytes = match event {
                    Event::Copy | Event::Cut => {
                        let source =
                            egui_winit::clipboard::take_copy_cut_key(ui.ctx(), response.id);
                        if event == Event::Copy
                            && let Some(text) = self.copied_text(ui.ctx())
                        {
                            ui.ctx().copy_text(text);
                            continue;
                        }
                        let Some(press) = source.filter(|_| self.preedit.is_empty()) else {
                            continue;
                        };
                        self.keyboard.control(&event, press, mode)
                    }
                    Event::Text(s) if self.preedit.is_empty() => mode.text(&s),
                    // egui-winit marks the exact position of a request for copied files or
                    // an image alone, even between two keystrokes in this frame.
                    Event::Paste(s) if s.is_empty() => {
                        if running && let Some(files) = self.keyboard_files(ui.ctx()) {
                            self.selection = None;
                            self.drag = None;
                            self.feel.typed = true;
                            self.type_files(ui.ctx(), &files);
                        } else if running {
                            self.keyboard_image(ui.ctx());
                        }
                        continue;
                    }
                    Event::Paste(s) => paste(&s, bracketed),
                    Event::Ime(egui::ImeEvent::Preedit(s)) => {
                        self.keyboard.clear();
                        if running && !s.is_empty() {
                            self.feel.typed = true;
                            // It shows at the cursor, in the newest output.
                            self.feel.sent = true;
                        }
                        self.preedit = s;
                        continue;
                    }
                    Event::Ime(egui::ImeEvent::Commit(s)) => {
                        self.preedit.clear();
                        mode.text(&s)
                    }
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        ..
                    } if !response.interact_rect.contains(pos) => {
                        self.preedit.clear();
                        continue;
                    }
                    Event::WindowFocused(false) | Event::Ime(egui::ImeEvent::Disabled) => {
                        self.preedit.clear();
                        continue;
                    }
                    // It closes the menu over the window, such as this pane's own.
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    } if crate::focus::in_menu(ui.ctx()) => continue,
                    // `terminal.selectAll`: Cmd+A on macOS, Ctrl+Shift+A elsewhere, where
                    // plain Ctrl+A belongs to the shell.
                    Event::Key {
                        key: Key::A,
                        modifiers,
                        pressed: true,
                        ..
                    } if modifiers.mac_cmd
                        || (!cfg!(target_os = "macos")
                            && modifiers.ctrl
                            && modifiers.shift
                            && !modifiers.alt) =>
                    {
                        self.select_all();
                        continue;
                    }
                    Event::Key { .. } if self.preedit.is_empty() => {
                        self.keyboard.key(event, &mut events, mode)
                    }
                    _ => continue,
                };
                if running && !bytes.is_empty() {
                    match self.send_input(&bytes) {
                        Ok(()) => {
                            self.selection = None;
                            self.drag = None;
                            self.feel.typed = true;
                            self.error = None;
                        }
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
            }
            if running {
                #[cfg(any(not(target_os = "macos"), test))]
                if self.preedit.is_empty() {
                    egui_winit::clipboard::retain_copy_cut_keys(ui.ctx(), response.id);
                }
                egui_winit::keys::for_a_program(ui.ctx(), response.id);
                // Files go in beside an unfinished syllable, as text does. A picture does not.
                image_paste::arm(ui.ctx(), self.input_id());
            }
        }
        if std::mem::take(&mut self.feel.sent) && prefs.feel.scroll_on_input {
            self.session.scroll(isize::MIN);
        }
        let on = prefs.feel.focus_follows_mouse;
        self.feel.follow_pointer(ui, &response, on);
        let selection = self.visible_selection();
        self.session.with_pictures(|s, held| {
            let marks = Marks {
                selection,
                find: self.found.as_ref(),
                active: self.find_at,
            };
            let mut pictures = self.pictures.borrow_mut();
            let at = (area.min, cell);
            let pictures = pictures.layer(ui.ctx(), (s, held), None, at, &colors.ansi);
            paint_grid(&painter, at, &font, (s, None), &marks, &colors, &pictures);
            let (r, c) = s.cursor_position();
            let cursor = area.min + egui::vec2(f32::from(c) * cell.x, f32::from(r) * cell.y);
            let cursor_rect = Rect::from_min_size(cursor, egui::vec2(2.0, cell.y));
            if focused && running {
                // Also in a pane that is scrolled up: without an input method a syllable would
                // arrive in pieces there, and an unfinished one would be lost.
                ui.output_mut(|o| o.ime = Some(egui::output::IMEOutput { rect, cursor_rect }));
            }
            if running && s.scrollback() == 0 {
                if !s.hide_cursor() {
                    let active = focused && ui.input(|i| i.focused);
                    let (at, style) = (Rect::from_min_size(cursor, cell), s.cursor_style());
                    cursor::paint(ui, &painter, at, style, &prefs, colors.cursor, active);
                }
                if !self.preedit.is_empty() {
                    painter.text(
                        cursor,
                        egui::Align2::LEFT_TOP,
                        &self.preedit,
                        font.clone(),
                        colors.foreground,
                    );
                }
            }
        });
        // `terminal.links`: a URL or a path of a workspace under the pointer is a link.
        // Orca's clicks: the command key opens it, with Shift elsewhere; a plain or a middle
        // click does what the settings say, for a URL.
        let mut opened = None;
        let (command, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        if !command {
            self.paths.forget();
        }
        if let Some(pos) = response.hover_pos()
            && area.contains(pos)
            && !response.dragged()
        {
            let row = (((pos.y - area.top()) / cell.y) as u16).min(rows - 1);
            let column = ((pos.x - area.left()) / cell.x) as usize;
            // A line that the pane's edge broke into rows is read whole. Its columns go on from
            // row to row, `width` in each, and the first row is `above` this one.
            let (line, above, width, given) = self.session.with_screen(|s| {
                let (line, above) = cells::Line::joined(s, row);
                let width = usize::from(s.size().1.get());
                (line, above, width, links::given(s, row, column as u16))
            });
            // Text that a program linked itself leads where the program says, or nowhere.
            let by_program = given.is_some();
            let text = match given {
                Some((columns, uri)) => {
                    let on = above * width;
                    Some(links::Text::Given(
                        columns.start + on..columns.end + on,
                        uri,
                    ))
                }
                // The rest of a column beside the last one is not the start of the next row.
                None => {
                    (column < width).then(|| links::Text::Printed(line, above * width + column))
                }
            };
            // An address needs no disk. A path is looked up by a worker, and a click takes only
            // what the user could read before.
            let address = text.as_ref().and_then(|text| text.leads(None));
            let address = address.map(|(columns, link)| (columns, link, true));
            let found = address.or_else(|| {
                let (text, here) = (text?, workspace.filter(|_| command)?);
                let cwd = self.session.reported_dir().unwrap_or(&self.cwd);
                let ctx = ui.ctx();
                self.paths.lead(ctx, (text, cwd.to_owned()), |(text, cwd)| {
                    let scope = links::Scope {
                        here: here.to_owned(),
                        cwd,
                        home: home_folder(None, ""),
                        others: others.to_owned(),
                    };
                    crate::job::Job::start(ctx, move || Ok(text.leads(Some(&scope))))
                })
            });
            if let Some((columns, link, told)) = found {
                let url = matches!(link, Link::Url(_));
                let plain = |choice: &str| match choice {
                    "open" => Some(LinkClick::Open),
                    "actions" => Some(LinkClick::Actions(pos)),
                    _ => None,
                };
                // What a click here would do; a file needs the command key.
                let click = if command {
                    Some(if shift {
                        LinkClick::Elsewhere
                    } else {
                        LinkClick::Open
                    })
                } else if url && !shift {
                    plain(&prefs.plain_click)
                } else {
                    None
                };
                let middle = if url {
                    plain(&prefs.middle_click)
                } else {
                    None
                };
                if click.is_some() || middle.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    let top = area.top() + (f32::from(row) - above as f32) * cell.y;
                    // Rows of the line that are above or below the view stay out of it.
                    let shown = |at: &usize| {
                        (above..above + usize::from(rows)).contains(&(at + usize::from(row)))
                    };
                    for at in (columns.start / width..columns.end.div_ceil(width)).filter(shown) {
                        let (first, y) = (at * width, top + (at + 1) as f32 * cell.y - 1.0);
                        let from = columns.start.max(first) - first;
                        let to = columns.end.min(first + width) - first;
                        let x = |column: usize| area.left() + column as f32 * cell.x;
                        painter.hline(x(from)..=x(to), y, (1.0, colors.foreground));
                    }
                }
                let hint = (url && !command && prefs.plain_click == "actions").then_some(
                    if cfg!(target_os = "macos") {
                        "Click for actions, Shift+Cmd+click for system browser"
                    } else {
                        "Click for actions, Shift+Ctrl+click for system browser"
                    },
                );
                if by_program || !url {
                    // At once: the text may name another address than the one that opens, and a
                    // short path can lead into another folder than the user has in mind.
                    egui::Tooltip::for_widget(&response)
                        .at_pointer()
                        .gap(12.0)
                        .show(|ui| {
                            ui.label(links::told(&link));
                            if let Some(note) = workspace.and_then(|w| links::note(&link, w)) {
                                ui.weak(note);
                            }
                            if let Some(hint) = hint {
                                ui.weak(hint);
                            }
                        });
                } else if let Some(hint) = hint {
                    let _ = response.clone().on_hover_text(hint);
                }
                if clicked
                    && told
                    && let Some(click) = click
                {
                    opened = Some((link.clone(), click));
                }
                if response.middle_clicked()
                    && let Some(click) = middle
                {
                    opened = Some((link, click));
                }
            }
        }
        // After the links, whose pointer would show again.
        let on = prefs.feel.hide_mouse && focused && running;
        self.feel.hide_pointer(ui, rect, on);
        // A middle click anywhere else pastes, as terminals do.
        if running && opened.is_none() && response.middle_clicked() {
            self.request_paste(ui.ctx());
        }
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Terminal"));
        let way_out = crate::controls::all_needed(ui.ctx())
            .then(|| shortcuts::spoken(ui.ctx(), shortcuts::Command::NextRegion))
            .flatten();
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_role(egui::accesskit::Role::Terminal);
            let text = self.session.with_screen(Screen::contents);
            node.set_value(pictures::without_places(text));
            if let Some(keys) = way_out {
                node.set_description(format!("{keys} leaves the terminal."));
            }
        });
        if let Some(exit) = exited {
            self.exited_card(ui, rect, &exit);
        }
        if prefs.feel.image_previews {
            self.image_chips(ui, rect);
        }
        // The note fades after a few seconds.
        if let Some((note, at)) = self.note {
            let left = Duration::from_secs(4).saturating_sub(at.elapsed());
            if !left.is_zero() {
                let ink = theme::palette(ui.ctx())
                    .muted_foreground
                    .gamma_multiply(left.as_secs_f32().min(1.0));
                let label = painter.layout_no_wrap(note.to_owned(), theme::mono(11.5), ink);
                if running
                    && self.images.is_empty()
                    && let Some(position) = self.session.with_screen(|screen| {
                        notice_position(screen, area, cell, label.size(), selection)
                    })
                {
                    painter.galley(position, label, ink);
                    // Animate the fade only while the notice is visible.
                    ui.ctx()
                        .request_repaint_after(left.saturating_sub(Duration::from_secs(1)));
                } else {
                    ui.ctx().request_repaint_after(left);
                }
            } else {
                self.note = None;
            }
        }
        (opened, response)
    }

    /// Keys that move the focus elsewhere are the program's.
    fn hold_keys(&mut self, ui: &Ui, id: egui::Id) {
        self.keyboard.input_frame = ui.ctx().cumulative_frame_nr();
        let filter = egui::EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
    }

    /// Reads the pictures among `paths`, their bytes registered once, to keep them as chips over
    /// the pane. They can be on a slow disk, or have to be downloaded first.
    fn preview_images(&mut self, ctx: &egui::Context, paths: &[std::path::PathBuf]) {
        let picture = |path: &&std::path::PathBuf| {
            let kind = path.extension().and_then(|e| e.to_str());
            kind.is_some_and(|e| ["png", "jpg", "jpeg"].contains(&e.to_ascii_lowercase().as_str()))
        };
        let pictures: Vec<_> = paths.iter().filter(picture).cloned().collect();
        if pictures.is_empty() {
            return;
        }
        let draw = ctx.clone();
        self.previews.push(Job::start(ctx, move || {
            let small = |path: &std::path::PathBuf| {
                std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() < 20 << 20)
            };
            // More than the last four are never shown.
            let read = pictures.into_iter().rev().filter(small).take(4);
            let read = read.filter_map(|path| {
                draw.include_bytes(image_uri(&path), std::fs::read(&path).ok()?);
                Some(path)
            });
            let mut read: Vec<_> = read.collect();
            read.reverse();
            Ok(read)
        }));
    }

    fn remember_image(&mut self, chip: Chip) {
        self.images.retain(|old| old.path != chip.path);
        self.images.push(chip);
        let keep = self.images.len().saturating_sub(4);
        self.images.drain(..keep);
    }

    /// Orca's recent image chips at the pane's top right: each opens the picture, shows it
    /// larger on hover, and copies its path from its menu.
    fn image_chips(&mut self, ui: &mut Ui, pane: egui::Rect) {
        let mut right = pane.right() - 8.0;
        let mut forget = None;
        for entry in self.images.iter().rev() {
            let path = &entry.path;
            let name = if entry.preview.is_some() {
                "Pasted image".into()
            } else {
                path.file_name().unwrap_or_default().to_string_lossy()
            };
            let at = egui::Rect::from_min_max(
                egui::pos2(right - 28.0, pane.top() + 6.0),
                egui::pos2(right, pane.top() + 34.0),
            );
            right -= 32.0;
            let image = match &entry.preview {
                Some(texture) => egui::Image::new(texture),
                None => egui::Image::new(image_uri(path)),
            }
            .corner_radius(4);
            let chip = ui
                .put(at, egui::Button::image(image.clone()).frame(true))
                .on_hover_ui(|ui| {
                    ui.label(name.as_ref());
                    ui.add(image.max_size(egui::vec2(240.0, 180.0)));
                });
            crate::controls::name(&chip, &format!("Open {name}"));
            if chip.clicked()
                && let Ok(url) = url::Url::from_file_path(path)
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url.to_string()));
            }
            chip.context_menu(|ui| {
                if ui.button("Copy path").clicked() {
                    crate::toast::copy(ui.ctx(), path.display().to_string(), "path");
                    ui.close();
                }
                if ui.button("Remove").clicked() {
                    forget = Some(path.clone());
                    ui.close();
                }
            });
        }
        if let Some(path) = forget {
            self.images.retain(|entry| entry.path != path);
        }
    }

    /// Orca's Terminal exited card over the bottom of the pane, with Close and Restart; the
    /// output above it stays.
    fn exited_card(&mut self, ui: &mut Ui, pane: egui::Rect, exit: &str) {
        let detail = match exit.strip_prefix("exit ") {
            Some(code) => {
                format!("The shell process ended with exit code {code}. Its output is preserved.")
            }
            None => exit.to_owned(),
        };
        // Nested splits can leave less room than the card's outer and inner margins.
        let width = (pane.width() - 32.0).clamp(24.0, 448.0);
        let card = egui::Rect::from_min_size(
            egui::pos2(pane.center().x - width / 2.0, pane.bottom() - 104.0),
            egui::vec2(width, 88.0),
        );
        let p = theme::palette(ui.ctx());
        ui.scope_builder(egui::UiBuilder::new().max_rect(card), |ui| {
            egui::Frame::new()
                .fill(p.card)
                .stroke((1.0, p.border))
                .corner_radius(8)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(width - 24.0);
                    ui.label(egui::RichText::new("Terminal exited").size(13.5).strong());
                    ui.label(egui::RichText::new(detail).size(12.0).weak());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if crate::controls::primary_button(ui, true, "Restart").clicked() {
                            self.retry = Some(true);
                        }
                        if crate::controls::ghost_button(ui, true, "Close").clicked() {
                            self.retry = Some(false);
                        }
                    });
                });
        });
    }
}

/// Something a terminal printed that the workbench can open.
#[derive(Debug, PartialEq, Clone)]
pub enum Link {
    Url(String),
    /// A file of the workspace, relative to its root.
    File(Source),
    /// A folder, or a file of another workspace.
    Place(LinkedPlace),
}

/// How a link was clicked: to open where links open, in the other place, or to choose.
#[derive(Clone, Copy, PartialEq)]
pub enum LinkClick {
    Open,
    Elsewhere,
    Actions(egui::Pos2),
}

/// Where a dropped picture's bytes are registered for the image loaders.
fn image_uri(path: &std::path::Path) -> String {
    format!("bytes://dropped/{}", path.display())
}

/// One mouse event as the program asked to be told: `button` is 0 for the left button and
/// 64 or 65 for the wheel, `at` is the column and row from zero.
fn mouse_report(sgr: bool, button: u8, (column, row): CellPos, pressed: bool) -> Vec<u8> {
    if sgr {
        let end = if pressed { 'M' } else { 'm' };
        return format!("\x1b[<{button};{};{}{end}", column + 1, row + 1).into_bytes();
    }
    // The older form holds each number in one byte, so it stops at column and row 223, and a
    // release does not say which button it was.
    let byte = |value: u16| (value.min(222) + 33) as u8;
    let button = if pressed { button } else { 3 };
    vec![0x1b, b'[', b'M', button + 32, byte(column), byte(row)]
}

/// The command a session is started with again. One found running only has its title: an
/// agent's name starts that agent, anything else a shell.
fn restart_argv(argv: Option<&[OsString]>, title: &str, agents: &[Agent]) -> Vec<OsString> {
    if let Some(argv) = argv {
        return argv.to_vec();
    }
    let named = |agent: &&Agent| agent.executable.file_name() == Some(OsStr::new(title));
    agents
        .iter()
        .find(named)
        .map(Agent::command)
        .unwrap_or_default()
}

/// The character a key types on a US layout, for keys Option as Alt sends: letters,
/// digits and punctuation.
fn key_char(key: Key, shift: bool) -> Option<char> {
    let name = key.symbol_or_name();
    let mut chars = name.chars();
    let c = chars.next()?;
    // Arrows and the like have symbols of their own, outside ASCII.
    if chars.next().is_some() || !c.is_ascii_graphic() {
        return None;
    }
    Some(if shift {
        c.to_ascii_uppercase()
    } else {
        c.to_ascii_lowercase()
    })
}

fn key_input(key: Key, m: Modifiers, application_cursor: bool) -> Vec<u8> {
    if m.mac_cmd {
        return Vec::new();
    }
    if m.ctrl {
        let name = key.name().as_bytes();
        if name.len() == 1 && name[0].is_ascii_alphabetic() {
            return vec![name[0].to_ascii_uppercase() - b'@'];
        }
        match key {
            Key::Backspace => return if m.alt { vec![0x1b, 0x17] } else { vec![0x17] },
            Key::Space => return vec![0],
            Key::OpenBracket => return vec![27],
            Key::Backslash => return vec![28],
            Key::CloseBracket => return vec![29],
            _ => {}
        }
    }
    let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    // As in Orca: shells bind these to word movement, but not the arrows' own sequences.
    let word = modifier == 3 || (modifier == 5 && !cfg!(target_os = "macos"));
    match key {
        Key::ArrowLeft if word && !cfg!(windows) => return b"\x1bb".to_vec(),
        Key::ArrowRight if word && !cfg!(windows) => return b"\x1bf".to_vec(),
        _ => {}
    }
    let final_byte = match key {
        Key::ArrowUp => 'A',
        Key::ArrowDown => 'B',
        Key::ArrowRight => 'C',
        Key::ArrowLeft => 'D',
        Key::Home => 'H',
        Key::End => 'F',
        _ => {
            let bytes: &[u8] = match key {
                Key::Escape => b"\x1b",
                Key::Enter => b"\r",
                Key::Backspace => b"\x7f",
                Key::Tab if m.shift => b"\x1b[Z",
                Key::Tab => b"\t",
                Key::Insert => b"\x1b[2~",
                Key::Delete => b"\x1b[3~",
                Key::PageUp => b"\x1b[5~",
                Key::PageDown => b"\x1b[6~",
                Key::F1 => b"\x1bOP",
                Key::F2 => b"\x1bOQ",
                Key::F3 => b"\x1bOR",
                Key::F4 => b"\x1bOS",
                Key::F5 => b"\x1b[15~",
                Key::F6 => b"\x1b[17~",
                Key::F7 => b"\x1b[18~",
                Key::F8 => b"\x1b[19~",
                Key::F9 => b"\x1b[20~",
                Key::F10 => b"\x1b[21~",
                Key::F11 => b"\x1b[23~",
                Key::F12 => b"\x1b[24~",
                _ => b"",
            };
            let keeps = match key {
                Key::Escape | Key::Enter | Key::Backspace if m.alt => {
                    return [b"\x1b".as_slice(), bytes].concat();
                }
                Key::PageUp | Key::PageDown => !m.ctrl,
                Key::Delete => false,
                _ => !key.name().starts_with('F'),
            };
            return match bytes {
                // xterm's form of a modified key: CSI number ; modifier ~, or CSI 1 ; modifier P.
                [0x1b, _, number @ .., last] if modifier != 1 && !keeps => {
                    let number = if *last == b'~' { number } else { b"1" };
                    let modifier = modifier.to_string();
                    [
                        b"\x1b[".as_slice(),
                        number,
                        b";",
                        modifier.as_bytes(),
                        &[*last],
                    ]
                    .concat()
                }
                _ => bytes.to_vec(),
            };
        }
    };
    if modifier != 1 {
        format!("\x1b[1;{modifier}{final_byte}").into_bytes()
    } else {
        vec![
            0x1b,
            if application_cursor { b'O' } else { b'[' },
            final_byte as u8,
        ]
    }
}

/// A temporary session notice must never paint over a prompt, even
/// when the shell draws the clock and icons on the right of the first row.
/// Use a blank band near an edge without reserving space or resizing the PTY.
fn notice_position(
    screen: &Screen,
    area: Rect,
    cell: Vec2,
    label: Vec2,
    selection: Option<(CellPos, CellPos)>,
) -> Option<Pos2> {
    if screen.alternate_screen()
        || screen.scrollback() > 0
        || label.x + 8.0 > area.width()
        || cell.y <= 0.0
    {
        return None;
    }
    let (height, width) = screen.size();
    let rows = height.get().min((area.height() / cell.y) as u16);
    let band = ((label.y + 2.0) / cell.y).ceil() as u16;
    let last = rows.checked_sub(band)?;
    let cursor = screen.cursor_position().0;
    // Examine only the first three positions and the bottom edge. Never
    // search an entire busy terminal or move the user's scroll position.
    let start = [0, 1, 2, last].into_iter().find(|&start| {
        start <= last
            && (start..start + band).all(|row| {
                row != cursor
                    && !selection.is_some_and(|(a, b)| a.0 <= row && row <= b.0)
                    && (0..width.get()).all(|column| {
                        screen.cell(row, column).is_some_and(|c| {
                            !c.has_contents()
                                && !c.is_wide_continuation()
                                && !c.inverse()
                                && !c.underline()
                                && c.bgcolor() == Color::Default
                        })
                    })
            })
    })?;
    let y = area.top() + f32::from(start) * cell.y + (f32::from(band) * cell.y - label.y) / 2.0;
    Some(egui::pos2(area.center().x - label.x / 2.0, y))
}

/// What is highlighted on the screen: the selected cells and the find text.
struct Marks<'a> {
    selection: Option<(CellPos, CellPos)>,
    find: Option<&'a Found>,
    active: Option<usize>,
}

/// How the window shows its terminals.
pub(crate) fn view(ctx: &egui::Context, focused: Option<bool>) -> ruca_terminal::View {
    ruca_terminal::View {
        focused,
        colors: theme::terminal_prefs(ctx).palette.map(|p| p.told()),
        cell: pictures::told(ctx),
    }
}

fn terminal_colors(ui: &Ui) -> Colors {
    // Default colors follow the app theme; colors a program sets explicitly are its own.
    let p = theme::palette(ui.ctx());
    // The theme in use, or the app's own colors before the settings are read.
    let prefs = theme::terminal_prefs(ui.ctx());
    let ratio = |back| {
        let chosen = prefs.feel.contrast;
        chosen.unwrap_or_else(|| contrast::automatic(back))
    };
    match prefs.palette {
        Some(palette) => Colors {
            background: rgb(palette.background),
            foreground: rgb(palette.foreground),
            selection: rgb(palette.selection),
            cursor: rgb(palette.cursor),
            ansi: palette.ansi,
            contrast: ratio(rgb(palette.background)),
            bold_bright: prefs.feel.bold_bright,
        },
        None => Colors {
            background: p.background,
            foreground: p.foreground,
            selection: ui.visuals().selection.bg_fill,
            cursor: p.foreground,
            ansi: crate::terminal_themes::BUILT_IN[0].ansi,
            contrast: ratio(p.background),
            bold_bright: prefs.feel.bold_bright,
        },
    }
}

/// The colors a cell falls back to when the program set none.
struct Colors {
    background: Color32,
    foreground: Color32,
    selection: Color32,
    cursor: Color32,
    /// The sixteen colors programs name by number.
    ansi: [u32; 16],
    /// The least contrast text has with its background; 1 leaves its color alone.
    contrast: f32,
    /// Bold text in one of the first eight of them takes its bright version.
    bold_bright: bool,
}

/// `0xrrggbb` as a color.
fn rgb(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

fn drop_words(root: &Path, paths: &[std::path::PathBuf]) -> io::Result<String> {
    let mut words = String::new();
    for relative in paths {
        let word = safe_word(&root.join(relative))
            .ok_or_else(|| io::Error::other("A path cannot be safely typed into this shell."))?;
        words.push_str(&word);
        words.push(' ');
    }
    Ok(words)
}

/// A path quoted for a shell, unless its name could press a key there: a paste turns a line
/// break into Enter.
fn safe_word(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    let keys = text.chars().any(char::is_control);
    if keys { None } else { shell_word(path) }
}

/// A path as a shell would need it typed: quoted when it holds anything a shell reads.
/// Nothing for a path no quoting makes safe to type.
pub(crate) fn shell_word(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        return windows_word(&text);
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+=,".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return Some(text.into_owned());
    }
    // PowerShell reads no backslash before a quote, and ends the text at a curly one too: the rest
    // of a file's name would run. Between double quotes they are text everywhere. All of the path
    // goes there if it can, as PowerShell takes several pieces for several arguments.
    let ends = |c: char| matches!(c, '\'' | '\u{2018}'..='\u{201b}');
    if text.contains(ends)
        && !text.contains('\\')
        && let Some(word) = windows_word(&text)
    {
        return Some(word);
    }
    let mut word = String::from("'");
    for c in text.chars() {
        match c {
            c if ends(c) => word.push_str(&format!("'\"{c}\"'")),
            // In fish a backslash can keep single quotes open. In double quotes all read it alike.
            '\\' => word.push_str(r#"'"\\"'"#),
            c => word.push(c),
        }
    }
    Some(word + "'")
}

/// A path for a pane that may run PowerShell or cmd. Neither has a quoting the other reads
/// as literal, and a file's name comes with the repository: double quotes are literal in
/// both, short of what PowerShell expands (`$`, a backtick), what cmd expands (`%`, `!`) and
/// the curly quotes PowerShell ends a string at.
fn windows_word(path: &str) -> Option<String> {
    let read = ['$', '`', '%', '!', '"', '\u{201c}', '\u{201d}', '\u{201e}'];
    (!path.contains(read)).then(|| format!("\"{path}\""))
}

fn color(color: Color, default: Color32, ansi: &[u32; 16]) -> Color32 {
    match color {
        Color::Default => default,
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Idx(i @ 0..=15) => rgb(ansi[usize::from(i)]),
        Color::Idx(i) => rgb(ruca_terminal::fixed_color(i)),
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Ink {
    fg: Color32,
    bg: Color32,
    italic: bool,
    bold: bool,
    underline: bool,
    selected: bool,
    matched: Option<usize>,
}

struct Glyph<'a> {
    column: u16,
    rect: Rect,
    text: &'a str,
    ink: Ink,
}

impl Glyph<'_> {
    fn operator(&self) -> bool {
        self.text.len() == 1 && self.text.as_bytes()[0].is_ascii_punctuation()
    }

    fn paint(&self, painter: &egui::Painter, font: &FontId, lift: f32) {
        let ink = self.ink;
        if braille::paint(painter, self) {
            return;
        }
        // Powerline dividers span a full cell, including any extra line height.
        // The square symbols font otherwise leaves visible gaps on both sides.
        if matches!(self.text, "\u{e0b0}" | "\u{e0b1}" | "\u{e0b2}" | "\u{e0b3}") {
            let rect = self.rect;
            let points = if matches!(self.text, "\u{e0b0}" | "\u{e0b1}") {
                vec![rect.left_top(), rect.right_center(), rect.left_bottom()]
            } else {
                vec![rect.right_top(), rect.left_center(), rect.right_bottom()]
            };
            if matches!(self.text, "\u{e0b0}" | "\u{e0b2}") {
                painter.add(egui::Shape::convex_polygon(
                    points,
                    ink.fg,
                    egui::Stroke::NONE,
                ));
            } else {
                painter.add(egui::Shape::line(points, (1.0, ink.fg)));
            }
            return;
        }
        let mut job =
            egui::text::LayoutJob::simple_singleline(self.text.to_owned(), font.clone(), ink.fg);
        job.sections[0].format.italics = ink.italic;
        let galley = painter.layout_job(job);
        let at = self.rect.min + egui::vec2(0.0, lift);
        if ink.bold {
            let pixel = 1.0 / painter.ctx().pixels_per_point();
            painter.galley(at + egui::vec2(pixel, 0.0), galley.clone(), ink.fg);
        }
        painter.galley(at, galley, ink.fg);
    }
}

/// Only join adjacent ASCII operators of the same style. A gap, a wide
/// character, a combining mark, or a changed selection ends the run.
fn paint_row(
    mut row: &[Glyph<'_>],
    painter: &egui::Painter,
    font: &FontId,
    lift: f32,
    shaper: Option<&ligatures::Shaper<'_>>,
    run: &mut String,
) {
    while let Some(first) = row.first() {
        let mut count = 1;
        if let Some(shaper) = shaper
            && first.operator()
        {
            while count < row.len() && count < ligatures::MAX_RUN {
                let next = &row[count];
                if next.column != first.column + count as u16
                    || next.ink != first.ink
                    || !next.operator()
                {
                    break;
                }
                count += 1;
            }
            if count >= 2 {
                run.clear();
                run.extend(row[..count].iter().map(|glyph| glyph.text));
                let rect = first
                    .rect
                    .union(row[count - 1].rect)
                    .translate(egui::vec2(0.0, lift));
                let ink = first.ink;
                let style = ligatures::Style {
                    color: ink.fg,
                    italic: ink.italic,
                    bold: ink.bold,
                };
                if shaper.draw(run, rect, style) {
                    row = &row[count..];
                    continue;
                }
            }
        }
        for glyph in &row[..count] {
            glyph.paint(painter, font, lift);
        }
        row = &row[count..];
    }
}

fn paint(
    painter: &egui::Painter,
    origin: Pos2,
    size: Vec2,
    font: &FontId,
    screen: &Screen,
    marks: &Marks,
    colors: &Colors,
) {
    let (at, shown) = ((origin, size), (screen, None));
    paint_grid(painter, at, font, shown, marks, colors, &Default::default());
}

fn paint_grid(
    painter: &egui::Painter,
    (origin, size): (Pos2, Vec2),
    font: &FontId,
    (screen, crop): (&Screen, Option<preview::Crop>),
    marks: &Marks,
    colors: &Colors,
    pictures: &pictures::Layer,
) {
    let Marks {
        selection,
        find,
        active,
    } = *marks;
    let first = search::first_visible(screen);
    let (rows, cols) = screen.size();
    let (rows, cols) = crop.map_or((rows.get(), cols.get()), |area| (area.rows, area.cols));
    // A row taller than the font, by the line height, keeps its text in the middle.
    let row_height = painter.ctx().fonts(|f| f.row_height(font));
    let lift = ((size.y - row_height) / 2.0).max(0.0);
    let shaper = theme::terminal_prefs(painter.ctx())
        .ligatures
        .then(|| ligatures::Shaper::new(painter, font, row_height))
        .flatten();
    let mut glyphs = Vec::with_capacity(usize::from(cols));
    let mut run = String::new();
    let mut last = None;
    for r in 0..rows {
        glyphs.clear();
        let found = find
            .and_then(|results| results.pattern.as_ref())
            .map(|pattern| cells::Line::read(screen, r, cols).matches(pattern))
            .unwrap_or_default();
        let earlier = find.map_or(0, |results| results.before(first + usize::from(r)));
        for c in 0..cols {
            let cell = match crop {
                Some(area) => screen.live_cell(area.top + r, area.left + c),
                None => screen.cell(r, c),
            };
            let Some(cell) = cell else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let mut text = (cell.fgcolor(), colors.foreground);
            let mut back = (cell.bgcolor(), colors.background);
            if cell.inverse() {
                std::mem::swap(&mut text, &mut back);
            }
            if colors.bold_bright
                && cell.bold()
                && let Color::Idx(index @ 0..=7) = text.0
            {
                text.0 = Color::Idx(index + 8);
            }
            let mut fg = color(text.0, text.1, &colors.ansi);
            let mut bg = color(back.0, back.1, &colors.ansi);
            if cell.dim() {
                fg = fg.gamma_multiply(0.65);
            }
            let col = usize::from(c);
            let hit = found.partition_point(|columns| columns.end <= col);
            let matched = found
                .get(hit)
                .filter(|columns| columns.contains(&col))
                .map(|_| earlier + hit);
            if let Some(index) = matched {
                bg = if Some(index) == active {
                    rgb(0xc4580e)
                } else {
                    rgb(0x5c4a00)
                };
                fg = Color32::WHITE;
            }
            let selected = selection.is_some_and(|(a, b)| a <= (r, c) && (r, c) <= b);
            if selected {
                bg = colors.selection;
                fg = colors.foreground;
            } else if matched.is_none()
                && colors.contrast > 1.0
                && (cell.has_contents() || cell.underline())
                && !contrast::joins(cell.contents())
            {
                // As it is seen. Dim text needs half, or it would not look dim any more.
                let seen = bg.blend(fg);
                let ratio = if cell.dim() {
                    colors.contrast / 2.0
                } else {
                    colors.contrast
                };
                let pair = (seen, bg, ratio);
                let readable = match last {
                    Some((of, readable)) if of == pair => readable,
                    _ => contrast::readable(painter.ctx(), seen, bg, ratio),
                };
                last = Some((pair, readable));
                if readable != seen {
                    fg = readable;
                }
            }
            let pos = origin + egui::vec2(f32::from(c) * size.x, f32::from(r) * size.y);
            let rect = Rect::from_min_size(
                pos,
                egui::vec2(if cell.is_wide() { size.x * 2.0 } else { size.x }, size.y),
            );
            if bg != colors.background {
                painter.rect_filled(rect, 0, bg);
            }
            if cell.has_contents() && !pictures::holds_place(cell.contents()) {
                glyphs.push(Glyph {
                    column: c,
                    rect,
                    text: cell.contents(),
                    ink: Ink {
                        fg,
                        bg,
                        italic: cell.italic(),
                        bold: cell.bold(),
                        underline: cell.underline(),
                        matched,
                        selected,
                    },
                });
            }
            if cell.underline() {
                painter.line_segment([rect.left_bottom(), rect.right_bottom()], (1.0, fg));
            }
        }
        pictures.paint_under(painter, r);
        paint_row(&glyphs, painter, font, lift, shaper.as_ref(), &mut run);
    }
    pictures.paint(painter);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_prompt_ends_with_its_sign_and_has_the_cursor_behind_it() {
        for (line, empty) in [
            ("PS C:\\work> ", true),
            ("bash-3.2$ ", true),
            ("\x1b[32m~/work %\x1b[m ", true),
            (">> ", false),
            ("$ ls", false),
            ("$ ls\x1b[2D", false),
            ("Password: ", false),
            ("", false),
        ] {
            let mut parser = ruca_terminal::Parser::default();
            parser.process(format!("$ \r\n{line}").as_bytes());
            assert_eq!(at_empty_prompt(parser.screen()), empty, "{line:?}");
        }
    }

    #[test]
    fn restoration_notice_respects_both_prompt_edges_cursor_and_selection() {
        use std::num::NonZeroU16;
        let n = |value| NonZeroU16::new(value).unwrap();
        let mut parser = ruca_terminal::Parser::new(n(5), n(40), 5);
        parser.process("\u{f179} ~/project\x1b[32G12:42 \u{f017}\r\n".as_bytes());
        let area = Rect::from_min_size(egui::pos2(4., 4.), egui::vec2(360., 90.));
        let cell = egui::vec2(9., 18.);
        let label = egui::vec2(160., 14.);
        let first = notice_position(parser.screen(), area, cell, label, None).unwrap();
        assert_eq!(first.y, area.top() + 2. * cell.y + 2.);
        let selected = Some(((2, 2), (2, 8)));
        let last = notice_position(parser.screen(), area, cell, label, selected).unwrap();
        assert_eq!(last.y, area.top() + 4. * cell.y + 2.);
        assert!(
            notice_position(parser.screen(), area.with_max_x(99.), cell, label, None).is_none()
        );
        parser.process(b"\x1b[3;1Houtput\x1b[5;1Hmore");
        assert!(
            notice_position(parser.screen(), area, cell, egui::vec2(160., 24.), None).is_none()
        );
    }

    #[test]
    fn restoration_notice_stays_out_of_scrollback_and_full_screen_programs() {
        use std::num::NonZeroU16;
        let n = |value| NonZeroU16::new(value).unwrap();
        let mut parser = ruca_terminal::Parser::new(n(6), n(24), 8);
        let position = |s: &Screen| {
            notice_position(
                s,
                Rect::from_min_size(Pos2::ZERO, egui::vec2(240., 120.)),
                egui::vec2(10., 20.),
                egui::vec2(100., 15.),
                None,
            )
        };
        parser.process(b"one\r\n\r\n\r\n\r\n\r\n\r\ntwo");
        assert!(position(parser.screen()).is_some());
        parser.screen_mut().set_scrollback(1);
        assert!(position(parser.screen()).is_none());
        assert_eq!(parser.screen().scrollback(), 1);
        parser.screen_mut().set_scrollback(0);
        parser.process(b"\x1b[?1049h");
        assert!(position(parser.screen()).is_none());
    }

    #[test]
    fn a_pane_header_reads_as_orca_names_the_pane() {
        let title = |name, set, agent, program| header_title(name, set, agent, "ruca", program);
        // A shell with nothing to say is named after its folder, its shell beside it.
        assert_eq!(
            title(None, "zsh", None, "/bin/zsh"),
            ("ruca".into(), "zsh".into())
        );
        assert_eq!(
            title(None, "Terminal 2", None, "zsh"),
            ("ruca".into(), "zsh".into())
        );
        // A title the program set says more, the folder beside it.
        assert_eq!(
            title(None, "vim notes", None, "zsh"),
            ("vim notes".into(), "ruca".into())
        );
        // An agent's conversation, without its spinner, the agent beside it; else the agent.
        assert_eq!(
            title(None, "\u{2733} Fix the bug", Some("claude"), "claude"),
            ("Fix the bug".into(), "Claude".into())
        );
        assert_eq!(
            title(None, "claude", Some("claude"), "claude"),
            ("Claude".into(), String::new())
        );
        // The user's name wins, and nothing beside repeats the title.
        assert_eq!(
            title(Some("server"), "zsh", None, "zsh"),
            ("server".into(), "ruca".into())
        );
        assert_eq!(
            header_title(None, "", None, "", "zsh"),
            ("Terminal".into(), "zsh".into())
        );
    }

    #[test]
    fn option_as_alt_sends_a_key_s_own_character() {
        assert_eq!(key_char(Key::B, false), Some('b'));
        assert_eq!(key_char(Key::B, true), Some('B'));
        assert_eq!(key_char(Key::Num1, false), Some('1'));
        assert_eq!(key_char(Key::Period, false), Some('.'));
        assert_eq!(key_char(Key::ArrowLeft, false), None);
        assert_eq!(key_char(Key::Space, false), None);
    }

    #[test]
    fn a_double_click_selects_the_word_up_to_its_separators() {
        let line = cells::sample("cat src/main.rs (line 3)");
        let separators = " ()[]{}<>'\"`,;:|";
        assert_eq!(line.word_bounds(6, separators), (4, 14));
        assert_eq!(line.word_bounds(18, separators), (17, 20));
        // A separator or a space holds no word: the click selects only its column.
        assert_eq!(line.word_bounds(3, separators), (3, 3));
        assert_eq!(line.word_bounds(99, separators), (99, 99));
    }
    #[cfg(unix)]
    #[test]
    fn a_session_restarts_with_its_command_or_the_agent_its_title_names() -> io::Result<()> {
        let bin = tempfile::tempdir()?;
        let claude = bin.path().join("claude");
        std::fs::write(&claude, "#!/bin/sh\n")?;
        crate::program::executable(&claude)?;
        let agents = ruca_terminal::agents::installed_on(bin.path().as_os_str());
        assert_eq!(agents.len(), 1);
        // Started here: the same command. Found running: the agent it is titled after.
        let started = [OsString::from("htop")];
        assert_eq!(restart_argv(Some(&started), "claude", &agents), started);
        assert_eq!(restart_argv(None, "claude", &agents), agents[0].command());
        assert!(restart_argv(None, "Shell", &agents).is_empty());
        assert!(restart_argv(Some(&[]), "Shell", &agents).is_empty());
        Ok(())
    }

    #[test]
    fn find_marks_every_occurrence_by_column() {
        assert_eq!(
            cells::sample("한글 Error: error").occurrences("ERR"),
            [5..8, 12..15]
        );
        assert!(
            cells::sample("nothing here")
                .occurrences("error")
                .is_empty()
        );
    }

    #[test]
    fn printed_paths_and_addresses_resolve_to_links() -> io::Result<()> {
        let line = "error at (src/한 a.rs) src/lib.rs:12:5, see \"https://example.org/x\".";
        let line = cells::sample(line);
        assert_eq!(line.link_word(23), Some((23..38, "src/lib.rs:12:5")));
        assert_eq!(line.link_word(45).unwrap().1, "https://example.org/x");
        assert_eq!(line.link_word(41).unwrap().1, "see");
        assert_eq!(line.link_word(5), None);
        assert_eq!(line.link_word(500), None);

        let root = tempfile::tempdir()?;
        let cwd = root.path().canonicalize()?;
        std::fs::create_dir(cwd.join("src"))?;
        std::fs::write(cwd.join("src/lib.rs"), "")?;
        let scope = links::Scope {
            here: cwd.clone(),
            cwd: cwd.clone(),
            home: None,
            others: vec![],
        };
        let hit = |word: &str| {
            let text = links::Text::Printed(cells::sample(word), 0);
            text.leads(Some(&scope)).map(|(_, link)| link)
        };
        let file = |word: &str| match hit(word) {
            Some(Link::File(file)) => Some(file.path),
            _ => None,
        };
        assert_eq!(file("src/lib.rs:12:5"), Some("src/lib.rs".into()));
        assert_eq!(
            file(&format!("{}:7", cwd.join("src/lib.rs").display())),
            Some("src/lib.rs".into())
        );
        assert_eq!(hit("src/missing.rs"), None);
        assert!(matches!(hit("src"), Some(Link::Place(place)) if place.folder));
        assert_eq!(hit("/etc/hosts"), None);
        assert_eq!(
            hit("https://example.org/x"),
            Some(Link::Url("https://example.org/x".into()))
        );
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn dropped_paths_are_quoted_for_the_shell() {
        let word = |path: &str| shell_word(Path::new(path)).unwrap();
        assert_eq!(word("/tmp/a-b_c.rs"), "/tmp/a-b_c.rs");
        assert_eq!(word("/tmp/my file.rs"), "'/tmp/my file.rs'");
        assert_eq!(word("it's $HOME"), r#"'it'"'"'s $HOME'"#);
        // As PowerShell reads quotes, too, and in one piece if nothing else is read there.
        assert_eq!(word("\u{2019}; $a"), "''\"\u{2019}\"'; $a'");
        assert_eq!(word("d\u{2019}une; it's"), "\"d\u{2019}une; it's\"");
        assert_eq!(word("한글/경로"), "'한글/경로'");
        // In fish, single quotes around these would stay open or lose a backslash.
        assert_eq!(word(r"a\"), r#"'a'"\\"''"#);
        for name in [
            r"a\",
            r"\'; id; '",
            "\u{2018}; id; \u{201b}",
            "'; $(id) `id` \"!x\" \u{2019}",
            r"it's \\\",
            r"a\\b",
            "`id` $(id) \"!x\" *",
            "-n",
            "~",
            "#",
        ] {
            let read = std::process::Command::new("sh")
                .args(["-c", &format!("printf '%s|' {}", word(name))])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&read.stdout), format!("{name}|"));
        }
    }

    #[test]
    fn a_windows_path_a_shell_would_expand_is_not_typed() {
        // Spaces, parentheses and separators are literal between double quotes in both shells.
        let path = r"C:\Users\A B\repo\a & b (1); 'c'.txt";
        assert_eq!(windows_word(path), Some(format!("\"{path}\"")));
        assert_eq!(
            windows_word(r"C:\한글\경로.txt").unwrap(),
            "\"C:\\한글\\경로.txt\""
        );
        for name in [
            "$(powershell -e YwBhAGwAYwA=).txt",
            "$env:TEMP.txt",
            "a`n.txt",
            "%COMSPEC%.txt",
            "!x!.txt",
            "a\u{201d};calc;\u{201c}.txt",
        ] {
            assert_eq!(windows_word(&format!(r"C:\repo\{name}")), None, "{name}");
        }
    }

    #[test]
    fn mouse_reports_follow_the_encoding_the_program_asked_for() {
        assert_eq!(mouse_report(true, 0, (4, 9), true), b"\x1b[<0;5;10M");
        assert_eq!(mouse_report(true, 0, (4, 9), false), b"\x1b[<0;5;10m");
        assert_eq!(mouse_report(true, 65, (0, 0), true), b"\x1b[<65;1;1M");
        assert_eq!(mouse_report(false, 0, (4, 9), true), b"\x1b[M\x20\x25\x2a");
        assert_eq!(mouse_report(false, 0, (4, 9), false), b"\x1b[M\x23\x25\x2a");
        assert_eq!(
            mouse_report(false, 64, (900, 0), true),
            b"\x1b[M\x60\xff\x21"
        );
    }

    #[test]
    fn ui_reset_keeps_multiline_input_inside_the_shells_paste_frame() {
        let mut parser = ruca_terminal::Parser::default();
        ruca_terminal::reset_input_modes(&mut parser);
        assert!(!parser.screen().bracketed_paste());
        parser.process(b"\x1b[?2004h");
        for _ in 0..2 {
            ruca_terminal::reset_input_modes(&mut parser);
            let input = paste("one\ntwo", parser.screen().bracketed_paste());
            assert_eq!(input, b"\x1b[200~one\rtwo\x1b[201~");
        }
        parser.process(b"\x1b[?2004l");
        assert!(!parser.screen().bracketed_paste());
    }

    #[test]
    fn paste_frames_remain_intact_with_control_bytes_and_unicode() {
        assert_eq!(
            paste("한\u{1b}[201~\r\n글", true),
            "\u{1b}[200~한[201~\r글\u{1b}[201~".as_bytes()
        );
    }
}
