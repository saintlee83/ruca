//! The reasoning effort and the fast mode of a Claude chat, in one menu. Claude is asked what the
//! chosen model has when the menu opens.
use super::{Provider, Store, Uuid, egui, model_choice::effort_menu, model_lists::Source};
use egui::RichText;
use ruca_sessions::chat::{claude::FAST, codex::Selection, model_list::CLAUDE_DEFAULT};

/// Claude Code's own words for it. Orca says nothing about the cost.
const COST: &str = "Fast mode can cost more. On a Claude plan it draws from usage credits, even if the plan has usage left.";

/// `now` with what was picked, if anything was. `bound` is the chat, when it has a provider
/// account of its own.
pub(crate) fn picker(
    ui: &mut egui::Ui,
    sessions: &Store,
    bound: Option<Uuid>,
    now: &Selection,
    inline: bool,
) -> Option<Selection> {
    let source = Source {
        provider: Provider::Claude,
        program: None,
        bound,
        effort_of: Some(now.model.clone().unwrap_or_else(|| CLAUDE_DEFAULT.into())),
    };
    let listed = source.offer(ui.ctx());
    let (fasts, efforts): (Vec<_>, Vec<_>) = listed
        .models
        .iter()
        .map(|(id, label)| (id.as_str(), label.as_str()))
        .partition(|(id, _)| *id == FAST);
    // Without a named model, Claude would change to one that has the fast mode.
    let offered = now.model.is_some() && !fasts.is_empty();
    let mut fast = now.fast;
    let effort = effort_menu(
        ui,
        Provider::Claude,
        &efforts,
        (now.effort.as_deref(), now.fast),
        inline,
        |ui| {
            source.ask(ui.ctx(), sessions);
            let say = |text: &str, ui: &mut egui::Ui| {
                ui.add(egui::Label::new(RichText::new(text).size(12.0).weak()).wrap());
            };
            if efforts.is_empty() {
                say("This model has no effort levels.", ui);
            }
            // One that is on can always be turned off.
            ui.add_enabled(
                offered || now.fast,
                egui::Checkbox::new(&mut fast, "Fast mode"),
            );
            if now.model.is_none() {
                say("Choose a model to use fast mode.", ui);
            } else if !offered && source.offer(ui.ctx()).asking {
                say("Asking Claude whether this model has a fast mode…", ui);
            } else if !offered && listed.told {
                say("Claude names no fast mode for this model.", ui);
            } else if !offered {
                say("Claude did not say whether this model has a fast mode.", ui);
            }
            if offered || now.fast {
                say(COST, ui);
            }
        },
    );
    (effort.is_some() || fast != now.fast).then(|| Selection {
        model: now.model.clone(),
        effort: effort.unwrap_or_else(|| now.effort.clone()),
        fast,
    })
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
