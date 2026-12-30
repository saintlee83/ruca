//! Review the output of ended terminals without assuming a missing folder was deleted.
use super::*;
use ruca_sessions::records::Earlier;

#[derive(Default)]
pub(super) struct Output {
    reading: Option<Job<Vec<Earlier>>>,
    rows: Vec<Earlier>,
    confirm: Option<Earlier>,
    acknowledged: bool,
    deleting: Option<Job<()>>,
    error: Option<String>,
    done: Option<String>,
}

impl Output {
    pub fn read(ctx: &egui::Context, app: &Desktop) -> Self {
        let sessions = app.sessions.clone();
        let owners = app.terminal_owners();
        let reading = Job::start(ctx, move || sessions.earlier_output(|id| owners.placed(id)));
        Self {
            reading: Some(reading),
            ..Default::default()
        }
    }

    pub fn busy(&self) -> bool {
        self.deleting.is_some()
    }

    pub fn back(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        self.acknowledged = false;
        self.confirm.take().is_none()
    }

    pub fn delete(
        &mut self,
        ctx: &egui::Context,
        sessions: ruca_sessions::Store,
        owners: crate::terminal_owners::Owners,
    ) {
        if self.acknowledged
            && !self.busy()
            && let Some(row) = self.confirm.clone()
        {
            self.error = None;
            self.deleting = Some(Job::start(ctx, move || {
                sessions.delete_earlier_output(&row, |id| owners.placed(id))
            }));
        }
    }

    fn poll(&mut self) {
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok(rows) => self.rows = rows,
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(result) = self.deleting.as_ref().and_then(Job::poll) {
            self.deleting = None;
            self.acknowledged = false;
            if let Some(reviewed) = self.confirm.take() {
                self.rows.retain(|row| row != &reviewed);
                match result {
                    Ok(()) => {
                        self.done = Some(format!(
                            "Deleted saved output for {}.",
                            reviewed.workspace().display()
                        ))
                    }
                    Err(error) => {
                        self.error = Some(format!(
                            "Could not delete all of the saved output. {error} Refresh to check again."
                        ))
                    }
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, height: f32) -> Option<Asked> {
        self.poll();
        let top = ui.cursor().top();
        let mut asked = None;
        let busy = self.busy();
        if let Some(reviewed) = &self.confirm {
            ui.heading("Delete saved terminal output?");
            ui.label("A missing folder may have moved or its disk may be disconnected. Only the following saved terminal output will be permanently deleted.");
            egui::ScrollArea::vertical()
                .id_salt("review-earlier-output")
                .max_height((height - (ui.cursor().top() - top) - 96.).max(52.))
                .show(ui, |ui| {
                    ui.strong(reviewed.workspace().display().to_string());
                    for (id, _) in reviewed.terminals() {
                        ui.monospace(id.to_string());
                    }
                });
            ui.add_enabled_ui(!busy, |ui| {
                ui.checkbox(
                    &mut self.acknowledged,
                    "I checked that this workspace was deleted",
                );
            });
            ui.horizontal_wrapped(|ui| {
                if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                    asked = Some(Asked::BackOutput);
                }
                if controls::destructive_button(
                    ui,
                    self.acknowledged && !busy,
                    "Delete saved output",
                )
                .clicked()
                {
                    asked = Some(Asked::DeleteOutput);
                }
                if busy {
                    ui.spinner();
                }
            });
            return asked;
        }
        ui.heading("Saved terminal output");
        ui.label("These workspace folders could not be found. A moved folder or a disconnected disk can appear here too. Open tabs, running terminals and output used in chats or automations are kept.");
        if let Some(why) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).status_warning, why);
        }
        if let Some(text) = &self.done {
            ui.label(text);
        }
        let room = (height - (ui.cursor().top() - top) - 44.).max(54.);
        egui::ScrollArea::vertical()
            .id_salt("earlier-output-list")
            .max_height(room)
            .show(ui, |ui| {
                if self.reading.is_some() {
                    ui.spinner();
                } else if self.rows.is_empty() && self.error.is_none() {
                    ui.weak("No saved output from missing workspaces.");
                }
                for row in &self.rows {
                    ui.push_id(row.workspace(), |ui| {
                        ui.separator();
                        ui.label(row.workspace().display().to_string());
                        ui.horizontal_wrapped(|ui| {
                            let count = plural(row.terminals().len(), "terminal", "terminals");
                            let last = age(row.terminals().first().map(|(_, at)| *at), now_ms());
                            quiet(ui, format!("{count} · {} · {last}", amount(row.bytes())));
                            let review = ui.button("Review…");
                            controls::name(
                                &review,
                                &format!("Review output for {}", row.workspace().display()),
                            );
                            if review.clicked() {
                                self.confirm = Some(row.clone());
                                self.acknowledged = false;
                                self.done = None;
                            }
                        });
                    });
                }
            });
        ui.horizontal(|ui| {
            if controls::ghost_button(ui, true, "Back to workspaces").clicked() {
                asked = Some(Asked::BackOutput);
            }
            if controls::ghost_button(ui, self.reading.is_none(), "Refresh").clicked() {
                asked = Some(Asked::ShowOutput);
            }
        });
        asked
    }
}
