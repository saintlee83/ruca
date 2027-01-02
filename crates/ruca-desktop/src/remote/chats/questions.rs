//! A Codex message can ask a nonblocking question. This reader never
//! submits an answer, activates an option or resolves a tool request.
use super::{Action, Body, CHANGED, INVALID, Identity, Page, Request, Result, egui};
use serde_json::Value;

pub(super) struct Card {
    item: String,
    turn: u64,
    questions: Vec<(String, Vec<String>)>,
}

fn label(v: &Value, max: usize, left: &mut usize) -> Result<String> {
    let raw = v
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max && !s.contains('\0'))
        .ok_or(INVALID)?;
    *left = left.checked_sub(raw.len()).ok_or(INVALID)?;
    let text = ruca_workspace::redact::shown(raw);
    if text.is_empty() || text != raw {
        return Err(INVALID);
    }
    Ok(text)
}

pub(super) fn decode(id: &Identity, data: &Value) -> Result<Body> {
    if id.provider != "Codex" {
        return Err(CHANGED);
    }
    let card = data.get("card").ok_or(INVALID)?;
    if card.is_null() {
        return Ok(Body::Questions(None));
    }
    if card["sessionId"] != id.id.to_string() {
        return Err(CHANGED);
    }
    let item = card["itemId"]
        .as_str()
        .filter(|s| ruca_remote::agent_chat::valid_async_item(s))
        .ok_or(INVALID)?
        .to_owned();
    let turn = card["turn"]
        .as_u64()
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
        .ok_or(INVALID)?;
    let entries = card["questions"]
        .as_array()
        .filter(|items| (1..=16).contains(&items.len()))
        .ok_or(INVALID)?;
    let mut left = 32 * 1024;
    let mut questions = Vec::new();
    for entry in entries {
        let title = label(&entry["title"], 4096, &mut left)?;
        let choices = entry["options"]
            .as_array()
            .filter(|a| a.len() <= 16)
            .ok_or(INVALID)?;
        let options = choices
            .iter()
            .map(|v| label(v, 1024, &mut left))
            .collect::<Result<Vec<_>>>()?;
        questions.push((title, options));
    }
    Ok(Body::Questions(Some(Card {
        item,
        turn,
        questions,
    })))
}

impl Card {
    pub(super) fn show(
        &self,
        ui: &mut egui::Ui,
        request: &Request,
        id: &Identity,
        confirmation: &mut Option<String>,
    ) -> Option<Action> {
        ui.strong(format!("Codex · Turn {} · Async questions", self.turn));
        ui.weak("Reply in the original conversation. These questions do not block the agent.");
        for (title, choices) in &self.questions {
            ui.separator();
            ui.add(
                egui::Label::new(egui::RichText::new(title).strong())
                    .wrap()
                    .selectable(true),
            );
            for (index, choice) in choices.iter().enumerate() {
                ui.add(
                    egui::Label::new(format!("{}. {choice}", index + 1))
                        .wrap()
                        .selectable(true),
                );
            }
        }
        ui.separator();
        if confirmation.as_deref() == Some(self.item.as_str()) {
            ui.strong(format!("Skip through this card in turn {}?", self.turn));
            ui.label("This hides the current card across devices. Earlier cards stay hidden. The messages remain in the chat and no answer is sent.");
            return ui
                .horizontal_wrapped(|ui| {
                    if ui.button("Keep questions").clicked() {
                        *confirmation = None;
                    } else if ui.button("Confirm skip").clicked() {
                        *confirmation = None;
                        return Some(request.go(Page::Skip(id.clone(), self.item.clone())));
                    }
                    None
                })
                .inner;
        }
        if ui.button("Skip this card…").clicked() {
            *confirmation = Some(self.item.clone());
        }
        None
    }
}
