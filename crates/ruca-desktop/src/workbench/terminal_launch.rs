//! A launch publishes its tab synchronously, then fills that exact slot.
//! Worker completion order never determines strip order or keyboard focus.

use super::{Desktop, OsString, Path, PathBuf, Tab, Terminal, Uuid, egui, shell_argv};
use crate::{Launch, job::Job, split::Split};
use ruca_sessions::TerminalChat;
use std::io;

#[derive(Clone, Copy)]
pub(crate) enum LaunchTarget {
    Tab(Uuid),
    Split { pane: Uuid, down: bool },
}

/// What a command finds in its environment beside the usual.
type Variables = Vec<(OsString, OsString)>;

struct Placement {
    workspace: PathBuf,
    directory: StartDirectory,
    beside: Option<(Uuid, bool)>,
    second: bool,
    variables: Variables,
}

enum StartDirectory {
    Exact(PathBuf),
    Inherit {
        startup: PathBuf,
        reported: Option<PathBuf>,
    },
}

impl StartDirectory {
    /// Run on the launch worker. A reported folder or workspace can be on
    /// a disconnected volume and the pane may have moved in the meantime.
    fn resolve(self, workspace: &Path) -> io::Result<PathBuf> {
        match self {
            Self::Exact(cwd) => Ok(cwd),
            Self::Inherit { startup, reported } => match reported {
                Some(dir) if dir.is_dir() => Ok(dir),
                _ => super::terminal_reopen::reopen_cwd(workspace, &startup),
            },
        }
    }
}

impl LaunchTarget {
    pub(crate) fn index(self, tabs: &crate::tabs::Tabs) -> Option<usize> {
        tabs.list.iter().position(|tab| match self {
            Self::Tab(id) => matches!(tab, Tab::Starting(slot) if *slot == id),
            Self::Split { pane, .. } => tab.has_session(pane),
        })
    }
}

impl Desktop {
    pub(crate) fn active_group(&self, workspace: &Path) -> bool {
        self.benches
            .get(workspace)
            .is_some_and(|tabs| tabs.in_group(tabs.front))
    }

    /// Explicit new-shell requests may use an external application. Startup,
    /// agents, pane splits and reopening continue through the managed PTY path.
    pub(crate) fn new_terminal_in_group(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        second: bool,
    ) {
        self.new_terminal_at(ctx, workspace.clone(), workspace, second);
    }

    /// Explorer selects an initial directory. Both explicit entry points
    /// honor the terminal application and the built-in shell settings.
    pub(crate) fn new_terminal_at(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        cwd: PathBuf,
        second: bool,
    ) {
        #[cfg(target_os = "macos")]
        if self.open_external_terminal(ctx, &cwd) {
            return;
        }
        self.launch_terminal(
            ctx,
            Placement {
                workspace,
                directory: StartDirectory::Exact(cwd),
                beside: None,
                second,
                variables: vec![],
            },
            vec![],
            None,
        );
    }

    pub(crate) fn start_session(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        argv: Vec<OsString>,
        beside: Option<(Uuid, bool)>,
    ) {
        if let Some(beside) = beside {
            self.start_terminal(ctx, workspace, argv, Some(beside));
        } else {
            let second = self.active_group(&workspace);
            self.start_session_in_group(ctx, workspace, argv, second);
        }
    }

    pub(crate) fn start_session_in_group(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        argv: Vec<OsString>,
        second: bool,
    ) {
        if let Some(provider) = self.opens_as_chat(&argv) {
            self.open_chat_draft_in_group(workspace, second)
                .start_new(provider);
        } else {
            self.start_terminal_in_group(ctx, workspace, argv, None, second, None);
        }
    }

    /// Setup is always a standalone command, and so is an issue command. Return its persistent
    /// session ID only after a terminal worker has been started successfully.
    pub(crate) fn start_script_terminal(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        folder: &Path,
        title: &str,
        script: String,
        variables: Variables,
    ) -> std::sync::mpsc::Receiver<Uuid> {
        let sessions = self.sessions.clone();
        let (owner, folder) = (workspace.to_owned(), folder.to_owned());
        let rows = self.settings.scrollback_rows;
        let (tx, rx) = std::sync::mpsc::channel();
        let result = Job::start(ctx, move || {
            let argv = ["/bin/sh".into(), "-c".into(), script.into()];
            ruca_sessions::chat::shell_env::settle();
            let terminal = Terminal::open(&sessions, &owner, &folder, &argv, &variables, rows)?;
            let _ = tx.send(terminal.id());
            Ok(terminal)
        });
        self.queue_terminal(workspace.to_owned(), None, false, None, result);
        self.session_starts.last_mut().unwrap().title = Some(title.to_owned());
        ctx.request_repaint();
        rx
    }

    /// Launch an explicit terminal even for agents configured to open in chat.
    pub(crate) fn start_terminal(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        argv: Vec<OsString>,
        beside: Option<(Uuid, bool)>,
    ) {
        let second = self.active_group(&workspace);
        self.start_terminal_in_group(ctx, workspace, argv, beside, second, None);
    }

    /// The first terminal of a new workspace, whose command runs the setup script first, or a
    /// program that needs variables of its own.
    pub(crate) fn start_with_variables(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        argv: Vec<OsString>,
        variables: Variables,
    ) {
        let place = Placement {
            directory: StartDirectory::Exact(workspace.clone()),
            beside: None,
            second: self.active_group(&workspace),
            variables,
            workspace,
        };
        self.launch_terminal(ctx, place, argv, None);
    }

    pub(crate) fn configured_shell(&self) -> Result<Vec<OsString>, String> {
        let shell = self.settings.terminal_shell.trim();
        if shell.is_empty() {
            Ok(Vec::new())
        } else {
            shell_argv(shell, &self.settings.shell_arguments)
        }
    }

    pub(crate) fn start_terminal_in_group(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        argv: Vec<OsString>,
        beside: Option<(Uuid, bool)>,
        second: bool,
        source: Option<TerminalChat>,
    ) {
        if beside.is_some() {
            self.fill_all_now();
        }
        // A shell without OSC 7 can still have started in an Explorer
        // subfolder. Reuse it only while the original path remains valid.
        let inherited = beside.filter(|_| source.is_none()).and_then(|(pane, _)| {
            let terminal = self
                .benches
                .get(&workspace)?
                .terminals()
                .flat_map(|s| s.leaves())
                .find(|t| t.id() == pane)?;
            let directory = StartDirectory::Inherit {
                startup: terminal.startup_cwd().to_owned(),
                reported: terminal.reported_dir(),
            };
            Some((directory, terminal.variables_for(&argv)))
        });
        let (directory, variables) =
            inherited.unwrap_or_else(|| (StartDirectory::Exact(workspace.clone()), vec![]));
        self.launch_terminal(
            ctx,
            Placement {
                workspace,
                directory,
                beside,
                second,
                variables,
            },
            argv,
            source,
        );
    }

    /// Runs a command in a folder of the workspace, which need not be its root.
    pub(crate) fn start_terminal_in_folder(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        cwd: PathBuf,
        argv: Vec<OsString>,
        second: bool,
    ) {
        self.launch_terminal(
            ctx,
            Placement {
                workspace,
                directory: StartDirectory::Exact(cwd),
                beside: None,
                second,
                variables: vec![],
            },
            argv,
            None,
        );
    }

    fn launch_terminal(
        &mut self,
        ctx: &egui::Context,
        place: Placement,
        argv: Vec<OsString>,
        source: Option<TerminalChat>,
    ) {
        let Placement {
            workspace,
            directory,
            beside,
            second,
            variables,
        } = place;
        if let Some(tabs) = self.benches.get_mut(&workspace) {
            tabs.initial_shell = false;
        }
        let configured = source.is_none() && argv.is_empty();
        let argv = if configured {
            match self.configured_shell() {
                Ok(argv) => argv,
                Err(e) => {
                    self.error = Some(e);
                    return;
                }
            }
        } else {
            argv
        };
        let sessions = self.sessions.clone();
        let owner = workspace.clone();
        let rows = self.settings.scrollback_rows;
        #[cfg(unix)]
        let trust =
            (self.settings.agent_workspace_trust).then(|| (self.store.clone(), ctx.clone()));
        #[cfg(test)]
        let fixture = ctx.data_mut(|d| d.remove_temp::<Uuid>(egui::Id::new("next-test-shell")));
        self.queue_terminal(
            workspace,
            beside,
            second,
            source,
            Job::start(ctx, move || {
                // A UI test can supply a real, already ended session instead
                // of executing the test runner as a PTY worker.
                #[cfg(test)]
                if let Some(id) = fixture {
                    return Terminal::attach(sessions.open(id)?);
                }
                let cwd = directory.resolve(&owner)?;
                let argv = if configured {
                    crate::login_path::shell(argv, &cwd)?
                } else {
                    // The worker gets the PATH that is known when it starts.
                    ruca_sessions::chat::shell_env::settle();
                    argv
                };
                #[cfg(unix)]
                if let Some((store, ctx)) = trust {
                    let argv = source.map_or_else(|| argv.clone(), TerminalChat::command);
                    crate::agent_hooks::trust::before_start(&ctx, store, &owner, &cwd, &argv);
                }
                if let Some(source) = source {
                    let session = sessions.start_chat_terminal(
                        &cwd,
                        source,
                        &ruca_workspace::program::path()?,
                    )?;
                    Terminal::attach_with_scrollback(session, rows).map(Terminal::started_with_chat)
                } else {
                    Terminal::open(&sessions, &owner, &cwd, &argv, &variables, rows)
                }
            }),
        );
        ctx.request_repaint();
    }

    /// An approved local shell whose environment lives only in the worker.
    pub(crate) fn queue_local_terminal(&mut self, workspace: PathBuf, result: Job<Terminal>) {
        if let Some(tabs) = self.benches.get_mut(&workspace) {
            tabs.initial_shell = false;
        }
        let second = self.active_group(&workspace);
        self.queue_terminal(workspace, None, second, None, result);
    }

    fn queue_terminal(
        &mut self,
        workspace: PathBuf,
        beside: Option<(Uuid, bool)>,
        second: bool,
        source: Option<TerminalChat>,
        result: Job<Terminal>,
    ) {
        let target = match beside {
            Some((pane, down)) => LaunchTarget::Split { pane, down },
            None => {
                let id = Uuid::new_v4();
                self.benches
                    .entry(workspace.clone())
                    .or_default()
                    .insert_in_group(Tab::Starting(id), second, None);
                LaunchTarget::Tab(id)
            }
        };
        self.track_terminal_start(workspace, target, source, result);
    }

    pub(super) fn track_terminal_start(
        &mut self,
        workspace: PathBuf,
        target: LaunchTarget,
        source: Option<TerminalChat>,
        result: Job<Terminal>,
    ) {
        self.error = None;
        self.session_starts.push(Launch {
            workspace,
            target,
            replaces: false,
            source,
            resumes: None,
            title: None,
            quick: None,
            review_notes: None,
            taken: None,
            result,
        });
    }

    pub(super) fn finish_session_start(&mut self) {
        // A slow start must not block a later one in the same or another workspace.
        let mut i = 0;
        while i < self.session_starts.len() {
            if let Some(result) = self.session_starts[i].result.poll() {
                let launch = self.session_starts.remove(i);
                self.install_session(launch, result);
                self.history.refresh();
            } else {
                i += 1;
            }
        }
    }

    fn install_session(&mut self, launch: Launch, result: io::Result<Terminal>) {
        let Some(tabs) = self.benches.get_mut(&launch.workspace) else {
            self.retire_unclaimed(result);
            return;
        };
        let index = launch.target.index(tabs);
        let Some(index) = index else {
            // Closing a pending tab or source pane cancels the request. Never
            // recreate it in another strip or leave its process unattended.
            self.retire_unclaimed(result);
            return;
        };
        let mut terminal = match result {
            Ok(terminal) => terminal,
            Err(e) => {
                if matches!(launch.target, LaunchTarget::Tab(_)) {
                    tabs.close(index);
                }
                self.error = Some(e.to_string());
                return;
            }
        };
        if let Some(taken) = launch.taken {
            terminal.quotes(taken);
        }
        tabs.asleep = false;
        // The setting may have changed while the worker was starting.
        terminal.set_scrollback_rows(self.settings.scrollback_rows);
        if !self.settings.workspace_auto_name {
            terminal.forget_work();
        }
        if let Some(title) = launch.title {
            terminal.title = title;
        }
        // A title field can own the keyboard even on a background tab.
        // An arrival must wait for the user to finish typing.
        if index != tabs.front || tabs.renaming.is_some() {
            terminal.defer_focus();
        }
        if launch.replaces {
            if let (LaunchTarget::Split { pane, .. }, Tab::Terminal(split)) =
                (&launch.target, &tabs.list[index])
                && let Some(old) = split.leaves().iter().find(|t| t.id() == *pane)
            {
                terminal.name = old.name.clone();
            }
            terminal.note = Some((
                "--- previous session unavailable, started fresh ---",
                std::time::Instant::now(),
            ));
        }
        match launch.target {
            LaunchTarget::Tab(_) => {
                let next = Tab::Terminal(Split::Leaf(terminal));
                // A session can already be attached through history while its
                // worker notification is still queued.
                if tabs.index_of(&next.key()).is_some() {
                    tabs.close(index);
                } else {
                    if let Some(plan) = &mut self.closing {
                        plan.remap(&launch.workspace, &tabs.list[index].key(), &next.key());
                    }
                    tabs.replace_tab(index, next);
                    if let Some(batch) = launch.review_notes {
                        self.review.delivered(&launch.workspace, batch);
                    }
                    if let Some(command) = launch.quick
                        && let Tab::Terminal(split) = &mut tabs.list[index]
                    {
                        let pane = split.focused_mut();
                        pane.quick(&command.text, command.append_enter);
                    }
                }
            }
            LaunchTarget::Split { pane, down } => {
                let old = tabs.list[index].key();
                let Tab::Terminal(split) =
                    std::mem::replace(&mut tabs.list[index], Tab::NewSession)
                else {
                    unreachable!()
                };
                let (mut split, unused) =
                    split.insert(&|t: &Terminal| t.id() == pane, down, terminal);
                if launch.replaces && unused.is_none() {
                    split = split
                        .remove(&|t: &Terminal| t.id() == pane)
                        .0
                        .expect("the replacement pane remains");
                }
                for t in split.leaves_mut() {
                    t.expanded = false;
                }
                tabs.list[index] = Tab::Terminal(split);
                tabs.remap_key(&old, &tabs.list[index].key());
                if let Some(terminal) = unused {
                    self.retire_unclaimed(Ok(terminal));
                }
            }
        }
    }

    fn retire_unclaimed(&mut self, result: io::Result<Terminal>) {
        if let Ok(t) = result
            && !t.ended
            && let Err(e) = t.stop()
        {
            self.error = Some(e.to_string());
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    mod agent_rows;
    mod close_focus;
    mod divider_state;
    mod explorer_shell;
    mod move_pane;
    #[cfg(unix)]
    mod named_shell;
    mod pane_details;
    mod preview;
    mod shortcut_notices;
    use super::*;
    use crate::{Page, Store, shortcuts::Command, tabs::Tabs};
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn window(root: &Path) -> io::Result<(Desktop, PathBuf)> {
        let project = root.join("project");
        std::fs::create_dir(&project)?;
        let store = Store::new(root.join("state"));
        store.add(&project)?;
        let mut app = Desktop::new(store)?;
        let path = app.workspace.clone().unwrap();
        let mut tabs = Tabs::new(vec![Tab::Chat, Tab::Browser, Tab::new_chat()], 0);
        tabs.move_to_group(2, true, false, false);
        app.benches.insert(path.clone(), tabs);
        Ok((app, path))
    }

    fn request(app: &mut Desktop, path: &Path, second: bool) -> mpsc::Sender<io::Result<Terminal>> {
        let (send, receive) = mpsc::channel();
        let job = Job::start(&egui::Context::default(), move || {
            receive
                .recv_timeout(Duration::from_secs(60))
                .map_err(io::Error::other)?
        });
        app.queue_terminal(path.to_owned(), None, second, None, job);
        send
    }

    fn finish(app: &mut Desktop, remaining: usize) {
        let until = Instant::now() + Duration::from_secs(60);
        while app.session_starts.len() > remaining {
            app.finish_session_start();
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        assert_eq!(app.session_starts.len(), remaining);
    }

    // Re-open a failed worker's real terminal record. A directory cannot start a program.
    pub(in crate::workbench) fn terminal(app: &Desktop, path: &Path) -> io::Result<Terminal> {
        let old = app.sessions.list()?;
        assert!(app.sessions.start(path, &[], path).is_err());
        let record = app
            .sessions
            .list()?
            .into_iter()
            .find(|new| !old.iter().any(|old| old.id == new.id))
            .unwrap();
        Terminal::attach(app.sessions.open(record.id)?)
    }

    #[test]
    fn attaching_from_history_reveals_the_requested_child_under_an_expanded_sibling()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let mut active = terminal(&app, &path)?;
        active.expanded = true;
        active.last_active = true;
        let other = root.path().join("other");
        std::fs::create_dir(&other)?;
        let mut child = terminal(&app, &other)?;
        child.defer_focus();
        let id = child.id();
        let (split, _) = Split::Leaf(active).insert(&|_| true, false, child);
        app.benches.insert(
            path.clone(),
            Tabs::new(vec![Tab::Chat, Tab::Terminal(split)], 0),
        );
        app.attach_session(path.clone(), id, false);
        let tabs = &app.benches[&path];
        assert_eq!(tabs.list.len(), 2);
        let Some(Tab::Terminal(split)) = tabs.front() else {
            panic!("inactive tab")
        };
        assert_eq!(split.focused().id(), id);
        assert!(split.leaves().iter().all(|t| !t.expanded));
        Ok(())
    }

    #[test]
    fn review_note_ranges_wait_until_the_requested_terminal_is_installed() -> io::Result<()> {
        use crate::pulls::{chosen, taken};
        use crate::{diff::Note, review::Delivery};
        let tmp = tempfile::tempdir()?;
        let (mut app, workspace) = window(tmp.path())?;
        app.review.notes.insert(
            workspace.clone(),
            vec![Note {
                path: "file".into(),
                source: None,
                selected_text: None,
                start_line: Some(2),
                line: 4,
                text: "check this".into(),
                sent: false,
            }],
        );
        let ctx = egui::Context::default();
        let queue = |app: &mut Desktop| {
            let send = request(app, &workspace, false);
            let launch = app.session_starts.last_mut().unwrap();
            launch.review_notes = Some(Delivery::new(&app.review.notes[&workspace]));
            launch.taken = Some(taken(&ctx));
            send
        };
        let failed = queue(&mut app);
        assert!(failed.send(Err(io::Error::other("no terminal"))).is_ok());
        finish(&mut app, 0);
        assert!(!app.review.notes[&workspace][0].sent);
        assert_eq!(chosen(&ctx), 1);

        let cancelled = queue(&mut app);
        let index = app.benches[&workspace].front;
        app.close_tab(&workspace, index);
        assert!(cancelled.send(Ok(terminal(&app, &workspace)?)).is_ok());
        finish(&mut app, 0);
        assert!(!app.review.notes[&workspace][0].sent);
        assert_eq!(chosen(&ctx), 1);

        let ready = queue(&mut app);
        assert!(ready.send(Ok(terminal(&app, &workspace)?)).is_ok());
        finish(&mut app, 0);
        assert!(app.review.notes[&workspace][0].sent);
        assert_eq!(chosen(&ctx), 0);
        Ok(())
    }

    #[test]
    fn live_scrollback_applies_to_open_splits_hidden_tabs_pending_and_restored_panes()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let pair = Tab::Terminal(Split::Branch {
            ratio: Default::default(),
            down: true,
            first: Box::new(Split::Leaf(terminal(&app, &path)?)),
            second: Box::new(Split::Leaf(terminal(&app, &path)?)),
        });
        let hidden = Tab::Terminal(Split::Leaf(terminal(&app, &path)?));
        app.benches
            .insert(path.clone(), Tabs::new(vec![pair, hidden], 0));
        let waiting = request(&mut app, &path, false);
        let started = terminal(&app, &path)?;
        let capacities = |app: &Desktop| {
            app.benches[&path]
                .terminals()
                .flat_map(|split| split.leaves())
                .map(Terminal::scrollback_capacity)
                .collect::<Vec<_>>()
        };
        app.settings.scrollback_rows = 1;
        app.apply_scrollback();
        assert_eq!(capacities(&app), [1_000; 3]);
        app.settings.scrollback_rows = usize::MAX;
        app.apply_scrollback();
        assert_eq!(capacities(&app), [50_000; 3]);
        assert!(waiting.send(Ok(started)).is_ok());
        finish(&mut app, 0);
        assert_eq!(capacities(&app), [50_000; 4]);
        app.settings.scrollback_rows = 12_345;
        app.apply_scrollback();
        app.save_state(&egui::Context::default());
        drop(app);
        let restored = Desktop::new(Store::new(root.path().join("state")))?;
        assert_eq!(capacities(&restored), [12_345; 4]);
        Ok(())
    }

    #[test]
    fn saved_zoom_sizes_both_terminal_groups_correctly_from_the_first_frame() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, workspace) = window(root.path())?;
        let a = terminal(&app, &workspace)?;
        let b = terminal(&app, &workspace)?;
        let ids = [a.input_id(), b.input_id()];
        let mut tabs = Tabs::new(
            vec![Tab::Terminal(Split::Leaf(a)), Tab::Terminal(Split::Leaf(b))],
            0,
        );
        tabs.move_to_group(1, true, false, false);
        tabs.focus(0);
        app.benches.insert(workspace.clone(), tabs);
        app.sidebar_open = false;
        app.right_sidebar_open = true;
        let mut saved = app.snapshot(&egui::Context::default());
        saved.zoom = Some(0.5);
        saved.right_sidebar_width = Some(260.);
        saved.store(app.store.profile_dir())?;
        drop(app);

        let mut restored = Desktop::new(Store::new(root.path().join("state")))?;
        let ctx = egui::Context::default();
        restored.prepare_window(&ctx);
        // The native event adapter divides the logical window size by zoom
        // before starting an egui frame.
        let mut widths = Vec::new();
        for _ in 0..3 {
            let points = egui::vec2(760., 480.) / ctx.zoom_factor();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, points)),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| restored.show(ctx));
            widths.push(ids.map(|id| ctx.read_response(id).unwrap().rect.width()));
        }
        assert_eq!(ctx.zoom_factor(), 0.5);
        for [left, right] in widths {
            assert!(
                left > 500. && right > 500.,
                "unexpected grid widths {left}, {right}"
            );
            assert!((left - right).abs() < 16., "unequal split {left}, {right}");
        }
        Ok(())
    }

    #[test]
    fn restoring_terminal_splits_returns_input_only_to_the_remembered_pane() -> io::Result<()> {
        use egui_kittest::Harness;
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        app.right_sidebar_open = false;
        app.sidebar_open = false;
        let pair = |first, second| {
            Tab::Terminal(Split::Branch {
                ratio: Default::default(),
                down: true,
                first: Box::new(Split::Leaf(first)),
                second: Box::new(Split::Leaf(second)),
            })
        };
        let mut a = terminal(&app, &path)?;
        let b = terminal(&app, &path)?;
        let c = terminal(&app, &path)?;
        let mut d = terminal(&app, &path)?;
        let (left, right, next) = (a.input_id(), d.input_id(), c.input_id());
        a.focused = true;
        d.focused = true;
        d.expanded = true;
        let mut tabs = Tabs::new(vec![pair(a, b), pair(c, d)], 0);
        tabs.move_to_group(1, true, false, false);
        tabs.focus(0);
        app.benches.insert(path.clone(), tabs);
        app.save_state(&egui::Context::default());
        drop(app);
        let reopen = || -> io::Result<_> {
            let app = Desktop::new(Store::new(root.path().join("state")))?;
            let mut h = Harness::builder()
                .with_size(egui::vec2(1640., 940.))
                .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
            crate::configure_style(&h.ctx);
            h.run_steps(4);
            Ok(h)
        };
        let mut h = reopen()?;
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(left));
        let other = h.state().benches[&path]
            .terminals()
            .nth(1)
            .unwrap()
            .focused();
        assert_eq!(other.input_id(), right);
        assert!(other.expanded);
        h.state_mut().benches.get_mut(&path).unwrap().focus(1);
        h.run_steps(4);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(right));
        let ctx = h.ctx.clone();
        h.state_mut().open_settings(&ctx, None);
        h.run_steps(3);
        h.state_mut().close_settings(&ctx);
        h.run_steps(4);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(right));
        // A sidebar or inactive window should not replace the selected pane
        // with the first one. Check this again after collapsing the pane.
        h.state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .terminals_mut()
            .nth(1)
            .unwrap()
            .focused_mut()
            .expanded = false;
        h.run_steps(3);
        h.ctx.memory_mut(|m| m.surrender_focus(right));
        h.run_steps(3);
        h.state_mut().save_state(&ctx);
        drop(h);
        let mut h = reopen()?;
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(right));
        let other = h.state().benches[&path]
            .terminals()
            .nth(1)
            .unwrap()
            .focused();
        assert!(!other.expanded);
        assert_eq!(other.input_id(), right);
        h.ctx.memory_mut(|m| m.surrender_focus(right));
        h.run_steps(3);
        press(&mut h, egui::Modifiers::COMMAND, egui::Key::CloseBracket);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(next));
        Ok(())
    }

    #[test]
    fn a_pane_that_cannot_be_attached_again_is_named_and_the_others_come_back() -> io::Result<()> {
        use crate::state::{SavedTab, SavedTabs};
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let good = terminal(&app, &path)?.id();
        let ended = terminal(&app, &path)?.id();
        let running = terminal(&app, &path)?.id();
        let file = |id: Uuid, name| {
            let sessions = root.path().join("state/sessions");
            sessions.join(id.to_string()).join(name)
        };
        let change = |id, sql: &str| {
            rusqlite::Connection::open(file(id, "session.sqlite3"))
                .and_then(|db| db.execute_batch(sql))
                .map_err(io::Error::other)
        };
        change(ended, "UPDATE session SET rows=0")?;
        let saved = SavedTabs {
            tabs: [good, ended]
                .map(|id| SavedTab::Terminal(Split::Leaf(id)))
                .into(),
            ..Default::default()
        };
        let key: String = path.to_str().unwrap().into();
        app.saved.workspaces.insert(key, saved);
        // A session that is not in the strip must not cost the user the strip either.
        change(running, "UPDATE session SET state='running',stop=0")?;
        let owner = std::fs::File::open(file(running, "owner.lock"))?;
        // Not `try_lock`: a program another test starts right now holds a copy of the worker's for a moment.
        owner.lock()?;
        for broken in [ended, running] {
            change(broken, "UPDATE session SET rows=0")?;
            app.benches.remove(&path);
            app.error = None;
            app.restore_sessions(&path)?;
            let shown: Vec<_> = app.benches[&path]
                .terminals()
                .flat_map(|split| split.leaves())
                .map(|pane| pane.id())
                .collect();
            assert!(shown.contains(&good) && !shown.contains(&broken));
            let error = app.error.take().unwrap_or_default();
            assert!(error.contains(&broken.to_string()), "{error:?}");
            assert!(app.sessions.open(broken).is_ok());
            // The first one is well again for the next round.
            change(broken, "UPDATE session SET rows=24")?;
        }
        Ok(())
    }

    #[test]
    fn old_profiles_and_missing_active_panes_fall_back_to_the_first_survivor() -> io::Result<()> {
        use crate::state::{SavedTab, SavedTabs};
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let first = terminal(&app, &path)?.id();
        let second = terminal(&app, &path)?.id();
        let gone = Uuid::new_v4();
        let mut saved = SavedTabs {
            tabs: vec![SavedTab::Terminal(Split::Branch {
                ratio: Default::default(),
                down: false,
                first: Box::new(Split::Leaf(first)),
                second: Box::new(Split::Branch {
                    ratio: Default::default(),
                    down: true,
                    first: Box::new(Split::Leaf(gone)),
                    second: Box::new(Split::Leaf(second)),
                }),
            })],
            ..Default::default()
        };
        let legacy = serde_json::to_value(&saved)?;
        assert!(legacy.get("active_panes").is_none());
        saved = serde_json::from_value(legacy)?;
        for missing in [false, true] {
            if missing {
                saved.active_panes.insert(gone, true);
            }
            app.saved
                .workspaces
                .insert(path.to_str().unwrap().into(), saved.clone());
            app.benches.remove(&path);
            app.restore_sessions(&path)?;
            let split = app.benches[&path].terminals().next().unwrap();
            assert_eq!(split.focused().id(), first);
            assert_eq!(split.leaves().len(), 2);
            assert!(split.leaves().iter().all(|t| !t.expanded));
        }
        Ok(())
    }

    #[test]
    fn losing_the_first_pane_preserves_its_tab_group_focus_title_and_color() -> io::Result<()> {
        use crate::state::{SavedTab, SavedTabs};
        use egui_kittest::Harness;
        for (active, down, before) in [(0, false, false), (1, true, true)] {
            let root = tempfile::tempdir()?;
            let (mut app, path) = window(root.path())?;
            let left = terminal(&app, &path)?;
            let survivor = terminal(&app, &path)?;
            let gone = Uuid::new_v4();
            let right = survivor.id().to_string();
            let other = if active == 0 {
                gone.to_string()
            } else {
                left.id().to_string()
            };
            let shown = if active == 0 {
                right.clone()
            } else {
                left.id().to_string()
            };
            let input = if active == 0 {
                left.input_id()
            } else {
                survivor.input_id()
            };
            let saved = SavedTabs {
                tabs: vec![
                    SavedTab::Terminal(Split::Leaf(left.id())),
                    SavedTab::Terminal(Split::Branch {
                        ratio: Default::default(),
                        down: !down,
                        first: Box::new(Split::Leaf(gone)),
                        second: Box::new(Split::Leaf(survivor.id())),
                    }),
                ],
                group: vec![gone.to_string()],
                group_shown: Some(other),
                group_down: down,
                group_before: before,
                front: active,
                colors: [(gone.to_string(), "blue".into())].into(),
                titles: [(gone.to_string(), "Server".into())].into(),
                ..Default::default()
            };
            app.saved
                .workspaces
                .insert(path.to_str().unwrap().to_owned(), saved);
            app.benches.remove(&path);
            app.restore_sessions(&path)?;
            app.sidebar_open = false;
            app.right_sidebar_open = false;
            let mut h = Harness::builder()
                .with_size(egui::vec2(1640., 940.))
                .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
            crate::configure_style(&h.ctx);
            h.run_steps(4);
            let check = |h: &Harness<'_, Desktop>| {
                let tabs = &h.state().benches[&path];
                assert_eq!(tabs.group_fronts(), Some((0, 1)));
                assert_eq!(tabs.front, active);
                let group = tabs.group.as_ref().unwrap();
                assert_eq!(group.members, std::slice::from_ref(&right));
                assert_eq!(group.shown.as_ref(), Some(&shown));
                assert_eq!((group.down, group.before), (down, before));
                assert_eq!(tabs.title(1), "Server");
                assert_eq!(tabs.colors.get(&right).map(String::as_str), Some("blue"));
                assert!(!tabs.colors.contains_key(&gone.to_string()));
                assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
            };
            check(&h);
            let ctx = h.ctx.clone();
            h.state_mut().open_settings(&ctx, None);
            h.run_steps(3);
            h.state_mut().close_settings(&ctx);
            h.run_steps(4);
            check(&h);
            let again = h.state().snapshot(&ctx);
            let group = &again.workspaces[path.to_str().unwrap()];
            assert_eq!(group.group, [right]);
            assert_eq!(group.group_shown, Some(shown));
        }
        Ok(())
    }

    #[test]
    fn pending_launch_preserves_the_inline_tab_rename_and_its_focus() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let tx = request(&mut app, &path, false);
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1440., 900.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        let ctx = h.ctx.clone();
        h.state_mut().run_command(&ctx, Command::RenameTab);
        h.run_steps(4);
        let field = ctx.memory(|m| m.focused()).unwrap();
        h.input_mut()
            .events
            .push(egui::Event::Text("Build".to_owned()));
        h.run_steps(2);
        let pane = terminal(h.state(), &path)?;
        let id = pane.input_id();
        assert!(tx.send(Ok(pane)).is_ok());
        finish(h.state_mut(), 0);
        h.run_steps(3);
        assert_eq!(ctx.memory(|m| m.focused()), Some(field));
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        let tabs = &h.state().benches[&path];
        assert_eq!(tabs.title(tabs.front), "Build");
        assert_eq!(ctx.memory(|m| m.focused()), Some(id));
        Ok(())
    }

    #[test]
    fn background_tab_rename_keeps_the_keyboard_when_the_active_worker_arrives() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let tx = request(&mut app, &path, false);
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1440., 900.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(3);
        let tabs = &h.state().benches[&path];
        let draft = tabs
            .list
            .iter()
            .position(|t| matches!(t, Tab::Draft(_)))
            .unwrap();
        h.get_by_label(&tabs.title(draft)).click_secondary();
        h.run_steps(3);
        h.get_by_label_contains("Change Title").click();
        h.run_steps(4);
        let input = h.ctx.memory(|m| m.focused()).unwrap();
        h.input_mut()
            .events
            .push(egui::Event::Text("Notes".to_owned()));
        h.run_steps(2);
        let pane = terminal(h.state(), &path)?;
        assert!(tx.send(Ok(pane)).is_ok());
        finish(h.state_mut(), 0);
        h.run_steps(4);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
        h.input_mut()
            .events
            .push(egui::Event::Text(" draft".to_owned()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().benches[&path].title(draft), "Notes draft");
        Ok(())
    }

    #[test]
    fn reversed_start_results_keep_request_order_and_later_selection() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let first = request(&mut app, &path, true);
        let second = request(&mut app, &path, true);
        let tabs = app.benches.get_mut(&path).unwrap();
        assert_eq!(tabs.active_indices(), [2, 3, 4]);
        assert_eq!(tabs.front, 4);
        let initial = tabs.list[3].key();
        tabs.colors.insert(initial.clone(), "red".into());
        tabs.focus(1);
        let fast = terminal(&app, &path)?;
        let fast_id = fast.id();
        assert!(second.send(Ok(fast)).is_ok());
        finish(&mut app, 1);
        let slow = terminal(&app, &path)?;
        let slow_id = slow.id();
        assert!(first.send(Ok(slow)).is_ok());
        finish(&mut app, 0);
        let tabs = &app.benches[&path];
        assert_eq!(tabs.front, 1);
        assert_eq!(tabs.group_fronts(), Some((1, 4)));
        assert_eq!(tabs.group_indices(true), [2, 3, 4]);
        assert!(tabs.list[3].has_session(slow_id));
        assert!(tabs.list[4].has_session(fast_id));
        assert_eq!(tabs.colors[&slow_id.to_string()], "red");
        assert!(!tabs.colors.contains_key(&initial));
        Ok(())
    }

    #[test]
    fn a_launch_follows_a_moved_slot_and_does_not_take_the_settings_page() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let done = request(&mut app, &path, false);
        let tabs = app.benches.get_mut(&path).unwrap();
        assert_eq!(tabs.active_indices(), [0, 1, 3]);
        tabs.move_to_group(3, true, false, false);
        tabs.pin(tabs.front);
        tabs.focus(2);
        let ctx = egui::Context::default();
        app.open_settings(&ctx, None);
        assert!(done.send(Ok(terminal(&app, &path)?)).is_ok());
        finish(&mut app, 0);
        assert_eq!(app.page, Page::Settings);
        let tabs = &app.benches[&path];
        assert_eq!(tabs.pinned, 1);
        assert!(tabs.in_group(0));
        assert!(matches!(tabs.list[0], Tab::Terminal(_)));
        assert_eq!(tabs.front, 2);
        Ok(())
    }

    #[test]
    fn close_before_ready_never_reopens_or_restores_a_pending_terminal() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let ctx = egui::Context::default();
        let done = request(&mut app, &path, true);
        app.run_command(&ctx, Command::CloseTab);
        assert_eq!(app.benches[&path].front, 2);
        assert_eq!(app.benches[&path].closed.iter().count(), 0);
        assert!(!app.opening_terminal(&path));
        assert!(done.send(Ok(terminal(&app, &path)?)).is_ok());
        finish(&mut app, 0);
        app.run_command(&ctx, Command::ReopenClosedTab);
        assert_eq!(app.benches[&path].list.len(), 3);
        assert_eq!(app.benches[&path].group_fronts(), Some((0, 2)));
        Ok(())
    }

    #[test]
    fn failure_removes_only_its_pending_slot_and_returns_to_that_groups_mru() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let done = request(&mut app, &path, true);
        assert!(done.send(Err(io::Error::other("failed"))).is_ok());
        finish(&mut app, 0);
        assert_eq!(app.benches[&path].front, 2);
        assert_eq!(app.benches[&path].group_indices(true), [2]);
        assert_eq!(app.error.as_deref(), Some("failed"));
        assert_eq!(app.benches[&path].closed.iter().count(), 0);
        Ok(())
    }

    #[test]
    fn a_background_terminal_moved_to_a_split_owns_input_through_settings_and_collapse()
    -> io::Result<()> {
        use egui_kittest::{Harness, kittest::Queryable};
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let a = terminal(&app, &path)?;
        let b = terminal(&app, &path)?;
        let (first, second) = (a.input_id(), b.input_id());
        let a = Tab::Terminal(Split::Leaf(a));
        let b = Tab::Terminal(Split::Leaf(b));
        app.benches.insert(path.clone(), Tabs::new(vec![a, b], 1));
        let mut h = Harness::builder()
            .with_size(egui::vec2(1440., 900.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(3);
        let focused = |h: &Harness<'_, Desktop>| h.ctx.memory(|m| m.focused());
        assert_eq!(focused(&h), Some(second));
        h.state_mut().benches.get_mut(&path).unwrap().focus(0);
        h.run_steps(3);
        assert_eq!(focused(&h), Some(first));
        h.state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .move_to_group(1, true, false, false);
        h.run_steps(3);
        assert_eq!(focused(&h), Some(second));
        let ctx = h.ctx.clone();
        h.state_mut().open_settings(&ctx, None);
        h.run_steps(3);
        h.state_mut().open_settings(&ctx, None);
        h.run_steps(2);
        h.get_by_label("Back to app").click();
        h.run_steps(4);
        assert_eq!(focused(&h), Some(second));
        h.state_mut().close_or_ask(&path, 0);
        h.run_steps(4);
        assert!(h.state().benches[&path].group.is_none());
        assert_eq!(focused(&h), Some(second));
        Ok(())
    }

    #[test]
    fn an_exited_terminal_survives_a_pane_narrower_than_the_card_margins() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (app, path) = window(root.path())?;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(52., 340.))
            .build_ui_state(
                |ui, pane: &mut Terminal| {
                    let _ = pane.show(ui);
                },
                terminal(&app, &path)?,
            );
        h.run_steps(3);
        assert!(h.state().ended);
        Ok(())
    }

    type SplitWindow = egui_kittest::Harness<'static, Desktop>;

    // The right pane starts with the keyboard. Split the left half again so
    // moving forward and backward, and choosing a close successor, differ.
    fn split_window(root: &Path, down: bool) -> io::Result<(SplitWindow, [egui::Id; 3])> {
        let (mut app, path) = window(root)?;
        let mut a = terminal(&app, &path)?;
        let mut b = terminal(&app, &path)?;
        let c = terminal(&app, &path)?;
        a.defer_focus();
        b.defer_focus();
        let ids = [a.input_id(), b.input_id(), c.input_id()];
        let split = Split::Branch {
            ratio: Default::default(),
            down: false,
            first: Box::new(Split::Branch {
                ratio: Default::default(),
                down,
                first: Box::new(Split::Leaf(a)),
                second: Box::new(Split::Leaf(b)),
            }),
            second: Box::new(Split::Leaf(c)),
        };
        app.benches
            .insert(path, Tabs::new(vec![Tab::Terminal(split)], 0));
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1440., 900.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(4);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(ids[2]));
        Ok((h, ids))
    }

    fn press(h: &mut SplitWindow, modifiers: egui::Modifiers, key: egui::Key) {
        h.key_press_modifiers(modifiers, key);
        h.run_steps(4);
    }

    fn open_pane_menu(h: &mut SplitWindow, input: egui::Id, header: bool) {
        let rect = h.ctx.read_response(input).unwrap().rect;
        let pos = egui::pos2(
            rect.center().x,
            rect.top() + if header { -12.0 } else { 52.0 },
        );
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerMoved(pos));
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        h.run_steps(3);
    }

    #[test]
    fn pane_menu_copies_the_clicked_leaf_and_restores_its_keyboard_focus() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, [a, b, _]) = split_window(root.path(), true)?;
        let tab = h.state().front_tab().unwrap();
        let Tab::Terminal(split) = tab else {
            unreachable!()
        };
        let terminal = split.leaves()[1].id();
        let pane = format!("{}:{terminal}", tab.key());
        for (id, label, expected, header) in [
            (b, "Copy Pane ID", pane.clone(), false),
            (a, "Copy Terminal ID", tab.key(), true),
            (b, "Copy Terminal ID", terminal.to_string(), false),
            (b, "Copy Pane ID", pane, true),
        ] {
            open_pane_menu(&mut h, id, header);
            let terminal_y = h.get_by_label("Copy Terminal ID").rect().center().y;
            let pane_y = h.get_by_label("Copy Pane ID").rect().center().y;
            let clear_y = h.get_by_label("Clear Screen").rect().center().y;
            let reset_y = h.get_by_label("Reset Terminal").rect().center().y;
            assert!(terminal_y < pane_y && pane_y < clear_y && clear_y < reset_y);
            h.get_by_label(label).click();
            h.step();
            assert!(
                h.output()
                    .platform_output
                    .commands
                    .contains(&egui::OutputCommand::CopyText(expected))
            );
            h.run_steps(3);
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
            assert!(h.query_by_label("Copy Pane ID").is_none());
        }
        Ok(())
    }

    #[test]
    fn copy_context_reads_only_the_clicked_pane_and_keeps_an_empty_clipboard_untouched()
    -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, [a, b, c]) = split_window(root.path(), true)?;
        let path = h.state().workspace.clone().unwrap();
        let mut leaves = h
            .state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .terminals_mut()
            .next()
            .unwrap()
            .leaves_mut();
        leaves[0].seed_find_rows("   \r\n");
        leaves[1].seed_find_rows("작업\x1b[2C\x1b[32mok\x1b[0m");
        leaves[2].seed_find_rows("unrelated output");
        let copy = |h: &mut SplitWindow, input, header| {
            open_pane_menu(h, input, header);
            h.get_by_label("Copy Context").click();
            h.step();
            let output = h
                .output()
                .platform_output
                .commands
                .iter()
                .filter_map(|command| match command {
                    egui::OutputCommand::CopyText(text) => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            h.run_steps(3);
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
            output
        };
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(c));
        assert_eq!(copy(&mut h, b, false), ["작업  ok"]);
        assert_eq!(copy(&mut h, c, true), ["unrelated output"]);
        assert!(copy(&mut h, a, false).is_empty());
        h.get_by_label("No terminal context to copy");
        Ok(())
    }

    #[test]
    fn copy_session_id_requires_an_explicit_handoff_to_this_pane() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, [a, b, _]) = split_window(root.path(), true)?;
        let path = h.state().workspace.clone().unwrap();
        let mut leaves = h
            .state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .terminals_mut()
            .next()
            .unwrap()
            .leaves_mut();
        let provider = Uuid::new_v4();
        leaves[0].seed_find_rows(&format!("codex resume {provider}"));
        leaves[1].provider_session = Some(provider);
        open_pane_menu(&mut h, a, false);
        assert!(h.query_by_label("Copy Session ID").is_none());
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        open_pane_menu(&mut h, b, true);
        h.get_by_label("Copy Session ID").click();
        h.step();
        assert!(
            h.output()
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(provider.to_string()))
        );
        h.run_steps(3);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(b));
        Ok(())
    }

    #[test]
    fn pane_menu_resets_only_the_clicked_pane_and_leaves_the_split_in_place() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, [_, b, _]) = split_window(root.path(), true)?;
        let path = h.state().workspace.clone().unwrap();
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let split = tabs.terminals_mut().next().unwrap();
        let before = split.map(&Terminal::id);
        for pane in split.leaves_mut() {
            pane.select_all();
        }
        open_pane_menu(&mut h, b, false);
        h.get_by_label("Reset Terminal").click();
        h.run_steps(3);
        let split = h.state().benches[&path].terminals().next().unwrap();
        assert!(split.map(&Terminal::id) == before);
        let leaves = split.leaves();
        assert!(leaves[0].selected_text().is_some() && leaves[2].selected_text().is_some());
        assert!(leaves[1].selected_text().is_none());
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(b));
        Ok(())
    }

    #[test]
    fn pane_menu_adds_the_first_quick_command_without_typing_into_a_terminal() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, [a, _, _]) = split_window(root.path(), true)?;
        open_pane_menu(&mut h, a, false);
        h.get_by_label_contains("Quick Commands").hover();
        h.run_steps(6);
        h.get_by_label("No quick commands");
        h.get_by_label("Add Quick Command…").click();
        h.run_steps(3);
        assert!(h.state().quick_edit.is_some());
        assert!(h.query_by_label("Reset Terminal").is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn hidden_terminal_drops_only_released_keys_across_tabs_and_workspaces() -> io::Result<()> {
        use egui::{Event, Key, Modifiers};
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let original = app.project.clone().unwrap();
        let other = root.path().join("second-project");
        std::fs::create_dir(&other)?;
        let other = app.store.add(&other)?;
        let expected = concat!(
            "\x1b[99;5u\x1b[120;5u",
            "\x1b[99;5u\x1b[99;5:3u\x1b[120;5:3u\x1b[99;5u\x1b[99;5:3u",
            "\x1b[120;5u\x1b[120;5u\x1b[120;5:2u\x1b[120;5:3u!",
        );
        let script = r#"stty raw -echo min 0 time 120
printf '\033[>2uready'
dd bs=1 count="$1" of=captured 2>/dev/null"#;
        let argv = [
            "/bin/sh",
            "-f",
            "-c",
            script,
            "sh",
            &expected.len().to_string(),
        ]
        .map(OsString::from);
        let session = app
            .sessions
            .start(&path, &argv, &std::env::current_exe()?)?;
        struct Stop(ruca_sessions::Session);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.stop();
            }
        }
        let monitor = Stop(app.sessions.open(session.id())?);
        let deadline = Instant::now() + Duration::from_secs(15);
        while session.screen()?.keyboard_flags != Some(2) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let active = Terminal::attach(session)?;
        let input = active.input_id();
        let second = terminal(&app, &path)?;
        app.benches.insert(
            path.clone(),
            Tabs::new(
                vec![
                    Tab::Terminal(Split::Leaf(active)),
                    Tab::Terminal(Split::Leaf(second)),
                ],
                0,
            ),
        );
        app.benches
            .insert(other.path.clone(), Tabs::new(vec![Tab::Changes], 0));
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1440., 900.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(4);
        let mods = Modifiers::CTRL | Modifiers::COMMAND;
        let down = |h: &mut SplitWindow, key, physical, repeat| {
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
            let event =
                egui_winit::clipboard::copy_cut_event(&h.ctx, key, Some(physical), mods, repeat)
                    .unwrap();
            h.input_mut().events.push(event);
        };
        let up = |key| Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers: mods,
        };
        // Two remapped physical keys. Only C is released in the other tab.
        down(&mut h, Key::C, Key::J, false);
        down(&mut h, Key::X, Key::Q, false);
        h.step();
        press(&mut h, Modifiers::CTRL, Key::PageDown);
        assert_eq!(h.state().benches[&path].front, 1);
        h.input_mut().events.push(up(Key::J));
        h.step();
        press(&mut h, Modifiers::CTRL, Key::PageUp);
        down(&mut h, Key::C, Key::J, false);
        h.input_mut().events.extend([up(Key::J), up(Key::Q)]);
        // Re-pressing in the active pane in this same frame must keep
        // the new press registered for the release in the next frame.
        down(&mut h, Key::C, Key::J, false);
        h.step();
        h.input_mut().events.push(up(Key::J));
        h.step();
        // Now release X while an entirely different workspace is visible.
        down(&mut h, Key::X, Key::Q, false);
        h.step();
        h.state_mut().select_project(Some(other), None);
        h.run_steps(3);
        assert_ne!(h.state().workspace.as_deref(), Some(path.as_path()));
        h.input_mut().events.push(up(Key::Q));
        h.step();
        h.state_mut().select_project(Some(original), None);
        h.state_mut().benches.get_mut(&path).unwrap().focus(0);
        h.run_steps(3);
        down(&mut h, Key::X, Key::Q, false);
        down(&mut h, Key::X, Key::Q, true);
        h.input_mut()
            .events
            .extend([up(Key::Q), Event::Text("!".into())]);
        h.step();
        while monitor.0.info()?.state == ruca_sessions::State::Running {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::fs::read_to_string(path.join("captured"))?, expected);
        Ok(())
    }

    #[test]
    fn split_keys_leave_expansion_before_focusing_the_next_or_previous_pane() -> io::Result<()> {
        use egui::{Key, Modifiers};
        let root = tempfile::tempdir()?;
        let (mut h, [a, b, c]) = split_window(root.path(), true)?;
        for (key, target) in [(Key::CloseBracket, a), (Key::OpenBracket, c)] {
            press(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::Enter);
            assert!(h.ctx.read_response(b).is_none());
            press(&mut h, Modifiers::COMMAND, key);
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(target));
            assert!(
                [a, b, c]
                    .iter()
                    .all(|id| h.ctx.read_response(*id).is_some())
            );
        }
        Ok(())
    }

    fn pretend_active(h: &mut SplitWindow, at: usize, agent: bool) -> (PathBuf, Uuid) {
        let path = h.state().workspace.clone().unwrap();
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let t = tabs
            .terminals_mut()
            .next()
            .unwrap()
            .leaves_mut()
            .swap_remove(at);
        // The fixture has a real, already ended worker record. The next frame
        // will mark it ended again, simulating a quiet transition under the dialog.
        t.ended = false;
        t.working = true;
        t.title = if agent { "claude" } else { "zsh" }.into();
        (path, t.id())
    }

    #[test]
    fn a_busy_pane_waits_for_confirmation_even_after_output_stops() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, [_, b, c]) = split_window(root.path(), false)?;
        let (path, active) = pretend_active(&mut h, 2, false);
        // Queue the key itself now. Sending a standalone Command modifier
        // frame would retire our synthetic running record before the close.
        h.state_mut().polled_at = Instant::now();
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        });
        h.run_steps(4);
        h.get_by_label("Stop the running command?");
        h.run_steps(5);
        assert!(h.state().benches[&path].list[0].has_session(active));
        h.get_by_label("Cancel").click();
        h.run_steps(4);
        assert!(h.state().closing.is_none());
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(c));
        let (_, active) = pretend_active(&mut h, 2, false);
        h.state_mut().close_pane(&path, active);
        h.run_steps(4);
        h.get_by_label("Stop and close").click();
        h.run_steps(5);
        assert!(!h.state().benches[&path].list[0].has_session(active));
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(b));
        Ok(())
    }

    #[test]
    fn the_busy_prompt_belongs_to_the_target_and_honors_the_saved_choice() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, [_, _, c]) = split_window(root.path(), true)?;
        let (path, agent) = pretend_active(&mut h, 0, true);
        h.state_mut().close_pane(&path, agent);
        h.run_steps(3);
        h.get_by_label("Stop this agent?");
        h.get_by_label("Don't ask again").click();
        h.run_steps(2);
        h.get_by_label("Stop agent").click();
        h.run_steps(4);
        assert!(!h.state().benches[&path].list[0].has_session(agent));
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(c));
        assert!(
            h.state()
                .settings
                .skipped_confirmations
                .iter()
                .any(|id| id == "close-busy-terminal")
        );
        let (_, next) = pretend_active(&mut h, 0, false);
        h.state_mut().close_pane(&path, next);
        h.run_steps(3);
        assert!(h.state().closing.is_none());
        assert!(!h.state().benches[&path].list[0].has_session(next));
        Ok(())
    }

    #[test]
    fn a_confirmation_cannot_jump_to_a_sibling_that_replaced_the_target() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, _) = split_window(root.path(), true)?;
        let (path, target) = pretend_active(&mut h, 2, false);
        h.state_mut().close_pane(&path, target);
        h.run_steps(2);
        h.get_by_label("Stop and close");
        h.get_by_label("Don't ask again").click();
        h.run_steps(2);
        let _ = h
            .state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .remove_pane(0, target);
        h.run_steps(3);
        assert!(h.state().closing.is_none());
        assert_eq!(
            h.state().benches[&path]
                .terminals()
                .next()
                .unwrap()
                .leaves()
                .len(),
            2
        );
        assert!(h.query_by_label("Stop and close").is_none());
        let (_, sibling) = pretend_active(&mut h, 1, false);
        h.state_mut().close_pane(&path, sibling);
        h.run_steps(3);
        h.get_by_label("Stop and close").click();
        h.run_steps(4);
        assert!(
            !h.state()
                .settings
                .skipped_confirmations
                .iter()
                .any(|key| key == "close-busy-terminal")
        );
        Ok(())
    }

    #[test]
    fn a_whole_tab_cannot_disappear_as_the_busy_flag_expires() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, _) = split_window(root.path(), false)?;
        let (path, target) = pretend_active(&mut h, 2, false);
        h.state_mut().close_or_ask(&path, 0);
        h.run_steps(4);
        h.get_by_label("Stop the running command?");
        assert!(h.state().benches[&path].list[0].has_session(target));
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(h.state().closing.is_none());
        assert_eq!(
            h.state().benches[&path]
                .terminals()
                .next()
                .unwrap()
                .leaves()
                .len(),
            3
        );
        Ok(())
    }

    #[test]
    fn split_keys_close_into_the_sibling_at_the_freed_edge() -> io::Result<()> {
        for down in [false, true] {
            let root = tempfile::tempdir()?;
            let (mut h, [a, b, c]) = split_window(root.path(), down)?;
            // A vertical stack touches the freed edge in both rows. Use the top one.
            let (next, last) = if down { (a, b) } else { (b, a) };
            press(&mut h, egui::Modifiers::COMMAND, egui::Key::W);
            assert!(h.ctx.read_response(c).is_none());
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(next));
            press(&mut h, egui::Modifiers::COMMAND, egui::Key::W);
            assert!(h.ctx.read_response(next).is_none());
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(last));
        }
        Ok(())
    }

    #[test]
    fn split_keys_still_target_the_focused_pane_after_a_neighbor_is_closed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, [a, b, c]) = split_window(root.path(), true)?;
        let path = h.state().workspace.clone().unwrap();
        let Some(Tab::Terminal(split)) = h.state().front_tab() else {
            panic!("expected a split");
        };
        let other = split.leaves()[0].id();
        h.state_mut().close_pane(&path, other);
        h.run_steps(3);
        assert!(h.ctx.read_response(a).is_none());
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(c));
        press(&mut h, egui::Modifiers::COMMAND, egui::Key::CloseBracket);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(b));
        Ok(())
    }

    #[test]
    fn rename_owns_input_even_when_the_find_bar_just_returned_focus() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, ids) = split_window(root.path(), true)?;
        let path = h.state().workspace.clone().unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().run_command(&ctx, Command::Find);
        h.run_steps(3);
        let title = h.state().benches[&path].title(0);
        let pane = h
            .state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .terminals_mut()
            .next()
            .unwrap()
            .focused_mut();
        pane.close_find();
        // A later command in the same frame takes priority.
        h.state_mut().run_command(&ctx, Command::RenameTab);
        h.run_steps(4);
        assert!(h.get_by_label(&format!("Rename tab {title}")).is_focused());
        h.input_mut()
            .events
            .push(egui::Event::Text("New title".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert_eq!(h.state().benches[&path].title(0), "New title");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(ids[2]));
        Ok(())
    }

    #[test]
    fn find_visits_every_hit_and_only_its_own_split_consumes_navigation() -> io::Result<()> {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, ids) = split_window(root.path(), false)?;
        let path = h.state().workspace.clone().unwrap();
        {
            let mut panes = h
                .state_mut()
                .benches
                .get_mut(&path)
                .unwrap()
                .terminals_mut()
                .next()
                .unwrap()
                .leaves_mut();
            panes[0].open_find();
            panes[2].seed_find_rows("한 aB ab AB\r\nab\r\n");
            panes[2].open_find();
        }
        h.run_steps(3);
        let field = h.ctx.memory(|m| m.focused()).unwrap();
        assert_eq!(field, ids[2].with("find"));
        h.input_mut()
            .events
            .push(egui::Event::Text("ab".to_owned()));
        h.run_steps(3);
        h.get_by_label("1/4");
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.get_by_label("2/4");
        press(&mut h, Modifiers::SHIFT, Key::Enter);
        h.get_by_label("1/4");
        press(&mut h, Modifiers::SHIFT, Key::Enter);
        h.get_by_label("4/4");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
        press(&mut h, Modifiers::NONE, Key::Escape);
        let Some(Tab::Terminal(split)) = h.state().front_tab() else {
            panic!("lost the split")
        };
        assert!(split.leaves()[0].find.is_some());
        assert!(split.leaves()[2].find.is_none());
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(ids[2]));
        Ok(())
    }

    #[test]
    fn find_does_not_step_or_close_while_a_korean_ime_is_composing() -> io::Result<()> {
        use egui::{Event, ImeEvent, Key, Modifiers};
        let root = tempfile::tempdir()?;
        let (mut h, ids) = split_window(root.path(), true)?;
        press(&mut h, Modifiers::COMMAND, Key::F);
        h.input_mut().events.extend([
            Event::Ime(ImeEvent::Enabled),
            Event::Ime(ImeEvent::Preedit("ㅎ".into())),
        ]);
        h.run_steps(2);
        press(&mut h, Modifiers::NONE, Key::Escape);
        let Some(Tab::Terminal(split)) = h.state().front_tab() else {
            panic!("lost the split")
        };
        assert!(split.leaves()[2].find.is_some());
        h.input_mut()
            .events
            .push(Event::Ime(ImeEvent::Commit("한".into())));
        h.run_steps(2);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(ids[2].with("find")));
        press(&mut h, Modifiers::NONE, Key::Escape);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(ids[2]));
        Ok(())
    }

    #[test]
    fn split_keys_leave_terminal_find_in_control_until_escape() -> io::Result<()> {
        use egui::{Key, Modifiers};
        let root = tempfile::tempdir()?;
        let (mut h, ids) = split_window(root.path(), false)?;
        press(&mut h, Modifiers::COMMAND, Key::F);
        let field = h.ctx.memory(|m| m.focused()).unwrap();
        assert!(!ids.contains(&field));
        for key in [Key::CloseBracket, Key::OpenBracket] {
            press(&mut h, Modifiers::COMMAND, key);
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
        }
        h.input_mut()
            .events
            .push(egui::Event::Text("needle".into()));
        h.run_steps(3);
        let Some(Tab::Terminal(split)) = h.state().front_tab() else {
            panic!("expected the split to remain open");
        };
        assert_eq!(split.leaves()[2].find.as_deref(), Some("needle"));
        press(&mut h, Modifiers::NONE, Key::Escape);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(ids[2]));
        Ok(())
    }

    #[test]
    fn show_beside_keeps_keyboard_input_after_clicking_the_secondary_terminal() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let first = terminal(&app, &path)?;
        let other = terminal(&app, &path)?;
        let other_id = other.input_id();
        let mut tabs = Tabs::new(
            vec![
                Tab::Terminal(Split::Leaf(first)),
                Tab::Terminal(Split::Leaf(other)),
            ],
            0,
        );
        tabs.show_beside(1);
        app.benches.insert(path.clone(), tabs);
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1440., 900.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(4);
        let at = h.ctx.read_response(other_id).unwrap().rect.center();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerMoved(at));
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        h.run_steps(4);
        let strip = &h.state().benches[&path];
        assert_eq!(strip.beside(), Some(1));
        assert_eq!(strip.front, 0);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(other_id));
        Ok(())
    }

    #[test]
    fn held_terminal_shortcut_is_consumed_without_restarting() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, _) = window(root.path())?;
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::T,
            physical_key: None,
            pressed: true,
            repeat: true,
            modifiers: egui::Modifiers::COMMAND,
        });
        // egui determines repetition from the previous frame's pressed set.
        let _ = ctx.run(input.clone(), |ctx| {
            assert_eq!(
                crate::shortcuts::pressed(ctx, &app.settings.shortcuts, false, None),
                Some(Command::NewTerminal)
            );
        });
        let _ = ctx.run(input, |ctx| {
            app.shortcuts(ctx);
            assert!(!ctx.input(|i| i.key_pressed(egui::Key::T)));
        });
        assert!(app.session_starts.is_empty());
        Ok(())
    }
}
