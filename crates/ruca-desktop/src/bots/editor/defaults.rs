//! What a bot's new chats start with, in the bot's editor.
use crate::chat::{PERMISSIONS, claude_choice, model_choice, models};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::{
    Store,
    chat::{Provider, bots::settings::Settings, codex::Selection, options},
};

fn picker<T: Clone + PartialEq>(
    ui: &mut Ui,
    name: &str,
    value: &mut T,
    choices: impl IntoIterator<Item = (T, String)>,
) {
    let choices: Vec<_> = choices.into_iter().collect();
    let shown = choices
        .iter()
        .find(|(choice, _)| choice == value)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    let response = egui::ComboBox::from_id_salt(name)
        .selected_text(&shown)
        .show_ui(ui, |ui| {
            for (choice, label) in choices {
                ui.selectable_value(value, choice, label);
            }
        })
        .response;
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(name);
        node.set_value(shown);
    });
}

/// Rows of the editor's grid. Only what `provider` can be given is offered.
pub(super) fn rows(ui: &mut Ui, sessions: &Store, provider: Provider, settings: &mut Settings) {
    let listed = models(provider);
    if !listed.is_empty() {
        ui.label("Model");
        let before = settings.model.clone();
        let unlisted = before
            .clone()
            .filter(|name| !listed.iter().any(|(id, _)| id == name))
            .map(|name| (Some(name.clone()), name));
        picker(
            ui,
            "Bot model",
            &mut settings.model,
            [(None, "Default model".to_owned())]
                .into_iter()
                .chain(
                    listed
                        .iter()
                        .map(|&(id, label)| (Some(id.to_owned()), label.to_owned())),
                )
                .chain(unlisted),
        );
        ui.end_row();
        if settings.model != before {
            (settings.effort, settings.fast) = (None, false);
        }
    }
    if provider == Provider::Codex
        && !ruca_sessions::chat::codex::efforts(settings.model.as_deref()).is_empty()
    {
        ui.label("Reasoning");
        let model = settings.model.as_deref();
        if let Some(effort) =
            model_choice::effort_picker(ui, model, settings.effort.as_deref(), false)
        {
            settings.effort = effort;
        }
        ui.end_row();
    }
    if provider == Provider::Claude {
        ui.label("Reasoning");
        let now = Selection {
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            fast: settings.fast,
        };
        if let Some(pick) = claude_choice::picker(ui, sessions, None, &now, false) {
            (settings.effort, settings.fast) = (pick.effort, pick.fast);
        }
        ui.end_row();
    }
    if provider != Provider::OpenCode {
        ui.label("Permissions");
        let known = options::permissions(provider);
        picker(
            ui,
            "Bot permissions",
            &mut settings.permission,
            [(None, "Use chat defaults".to_owned())].into_iter().chain(
                PERMISSIONS
                    .iter()
                    .filter(|(mode, ..)| known.contains(mode))
                    .map(|&(mode, label, _)| (Some(mode.to_owned()), label.to_owned())),
            ),
        );
        ui.end_row();
    }
}

pub(super) fn notes(ui: &mut Ui, provider: Provider, settings: &Settings) {
    let mut text =
        "New chats of this bot start with these. Its existing chats keep theirs.".to_owned();
    if matches!(
        settings.permission.as_deref(),
        Some("accept-edits" | "full-access" | "assisted")
    ) {
        text += " The permission is for chats you open. Automations and other runs keep the agent’s own settings.";
    } else if provider == Provider::OpenCode {
        text += " OpenCode uses its own settings.";
    }
    ui.add(egui::Label::new(RichText::new(text).weak().size(12.)).wrap());
    if settings.permission.as_deref() == Some("assisted") {
        ui.colored_label(
            crate::theme::palette(ui.ctx()).status_warning,
            "Copilot can approve edits and commands after its own AI review. It can make mistakes.",
        );
    }
    if settings.permission.as_deref() == Some("full-access") {
        ui.colored_label(
            crate::theme::palette(ui.ctx()).status_warning,
            "Full access lets the bot run commands and edit files without asking.",
        );
    }
}
