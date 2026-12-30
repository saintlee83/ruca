//! Orca's Variables to pass from your shell. Only the names are saved or shown, never a value.
use crate::controls;
use crate::icons::Icon;
use crate::settings::quiet;
use eframe::egui;
use ruca_sessions::chat::shell_env::{self, Status};

pub(crate) const LABEL: &str = "Variables to pass from your shell";

pub(crate) fn settings(ui: &mut egui::Ui, names: &mut Vec<String>) {
    controls::rule(ui);
    let label = ui.label(egui::RichText::new(LABEL).size(14.0));
    let id = ui.id().with(LABEL);
    let mut draft: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    let mut changed = false;
    let name = draft.trim().to_owned();
    #[cfg(windows)]
    let name = name.to_ascii_uppercase();
    let reserved = shell_env::is_reserved(&name);
    let can_add = shell_env::is_name(&name) && !reserved;
    ui.horizontal(|ui| {
        let field = ui
            .add(
                egui::TextEdit::singleline(&mut draft)
                    .hint_text("Variable name")
                    .desired_width(260.0),
            )
            .labelled_by(label.id);
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let add = ui.add_enabled(can_add, egui::Button::new("Add")).clicked();
        if (entered || add) && can_add {
            if !names.contains(&name) {
                names.push(name.clone());
                changed = true;
            }
            draft.clear();
            field.request_focus();
        }
    });
    ui.data_mut(|d| d.insert_temp(id, draft));
    if reserved {
        quiet(ui, &format!("Ruca already passes or sets {name}."));
    } else if !name.is_empty() && !can_add {
        quiet(ui, "Use letters, digits and _, and no digit first.");
    }
    if names.is_empty() {
        quiet(ui, "No variables added yet.");
    } else {
        let mut removed = None;
        ui.horizontal_wrapped(|ui| {
            for name in names.iter() {
                ui.monospace(name);
                if controls::small_icon_button(ui, Icon::Close, &format!("Remove {name}")).clicked()
                {
                    removed = Some(name.clone());
                }
            }
        });
        if let Some(removed) = removed {
            names.retain(|name| *name != removed);
            changed = true;
        }
    }
    if shell_env::status() == Status::Read {
        ui.collapsing("Review exported variables…", |ui| {
            quiet(ui, "Review these names before sharing. An agent and the commands it runs can use every value you select, including passwords. Exports added later stay private.");
            let choices = shell_env::exported_names();
            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                for key in choices {
                    let matches = |saved: &String| if cfg!(windows) { saved.eq_ignore_ascii_case(&key) } else { saved == &key };
                    let mut checked = names.iter().any(matches);
                    if ui.checkbox(&mut checked, &key).changed() {
                        if checked {
                            names.push(key);
                        } else {
                            names.retain(|saved| !matches(saved));
                        }
                        changed = true;
                    }
                }
            });
        });
    }
    if changed {
        shell_env::choose(names);
    }
    quiet(
        ui,
        "Ruca finds and starts agents, editors, formatters and Git’s helpers with the shell’s PATH, and agents in terminals too. Chats always get PATH, locale and SSH_AUTH_SOCK. Applies from the next message, in chats and automations that this window starts. Work started by the ruca command or a remote host does not get them. Chats with an account of their own and tasks handed to another bot get only PATH and locale. Ruca saves the names, never the values.",
    );
    if cfg!(windows) {
        quiet(
            ui,
            "Read PowerShell runs your Windows PowerShell profile now, including its commands. This applies to this window until you close it. Windows already supplies your usual environment.",
        );
    }
    ui.horizontal_wrapped(|ui| {
        let status = shell_env::status();
        match status {
            Status::Unread => {}
            Status::Reading => quiet(ui, "Reading your login shell…"),
            Status::Read => {
                let unset: Vec<_> = names
                    .iter()
                    .filter(|name| !shell_env::is_set(name))
                    .map(String::as_str)
                    .collect();
                if !unset.is_empty() {
                    quiet(
                        ui,
                        &format!("Not set in your login shell: {}.", unset.join(", ")),
                    );
                }
            }
            Status::Failed(why) => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("{why} Ruca goes on with what it read before or, if that was nothing, looks for programs in the usual folders, such as /usr/local/bin. Check your shell profile, then read it again."),
                );
            }
        }
        if ui
            .add_enabled(status != Status::Reading, egui::Button::new(if cfg!(windows) { "Read PowerShell" } else { "Read shell again" }))
            .on_hover_text("Reads your current shell profile.")
            .clicked()
        {
            let ctx = ui.ctx().clone();
            shell_env::read(move || ctx.request_repaint());
        }
    });
}

#[cfg(test)]
mod tests;
