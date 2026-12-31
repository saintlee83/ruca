use super::{Project, Request, Store};
use crate::{Desktop, Navigation, controls, egui, job::Job, picker};
use ruca_sessions::Uuid;
use std::{io, path::PathBuf};

pub(crate) struct Form {
    project: Project,
    key: Uuid,
    folder: String,
    reading: Option<Job<Request>>,
    ready: Option<Request>,
    failure: Option<String>,
    checked: bool,
    repair_links: bool,
}

impl Form {
    pub(crate) fn new(project: Project) -> Self {
        Self {
            project,
            key: Uuid::new_v4(),
            folder: String::new(),
            reading: None,
            ready: None,
            failure: None,
            checked: false,
            repair_links: false,
        }
    }

    pub(crate) fn locate(
        ctx: &egui::Context,
        store: &Store,
        project: Project,
        path: &std::path::Path,
    ) -> Self {
        let mut form = Self::new(project);
        form.folder = path.display().to_string();
        form.review(ctx, store);
        form
    }

    fn review(&mut self, ctx: &egui::Context, store: &Store) {
        let destination = PathBuf::from(&self.folder);
        let store = store.clone();
        let project = self.project.clone();
        self.failure = None;
        self.checked = false;
        self.repair_links = false;
        self.ready = None;
        self.reading = Some(Job::start(ctx, move || {
            Request::review(&store, &project, &destination)
        }));
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, store: &Store) -> bool {
        ui.heading("Locate moved project");
        ui.strong(self.project.name.escape_debug().to_string());
        ui.weak("Previous folder");
        ui.add(
            egui::Label::new(
                self.project
                    .path
                    .to_string_lossy()
                    .escape_debug()
                    .to_string(),
            )
            .wrap(),
        );
        ui.add_space(8.);
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok(approved) => self.ready = Some(approved),
                Err(e) => self.failure = Some(e.to_string()),
            }
        }
        if let Some(request) = &self.ready {
            ui.weak("Verified new folder");
            ui.add(
                egui::Label::new(
                    request
                        .plan
                        .destination()
                        .to_string_lossy()
                        .escape_debug()
                        .to_string(),
                )
                .wrap(),
            );
            ui.add_space(8.);
            ui.label(match request.chats.len() {
                0 => "No personal chats need to move.".into(),
                1 => "1 personal chat will follow this project.".into(),
                count => format!("{count} personal chats will follow this project."),
            });
            ui.label("Ruca will restart and reconnect saved drafts, unsaved edits, tabs and project settings.");
            ui.weak("Project variable names follow the folder. Review script permissions again. Terminals, bots and automations keep their original locations.");
            let links = request.plan.linked();
            if !links.is_empty() {
                ui.strong("Linked worktrees");
                for (from, to) in links {
                    if from == to {
                        ui.label(format!("Stays at {}", to.to_string_lossy().escape_debug()));
                    } else {
                        ui.label(format!(
                            "{} → {}",
                            from.to_string_lossy().escape_debug(),
                            to.to_string_lossy().escape_debug()
                        ));
                    }
                }
            }
            let mut archived = request.plan.archived_moves().peekable();
            if archived.peek().is_some() {
                ui.strong("Archived workspaces");
                ui.weak(
                    "These stay archived. Their history and restore locations follow the project.",
                );
                for (from, to) in archived {
                    ui.add(
                        egui::Label::new(format!(
                            "{} → {}",
                            from.to_string_lossy().escape_debug(),
                            to.to_string_lossy().escape_debug()
                        ))
                        .wrap(),
                    );
                }
            }
            let files = request.plan.connection_files();
            if !files.is_empty() {
                ui.strong("Git connections to repair");
                ui.weak("Ruca will update the listed Git pointers. Your working files, branches and index stay in place.");
                for path in files {
                    ui.add(
                        egui::Label::new(path.to_string_lossy().escape_debug().to_string()).wrap(),
                    );
                }
                ui.checkbox(&mut self.repair_links, "Repair the listed Git connections");
            }
            ui.checkbox(&mut self.checked, "Use this folder for the project");
            if ui.button("Choose another folder").clicked() {
                self.ready = None;
                self.checked = false;
            }
        } else {
            ui.label("Choose the original folder after moving or renaming it on this drive. Ruca checks its identity before reconnecting.");
            if self.reading.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking folder and chat history…");
                });
            } else {
                let label = ui.label("New folder");
                ui.add(
                    egui::TextEdit::singleline(&mut self.folder)
                        .desired_width(f32::INFINITY)
                        .hint_text("Full path to the moved folder"),
                )
                .labelled_by(label.id);
                ui.horizontal_wrapped(|ui| {
                    let choose = ui.button("Browse…");
                    if let Some(path) = picker::folder(&choose, self.key, None) {
                        self.folder = path.display().to_string();
                        self.review(ui.ctx(), store);
                    }
                    if controls::ghost_button(
                        ui,
                        !self.folder.is_empty() && self.reading.is_none(),
                        "Check folder",
                    )
                    .clicked()
                    {
                        self.review(ui.ctx(), store);
                    }
                });
                if let Some(why) = &self.failure {
                    controls::dialog_error(ui, why);
                }
            }
        }
        self.checked
            && self
                .ready
                .as_ref()
                .is_some_and(|r| r.plan.connection_files().is_empty() || self.repair_links)
    }

    pub(crate) fn submit(self, desktop: &mut Desktop) -> io::Result<()> {
        let request = self
            .ready
            .filter(|r| self.checked && (r.plan.connection_files().is_empty() || self.repair_links))
            .ok_or_else(|| io::Error::other("Review the moved folder before reconnecting."))?;
        desktop.next = Some(Navigation::Reconnect(Box::new(request)));
        Ok(())
    }
}
