#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod browser;
mod chat;
mod controls;
mod diff;
mod document;
mod explorer;
mod icons;
use ruca_workspace::file_metadata;
mod navigation;
mod pulls;
mod remote;
mod review;
mod right_sidebar;
mod sidebar;
mod split;
mod status_bar;
mod terminal;
mod terminal_session;
mod theme;
mod updates;
mod workbench;

use eframe::egui;
use explorer::Explorer;
use navigation::Navigation;
use ruca_terminal::agents::{Agent, installed};
use ruca_workspace::workspace_meta::Metadata;
use ruca_workspace::{Project, ProjectKind, Store, Workspace};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use terminal::Terminal;

fn main() -> eframe::Result {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--workspace-browser")) {
        if let Err(e) = browser::run() {
            eprintln!("ruca browser: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if ruca_sessions::run_worker_if_requested() {
        return Ok(());
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/ruca.png"))
        .expect("embedded ruca icon must be a PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("ruca")
            .with_icon(icon)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ruca",
        options,
        Box::new(|cc| {
            configure_style(&cc.egui_ctx);
            Ok(Box::new(Desktop::new(Store::open_default()?)?))
        }),
    )
}

fn system_cjk_font() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let paths: [PathBuf; 1] = ["/System/Library/Fonts/AppleSDGothicNeo.ttc".into()];
    #[cfg(target_os = "windows")]
    let paths =
        [
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("Fonts/malgun.ttf"),
        ];
    #[cfg(target_os = "linux")]
    let paths: [PathBuf; 4] = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc".into(),
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc".into(),
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc".into(),
        "/usr/share/fonts/truetype/nanum/NanumGothic.ttf".into(),
    ];
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let paths: [PathBuf; 0] = [];
    paths.into_iter().find(|p| p.is_file())
}

fn configure_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Geist".into(),
        egui::FontData::from_static(include_bytes!("../assets/Geist.ttf")).into(),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "Geist".into());
    if let Some(bytes) = system_cjk_font().and_then(|path| std::fs::read(path).ok()) {
        fonts.font_data.insert(
            "System CJK".into(),
            egui::FontData::from_owned(bytes).into(),
        );
        for family in fonts.families.values_mut() {
            family.push("System CJK".into());
        }
    }
    ctx.set_fonts(fonts);
    theme::apply(ctx, None);
}

/// The workbench tab in front. `File` shows the explorer's active document.
#[derive(Clone, Copy, Default, PartialEq)]
enum Pane {
    Browser,
    Chat,
    File,
    #[default]
    Terminal,
    Changes,
}

enum Form {
    Project {
        path: String,
    },
    Worktree {
        branch: String,
        path: String,
        /// The agent the first terminal runs; `None` is a shell.
        agent: Option<&'static str>,
    },
}

struct Creation {
    project: Project,
    /// What the first terminal of the new worktree runs; empty is a shell.
    argv: Vec<std::ffi::OsString>,
    result: mpsc::Receiver<io::Result<Workspace>>,
}

/// The running sessions of `cwd`, oldest first: the tabs a workspace reopens with.
fn running_in(mut sessions: Vec<ruca_sessions::Info>, cwd: &Path) -> Vec<ruca_sessions::Uuid> {
    sessions.retain(|s| s.cwd == cwd && s.state == ruca_sessions::State::Running);
    sessions.sort_by_key(|s| s.created_ms);
    sessions.iter().map(|s| s.id).collect()
}

/// The terminal tabs of one workspace. `front == tabs.len()` is the page that starts a session.
#[derive(Default)]
struct Terminals {
    tabs: Vec<split::Split<Terminal>>,
    front: usize,
}

/// A session being started on a worker thread.
struct Launch {
    workspace: PathBuf,
    /// The pane to split and whether the new one goes below it; `None` opens a tab.
    beside: Option<(ruca_sessions::Uuid, bool)>,
    result: mpsc::Receiver<io::Result<Terminal>>,
}

struct Desktop {
    store: Store,
    /// Sessions and chats of the same profile as `store`.
    sessions: ruca_sessions::Store,
    appearance: Option<ruca_workspace::Appearance>,
    projects: Vec<Project>,
    project: Option<Project>,
    workspaces: Vec<Workspace>,
    metadata: BTreeMap<PathBuf, Metadata>,
    archived: Vec<Workspace>,
    workspace: Option<PathBuf>,
    explorer: Option<Explorer>,
    pane: Pane,
    sidebar_open: bool,
    right_sidebar_open: bool,
    /// The tab the strip last showed in front, to scroll to it when it changes.
    front_tab: Option<(Pane, usize)>,
    activity: right_sidebar::Activity,
    review: review::Review,
    browser: browser::Browser,
    updates: updates::Updates,
    remote: remote::Remote,
    next: Option<Navigation>,
    chat_panes: HashMap<PathBuf, chat::Chat>,
    terminals: HashMap<PathBuf, Terminals>,
    history: terminal_session::History,
    session_start: Option<Launch>,
    agents: Vec<Agent>,
    form: Option<Form>,
    creation: Option<Creation>,
    error: Option<String>,
}

impl Desktop {
    fn new(store: Store) -> io::Result<Self> {
        let mut app = Self {
            sessions: ruca_sessions::Store::at(store.profile_dir())?,
            store,
            appearance: None,
            projects: vec![],
            project: None,
            workspaces: vec![],
            metadata: Default::default(),
            archived: vec![],
            workspace: None,
            explorer: None,
            pane: Pane::default(),
            sidebar_open: true,
            right_sidebar_open: true,
            front_tab: None,
            activity: Default::default(),
            review: review::Review::default(),
            remote: remote::Remote::default(),
            browser: browser::Browser::default(),
            updates: Default::default(),
            next: None,
            terminals: HashMap::new(),
            chat_panes: HashMap::new(),
            history: terminal_session::History::default(),
            session_start: None,
            agents: installed(),
            form: None,
            creation: None,
            error: None,
        };
        if let Ok((p, w)) = app.store.selected_workspace() {
            app.workspace = Some(w.path);
            app.refresh(Some(&p.path));
        } else {
            app.refresh(None);
        }
        Ok(app)
    }

    fn refresh(&mut self, preferred: Option<&Path>) {
        let projects = match self.store.list() {
            Ok(projects) => projects,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        let preferred = preferred.or_else(|| self.project.as_ref().map(|p| p.path.as_path()));
        let project = projects
            .iter()
            .find(|p| Some(p.path.as_path()) == preferred)
            .or_else(|| projects.first())
            .cloned();
        self.projects = projects;
        self.select_project(project, self.workspace.clone());
    }

    fn select_project(&mut self, project: Option<Project>, preferred: Option<PathBuf>) {
        self.project = project;
        self.workspaces.clear();
        self.archived.clear();
        self.metadata.clear();
        self.explorer = None;
        self.workspace = None;
        self.error = None;
        let Some(project) = &self.project else { return };
        match self.store.partition_workspaces(project) {
            Ok((active, archived)) => (self.workspaces, self.archived) = (active, archived),
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        }
        match self.store.project_metadata(project) {
            Ok(entries) => self.metadata = entries,
            Err(error) => self.error = Some(error.to_string()),
        }
        let target = self
            .workspaces
            .iter()
            .find(|w| Some(&w.path) == preferred.as_ref())
            .or_else(|| self.workspaces.iter().find(|w| w.is_main))
            .or_else(|| self.workspaces.first())
            .map(|w| w.path.clone());
        if let Some(path) = target {
            self.select_workspace(path);
        }
    }

    fn select_workspace(&mut self, path: PathBuf) {
        self.explorer = match Explorer::open(&path) {
            Ok(explorer) => {
                self.error = None;
                Some(explorer)
            }
            Err(e) => {
                self.error = Some(format!("{} — {e}", path.display()));
                None
            }
        };
        // Opening a workspace is seeing its result: the unread mark goes.
        if self.metadata.get(&path).is_some_and(|m| m.unread)
            && let Some(project) = &self.project
            && let Some(workspace) = self.workspaces.iter().find(|w| w.path == path)
        {
            let patch = ruca_workspace::workspace_meta::Patch {
                unread: Some(false),
                ..Default::default()
            };
            match self.store.workspace_metadata(project, workspace, patch) {
                Ok(seen) => drop(self.metadata.insert(path.clone(), seen)),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if self.explorer.is_some()
            && let Err(e) = self.restore_sessions(&path)
        {
            self.error = Some(e.to_string());
        }
        self.workspace = Some(path);
    }

    /// Attaches the workspace's running sessions as tabs, the first time it is opened.
    fn restore_sessions(&mut self, workspace: &Path) -> io::Result<()> {
        if self.terminals.contains_key(workspace) {
            return Ok(());
        }
        let mut tabs = Vec::new();
        for id in running_in(self.sessions.list()?, &workspace.canonicalize()?) {
            tabs.push(split::Split::Leaf(Terminal::attach(
                self.sessions.open(id)?,
            )?));
        }
        self.terminals
            .insert(workspace.to_owned(), Terminals { tabs, front: 0 });
        Ok(())
    }

    fn add_project(&mut self, path: &Path) {
        match self.store.add(path) {
            Ok(project) => {
                self.form = None;
                self.refresh(Some(&project.path));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn start_creation(
        &mut self,
        ctx: &egui::Context,
        branch: String,
        path: Option<PathBuf>,
        argv: Vec<std::ffi::OsString>,
    ) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let (tx, result) = mpsc::channel();
        self.creation = Some(Creation {
            project: project.clone(),
            argv,
            result,
        });
        self.error = None;
        self.form = None;
        let ctx = ctx.clone();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let _ = tx.send(store.create_worktree(&project, &branch, path.as_deref()));
            ctx.request_repaint();
        });
    }

    fn finish_creation(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.creation else { return };
        match job.result.try_recv() {
            Ok(Ok(workspace)) => {
                if self.project.as_ref() == Some(&job.project) {
                    match self.store.workspaces(&job.project, false) {
                        Ok(list) => {
                            self.workspaces = list;
                            if !self.has_edits() && self.next.is_none() {
                                // A new worktree opens on its first terminal.
                                let argv = job.argv.clone();
                                self.select_workspace(workspace.path.clone());
                                self.pane = Pane::Terminal;
                                self.start_session(ctx, workspace.path, argv, None);
                            }
                        }
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
            }
            Ok(Err(e)) => self.error = Some(e.to_string()),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("Worktree creation stopped unexpectedly.".into())
            }
            Err(mpsc::TryRecvError::Empty) => return,
        }
        self.creation = None;
    }

    /// Reads the theme selection once, and again after a pack is installed.
    fn load_appearance(&mut self, ctx: &egui::Context) {
        if self.appearance.is_some() {
            return;
        }
        match self.store.appearance() {
            Ok(data) => {
                theme::apply(ctx, data.selected_theme());
                self.appearance = Some(data);
            }
            Err(e) => {
                self.error = Some(e.to_string());
                self.appearance = Some(Default::default());
            }
        }
    }

    /// A terminal tab of this window shows a session of the workspace.
    fn has_sessions(&self, workspace: &Path) -> bool {
        self.terminals
            .get(workspace)
            .is_some_and(|t| !t.tabs.is_empty())
    }

    fn is_git(&self) -> bool {
        self.project
            .as_ref()
            .is_some_and(|p| p.kind == ProjectKind::Git)
    }

    fn dialog(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.form else { return };
        let mut add = None;
        let mut create = None;
        let field_label = |ui: &mut egui::Ui, text: &str| {
            ui.add(egui::Label::new(egui::RichText::new(text).size(13.0)).selectable(false))
        };
        let modal = egui::Modal::new("project_dialog".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let (submittable, submitted_field) = match form {
                    Form::Project { path } => {
                        ui.heading("Add project");
                        ui.add_space(4.0);
                        let label = field_label(ui, "Project directory");
                        let field = ui
                            .add(egui::TextEdit::singleline(path).desired_width(f32::INFINITY))
                            .labelled_by(label.id);
                        if ui.memory(|m| m.focused().is_none()) {
                            field.request_focus();
                        }
                        if ui.button("Choose folder…").clicked() {
                            add = rfd::FileDialog::new().pick_folder();
                        }
                        (!path.is_empty(), field.lost_focus())
                    }
                    Form::Worktree {
                        branch,
                        path,
                        agent,
                    } => {
                        ui.heading("New worktree");
                        ui.add_space(4.0);
                        let label = field_label(ui, "New branch");
                        let field = ui
                            .add(egui::TextEdit::singleline(branch).desired_width(f32::INFINITY))
                            .labelled_by(label.id);
                        if ui.memory(|m| m.focused().is_none()) {
                            field.request_focus();
                        }
                        ui.add_space(4.0);
                        let label = field_label(ui, "Destination directory (optional)");
                        let destination = ui
                            .add(egui::TextEdit::singleline(path).desired_width(f32::INFINITY))
                            .labelled_by(label.id);
                        ui.add_space(4.0);
                        let label = field_label(ui, "First terminal");
                        egui::ComboBox::from_id_salt("first-terminal")
                            .selected_text(agent.unwrap_or("Shell"))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(agent, None, "Shell");
                                for installed in &self.agents {
                                    ui.selectable_value(agent, Some(installed.id), installed.id);
                                }
                            })
                            .response
                            .labelled_by(label.id);
                        (
                            !branch.is_empty(),
                            field.lost_focus() || destination.lost_focus(),
                        )
                    }
                };
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add_space(8.0);
                // The affirmative action sits at the trailing edge; the way out stays quiet.
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let label = if matches!(form, Form::Project { .. }) {
                            "Add project"
                        } else {
                            "Create worktree"
                        };
                        let submit = controls::primary_button(ui, submittable, label);
                        if submit.clicked()
                            || (submittable
                                && submitted_field
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            match form {
                                Form::Project { path } => add = Some(PathBuf::from(path.as_str())),
                                Form::Worktree {
                                    branch,
                                    path,
                                    agent,
                                } => {
                                    create = Some((
                                        branch.clone(),
                                        (!path.is_empty()).then(|| PathBuf::from(path.as_str())),
                                        *agent,
                                    ))
                                }
                            }
                        }
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                    },
                );
            });
        if modal.should_close() {
            self.form = None;
            self.error = None;
        }
        if let Some(path) = add {
            self.form = None;
            self.next = Some(Navigation::AddProject(path));
        }
        if let Some((branch, path, agent)) = create {
            let argv = self
                .agents
                .iter()
                .find(|a| Some(a.id) == agent)
                .map(Agent::command)
                .unwrap_or_default();
            self.start_creation(ctx, branch, path, argv);
        }
    }

    fn show(&mut self, ctx: &egui::Context) {
        self.finish_creation(ctx);
        self.load_appearance(ctx);
        // Outermost first: the status bar spans the window, the sidebars span the height above
        // it, and the tab strip belongs to the workbench column between them.
        self.status_bar(ctx);
        if self.sidebar_open {
            self.sidebar(ctx);
        }
        if self.right_sidebar_open && self.workspace.is_some() {
            self.right_sidebar(ctx);
        }
        self.workbench(ctx);
        self.remote.show(ctx);
        self.updates.show(ctx);
        self.dialog(ctx);
        self.finish_navigation(ctx);
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    /// A window over a folder project holding one file, driven by label like a user would.
    fn window(root: &Path) -> io::Result<egui_kittest::Harness<'static, Desktop>> {
        let folder = root.join("project");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("notes"), "local-only")?;
        let store = Store::new(root.join("state"));
        store.add(&folder)?;
        let app = Desktop::new(store)?;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        configure_style(&harness.ctx);
        harness.run_steps(2);
        Ok(harness)
    }

    #[test]
    fn a_file_opens_in_a_tab_and_closing_it_returns_to_the_terminal() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut harness = window(root.path())?;
        assert!(harness.state().pane == Pane::Terminal);

        harness.get_by_label("notes").click();
        harness.run_steps(3);
        let app = harness.state();
        assert!(app.pane == Pane::File);
        assert_eq!(app.explorer.as_ref().unwrap().documents.len(), 1);

        harness.get_by_label("Close tab").click();
        harness.run_steps(3);
        let app = harness.state();
        assert!(app.explorer.as_ref().unwrap().documents.is_empty());
        assert!(app.pane == Pane::Terminal);
        Ok(())
    }

    #[test]
    fn a_workspace_reopens_with_its_running_sessions_in_start_order() {
        let session = |cwd: &str, state, created_ms| ruca_sessions::Info {
            id: ruca_sessions::Uuid::new_v4(),
            cwd: cwd.into(),
            title: "sh".into(),
            state,
            exit_code: None,
            created_ms,
            error: None,
        };
        use ruca_sessions::State::{Exited, Running};
        let list = vec![
            session("/w", Running, 30),
            session("/other", Running, 10),
            session("/w", Exited, 5),
            session("/w", Running, 20),
        ];
        let expected = vec![list[3].id, list[0].id];
        assert_eq!(running_in(list, Path::new("/w")), expected);
    }

    #[test]
    fn navigation_waits_for_edits_and_clears_stale_file_after_switch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("project");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("notes"), "local-only")?;
        let store = Store::new(root.path().join("state"));
        store.add(&folder)?;
        let mut app = Desktop::new(store)?;
        app.explorer.as_mut().unwrap().preview("notes".into())?;
        app.pane = Pane::File;
        let ctx = egui::Context::default();
        configure_style(&ctx);
        let output = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
        assert!(
            !ctx.tessellate(output.shapes, output.pixels_per_point)
                .is_empty()
        );

        if system_cjk_font().is_some() {
            ctx.fonts(|fonts| {
                assert!(fonts.has_glyphs(&egui::FontId::proportional(14.0), "한글경로"));
                assert!(fonts.has_glyphs(&egui::FontId::monospace(14.0), "한글경로"));
            });
        }
        app.explorer
            .as_mut()
            .unwrap()
            .documents
            .get_mut(0)
            .unwrap()
            .text
            .push('!');
        app.next = Some(Navigation::Workspace(root.path().join("missing")));
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
        assert!(app.has_edits());
        assert!(app.next.is_some());
        assert_eq!(std::fs::read_to_string(folder.join("notes"))?, "local-only");
        assert!(app.save_file());
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
        assert_eq!(
            std::fs::read_to_string(folder.join("notes"))?,
            "local-only!"
        );
        assert!(app.explorer.is_none());
        assert!(app.error.is_some());
        Ok(())
    }
}
