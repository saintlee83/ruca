//! File choices for a message outside the regular chat composer. These
//! actions only take copies. A path is never pasted into a prompt.
use super::{asks::Files, attach, documents::Copy, pictures::media::text::Preview};
use crate::{controls, icons::Icon, picker};
use eframe::egui::{self, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats,
        attachments::MAX_BYTES,
        copies::{Saved, Upload},
        files,
    },
};
use std::io;

#[derive(Default)]
pub(crate) struct Draft {
    files: Files,
    // A delayed native selection must return to the same editor instance.
    identity: Option<Uuid>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
    pub fn ready(&self) -> bool {
        self.files.ready()
    }
    pub fn show(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        field: &egui::Response,
        owner: &str,
        hint: &str,
    ) {
        let id = *self.identity.get_or_insert_with(Uuid::new_v4);
        let button = controls::small_icon_button(
            ui,
            Icon::named("Paperclip"),
            &format!("Attach files to {owner}"),
        )
        .on_hover_text(hint);
        let selected = picker::files(&button, field.id.with(id));
        if ui.is_enabled() {
            if let Some(paths) = selected {
                self.files.add(ui.ctx(), sessions, paths);
            }
            let dropped = attach::dropped(ui, field.rect.union(button.rect));
            if !dropped.is_empty() {
                self.files.add(ui.ctx(), sessions, dropped);
            }
            self.files.paste(ui, sessions, field.id);
        }
        if !self.files.is_empty() {
            ui.weak(hint);
        }
        self.files.choices(ui, 84., owner);
    }

    pub fn selected(&self) -> io::Result<Selection> {
        if !self.ready() {
            return Err(io::Error::other(
                "Wait for all files to load or remove any that could not be attached.",
            ));
        }
        Ok(Selection(self.files.copies()))
    }
}

pub(crate) struct Selection(Vec<Copy>);

impl Selection {
    /// Keep all snapshots small enough to commit as one local change.
    pub fn read(&self) -> io::Result<Vec<Upload>> {
        if self.0.iter().map(Copy::size).sum::<u64>() > 2 * MAX_BYTES {
            return Err(io::Error::other(
                "Choose up to 100 MB of files for one save.",
            ));
        }
        self.0
            .iter()
            .map(|chosen| {
                let file = chosen.read()?;
                Ok(Upload {
                    name: file.name,
                    bytes: file.bytes,
                })
            })
            .collect()
    }
    pub fn with_message<T>(
        &self,
        chats: &Chats,
        chat: Uuid,
        text: &str,
        send: impl FnOnce(&str) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.0.is_empty() {
            return send(text);
        }
        let size = self.0.iter().map(Copy::size).sum::<u64>();
        if size > chats.attachment_room()? {
            return Err(io::Error::other(
                "Free up disk space before attaching these files.",
            ));
        }
        let mut ids = vec![];
        let result = (|| {
            let mut attached = vec![];
            for chosen in &self.0 {
                let id = chosen.read()?.upload(chats, chat)?;
                ids.push(id);
                attached.push(chats.lay_file(chat, id)?);
            }
            chats.renew_attachments(chat, &ids)?;
            send(&(text.to_owned() + &files::notes(&attached)))
        })();
        if result.is_err() {
            // The worker may have already recorded this exact turn.
            chats.discard_unused_attachments(chat, ids);
        }
        result
    }
}

/// The original pathname is deliberately absent. A preview reads only
/// the exact record issued by the current item or schedule snapshot.
#[derive(Default)]
pub(crate) struct Copies {
    preview: Option<Preview>,
    removing: Option<Saved>,
}

impl Copies {
    pub fn button(&mut self, ui: &mut Ui, sessions: &Store, file: &Saved) {
        let name = file.name();
        let label = format!("{name} · {}", files::size(file.size()));
        let row = egui::Label::new(egui::RichText::new(label).small())
            .truncate()
            .sense(egui::Sense::click());
        if ui
            .add(row)
            .on_hover_text(format!("Preview {name}"))
            .clicked()
        {
            let (store, file) = (sessions.clone(), file.clone());
            self.preview = Some(Preview::draft(ui.ctx(), name.to_owned(), move || {
                store.chats()?.read_copy(&file)
            }));
        }
    }

    pub fn preview(&mut self, ui: &Ui) {
        if self
            .preview
            .as_mut()
            .is_some_and(|preview| preview.show(ui, None, None))
        {
            self.preview = None;
        }
    }

    pub fn confirming(&self) -> bool {
        self.removing.is_some()
    }

    pub fn edit(&mut self, ui: &mut Ui, sessions: &Store, files: &mut Vec<Saved>) {
        let free = self.removing.is_none();
        for file in files.iter() {
            ui.horizontal(|ui| {
                let label = format!("Remove {} from this automation", file.name());
                let remove = ui
                    .add_enabled(free, egui::Button::new("Remove…"))
                    .on_hover_text(&label);
                controls::name(&remove, &label);
                if remove.clicked() {
                    self.removing = Some(file.clone());
                }
                self.button(ui, sessions, file);
            });
        }
        self.preview(ui);
        // Keep the named confirmation inside the existing modal. A second
        // backdrop cannot obscure the answer or dismiss the whole editor.
        if let Some(file) = self.removing.clone() {
            let confirm = ui.group(|ui| {
                ui.strong("Remove this saved copy?");
                ui.label(format!(
                    "Saving this automation will remove its copy of “{}”. The original file and past chats stay.",
                    crate::chat::hidden::reveal(file.name())
                ));
                ui.horizontal_wrapped(|ui| {
                    if controls::ghost_button(ui, true, "Keep copy").clicked() {
                        self.removing = None;
                    } else if controls::destructive_button(ui, true, "Remove copy").clicked() {
                        files.retain(|other| other != &file);
                        self.removing = None;
                    }
                });
            });
            if free {
                confirm.response.scroll_to_me(None);
            }
        }
    }
}
