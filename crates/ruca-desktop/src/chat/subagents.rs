//! A turn's steps, and Orca's row for each subagent among them. The row unfolds in place to what
//! Orca's sheet holds: the prompt, the steps, with a subagent's own ones under it, and the result.
use super::{
    FileAction, Turn, appearance, controls,
    edit_cards::{EditCards, Place, flip, landed},
    egui, listed, message, step_line,
    steps::{Step, tokens},
    timing,
};
use crate::icons::{self, Icon};
use egui::{Frame, Margin, RichText, Sense, Ui, vec2};
use ruca_sessions::chat::subagents::{State, Subagent, Text};
use std::{collections::HashSet, path::Path};

/// The lines and characters of a prompt shown before Show more.
const PROMPT_LINES: usize = 3;
const PROMPT_CHARS: usize = 300;

type Key = (u64, Place);

#[derive(Default)]
pub(super) struct Folds {
    open: HashSet<Key>,
    prompts: HashSet<Key>,
}

/// Draws the steps of one turn.
pub(super) struct Steps<'a> {
    pub turn: &'a Turn,
    pub cwd: &'a Path,
    pub leading: f32,
    pub folds: &'a mut Folds,
    pub cards: &'a mut EditCards,
    pub markdown: &'a mut egui_commonmark::CommonMarkCache,
    pub action: &'a mut Option<FileAction>,
}

fn status(state: State) -> &'static str {
    match state {
        State::Working => "Working",
        State::Completed => "Completed",
        State::Failed => "Failed",
        State::Stopped => "Stopped",
        State::Unknown => "Status unavailable",
    }
}

/// `general-purpose` reads as `General purpose`.
fn role(role: &str) -> String {
    let words = role.replace(['-', '_'], " ");
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What stands beside a subagent's name: its type, how it stands and for how long, its tool calls
/// and the tokens it used.
fn facts(agent: &Subagent, clock: Option<String>) -> String {
    let calls = agent.calls.map(|count| match count {
        1 => "1 tool call".to_owned(),
        count => format!("{count} tool calls"),
    });
    [
        Some(role(&agent.role)).filter(|role| !role.is_empty() && agent.role != agent.name),
        Some(status(agent.state).to_owned()),
        clock,
        calls,
        agent
            .tokens
            .map(|count| format!("{} tokens", tokens(count))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

fn note(ui: &mut Ui, text: &str) {
    let ink = appearance::palette(ui).muted_foreground;
    ui.label(RichText::new(text).size(12.0).color(ink));
}

/// The row that unfolds a subagent.
fn row(ui: &mut Ui, agent: &Subagent, clock: Option<String>, open: bool) -> egui::Response {
    let p = appearance::palette(ui);
    let facts = facts(agent, clock);
    let font = appearance::activity_font(ui);
    let small = egui::FontId::new(12.0, font.family.clone());
    let width = ui.available_width();
    // The name gives way first, but never to less than a third of the row.
    let beside = controls::truncated(ui, &facts, small, p.muted_foreground, width * 0.6);
    let room = (width - beside.size().x - 60.0).max(width * 0.3);
    let name = controls::truncated(ui, &agent.name, font, p.foreground, room);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    let label = format!("{}, {facts}", agent.name);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, open, &label)
    });
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 4, p.wash(0.06));
    }
    let middle = rect.center().y;
    let square = |x: f32, size: f32| {
        egui::Rect::from_center_size(egui::pos2(rect.left() + x, middle), vec2(size, size))
    };
    let failed = agent.state == State::Failed;
    let ink = if failed {
        p.destructive
    } else {
        p.muted_foreground
    };
    icons::paint(painter, square(7.0, 13.0), Icon::Bot, ink);
    if agent.state == State::Working {
        painter.circle_filled(square(13.0, 0.0).center() + vec2(0.0, 5.0), 3.0, p.primary);
    }
    let mut x = rect.left() + 20.0;
    for (galley, ink) in [(name, p.foreground), (beside, ink)] {
        let size = galley.size();
        painter.galley_with_override_text_color(egui::pos2(x, middle - size.y / 2.0), galley, ink);
        x += size.x + 8.0;
    }
    let chevron = if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let mark = square(x - rect.left() + 6.0, 13.0);
    icons::paint(painter, mark, chevron, p.muted_foreground);
    response.on_hover_text(&agent.name)
}

impl Steps<'_> {
    /// Draws the steps at `place`: the turn's own, or those of the subagent that stands there.
    /// They are `live` while what they stand in still works.
    pub(super) fn show(&mut self, ui: &mut Ui, steps: &[Step], place: &mut Place, live: bool) {
        for (index, step) in steps.iter().enumerate() {
            if !listed(step, self.turn) || !timing::listed(step, live) {
                continue;
            }
            place.push(index);
            ui.push_id((self.turn.number, index), |ui| {
                if let Some(agent) = &step.agent {
                    let live = live && agent.state == State::Working;
                    let clock = timing::clock(step, live, timing::now_ms());
                    self.agent(ui, agent, clock, place, live);
                } else if let Some(edit) = landed(step) {
                    let card = ((self.turn.number, place.clone()), false);
                    if let Some(open) = self.cards.card(ui, card, edit, self.cwd) {
                        *self.action = Some(open);
                    }
                } else {
                    step_line(ui, step, live);
                }
            });
            place.pop();
        }
    }

    fn agent(
        &mut self,
        ui: &mut Ui,
        agent: &Subagent,
        clock: Option<String>,
        place: &mut Place,
        live: bool,
    ) {
        let key = (self.turn.number, place.clone());
        let open = self.folds.open.contains(&key);
        if row(ui, agent, clock, open).clicked() {
            flip(&mut self.folds.open, key.clone());
        }
        if !open {
            return;
        }
        ui.indent("subagent", |ui| {
            if !agent.prompt.text.is_empty() {
                self.prompt(ui, &agent.prompt, key);
            }
            self.show(ui, &agent.steps, place, live);
            if agent.omitted {
                note(ui, "Later steps are not shown.");
            }
            if agent.steps.is_empty() {
                if agent.calls.is_none() {
                    note(ui, "The agent does not report what its subagents do.");
                } else if agent.state == State::Working {
                    note(ui, "No steps yet");
                }
            }
            self.answer(ui, agent, place);
        });
    }

    fn prompt(&mut self, ui: &mut Ui, prompt: &Text, key: Key) {
        let p = appearance::palette(ui);
        let lines = prompt.text.split_inclusive('\n').take(PROMPT_LINES);
        let short: String = lines.flat_map(str::chars).take(PROMPT_CHARS).collect();
        let whole = self.folds.prompts.contains(&key);
        Frame::new()
            .fill(p.wash(if p.dark { 0.07 } else { 0.04 }))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                note(ui, "Prompt");
                let long = short.len() < prompt.text.len();
                let shown = if long && !whole {
                    format!("{}…", short.trim_end())
                } else {
                    prompt.text.clone()
                };
                ui.label(RichText::new(shown).size(13.0).color(p.foreground));
                if prompt.cut && (whole || !long) {
                    note(ui, "The rest of the prompt was not kept.");
                }
                if long {
                    let label = if whole { "Show less" } else { "Show more" };
                    if ui.link(label).clicked() {
                        flip(&mut self.folds.prompts, key);
                    }
                }
            });
    }

    fn answer(&mut self, ui: &mut Ui, agent: &Subagent, place: &Place) {
        let p = appearance::palette(ui);
        let failed = agent.state == State::Failed;
        if agent.answer.text.is_empty() {
            match agent.state {
                State::Working => {}
                State::Stopped => note(ui, "Stopped before replying"),
                _ => note(ui, "Ended without a reply"),
            }
            return;
        }
        let (title, ink) = if failed {
            ("Failed", p.destructive)
        } else {
            ("Result", p.muted_foreground)
        };
        ui.label(RichText::new(title).size(12.0).color(ink));
        let id = (self.turn.session, place);
        let message = message::Message::new(id, self.leading, p, self.cwd);
        message.show(ui, self.markdown, &agent.answer.text);
        if let Some(action) = message.file() {
            *self.action = Some(action);
        }
        if agent.answer.cut {
            note(ui, "The rest of the result was not kept.");
        }
    }
}

#[cfg(test)]
mod tests;
