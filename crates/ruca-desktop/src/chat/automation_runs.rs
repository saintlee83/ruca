//! Orca's row over the message an automation sent: what started the run, which automation
//! it was, and the way there while it exists.
use super::{Uuid, appearance, controls, egui, transcript};
use crate::icons::{self, Icon};
use egui::{RichText, Sense, Ui, vec2};
use ruca_sessions::chat::schedule::ChatRun;

/// Orca says when a run was due once it started later than this.
const LATE_MS: u64 = 4 * 60 * 1000;

#[derive(Default)]
pub(super) struct AutomationRuns {
    pub runs: Vec<ChatRun>,
    /// The automation asked for, for the window to show.
    pub open: Option<Uuid>,
}

impl AutomationRuns {
    pub fn sent(&self, turn: u64) -> bool {
        self.runs.iter().any(|run| run.turn == turn)
    }

    pub fn row(&mut self, ui: &mut Ui, turn: &super::Turn, now: &jiff::Zoned) {
        let Some(run) = self.runs.iter().find(|run| run.turn == turn.number) else {
            return;
        };
        let p = appearance::palette(ui);
        let (icon, lead) = if run.manual {
            (Icon::Play, "Run now")
        } else {
            (Icon::Automations, "Scheduled")
        };
        let late = !run.manual && turn.created_ms.saturating_sub(run.slot_ms) > LATE_MS;
        ui.push_id(("automation-run", run.id), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (mark, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                icons::paint(ui.painter(), mark, icon, p.muted_foreground);
                let font = appearance::activity_font(ui);
                let room = (ui.available_width() - 270.0).max(80.0);
                let title = format!("{lead} · {}", run.name);
                let shown = controls::truncated(ui, &title, font, p.muted_foreground, room);
                ui.label(shown).on_hover_text(&run.name);
                if late {
                    ui.label(RichText::new("· Due").size(11.0).weak());
                    transcript::timestamp(ui, run.slot_ms, now);
                }
                if run.exists && ui.link("Open automation").clicked() {
                    self.open = Some(run.schedule);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests;
