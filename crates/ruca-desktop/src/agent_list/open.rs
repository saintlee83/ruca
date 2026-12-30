//! Which sessions of the Agents list are open, and where. A click goes there: a second agent on
//! a session can write to the same file.
use super::{
    Row,
    transcripts::resume::Visit,
    view::{agent_name, normalize},
};
use crate::{
    Desktop, Page,
    activity::{self, ThreadKey},
    controls,
    job::Job,
    terminal::{AgentSession, Terminal},
    terminal_owners::Owners,
    theme,
    workbench::agent_drop::SessionTarget,
};
use eframe::egui::{self, Context, Pos2, Response, RichText, Ui};
use ruca_sessions::{
    Session, State, Store, Uuid,
    agent_report::{self, Reports},
    resources,
};
use ruca_terminal::agents::agent_id;
use ruca_workspace::canonical_path;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;

/// How often the terminals that no tab shows are looked at while the list is open.
const EVERY: Duration = Duration::from_secs(10);

/// A terminal that runs.
struct Running {
    id: Uuid,
    created_ms: u64,
    /// The workspace it has a tab in; none for one started without a window.
    owner: Option<PathBuf>,
    /// Where its agent can be: the folder it was started in, and the one its shell told last.
    folders: Vec<PathBuf>,
    /// None for a shell in which no agent has said anything.
    session: Option<AgentSession>,
    name: String,
    status: &'static str,
}

impl Running {
    fn has(&self, row: &Row) -> bool {
        let session = self.session.as_ref();
        session.is_some_and(|open| open.is(&row.agent, &row.session))
    }

    /// Whether the session can be open here without anything saying so. This looks at the disk
    /// and at the processes of the terminal, so not on the window's thread.
    fn may_have(&self, row: &Row, sessions: &Store, locks: Option<&Path>) -> bool {
        // A shell names its folder as the user went there, which can be through a link.
        let real = |folder: &PathBuf| {
            normalize(&canonical_path(folder).unwrap_or_else(|_| folder.clone()))
        };
        let place = real(&row.cwd);
        if !self.folders.iter().any(|folder| real(folder) == place)
            || locks.is_some_and(|locks| closed_in_codex(locks, &row.session, self.created_ms))
        {
            return false;
        }
        let known = self.session.as_ref().filter(|s| s.agent == row.agent);
        if known.is_some_and(|open| open.may_be(&row.agent, row.created_ms)) {
            return true;
        }
        // One started by hand in a shell, also beside the known one: it can wait there since
        // Ctrl+Z.
        sessions.open(self.id).is_ok_and(|session| {
            let programs = resources::find_programs(&session, &row.agent);
            programs.len() > usize::from(known.is_some())
        })
    }
}

/// Whether no Codex has the session open, by what Codex writes: in `locks` it keeps a file for
/// each one it has loaded, already before a prompt is sent (tried with 0.180). An older Codex
/// writes none, so this holds only for a terminal that began after the first of these files.
fn closed_in_codex(locks: &Path, session: &str, since_ms: u64) -> bool {
    let first = locks.join(".coordination.lock").metadata();
    let first = first.and_then(|meta| meta.modified()).ok();
    first
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .is_some_and(|at| at.as_millis() <= since_ms.into())
        && matches!(
            locks.join(format!("{session}.lock")).try_exists(),
            Ok(false)
        )
}

/// What is known when a click's look around is done.
enum Found {
    Terminal(Box<Running>),
    Chat(Uuid),
    /// Terminals in which it may be open.
    Unsure(Vec<Running>),
    Nowhere,
}

/// A row that was clicked, in the workspace that was open.
struct Asked {
    workspace: PathBuf,
    row: Row,
    job: Job<Found>,
}

struct Unsure {
    workspace: PathBuf,
    row: Row,
    terminals: Vec<Running>,
}

#[derive(Default)]
pub(crate) struct Open {
    /// The terminals that no tab shows, as last looked at.
    elsewhere: Vec<Running>,
    looked: Option<Instant>,
    job: Option<Job<Vec<Running>>>,
    asked: Option<Asked>,
    unsure: Option<Unsure>,
}

impl Open {
    pub(super) fn asked(&self) -> bool {
        self.asked.is_some()
    }
}

/// That a session is open, and what its agent does.
#[derive(Clone, Copy)]
pub(crate) struct Mark {
    pub terminal: bool,
    status: &'static str,
}

impl Mark {
    pub(crate) fn says(self) -> String {
        let place = if self.terminal { "terminal" } else { "chat" };
        format!("Open in a {place} · {}", self.status)
    }

    /// Orca's state dot of a session's row, in the colors Activity has.
    pub(crate) fn show(self, ui: &Ui, at: Pos2, row: &Response) {
        let p = theme::palette(ui.ctx());
        let ink = match self.status {
            "Needs attention" => p.status_warning,
            "Working" => p.link,
            _ => p.status_success,
        };
        ui.painter().circle_filled(at, 3.5, ink);
        let ctx = ui.ctx();
        ctx.accesskit_node_builder(row.id, |node| node.set_description(self.says()));
    }
}

/// The sessions that are open now.
pub(crate) struct Marks {
    terminals: Vec<(AgentSession, &'static str)>,
    chats: HashMap<Uuid, &'static str>,
}

impl Marks {
    pub(crate) fn of(&self, row: &Row) -> Option<Mark> {
        let mut terminals = self.terminals.iter();
        let held = terminals.find(|(open, _)| open.is(&row.agent, &row.session));
        let chat = self.chats.get(&row.chat).filter(|_| row.log.is_none());
        let (terminal, status) = match (held, chat) {
            (Some((_, status)), _) => (true, *status),
            (None, status) => (false, *status?),
        };
        Some(Mark { terminal, status })
    }
}

/// The running terminals besides `shown`, which this window follows itself. With `hooks`, agents
/// tell what they do.
fn elsewhere(
    sessions: &Store,
    owners: &Owners,
    shown: &HashSet<Uuid>,
    hooks: bool,
) -> io::Result<Vec<Running>> {
    let mut running = vec![];
    for (info, recorded) in sessions.list_for_desktop(|_| false)? {
        if info.state != State::Running || shown.contains(&info.id) {
            continue;
        }
        // One that ended since then has nothing open.
        let Ok(session) = sessions.open(info.id) else {
            continue;
        };
        // A turn of a chat is no terminal to go to.
        if !session.is_terminal().unwrap_or(false) {
            continue;
        }
        let report = hooks.then(|| said(&session)).flatten();
        let agent = agent_id(OsStr::new(&info.title)).or(report.as_ref().map(|r| r.agent));
        let report = report.filter(|report| Some(report.agent) == agent);
        running.push(Running {
            id: info.id,
            created_ms: info.created_ms,
            owner: owners.owner(&info, recorded.as_deref()).map(Into::into),
            // Nobody here saw what was typed there.
            session: agent.map(|agent| AgentSession::told(agent, report.as_ref(), false)),
            name: info.title,
            folders: vec![info.cwd],
            status: match report.map(|report| report.state) {
                Some(agent_report::State::Waiting) => "Needs attention",
                Some(agent_report::State::Working) => "Working",
                _ => "Idle",
            },
        });
    }
    Ok(running)
}

fn said(session: &Session) -> Option<agent_report::Report> {
    let mut reports = Reports::default();
    reports.poll(session);
    reports.current()
}

/// Looks for a session in the terminals the window shows, in the other ones, and among the chats.
/// `locks` is where Codex says which ones it has open, for one of its own.
fn find(
    sessions: &Store,
    row: &Row,
    mut running: Vec<Running>,
    locks: Option<&Path>,
) -> io::Result<Found> {
    if let Some(at) = running.iter().position(|terminal| terminal.has(row)) {
        return Ok(Found::Terminal(Box::new(running.swap_remove(at))));
    }
    // Opening a chat starts no agent. The list can be older than a chat that has the session.
    let chat = match row.log {
        Some(_) => (sessions.chats()?).chat_with_session(&row.agent, &row.session)?,
        None => Some(row.chat),
    };
    if let Some(chat) = chat {
        return Ok(Found::Chat(chat));
    }
    running.retain(|terminal| terminal.may_have(row, sessions, locks));
    Ok(if running.is_empty() {
        Found::Nowhere
    } else {
        Found::Unsure(running)
    })
}

impl Desktop {
    /// The terminals of the window that run, with their workspaces.
    fn shown_terminals(&self) -> impl Iterator<Item = (&PathBuf, &Terminal)> {
        self.benches.iter().flat_map(|(workspace, tabs)| {
            let leaves = tabs.terminals().flat_map(|split| split.leaves());
            leaves
                .filter(|terminal| !terminal.ended)
                .map(move |terminal| (workspace, terminal))
        })
    }

    /// The terminal of the window that has the session open for certain, first of all one of the
    /// open workspace.
    pub(crate) fn terminal_with(&self, row: &Row) -> Option<(PathBuf, Uuid)> {
        self.shown_terminals()
            .filter(|(_, terminal)| {
                let open = terminal.agent_session();
                open.is_some_and(|open| open.is(&row.agent, &row.session))
            })
            .max_by_key(|(workspace, _)| self.workspace.as_ref() == Some(*workspace))
            .map(|(workspace, terminal)| (workspace.clone(), terminal.id()))
    }

    /// The marks of the list's rows. The terminals that no tab shows are looked at in the
    /// background, `now` or when their turn comes.
    pub(crate) fn open_marks(&mut self, ctx: &Context, now: bool) -> Marks {
        let mut shown = HashSet::new();
        let mut terminals = vec![];
        for (_, terminal) in self.shown_terminals() {
            shown.insert(terminal.id());
            if let Some(open) = terminal.agent_session().filter(|open| open.id.is_some()) {
                terminals.push((open, activity::status(terminal)));
            }
        }
        let open = &mut self.agent_list.open;
        if let Some(found) = open.job.as_ref().and_then(Job::poll) {
            open.job = None;
            // A mark must be certain.
            open.elsewhere = found.unwrap_or_default();
        }
        let others = open.elsewhere.iter().filter(|t| !shown.contains(&t.id));
        terminals.extend(others.filter_map(|t| Some((t.session.clone()?, t.status))));
        if open.job.is_none() && (now || open.looked.is_none_or(|at| at.elapsed() >= EVERY)) {
            open.looked = Some(Instant::now());
            let (sessions, owners) = (self.sessions.clone(), self.terminal_owners());
            let hooks = self.settings.agent_status_hooks;
            self.agent_list.open.job = Some(Job::start(ctx, move || {
                elsewhere(&sessions, &owners, &shown, hooks)
            }));
        }
        let chats = self.native_threads(None);
        let chats = chats.filter_map(|(thread, _)| match thread.key {
            ThreadKey::Chat(id) => Some((id, thread.status)),
            ThreadKey::Terminal(_) => None,
        });
        Marks {
            terminals,
            chats: chats.collect(),
        }
    }

    /// Goes to the terminal or the chat that has the session of a row open, and opens or resumes
    /// it only when there is none. What this window does not know is looked up first.
    pub(crate) fn request_open(&mut self, ctx: &Context, workspace: &Path, row: &Row) {
        self.agent_list.open.asked = None;
        self.fill_all_now();
        if let Some((owner, id)) = self.terminal_with(row) {
            return self.request_visit(ctx, owner, Visit::Terminal(id));
        }
        if self.is_resuming(row) {
            return self.request_transcript(ctx, workspace, row);
        }
        let mut running: Vec<Running> = self
            .shown_terminals()
            .map(|(owner, terminal)| Running {
                id: terminal.id(),
                created_ms: terminal.created_ms,
                owner: Some(owner.clone()),
                folders: std::iter::once(terminal.startup_cwd().to_owned())
                    .chain(terminal.reported_dir())
                    .collect(),
                session: terminal.agent_session(),
                name: terminal.label().to_owned(),
                status: "",
            })
            .collect();
        let (sessions, owners) = (self.sessions.clone(), self.terminal_owners());
        let hooks = self.settings.agent_status_hooks;
        let mut roots = self.agent_list.scan.roots.iter();
        let codex = roots.find(|(agent, _)| *agent == "codex" && row.agent == "codex");
        let locks = codex.map(|(_, sessions)| sessions.with_file_name("thread-writer-locks"));
        let asked = row.clone();
        self.agent_list.open.asked = Some(Asked {
            workspace: workspace.to_owned(),
            row: row.clone(),
            job: Job::start(ctx, move || {
                let shown = running.iter().map(|terminal| terminal.id).collect();
                running.extend(elsewhere(&sessions, &owners, &shown, hooks)?);
                find(&sessions, &asked, running, locks.as_deref())
            }),
        });
    }

    fn go_to_running(&mut self, ctx: &Context, open: &Path, terminal: &Running) {
        let owner = terminal.owner.clone();
        let folder = terminal.folders.first().map_or(open, PathBuf::as_path);
        let owner = owner.unwrap_or_else(|| self.workspace_holding(folder, open));
        self.request_visit(ctx, owner, Visit::Terminal(terminal.id));
    }

    /// Ends a click's look around, unless the user went elsewhere meanwhile, and shows what the
    /// list has over the window.
    pub(crate) fn agent_session_dialogs(&mut self, ctx: &Context) {
        let open = &mut self.agent_list.open;
        if let Some(found) = open.asked.as_ref().and_then(|asked| asked.job.poll())
            && let Some(Asked { workspace, row, .. }) = open.asked.take()
            && self.workspace.as_ref() == Some(&workspace)
            && self.page == Page::Workbench
            && self.next.is_none()
        {
            match found {
                Ok(Found::Terminal(terminal)) => self.go_to_running(ctx, &workspace, &terminal),
                Ok(Found::Chat(chat)) => {
                    self.request_session(&workspace, chat, SessionTarget::Open);
                }
                Ok(Found::Unsure(terminals)) => {
                    self.agent_list.open.unsure = Some(Unsure {
                        workspace,
                        row,
                        terminals,
                    });
                }
                Ok(Found::Nowhere) => self.request_transcript(ctx, &workspace, &row),
                Err(error) => {
                    self.error = Some(format!(
                        "The session was not opened: Ruca could not see whether it is open already. {error}"
                    ));
                }
            }
        }
        self.transcript_removal(ctx);
        self.unsure_dialog(ctx);
        if let Some(log) = &mut self.agent_list.log
            && !log.show(ctx)
        {
            self.agent_list.log = None;
        }
    }

    /// Asks before a second agent may start on a session.
    fn unsure_dialog(&mut self, ctx: &Context) {
        let Some(unsure) = self.agent_list.open.unsure.take() else {
            return;
        };
        if self.workspace.as_ref() != Some(&unsure.workspace) {
            return;
        }
        let agent = agent_name(&unsure.row.agent);
        let (mut go, mut resume, mut close) = (None, false, false);
        let modal = egui::Modal::new("session-may-be-open".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 440.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading("This session may be open already");
                ui.add(egui::Label::new(RichText::new(&unsure.row.title).strong()).truncate());
                controls::dialog_body(ui, 150.0, |ui| {
                    ui.label(format!(
                        "{agent} runs in the folder of this session, and Ruca cannot tell which session it has open there. Look first: two agents on one session can both write to its file."
                    ));
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for (at, terminal) in unsure.terminals.iter().enumerate() {
                            ui.push_id(terminal.id, |ui| {
                                if terminal_line(ui, terminal).clicked() {
                                    go = Some(at);
                                }
                            });
                        }
                    });
                });
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        resume = ui.button("Resume Anyway").clicked();
                        close = controls::ghost_button(ui, true, "Cancel").clicked();
                    },
                );
            });
        if let Some(at) = go {
            self.go_to_running(ctx, &unsure.workspace, &unsure.terminals[at]);
        } else if resume {
            self.request_transcript(ctx, &unsure.workspace, &unsure.row);
        } else if !close && !modal.should_close() {
            self.agent_list.open.unsure = Some(unsure);
        }
    }
}

/// A terminal by its name and its workspace, with the button that goes there.
fn terminal_line(ui: &mut Ui, terminal: &Running) -> Response {
    let place = terminal.owner.as_ref().or(terminal.folders.first());
    let place = place.and_then(|path| path.file_name()).unwrap_or_default();
    let name = format!("{} · {}", terminal.name, place.to_string_lossy());
    let size = egui::vec2(ui.available_width(), 28.0);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        let go = controls::primary_button(ui, true, "Go to Terminal");
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(name).truncate());
        });
        go
    })
    .inner
}
