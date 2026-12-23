use super::*;
use egui_kittest::{Harness, kittest::Queryable};

#[test]
fn names_are_checked_added_once_and_removed() {
    let mut h = Harness::new_ui_state(settings, Vec::<String>::new());
    h.run_steps(2);
    h.get_by_label("No variables added yet.");
    let mut add = |text: &str| {
        let field = h.get_by_role(egui::accesskit::Role::TextInput);
        field.focus();
        h.run_steps(1);
        h.input_mut().events.push(egui::Event::Text(text.into()));
        h.run_steps(2);
        let notes = [
            "Ruca already passes or sets",
            "Use letters, digits and _, and no digit first.",
        ];
        let noted = notes.map(|note| h.query_by_label_contains(note).is_some());
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        // What was refused stays in the field, so it is cleared for the next name.
        h.get_by_role(egui::accesskit::Role::TextInput).focus();
        h.run_steps(1);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.key_press(egui::Key::Backspace);
        h.run_steps(2);
        (noted, h.state().clone())
    };
    let first = vec!["API_TOKEN".to_owned()];
    assert_eq!(add("API_TOKEN"), ([false, false], first.clone()));
    assert_eq!(add(" API_TOKEN "), ([false, false], first.clone()));
    assert_eq!(add("CLAUDE_CONFIG_DIR"), ([true, false], first.clone()));
    assert_eq!(add("A=secret"), ([false, true], first));
    h.get_by_label("Remove API_TOKEN").click();
    h.run_steps(2);
    assert!(h.state().is_empty());
}
