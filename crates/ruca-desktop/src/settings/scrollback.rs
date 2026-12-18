//! Hold a custom value until commit so a temporary prefix cannot erase history.
use crate::{controls, terminal_session::scrollback_rows};
use eframe::egui::{self, RichText};

const OPTIONS: [(Option<usize>, &str); 5] = [
    (Some(5_000), "5k"),
    (Some(10_000), "10k"),
    (Some(25_000), "25k"),
    (Some(50_000), "50k"),
    (None, "Custom"),
];

#[derive(Clone)]
struct Draft {
    saved: usize,
    custom: bool,
    value: String,
}

impl Draft {
    fn new(rows: usize) -> Self {
        Self {
            saved: rows,
            custom: !OPTIONS.iter().any(|(value, _)| *value == Some(rows)),
            value: rows.to_string(),
        }
    }

    fn commit(&mut self) {
        if let Ok(value) = self.value.trim().parse() {
            self.saved = scrollback_rows(value);
        }
        self.value = self.saved.to_string();
    }
}

pub(super) fn setting(ui: &mut egui::Ui, rows: &mut usize) {
    let id = ui.make_persistent_id("terminal-scrollback-rows");
    let rows_now = scrollback_rows(*rows);
    let mut draft = ui
        .data(|data| data.get_temp::<Draft>(id))
        .filter(|draft| draft.saved == rows_now)
        .unwrap_or_else(|| Draft::new(rows_now));
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Scrollback rows").size(14.0));
        let choice = (!draft.custom).then_some(draft.saved);
        if let Some(value) = controls::segmented(ui, choice, &OPTIONS) {
            if let Some(count) = value {
                draft = Draft::new(count);
            } else {
                draft.custom = true;
            }
        }
    });
    if draft.custom {
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut draft.value)
                    .id(id.with("value"))
                    .desired_width(92.0)
                    .char_limit(12),
            );
            let label = ui.label("rows");
            edit.clone().labelled_by(label.id);
            if edit.lost_focus() {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    draft.value = draft.saved.to_string();
                } else {
                    draft.commit();
                }
            }
        });
    }
    *rows = draft.saved;
    ui.data_mut(|data| data.insert_temp(id, draft));
    ui.label(
        RichText::new(
            "Applies to open and new terminals. Lowering the limit discards the oldest rows.",
        )
        .size(12.5)
        .weak(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_changes_commit_once_and_bad_values_leave_history_alone() {
        let mut draft = Draft::new(25_000);
        for (input, expected) in [
            ("", 25_000),
            ("bad", 25_000),
            (" 2501 ", 2501),
            ("0", 1_000),
            ("90000", 50_000),
        ] {
            draft.value = input.into();
            draft.commit();
            assert_eq!(draft.saved, expected);
            assert_eq!(draft.value, expected.to_string());
        }
    }

    #[test]
    fn switching_presets_or_committing_the_field_changes_the_setting() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(620.0, 180.0))
            .build_ui_state(setting, 5_000);
        h.get_by_label("25k").click();
        h.run_steps(3);
        assert_eq!(*h.state(), 25_000);
        h.get_by_label("Custom").click();
        h.run_steps(3);
        h.get_by_role(egui::accesskit::Role::TextInput).click();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.run_steps(2);
        h.input_mut().events.push(egui::Event::Text("2100".into()));
        h.run_steps(2);
        assert_eq!(*h.state(), 25_000);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(*h.state(), 2_100);
        h.get_by_label("5k").click();
        h.run_steps(3);
        assert_eq!(*h.state(), 5_000);
    }
}
