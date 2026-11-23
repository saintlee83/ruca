#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod document;
mod explorer;
mod file_metadata;
mod navigation;
mod remote;
mod review;
mod terminal;

use eframe::egui::{self, Color32, RichText};
use explorer::Explorer;
use navigation::Navigation;
use orca_terminal::agents::{Agent, installed};
use orca_workspace::{Project, ProjectKind, Store, Workspace, workspaces};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use terminal::Terminal;

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/orca.png"))
        .expect("embedded Orca icon must be a PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("orca-rust")
            .with_icon(icon)
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([680.0, 450.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Orca Rust",
        options,
        Box::new(|cc| {
            configure_style(&cc.egui_ctx);
            Ok(Box::new(Desktop::new(Store::open_default()?)))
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
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        let (canvas, sidebar, accent, text) = if v.dark_mode {
            (10, 23, 64, 240)
        } else {
            (255, 250, 245, 10)
        };
        v.window_fill = Color32::from_gray(canvas);
        v.panel_fill = Color32::from_gray(sidebar);
        v.selection.bg_fill = Color32::from_gray(accent);
        v.widgets.hovered.weak_bg_fill = Color32::from_gray(accent);
        v.override_text_color = Some(Color32::from_gray(text));
        v.striped = false;
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    });
}

#[derive(Default, PartialEq)]
enum Pane {
    #[default]
    Files,
    Terminal,
    Changes,
}

enum Form {
    Project { path: String },
    Worktree { branch: String, path: String },
}

struct Creation {
    project: Project,
    result: mpsc::Receiver<io::Result<Workspace>>,
}

struct Desktop {
    store: Store,
    projects: Vec<Project>,
    project: Option<Project>,
    workspaces: Vec<Workspace>,
    workspace: Option<PathBuf>,
    explorer: Option<Explorer>,
    pane: Pane,
    review: review::Review,
    remote: remote::Remote,
    next: Option<Navigation>,
    terminals: HashMap<PathBuf, Terminal>,
    agents: Vec<Agent>,
    selected_agent: Option<&'static str>,
    form: Option<Form>,
    creation: Option<Creation>,
    error: Option<String>,
}

impl Desktop {
    fn new(store: Store) -> Self {
        let mut app = Self {
            store,
            projects: vec![],
            project: None,
            workspaces: vec![],
            workspace: None,
            explorer: None,
            pane: Pane::Files,
            review: review::Review::default(),
            remote: remote::Remote::default(),
            next: None,
            terminals: HashMap::new(),
            agents: installed(),
            selected_agent: None,
            form: None,
            creation: None,
            error: None,
        };
        app.refresh(None);
        app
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
        self.explorer = None;
        self.workspace = None;
        self.error = None;
        let Some(project) = &self.project else { return };
        if project.kind == ProjectKind::Folder && self.pane == Pane::Changes {
            self.pane = Pane::Files;
        }
        match workspaces(project) {
            Ok(list) => self.workspaces = list,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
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
        self.workspace = Some(path);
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

    fn start_creation(&mut self, ctx: &egui::Context, branch: String, path: Option<PathBuf>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let (tx, result) = mpsc::channel();
        self.creation = Some(Creation {
            project: project.clone(),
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

    fn finish_creation(&mut self) {
        let Some(job) = &self.creation else { return };
        match job.result.try_recv() {
            Ok(Ok(workspace)) => {
                if self.project.as_ref() == Some(&job.project) {
                    match workspaces(&job.project) {
                        Ok(list) => {
                            self.workspaces = list;
                            if !self.has_edits() && self.next.is_none() {
                                self.select_workspace(workspace.path);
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

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        if ui.button("Remote runtime…").clicked() {
            self.remote.open = true;
        }
        ui.separator();
        ui.heading("Projects");
        ui.horizontal(|ui| {
            if ui.button("Add project").clicked() {
                self.error = None;
                self.form = Some(Form::Project {
                    path: String::new(),
                });
            }
            if ui.button("Refresh").clicked() {
                self.next = Some(Navigation::Refresh);
            }
        });
        ui.add_space(4.0);
        let mut selected = None;
        for project in &self.projects {
            if ui
                .selectable_label(self.project.as_ref() == Some(project), &project.name)
                .on_hover_text(project.path.display().to_string())
                .clicked()
            {
                selected = Some(project.clone());
            }
        }
        if let Some(project) = selected {
            self.next = Some(Navigation::Project(project));
        }
        let Some(project) = &self.project else { return };
        ui.add_space(12.0);
        ui.separator();
        ui.heading("Workspaces");
        if project.kind == ProjectKind::Git {
            if self.creation.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Creating worktree…");
                });
            } else if ui.button("New worktree").clicked() {
                self.error = None;
                self.form = Some(Form::Worktree {
                    branch: String::new(),
                    path: String::new(),
                });
            }
        }
        let mut path = None;
        for w in &self.workspaces {
            let name = w.branch.as_deref().unwrap_or_else(|| {
                w.path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Workspace")
            });
            if ui
                .selectable_label(self.workspace.as_ref() == Some(&w.path), name)
                .on_hover_text(w.path.display().to_string())
                .clicked()
            {
                path = Some(w.path.clone());
            }
        }
        if let Some(path) = path {
            self.next = Some(Navigation::Workspace(path));
        }
    }

    fn dialog(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.form else { return };
        let mut add = None;
        let mut create = None;
        let modal = egui::Modal::new("project_dialog".into()).show(ctx, |ui| {
            ui.set_min_width(350.0);
            let (submittable, submitted_field) = match form {
                Form::Project { path } => {
                    ui.heading("Add project");
                    let label = ui.label("Project directory");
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
                Form::Worktree { branch, path } => {
                    ui.heading("New worktree");
                    let label = ui.label("New branch");
                    let field = ui.text_edit_singleline(branch).labelled_by(label.id);
                    if ui.memory(|m| m.focused().is_none()) {
                        field.request_focus();
                    }
                    let label = ui.label("Destination directory (optional)");
                    let destination = ui
                        .add(egui::TextEdit::singleline(path).desired_width(f32::INFINITY))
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
            ui.horizontal(|ui| {
                let label = if matches!(form, Form::Project { .. }) {
                    "Add project"
                } else {
                    "Create worktree"
                };
                let submit = ui.add_enabled(submittable, egui::Button::new(label));
                if submit.clicked()
                    || (submittable
                        && submitted_field
                        && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    match form {
                        Form::Project { path } => add = Some(PathBuf::from(path.as_str())),
                        Form::Worktree { branch, path } => {
                            create = Some((
                                branch.clone(),
                                (!path.is_empty()).then(|| PathBuf::from(path.as_str())),
                            ))
                        }
                    }
                }
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
            });
        });
        if modal.should_close() {
            self.form = None;
            self.error = None;
        }
        if let Some(path) = add {
            self.form = None;
            self.next = Some(Navigation::AddProject(path));
        }
        if let Some((branch, path)) = create {
            self.start_creation(ctx, branch, path);
        }
    }

    fn files(&mut self, ui: &mut egui::Ui) {
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let mut directory = None;
        let mut file = None;
        egui::SidePanel::left("directory")
            .resizable(true)
            .default_width(210.0)
            .show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Some(parent) = explorer.directory.parent()
                        && ui.button("Up").clicked()
                    {
                        directory = Some(parent.to_owned());
                    }
                    ui.label(
                        RichText::new(if explorer.directory.as_os_str().is_empty() {
                            ".".into()
                        } else {
                            explorer.directory.display().to_string()
                        })
                        .monospace(),
                    );
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("entries")
                    .show(ui, |ui| {
                        if explorer.entries.is_empty() {
                            ui.weak("Empty directory");
                        }
                        for entry in &explorer.entries {
                            let name = entry.name.to_string_lossy();
                            let label = if entry.is_dir {
                                format!("{name}/")
                            } else {
                                name.into_owned()
                            };
                            let path = explorer.directory.join(&entry.name);
                            let selected = explorer
                                .preview
                                .as_ref()
                                .is_some_and(|doc| doc.path == path);
                            if ui
                                .add_enabled(
                                    entry.can_open,
                                    egui::Button::selectable(selected, label),
                                )
                                .clicked()
                            {
                                if entry.is_dir {
                                    directory = Some(path);
                                } else {
                                    file = Some(path);
                                }
                            }
                        }
                        if explorer.truncated {
                            ui.weak("Showing the first 512 entries.");
                        }
                    });
            });
        if let Some(path) = directory {
            self.next = Some(Navigation::Directory(path));
        }
        if let Some(path) = file {
            self.next = Some(Navigation::File(path));
        }
        let mut save = false;
        egui::CentralPanel::default().show_inside(ui, |ui| {
            if let Some(doc) = &mut explorer.preview {
                let title = ui
                    .horizontal_wrapped(|ui| {
                        let name = ui.monospace(doc.path.display().to_string());
                        if doc.dirty() {
                            ui.weak("Unsaved");
                        }
                        save = ui
                            .add_enabled(doc.dirty(), egui::Button::new("Save"))
                            .clicked();
                        if ui.small_button("Reload").clicked() {
                            self.next = Some(Navigation::File(doc.path.clone()));
                        }
                        name.id
                    })
                    .inner;
                ui.separator();
                egui::ScrollArea::both()
                    .id_salt((&self.workspace, &doc.path))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut doc.text)
                                .id_salt((&self.workspace, &doc.path))
                                .code_editor()
                                .desired_width(f32::INFINITY)
                                .desired_rows(16),
                        )
                        .labelled_by(title);
                    });
                save |= ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
            } else {
                ui.weak("Select a file to edit.");
            }
        });
        if save {
            self.save_file();
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let Some(path) = self.workspace.clone() else {
            if self.project.is_none() {
                ui.label("Add a project to open a workspace.");
            }
            return;
        };
        ui.label(RichText::new(path.display().to_string()).monospace());
        ui.horizontal(|ui| {
            let files = if self.has_edits() { "Files *" } else { "Files" };
            ui.selectable_value(&mut self.pane, Pane::Files, files);
            if self
                .project
                .as_ref()
                .is_some_and(|p| p.kind == ProjectKind::Git)
            {
                ui.selectable_value(&mut self.pane, Pane::Changes, "Changes");
            }
            ui.selectable_value(&mut self.pane, Pane::Terminal, "Terminal");
        });
        ui.separator();
        match self.pane {
            Pane::Files => self.files(ui),
            Pane::Changes => self.review.show(ui, &path),
            Pane::Terminal => {
                if self.terminals.contains_key(&path) {
                    if ui.button("Close terminal").clicked() {
                        self.terminals.remove(&path);
                    } else if let Some(terminal) = self.terminals.get_mut(&path) {
                        terminal.show(ui);
                    }
                } else {
                    self.terminal_launcher(ui, path);
                }
            }
        }
    }

    fn terminal_launcher(&mut self, ui: &mut egui::Ui, path: PathBuf) {
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_label("Program")
                .selected_text(self.selected_agent.unwrap_or("Shell"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.selected_agent, None, "Shell");
                    for agent in &self.agents {
                        ui.selectable_value(&mut self.selected_agent, Some(agent.id), agent.id)
                            .on_hover_text(agent.executable.display().to_string());
                    }
                });
            if ui.button("Start").clicked() {
                let argv = self
                    .agents
                    .iter()
                    .find(|a| Some(a.id) == self.selected_agent)
                    .map(|a| a.argv(None))
                    .unwrap_or_default();
                match Terminal::open(ui.ctx(), &path, &argv) {
                    Ok(terminal) => {
                        self.error = None;
                        self.terminals.insert(path, terminal);
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            if ui.button("Refresh programs").clicked() {
                self.agents = installed();
                if !self
                    .agents
                    .iter()
                    .any(|a| Some(a.id) == self.selected_agent)
                {
                    self.selected_agent = None;
                }
            }
        });
    }

    fn show(&mut self, ctx: &egui::Context) {
        self.finish_creation();
        egui::SidePanel::left("project-navigation")
            .default_width(215.0)
            .width_range(160.0..=380.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("workspace-list")
                    .show(ui, |ui| self.sidebar(ui));
            });
        if let Some(error) = self.error.as_deref().filter(|_| self.form.is_none()) {
            egui::TopBottomPanel::bottom("error").show(ctx, |ui| {
                ui.colored_label(ui.visuals().error_fg_color, error);
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| self.contents(ui));
        self.remote.show(ctx);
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

    #[test]
    fn navigation_waits_for_edits_and_clears_stale_file_after_switch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("project");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("notes"), "local-only")?;
        let store = Store::new(root.path().join("state"));
        store.add(&folder)?;
        let mut app = Desktop::new(store);
        app.explorer.as_mut().unwrap().preview("notes".into())?;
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
            .preview
            .as_mut()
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
