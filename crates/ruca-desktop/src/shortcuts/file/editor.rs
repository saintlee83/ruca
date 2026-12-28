use super::{Command, Document, Keybindings, NAME, document::PLATFORM, read};
use crate::{
    Desktop, controls,
    egui::{self, Key, Modifiers, RichText, Ui},
    shortcuts, sidebar, theme, toast,
};

pub(super) struct Draft {
    existed: bool,
    original: String,
    text: String,
    error: Option<String>,
    focus: bool,
    confirm: Option<Discard>,
    editor_id: ruca_sessions::Uuid,
}

#[derive(Clone, Copy)]
enum Discard {
    Close,
    Reload,
}

enum Action {
    Save,
    Request(Discard),
    Keep,
    Confirm(Discard),
}

impl Draft {
    fn previous(&self) -> Option<&[u8]> {
        self.existed.then_some(self.original.as_bytes())
    }

    fn confirm_discard(ui: &mut Ui, intent: Discard) -> Option<Action> {
        ui.heading("Discard unsaved keybindings?");
        let (message, button) = match intent {
            Discard::Close => (
                "Closing the editor will lose your changes.",
                "Discard changes",
            ),
            Discard::Reload => (
                "Reloading will replace your changes with the file on disk.",
                "Discard and reload",
            ),
        };
        ui.label(message);
        ui.horizontal_wrapped(|ui| {
            if controls::primary_button(ui, true, "Keep editing").clicked() {
                Some(Action::Keep)
            } else if controls::destructive_button(ui, true, button).clicked() {
                Some(Action::Confirm(intent))
            } else {
                None
            }
        })
        .inner
    }
}

impl Keybindings {
    pub(crate) fn reset_label(&self, command: Command) -> Option<&'static str> {
        self.document.platform_entry(command).then(|| {
            if self.document.inherited(command) {
                "Use shared shortcut"
            } else {
                "Reset to default"
            }
        })
    }

    pub(crate) fn has_overrides(&self) -> bool {
        self.document.has_overrides()
    }

    fn draft(&self) -> Result<Draft, String> {
        let base = read(&self.profile).map_err(|error| error.to_string())?;
        let existed = base.is_some();
        let bytes = match base {
            Some(bytes) => bytes,
            None => Document::initial(&self.legacy)?,
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| "Open this file in an external editor and save it as UTF-8.")?;
        let error = Document::parse(text.as_bytes()).err();
        Ok(Draft {
            existed,
            original: text.clone(),
            text,
            error,
            focus: true,
            confirm: None,
            editor_id: ruca_sessions::Uuid::new_v4(),
        })
    }
}

impl super::Keybindings {
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        let edited = |draft: &Draft| draft.text != draft.original;
        if self.editor.as_ref().is_some_and(edited) {
            places.push("Keyboard shortcuts in keybindings.json".into());
        }
    }
}

impl Desktop {
    pub(crate) fn keybinding_controls(&mut self, ui: &mut Ui) {
        let path = self.keybindings.profile.join(NAME);
        let mut reload = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(NAME).monospace())
                .on_hover_text(path.display().to_string());
            if ui.button("Edit file in Ruca").clicked() {
                self.rebinding = None;
                match self.keybindings.draft() {
                    Ok(draft) => self.keybindings.editor = Some(draft),
                    Err(error) => self.error = Some(error),
                }
            }
            reload = ui.button("Reload from disk").clicked();
            ui.menu_button("File actions", |ui| {
                if ui.button("Copy path").clicked() {
                    toast::copy(ui.ctx(), path.display().to_string(), "path");
                    ui.close();
                }
                if self.keybindings.bytes.is_some() {
                    if ui.button(sidebar::REVEAL).clicked() {
                        sidebar::reveal(ui.ctx(), &path);
                        ui.close();
                    }
                    ui.menu_button("Open in", |ui| sidebar::open_in_menu(ui, &path));
                } else if ui.button("Reveal profile folder").clicked() {
                    sidebar::reveal(ui.ctx(), &self.keybindings.profile);
                    ui.close();
                }
            });
        });
        if reload {
            self.rebinding = None;
            self.taps = Default::default();
            self.keybindings.reload(&mut self.settings.shortcuts);
            if self.keybindings.problem.is_none() {
                toast::info(ui.ctx(), "Shortcuts reloaded.");
            }
        }
        if let Some(error) = &self.keybindings.problem {
            ui.colored_label(
                theme::palette(ui.ctx()).destructive,
                format!("Could not load keybindings. {error}"),
            );
            ui.weak("Previous bindings remain active. Fix the file before using the recorder.");
        }
        for warning in &self.keybindings.document.warnings {
            ui.colored_label(theme::palette(ui.ctx()).status_warning, warning);
        }
        self.keybinding_editor(ui.ctx());
    }

    fn keybinding_editor(&mut self, ctx: &egui::Context) {
        let Some(mut draft) = self.keybindings.editor.take() else {
            return;
        };
        let p = theme::palette(ctx);
        let modal =
            egui::Modal::new("keybindings-editor".into()).frame(controls::dialog_frame(ctx));
        let modal = modal.show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 80.).clamp(260., 650.));
            ui.spacing_mut().item_spacing.y = 8.;
            if let Some(intent) = draft.confirm {
                return Draft::confirm_discard(ui, intent);
            }
            ui.heading("Edit keybindings.json");
            ui.label(format!(
                "Settings saves overrides in platforms.{PLATFORM}. Shared shortcuts go in keybindings."
            ));
            ui.weak("Assign one or more shortcuts to a command. Use [] to disable it.");
            ui.monospace(r#""view.tasks": ["F6", "DoubleTap+Shift"]"#);
            ui.menu_button("Copy command ID", |ui| {
                egui::ScrollArea::vertical().max_height(280.).show(ui, |ui| {
                    for (command, _) in shortcuts::listed(&self.settings.shortcuts) {
                        if !self.startable(command) {
                            continue;
                        }
                        let title = format!("{}   ·   {}", command.title(), command.action());
                        if ui.button(title).clicked() {
                            toast::copy(ui.ctx(), command.action(), "command ID");
                            ui.close();
                        }
                    }
                });
            });
            let height = (ctx.screen_rect().height() - 350.).clamp(88., 380.);
            // Returning from the shorter confirmation must not gradually
            // move the action buttons under a pointer that is already down.
            egui::ScrollArea::vertical()
                .id_salt("shortcut-file-scroll")
                .min_scrolled_height(height)
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let text = ui.add(
                        egui::TextEdit::multiline(&mut draft.text)
                            .id_salt(("shortcut-json", draft.editor_id))
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(1)
                            .min_size(egui::vec2(0., height))
                            .font(theme::mono(13.)),
                    );
                    controls::name(&text, "Keyboard shortcuts file");
                    if std::mem::take(&mut draft.focus) {
                        text.request_focus();
                    }
                    if text.changed() {
                        draft.error = None;
                    }
                });
            if let Some(error) = &draft.error {
                ui.colored_label(p.destructive, error);
            } else if self.keybindings.bytes.as_deref() != draft.previous() {
                ui.colored_label(
                    p.status_warning,
                    "The file changed on disk. Reload to replace this draft with the latest file.",
                );
            }
            ui.horizontal_wrapped(|ui| {
                if controls::primary_button(ui, true, "Save keybindings").clicked()
                    || ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S))
                {
                    return Some(Action::Save);
                }
                if ui.button("Cancel").clicked() {
                    return Some(Action::Request(Discard::Close));
                }
                if ui.button("Reload editor").clicked() {
                    return Some(Action::Request(Discard::Reload));
                }
                if draft.original != draft.text && ui.button("Copy draft").clicked() {
                    toast::copy(ctx, &draft.text, "draft");
                }
                None
            })
            .inner
        });
        let action = if modal.should_close() {
            Some(if draft.confirm.is_some() {
                Action::Keep
            } else {
                Action::Request(Discard::Close)
            })
        } else {
            modal.inner
        };
        match action {
            Some(Action::Request(intent)) if draft.original != draft.text => {
                draft.confirm = Some(intent);
            }
            Some(Action::Keep) => {
                draft.confirm = None;
                draft.focus = true;
            }
            Some(Action::Confirm(Discard::Close) | Action::Request(Discard::Close)) => return,
            Some(Action::Confirm(Discard::Reload) | Action::Request(Discard::Reload)) => {
                draft.confirm = None;
                self.keybindings.reload(&mut self.settings.shortcuts);
                match self.keybindings.draft() {
                    Ok(latest) => draft = latest,
                    Err(error) => draft.error = Some(error),
                }
            }
            Some(Action::Save) => match self.keybindings.save(
                draft.previous(),
                draft.text.as_bytes().to_owned(),
                &mut self.settings.shortcuts,
            ) {
                Ok(()) => {
                    self.taps = Default::default();
                    toast::info(ctx, "Shortcuts saved.");
                    return;
                }
                Err(error) => draft.error = Some(error),
            },
            None => (),
        }
        self.keybindings.editor = Some(draft);
    }
}
