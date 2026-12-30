//! Explicit, per-chat selection for files outside the usual snapshot.
use super::*;
use ruca_workspace::file_snapshots::Additional;

pub(super) struct Dialog {
    chat: Uuid,
    reading: Option<Job<Vec<Additional>>>,
    reviewing: Option<Job<Additional>>,
    files: Vec<Additional>,
    selected: Option<Additional>,
    error: Option<String>,
}

impl Chat {
    pub(in crate::chat) fn manage_extra_files(&mut self, ctx: &egui::Context, sessions: &Store) {
        let Some(chat) = self.current else { return };
        let sessions = sessions.clone();
        self.rewind.extra = Some(Dialog {
            chat,
            reading: Some(Job::start(ctx, move || {
                sessions.chats()?.extra_rewind_files(chat)
            })),
            reviewing: None,
            files: vec![],
            selected: None,
            error: None,
        });
    }

    pub(super) fn show_extra_files(&mut self, ctx: &egui::Context, sessions: &Store) {
        let Some(dialog) = self.rewind.extra.as_mut() else {
            return;
        };
        let chat = dialog.chat;
        if self.current != Some(chat) {
            self.rewind.extra = None;
            return;
        }
        if let Some(result) = dialog.reading.as_ref().and_then(Job::poll) {
            dialog.reading = None;
            match result {
                Ok(files) => dialog.files = files,
                Err(e) => dialog.error = Some(e.to_string()),
            }
        }
        if let Some(result) = dialog.reviewing.as_ref().and_then(Job::poll) {
            dialog.reviewing = None;
            match result {
                Ok(file) => dialog.selected = Some(file),
                Err(e) => dialog.error = Some(e.to_string()),
            }
        }
        let modal = egui::Modal::new(self.composer_scope.with("rewind-extra"))
            .frame(controls::dialog_frame(ctx)).show(ctx,|ui| {
                controls::dialog_width(ui, WIDTH);
                ui.label(RichText::new("Additional rewind files").strong());
                ui.weak("Select individual ignored or submodule text files. Ruca saves a private copy before future messages in this chat. Only include non-sensitive files up to 1 MiB. Removing a choice stops new copies. Earlier snapshots expire normally.");
                if let Some(error) = &dialog.error {
                    ui.colored_label(theme::palette(ctx).destructive,error);
                }
                let free = dialog.reading.is_none() && dialog.reviewing.is_none();
                if !free { crate::motion::spinner(ui); }
                if let Some(shown) = &dialog.selected {
                    let kind = if shown.module.is_some() { "Submodule file" } else { "Ignored file" };
                    ui.label(RichText::new(kind).strong());
                    ui.add(egui::Label::new(&shown.path).wrap());
                    ui.weak("Check that this file is safe to save. Ruca cannot detect every secret.");
                    ui.horizontal(|ui| {
                        if ui.add_enabled(free,egui::Button::new("Include this file")).clicked() {
                            let sessions = sessions.clone();
                            let file = dialog.selected.take().unwrap();
                            dialog.error = None;
                            dialog.reading = Some(Job::start(ctx, move || {
                                let chats = sessions.chats()?;
                                chats.add_extra_file(chat,&file)?;
                                chats.extra_rewind_files(chat)
                            }));
                        }
                        if controls::ghost_button(ui,free,"Cancel").clicked() {
                            dialog.selected = None;
                        }
                    });
                    return;
                }
                egui::ScrollArea::vertical().max_height(215.).show(ui, |ui| {
                    for file in &dialog.files {
                        ui.push_id(&file.path, |ui| ui.horizontal_wrapped(|ui| {
                            ui.add(egui::Label::new(&file.path).wrap());
                            if controls::ghost_button(ui, free, "Remove").clicked() {
                                let sessions = sessions.clone();
                                let path = file.path.clone();
                                dialog.error = None;
                                dialog.reading = Some(Job::start(ctx, move || {
                                    let chats = sessions.chats()?;
                                    chats.remove_extra_file(chat,&path)?;
                                    chats.extra_rewind_files(chat)
                                }));
                            }
                        }));
                    }
                });
                let clicked = ui.add_enabled(free, egui::Button::new("Choose a file…")).clicked();
                if let Some(path) = crate::picker::file(ctx,("extra-file",chat),clicked,None) {
                    let sessions = sessions.clone();
                    dialog.error = None;
                    dialog.reviewing = Some(Job::start(ctx, move || sessions.chats()?.review_extra_file(chat,&path)));
                }
                if controls::ghost_button(ui, free, "Done").clicked() { ui.close(); }
            });
        if modal.should_close() {
            self.rewind.extra = None;
        }
    }
}
