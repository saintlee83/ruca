//! Appearance settings and their live sample, scoped to one panel.
use super::*;

fn number(
    ui: &mut Ui,
    label: &str,
    description: &str,
    value: &mut f32,
    default: f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
) {
    ui.horizontal(|ui| {
        ui.label(label).on_hover_text(description);
        let field = ui.add(
            egui::DragValue::new(value)
                .range(range)
                .speed(step)
                .max_decimals(if step < 1. { 2 } else { 0 })
                .suffix(if step < 1. { "" } else { " px" }),
        );
        ui.ctx()
            .accesskit_node_builder(field.id, |node| node.set_label(label));
        if controls::small_icon_button(
            ui,
            Icon::named("RotateCcw"),
            &format!("Reset {}", label.to_lowercase()),
        )
        .clicked()
        {
            *value = default;
        }
    });
}

fn font_family(ui: &mut Ui, prefs: &mut Preferences) {
    let id = ui.make_persistent_id("chat-font-family");
    let mut typed = ui
        .data_mut(|data| data.remove_temp::<String>(id))
        .unwrap_or_else(|| prefs.font_family.clone());
    ui.horizontal(|ui| {
        ui.label("Font family")
            .on_hover_text("Choose a preset or type an installed font family and press Enter.");
        let field = ui.add(
            egui::TextEdit::singleline(&mut typed)
                .id(id)
                .hint_text("Same as interface font")
                .char_limit(128)
                .desired_width(205.),
        );
        ui.ctx()
            .accesskit_node_builder(field.id, |node| node.set_label("Chat font family"));
        if field.lost_focus() && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            prefs.font_family = typed.trim().to_owned();
        }
        if field.has_focus() {
            ui.data_mut(|d| d.insert_temp(id, typed));
        }
        egui::ComboBox::from_id_salt("chat-font-choices")
            .selected_text("Choose")
            .show_ui(ui, |ui| {
                for name in ["", "Monospace", "Editor font", "Terminal font"] {
                    let label = if name.is_empty() {
                        "Same as interface font"
                    } else {
                        name
                    };
                    ui.selectable_value(&mut prefs.font_family, name.to_owned(), label);
                }
            });
    });
}

pub(crate) fn settings(ui: &mut Ui, prefs: &mut Preferences, width: &mut String) {
    controls::switch_row(ui, &mut prefs.match_terminal, "Match terminal interface")
        .on_hover_text("Keep chat fonts and colors in sync with your terminal.");
    if prefs.match_terminal {
        ui.label(RichText::new("Set by terminal interface.").weak());
    }
    ui.add_enabled_ui(!prefs.match_terminal, |ui| {
        ui.horizontal(|ui| {
            ui.label("Contrast")
                .on_hover_text("Adjust text brightness against the chat background.");
            ui.label(RichText::new("Softer").small().weak());
            let response = ui.add(
                egui::Slider::new(&mut prefs.contrast, 50.0..=150.0)
                    .step_by(1.)
                    .integer(),
            );
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_label("Chat contrast"));
            ui.label(RichText::new("Sharper").small().weak());
        });
        font_family(ui, prefs);
        number(
            ui,
            "Text size",
            "Used for messages, activity and input.",
            &mut prefs.text_size,
            DEFAULT_TEXT,
            12.0..=28.0,
            1.,
        );
        number(
            ui,
            "Code text size",
            "Used for code blocks, inline code, commands and tool output.",
            &mut prefs.code_size,
            DEFAULT_CODE,
            10.0..=24.0,
            1.,
        );
    });
    number(
        ui,
        "Line height",
        "Set the spacing between lines of ordinary message text.",
        &mut prefs.line_height,
        DEFAULT_LINE,
        1.2..=2.2,
        0.1,
    );
    ui.horizontal(|ui| {
        ui.label("Width")
            .on_hover_text("Limit the width of messages and the message box.");
        if let Some(value) = controls::segmented(ui, width.as_str(), &WIDTHS) {
            *width = value.to_owned();
        }
    });
    prefs.normalize();
    let (style, font_status) = prefs.compute(ui.ctx(), width);
    if matches!(font_status, font::Status::Missing) {
        ui.colored_label(
            theme::palette(ui.ctx()).status_warning,
            "Font unavailable. Using the interface font.",
        );
    }
    let phrase = "The quick brown fox jumps over the lazy dog.\nLonger replies wrap at your chosen line height.";
    let sample = egui::Frame::new()
        .fill(style.palette.background)
        .inner_margin(10)
        .corner_radius(6)
        .stroke((1., style.palette.border))
        .show(ui, |ui| {
            style.apply(ui);
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(phrase).line_height(Some(style.leading)));
            ui.label(RichText::new("let message = \"Hello\";").code());
        });
    ui.ctx().accesskit_node_builder(sample.response.id, |node| {
        node.set_label("Chat font preview")
    });
    ui.horizontal(|ui| {
        ui.label("Reset chat appearance");
        if controls::ghost_button(ui, true, "Reset").clicked() {
            *prefs = Preferences::default();
            *width = "comfortable".into();
            ui.ctx().request_repaint();
        }
    });
}
