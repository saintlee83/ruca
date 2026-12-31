//! What the `ruca` command line asks of this window: tabs to open and panes to act on.

mod browser;
pub(crate) mod contact;
mod create;

use crate::{
    Desktop, Page, ProjectKind, Tab,
    document::Document,
    egui,
    job::Job,
    review::file::{self, Mode, Request, Source as Change, Target},
    single_instance::bring_forward,
    state::SavedTab,
    terminal::{LinkWorkspace, Source, SourcePosition, Terminal},
    terminal_owners::Owners,
    workbench::is_picture,
};
use ruca_sessions::{
    Info, Uuid,
    desktop::{self, Command, Done, Pane},
};
use ruca_workspace::{Project, Store, canonical_path, reach, spelling};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

/// A tab name the strip can show; longer ones are a mistake.
const TITLE_LIMIT: usize = 500;

#[derive(Default)]
pub(crate) struct Requests {
    /// The folder may hold commands nobody looked at yet.
    pub waiting: bool,
    contacts: contact::Inbox,
    browser: browser::Inbox,
    /// The one command whose file or workspace is being looked up. The rest wait in the folder, where
    /// their senders can still withdraw them.
    checking: Option<(Uuid, Job<Found>)>,
}

enum Found {
    Opening(Opening),
    Browser(Box<desktop::browser::Proposal>),
    Unopened(Command, Unopened),
    Created(Box<create::Created>),
}

/// The workspace a command for panes is about, which this window had not opened.
struct Unopened {
    workspace: PathBuf,
    /// Its sessions, and those this found to be its own in an older layout.
    known: Vec<Info>,
    owned: BTreeMap<Uuid, String>,
}

/// A file or change that was found in a workspace of a registered project.
struct Opening {
    project: Project,
    workspace: PathBuf,
    focus: bool,
    what: What,
}

enum What {
    File(Source),
    Diff(Target),
}

/// Look the request's paths up. Nothing in it is trusted: the workspace must be in the
/// catalog, and the file in that workspace, behind no link out of it.
fn check(
    store: &Store,
    worktree: &Path,
    path: &Path,
    focus: bool,
    find: impl FnOnce(&Project, &Path, &Path) -> io::Result<What>,
) -> io::Result<Opening> {
    let workspace = canonical_path(worktree)?;
    let project = project_of(store, &workspace)?;
    let what = find(&project, &workspace, path)?;
    Ok(Opening {
        project,
        workspace,
        focus,
        what,
    })
}

fn project_of(store: &Store, workspace: &Path) -> io::Result<Project> {
    let mut silent = None;
    store
        .list()?
        .into_iter()
        .find(|project| {
            // A project that cannot be read does not hide the others.
            reach::known(store.workspaces(project, false), &mut silent)
                .is_some_and(|rows| rows.iter().any(|row| row.path == workspace))
        })
        .ok_or_else(|| {
            if let Some(silent) = silent {
                return silent;
            }
            let archived = store.archived_paths();
            let why = if archived.is_ok_and(|paths| paths.contains(workspace)) {
                "is archived. Restore it in Ruca first."
            } else {
                "is not a workspace of a project in Ruca."
            };
            io::Error::other(format!("{} {why}", workspace.display()))
        })
}

fn pane_title(title: &str) -> Result<&str, String> {
    let title = title.trim();
    if title.chars().any(char::is_control) || title.chars().count() > TITLE_LIMIT {
        return Err(format!(
            "A pane title is one line of up to {TITLE_LIMIT} characters."
        ));
    }
    Ok(title)
}

fn missing(pane: &Pane) -> String {
    match pane {
        Pane::Terminal(id) => format!("Ruca has no open terminal pane {id}."),
        Pane::ActiveIn(path) => format!("Ruca has no open terminal pane in {}.", path.display()),
    }
}

/// Look up whose panes a command is about: as on a first visit, those of the saved strip and
/// the sessions started there by other means.
fn find_unopened(
    store: &Store,
    sessions: &ruca_sessions::Store,
    owners: &Owners,
    pane: &Pane,
) -> io::Result<Unopened> {
    let named = match pane {
        Pane::ActiveIn(path) => path.clone(),
        Pane::Terminal(id) => {
            let listed = sessions.list_for_desktop(|other| other == *id)?;
            let found = listed.iter().find(|(info, _)| info.id == *id);
            let (info, recorded) = found.ok_or_else(|| io::Error::other(missing(pane)))?;
            let owner = owners.owner(info, recorded.as_deref());
            owner.unwrap_or(&info.cwd).to_owned()
        }
    };
    let workspace = canonical_path(&named).map_err(|e| {
        let why = format!("The folder {} cannot be opened: {e}", named.display());
        io::Error::new(e.kind(), why)
    })?;
    project_of(store, &workspace)?;
    let mut owned = BTreeMap::new();
    let known = owners.restore(sessions, &workspace, &mut owned)?;
    Ok(Unopened {
        workspace,
        known,
        owned,
    })
}

fn outside(path: &Path) -> io::Error {
    io::Error::other(format!("{} is not in this workspace.", path.display()))
}

fn find_file(
    workspace: &Path,
    path: &Path,
    position: Option<SourcePosition>,
) -> io::Result<Source> {
    let full = canonical_path(&workspace.join(path))
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    let name = full.strip_prefix(workspace).map_err(|_| outside(path))?;
    let root = cap_std::fs::Dir::open_ambient_dir(workspace, cap_std::ambient_authority())?;
    let inside = LinkWorkspace {
        path: workspace,
        root: &root,
    };
    let file = name
        .to_str()
        .and_then(|name| inside.source(workspace, name, position))
        .ok_or_else(|| {
            io::Error::other(format!("{} is not a file Ruca can open.", path.display()))
        })?;
    if !is_picture(&file.path) {
        // Say now what the editor would refuse when the tab is first shown.
        Document::open(&root, file.path.clone())
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    }
    Ok(file)
}

fn find_change(project: &Project, workspace: &Path, path: &Path, staged: bool) -> io::Result<What> {
    if project.kind != ProjectKind::Git {
        return Err(io::Error::other(
            "This workspace is a plain folder. Only a Git workspace has changes.",
        ));
    }
    // A deleted file has no canonical path. Git's own list decides what is in the workspace.
    let name = spelling::within(workspace, path).unwrap_or_else(|| path.to_owned());
    let name = name.to_str().ok_or_else(|| outside(path))?;
    let name = if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name.to_owned()
    };
    let target = file::changed(workspace, &name, staged)?;
    // Orca opens a newly written Markdown document in the editor.
    if target.source == Change::Untracked
        && crate::diff::preview_of(path) == Some(crate::diff::Preview::Markdown)
    {
        return find_file(workspace, path, None).map(What::File);
    }
    Ok(What::Diff(target))
}

impl Desktop {
    pub(crate) fn cli_requests(&mut self, ctx: &egui::Context) {
        // As with a later launch, a closing window accepts nothing more.
        if ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        while let Some(instance) = &mut self.instance {
            let (id, result) = if let Some((id, job)) = &instance.commands.checking {
                let Some(found) = job.poll() else { return };
                let id = *id;
                instance.commands.checking = None;
                let result = match found {
                    Err(e) => Err(e.to_string()),
                    Ok(Found::Unopened(command, place)) => self.act_unopened(ctx, command, place),
                    Ok(Found::Opening(opening)) => {
                        self.open_from_cli(ctx, opening).map(|message| Done {
                            message,
                            ..Default::default()
                        })
                    }
                    Ok(Found::Created(created)) => self.show_created(*created),
                    Ok(Found::Browser(proposal)) => self.request_browser(ctx, proposal),
                };
                (id, result)
            } else {
                if !instance.commands.waiting {
                    return;
                }
                let Some((id, command)) = desktop::accept(&instance.requests) else {
                    instance.commands.waiting = false;
                    return;
                };
                let store = self.store.clone();
                match command {
                    Err(e) => (id, Err(format!("Ruca cannot read the request: {e}"))),
                    Ok(Command::OpenFile {
                        worktree,
                        path,
                        line,
                        column,
                        focus,
                    }) => {
                        let job = Job::start(ctx, move || {
                            check(&store, &worktree, &path, focus, |_, workspace, path| {
                                let position = line.and_then(|line| {
                                    let column = column.map(|column| column as usize);
                                    SourcePosition::from_one_based(line as usize, column)
                                });
                                find_file(workspace, path, position).map(What::File)
                            })
                            .map(Found::Opening)
                        });
                        instance.commands.checking = Some((id, job));
                        continue;
                    }
                    Ok(Command::OpenDiff {
                        worktree,
                        path,
                        staged,
                        focus,
                    }) => {
                        let job = Job::start(ctx, move || {
                            check(
                                &store,
                                &worktree,
                                &path,
                                focus,
                                |project, workspace, path| {
                                    find_change(project, workspace, path, staged)
                                },
                            )
                            .map(Found::Opening)
                        });
                        instance.commands.checking = Some((id, job));
                        continue;
                    }
                    Ok(Command::ReviewBrowser(proposal))
                        if self.workspace.as_ref() != Some(&proposal.worktree) =>
                    {
                        (id, Err("Open the approved workspace first.".into()))
                    }
                    Ok(Command::ReviewBrowser(proposal)) => {
                        let workspace = proposal.worktree.clone();
                        let job = Job::on(ctx, &workspace, move || {
                            drop(proposal.verify(&store)?);
                            Ok(Found::Browser(proposal))
                        });
                        instance.commands.checking = Some((id, job));
                        continue;
                    }
                    Ok(Command::ProposeDraft { to, message }) => {
                        (id, self.request_contact(ctx, to, message))
                    }
                    Ok(Command::RunAutomation { id: schedule }) => {
                        let requests = instance.requests.clone();
                        // The caller hears how it began from the job, which a closing window
                        // waits for. The page does not show an error the user has not caused.
                        self.start_run(
                            ctx,
                            move |chats| chats.schedule_by_id(schedule),
                            move |started| {
                                let reply = started.map_err(|e| e.to_string()).map(|()| Done {
                                    message: "Started a run.".to_owned(),
                                    ..Default::default()
                                });
                                desktop::answer(&requests, id, &reply)
                            },
                        );
                        continue;
                    }
                    Ok(Command::Split {
                        worktree,
                        terminal,
                        down,
                        title,
                        argv,
                    }) => {
                        match self.create_from_cli(
                            ctx,
                            worktree,
                            title,
                            argv,
                            Some((terminal, down)),
                        ) {
                            Err(why) => (id, Err(why)),
                            Ok(job) => {
                                if let Some(instance) = &mut self.instance {
                                    instance.commands.checking = Some((id, job));
                                }
                                continue;
                            }
                        }
                    }
                    Ok(Command::Create {
                        worktree,
                        title,
                        argv,
                    }) => match self.create_from_cli(ctx, worktree, title, argv, None) {
                        Err(why) => (id, Err(why)),
                        Ok(job) => {
                            if let Some(instance) = &mut self.instance {
                                instance.commands.checking = Some((id, job));
                            }
                            continue;
                        }
                    },
                    Ok(command) => {
                        if let Some(pane) = self.unopened(&command) {
                            let owners = self.terminal_owners();
                            let sessions = self.sessions.clone();
                            let job = Job::start(ctx, move || {
                                let place = find_unopened(&store, &sessions, &owners, &pane)?;
                                Ok(Found::Unopened(command, place))
                            });
                            if let Some(instance) = &mut self.instance {
                                instance.commands.checking = Some((id, job));
                            }
                            continue;
                        }
                        (id, self.act_from_cli(ctx, command))
                    }
                }
            };
            ctx.request_repaint();
            if let Some(instance) = &self.instance {
                // Without the reply the sender reports that the outcome is unknown.
                let _ = desktop::answer(&instance.requests, id, &result);
            }
        }
    }

    /// Whether a dialog waits for an answer that a jump elsewhere would lose or change.
    pub(crate) fn asking(&self) -> bool {
        self.contact_pending()
            || self.reviewing_browser()
            || self.bot_request.is_some()
            || self.agent_list.removal.is_some()
            || self.floating.needs_answer()
            || self.quit_all.open()
            || self.updates.installing()
            || self.next.is_some()
            || self.closing.is_some()
            || self.form.is_some()
            || self.prompt.is_some()
            || self.markdown_dialog.is_some()
            || self.open_failed.is_some()
            || self.disk_change.comparing()
    }

    fn open_from_cli(&mut self, ctx: &egui::Context, opening: Opening) -> Result<String, String> {
        let name = match &opening.what {
            What::File(file) => file.path.display().to_string(),
            What::Diff(target) => format!("diff for {}", target.path),
        };
        self.know(&opening.project);
        if opening.focus {
            self.open_in_front(ctx, opening)?;
            bring_forward(ctx);
            return Ok(format!("Opened {name}."));
        }
        let stayed = self.open_behind(ctx, opening)?;
        Ok(if stayed {
            format!("{name} is already on screen. Add --focus to go to the line.")
        } else {
            format!("Opened {name}.")
        })
    }

    /// One can have been added by the command line since this window last read the catalog.
    fn know(&mut self, project: &Project) {
        if !self.projects.iter().any(|p| p.path == project.path) {
            self.projects.push(project.clone());
            self.listings_stale = true;
        }
    }

    fn open_in_front(&mut self, ctx: &egui::Context, opening: Opening) -> Result<(), String> {
        let Opening {
            project,
            workspace,
            what,
            ..
        } = opening;
        if self.asking() {
            return Err(
                "Ruca is waiting for an answer in a dialog, so nothing was opened.".to_owned(),
            );
        }
        if self.workspace.as_ref() != Some(&workspace) {
            // The window would ask about these, and an answer may never come.
            if self.has_edits() {
                return Err(
                    "Ruca shows a workspace with unsaved text. Save it first, or open \
                            the tab without --focus."
                        .to_owned(),
                );
            }
            self.select_project(Some(project), Some(workspace.clone()));
            if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
                let why = self.error.take();
                return Err(why.unwrap_or_else(|| "The workspace did not open.".to_owned()));
            }
            self.wake_workspace(ctx);
        }
        let shown = self.error.take();
        match what {
            What::File(file) => {
                let second = self.active_group(&workspace);
                let path = self.open_document_in_group(file.path, second, false, false);
                if self.error.is_none() && self.open_failed.is_none() {
                    if let Some(position) = file.position {
                        self.go_to(ctx, &workspace, &path, position);
                    }
                    self.focus_opened_file(ctx, &workspace, &path);
                }
            }
            What::Diff(target) => {
                self.page = Page::Workbench;
                let request = Request {
                    target,
                    mode: Mode::Permanent,
                };
                self.open_change(ctx, &workspace, request);
            }
        }
        let refused = self.open_failed.take().map(|failed| failed.why);
        let failed = std::mem::replace(&mut self.error, shown);
        refused.or(failed).map_or(Ok(()), Err)
    }

    /// Open a tab and change nothing on screen. Tells whether a line was asked for in a file
    /// that is in front already, where going to it would move the cursor being typed at.
    fn open_behind(&mut self, ctx: &egui::Context, opening: Opening) -> Result<bool, String> {
        let Opening {
            workspace, what, ..
        } = opening;
        let active = self.workspace.as_ref() == Some(&workspace);
        let Some(tabs) = self.benches.get_mut(&workspace) else {
            // Its strip is read from the saved state on the first visit.
            let (tab, file) = match what {
                What::File(file) => {
                    let name = file.path.to_string_lossy().into_owned();
                    (SavedTab::File(name), Some(file))
                }
                What::Diff(target) => (SavedTab::Diff(target), None),
            };
            self.save_tab(&workspace, tab).map_err(|e| e.to_string())?;
            if let Some(file) = file
                && let Some(position) = file.position
            {
                self.go_to(ctx, &workspace, &file.path, position);
            }
            return Ok(false);
        };
        let file = match what {
            What::Diff(target) => {
                let index = tabs.insert_behind(Tab::Diff(file::View::new(target.clone(), false)));
                if let Tab::Diff(view) = &mut tabs.list[index] {
                    if view.target == target {
                        view.preview = false;
                        view.reload();
                    } else {
                        // The source of a rename changed.
                        *view = file::View::new(target, false);
                    }
                }
                return Ok(false);
            }
            What::File(file) => file,
        };
        let tree = self.explorer.as_ref().filter(|_| active);
        let path = tree.map_or_else(|| file.path.clone(), |e| e.spelled(&file.path));
        if is_picture(&path) {
            tabs.insert_behind(Tab::Image(path));
            return Ok(false);
        }
        let known = tabs.list.len();
        if active {
            let explorer = self.explorer.as_mut().ok_or("The workspace is not open.")?;
            let shown = explorer.active;
            let opened = explorer.preview(path.clone());
            explorer.active = shown;
            opened.map_err(|e| e.to_string())?;
        }
        let index = tabs.insert_behind(Tab::File(path.clone()));
        if tabs.preview.as_ref() == Some(&path) {
            tabs.preview = None;
        }
        // Another page, such as Settings, covers the tabs.
        let shown = active
            && self.page == Page::Workbench
            && (index == tabs.front
                || tabs.beside() == Some(index)
                || tabs
                    .group_fronts()
                    .is_some_and(|(a, b)| a == index || b == index));
        let fresh = index == known;
        if let Some(position) = file.position {
            if shown && !fresh {
                return Ok(true);
            }
            self.go_to(ctx, &workspace, &path, position);
        } else if active && fresh && crate::navigation::opens_rendered(&self.settings, &path) {
            self.previews.insert(path);
        }
        Ok(false)
    }

    /// Have the editor show a place in a file once that file is the one in front.
    pub(crate) fn go_to(
        &self,
        ctx: &egui::Context,
        workspace: &Path,
        path: &Path,
        position: SourcePosition,
    ) {
        let id = self.benches.get(workspace).map_or_else(
            || crate::tabs::Tabs::default().editor_id(workspace, path),
            |tabs| tabs.editor_id(workspace, path),
        );
        ctx.data_mut(|d| d.insert_temp(id.with("terminal-position"), position));
    }

    /// The workspace and session of the pane a command names.
    fn pane_from_cli(&self, pane: Pane) -> Result<(PathBuf, Uuid), String> {
        let found = match &pane {
            Pane::Terminal(id) => self
                .benches
                .iter()
                .find(|(_, tabs)| tabs.list.iter().any(|tab| tab.has_session(*id)))
                .map(|(workspace, _)| (workspace.clone(), *id)),
            Pane::ActiveIn(workspace) => self
                .benches
                .get(workspace)
                .and_then(|tabs| Some((workspace.clone(), tabs.terminal_in_use()?))),
        };
        found.ok_or_else(|| missing(&pane))
    }

    /// The pane a command names, or any of its workspace, when no open workspace has it.
    fn unopened(&self, command: &Command) -> Option<Pane> {
        let pane = match command {
            Command::Send { pane, .. }
            | Command::Close { pane, .. }
            | Command::SetPaneTitle { pane, .. } => pane.clone(),
            Command::CloseAll { worktree } => Pane::ActiveIn(worktree.clone()),
            Command::Show
            | Command::ReviewBrowser(_)
            | Command::ProposeDraft { .. }
            | Command::Switch { .. }
            | Command::Split { .. }
            | Command::OpenFile { .. }
            | Command::OpenDiff { .. }
            | Command::Create { .. }
            | Command::RunAutomation { .. }
            | Command::List { .. } => return None,
        };
        let open = match &pane {
            Pane::Terminal(id) => {
                let mut tabs = self.benches.values().flat_map(|tabs| &tabs.list);
                tabs.any(|tab| tab.has_session(*id))
            }
            Pane::ActiveIn(workspace) => self.benches.contains_key(workspace),
        };
        (!open).then_some(pane)
    }

    /// Act on the strip a workspace was left with, and put it away again. It stays unopened:
    /// nothing follows its programs, loads its pages or tidies its chats for this.
    fn act_unopened(
        &mut self,
        ctx: &egui::Context,
        command: Command,
        place: Unopened,
    ) -> desktop::Reply {
        let Unopened {
            workspace,
            known,
            owned,
        } = place;
        // Opened by the user in the meantime.
        if self.benches.contains_key(&workspace) {
            return self.act_from_cli(ctx, command);
        }
        if self.deletes(&workspace) {
            return Err("This workspace is being deleted.".to_owned());
        }
        if !matches!(command, Command::Send { .. }) {
            // The strip on disk may be newer than the one known here.
            self.save_now(ctx).map_err(|why| {
                format!(
                    "Nothing was changed, as Ruca cannot save its tabs. {why} Look at its window, then try again."
                )
            })?;
        }
        let strip = self
            .saved_strip(&workspace, Some(known))
            .map_err(|e| format!("Nothing was done, as a terminal there cannot be read: {e}"))?;
        self.legacy_pane_owners.extend(owned);
        self.benches.insert(workspace.clone(), strip);
        let before = self.snapshot(ctx);
        let result = self.act_from_cli(ctx, command);
        let after = self.snapshot(ctx);
        self.benches.remove(&workspace);
        if before.workspaces != after.workspaces || before.pane_names != after.pane_names {
            self.keep_strips(ctx, after).map_err(|why| {
                let done = result.as_ref().map_or_else(|e| e, |done| &done.message);
                format!(
                    "{done} Ruca could not save that for its next start. {why} Look at its window."
                )
            })?;
        }
        result
    }

    fn terminal_from_cli(&mut self, workspace: &Path, id: Uuid) -> Option<&mut Terminal> {
        self.benches
            .get_mut(workspace)?
            .terminals_mut()
            .flat_map(|split| split.leaves_mut())
            .find(|terminal| terminal.id() == id)
    }

    fn act_from_cli(&mut self, ctx: &egui::Context, command: Command) -> desktop::Reply {
        self.fill_all_now();
        const GONE: &str = "The terminal pane is gone.";
        let (message, terminal) = match command {
            // Answered separately by the caller.
            Command::ProposeDraft { .. }
            | Command::ReviewBrowser(_)
            | Command::OpenFile { .. }
            | Command::OpenDiff { .. }
            | Command::Create { .. }
            | Command::Split { .. }
            | Command::RunAutomation { .. } => {
                unreachable!()
            }
            Command::Switch { worktree, terminal } => {
                if self.asking() || self.deletes(&worktree) {
                    return Err(
                        "Ruca is busy with another request. Try again after it finishes.".into(),
                    );
                }
                if !self
                    .terminals_of(&worktree)
                    .iter()
                    .any(|p| p.id == terminal)
                {
                    return Err(missing(&Pane::Terminal(terminal)));
                }
                if self.workspace.as_ref() != Some(&worktree)
                    && (self.has_edits() || self.listed_owner(&worktree).is_none())
                {
                    return Err("Open that workspace in Ruca first. Unsaved changes and unavailable workspaces require your attention.".into());
                }
                self.open_thread(worktree, crate::activity::ThreadKey::Terminal(terminal));
                bring_forward(ctx);
                (format!("Requested terminal {terminal}."), Some(terminal))
            }
            Command::List { worktree } => {
                return Ok(Done {
                    terminals: self.terminals_of(&worktree),
                    ..Default::default()
                });
            }
            Command::Show => {
                #[cfg(target_os = "macos")]
                crate::lifecycle::show_behind();
                // On Windows the command line has restored it, without the focus. X11 restores a
                // window only by activating it, and Wayland not at all.
                let minimized = ctx.input(|i| i.viewport().minimized) == Some(true);
                // egui does not follow the state on macOS, where a visible window ignores this.
                if cfg!(target_os = "macos") || (cfg!(not(windows)) && minimized) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                }
                ("Ruca is running.".to_owned(), None)
            }
            Command::Send {
                pane,
                text,
                enter,
                interrupt,
            } => {
                let (workspace, id) = self.pane_from_cli(pane)?;
                self.terminal_from_cli(&workspace, id)
                    .ok_or(GONE)?
                    .type_from_cli(&text, enter, interrupt)
                    .map_err(|e| format!("Nothing was sent to terminal {id}: {e}."))?;
                (format!("Sent input to terminal {id}."), Some(id))
            }
            Command::SetPaneTitle { pane, title } => {
                let title = pane_title(&title)?;
                let (workspace, id) = self.pane_from_cli(pane)?;
                self.terminal_from_cli(&workspace, id).ok_or(GONE)?.name =
                    (!title.is_empty()).then(|| title.to_owned());
                let message = if title.is_empty() {
                    format!("Cleared the title of terminal {id}.")
                } else {
                    format!("Set the title of terminal {id} to \"{title}\".")
                };
                (message, Some(id))
            }
            Command::Close { pane, tab } => {
                let (workspace, id) = self.pane_from_cli(pane)?;
                self.may_close()?;
                let tabs = self.benches.get(&workspace).ok_or(GONE)?;
                let found = tabs.list.iter().find(|tab| tab.has_session(id));
                let key = found.ok_or(GONE)?.key();
                self.close_from_cli(&workspace, &[key], (!tab).then_some(id))?;
                let what = if tab {
                    "the tab of terminal"
                } else {
                    "terminal"
                };
                (format!("Closed {what} {id}."), Some(id))
            }
            Command::CloseAll { worktree } => {
                self.may_close()?;
                let Some(tabs) = self.benches.get(&worktree) else {
                    return Err(missing(&Pane::ActiveIn(worktree)));
                };
                if self.opening_terminal(&worktree) {
                    return Err("A terminal is still starting there. Try again.".to_owned());
                }
                let terminals = tabs.list.iter().filter(|t| matches!(t, Tab::Terminal(_)));
                let keys: Vec<_> = terminals.map(Tab::key).collect();
                self.close_from_cli(&worktree, &keys, None)?;
                (format!("Closed {} terminal tabs.", keys.len()), None)
            }
        };
        Ok(Done {
            message,
            terminal,
            ..Default::default()
        })
    }

    /// The window itself closes nothing more while it asks about one.
    fn may_close(&self) -> Result<(), String> {
        if self.closing.is_some() || self.next.is_some() {
            return Err(
                "Ruca is waiting for an answer in a dialog, so nothing was closed.".to_owned(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
