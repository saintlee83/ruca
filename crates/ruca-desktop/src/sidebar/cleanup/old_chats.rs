//! Kept separate from the worktree selection and terminal-output actions.
use super::*;
use ruca_sessions::activity::old_chats::{Inventory, inventory};

pub(super) struct View {
    reading: Option<Job<Inventory>>,
    result: Option<Inventory>,
}

impl View {
    pub(super) fn read(ctx: &egui::Context, app: &Desktop) -> Self {
        let store = app.store.clone();
        Self {
            reading: Some(Job::start(ctx, move || inventory(&store))),
            result: None,
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, height: f32) -> Option<Asked> {
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.result = result.ok();
        }
        let mut asked = None;
        ui.heading("Saved personal chats");
        egui::ScrollArea::vertical()
            .id_salt("personal-chat-inventory")
            .max_height((height - 96.).max(64.))
            .show(ui, |ui| {
                ui.label("An unregistered worktree may have moved. This check never deletes history or marks a chat for deletion.");
                if let Some(report) = &self.result {
                    if report.groups.is_empty() {
                        ui.label("No saved personal chats in this profile.");
                    } else {
                        ui.strong(report.summary());
                        for group in &report.groups {
                            ui.separator();
                            if let Some(path) = &group.location {
                                ui.add(egui::Label::new(RichText::new(path.display().to_string()).monospace()).wrap());
                            }
                            ui.label(format!("{}  {}", group.chats, group.reason.label()));
                        }
                        quiet(ui, "Locations are relative to this profile. Only older chats in the default managed worktree folder can be listed as unregistered.");
                    }
                } else if self.reading.is_some() {
                    ui.spinner();
                    ui.label("Checking registrations and workers…");
                } else {
                    ui.label("Could not verify the chat inventory. Check profile access and try again.");
                }
            });
        ui.horizontal_wrapped(|ui| {
            if controls::ghost_button(ui, true, "Back").clicked() {
                asked = Some(Asked::BackChats);
            }
            if controls::ghost_button(ui, self.reading.is_none(), "Refresh").clicked() {
                asked = Some(Asked::ShowChats);
            }
        });
        asked
    }
}
