use super::{Desktop, Project, egui};
use std::path::PathBuf;

pub enum Navigation {
    Refresh,
    AddProject(PathBuf),
    Project(Project),
    Workspace(PathBuf),
    Directory(PathBuf),
    File(PathBuf),
    Close,
}

impl Desktop {
    pub fn has_edits(&self) -> bool {
        self.explorer
            .as_ref()
            .and_then(|e| e.preview.as_ref())
            .is_some_and(|d| d.dirty())
    }

    pub fn save_file(&mut self) -> bool {
        self.error = self
            .explorer
            .as_mut()
            .and_then(|e| e.save().err())
            .map(|e| e.to_string());
        self.error.is_none()
    }

    pub fn finish_navigation(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.has_edits() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.form = None;
            self.next = Some(Navigation::Close);
        }
        if self.next.is_none() {
            return;
        }
        if self.has_edits() {
            let modal = egui::Modal::new("unsaved-changes".into()).show(ctx, |ui| {
                let doc = self.explorer.as_ref().unwrap().preview.as_ref().unwrap();
                ui.heading("Save your changes?");
                ui.monospace(doc.path.display().to_string());
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        self.save_file();
                    }
                    if ui.button("Discard edits").clicked() {
                        self.explorer
                            .as_mut()
                            .unwrap()
                            .preview
                            .as_mut()
                            .unwrap()
                            .discard();
                    }
                    if ui.button("Keep editing").clicked() {
                        ui.close();
                    }
                });
            });
            if modal.should_close() {
                self.next = None;
                return;
            }
            if self.has_edits() {
                return;
            }
        }
        match self.next.take().unwrap() {
            Navigation::AddProject(path) => self.add_project(&path),
            Navigation::Refresh => self.refresh(None),
            Navigation::Project(project) => self.select_project(Some(project), None),
            Navigation::Workspace(path) => self.select_workspace(path),
            Navigation::Directory(path) => {
                if let Some(e) = &mut self.explorer {
                    self.error = e.list(path).err().map(|e| e.to_string());
                }
            }
            Navigation::File(path) => {
                if let Some(e) = &mut self.explorer {
                    self.error = e.preview(path).err().map(|e| e.to_string());
                }
            }
            Navigation::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
        ctx.request_repaint();
    }
}
