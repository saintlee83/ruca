//! Orca's Terminal exited card.

use crate::{controls, theme};
use eframe::egui::{self, Align, Id, Layout, Rect, RichText, Ui, pos2, vec2};

/// The card over the bottom of the pane, with Close and Restart; the output above it stays. Says
/// whether the terminal is to be started again.
pub(super) fn card(ui: &mut Ui, id: Id, pane: Rect, exit: &str) -> Option<bool> {
    let detail = match exit.strip_prefix("exit ") {
        Some(code) => {
            format!("The shell process ended with exit code {code}. Its output is preserved.")
        }
        None => exit.to_owned(),
    };
    // Nested splits can leave less room than the card's margins and its text need.
    let widest = (pane.width() - 56.0).clamp(0.0, 424.0);
    let text = theme::sans(12.0);
    let text = (ui.painter()).layout(detail.clone(), text, egui::Color32::PLACEHOLDER, widest);
    let small = pane.width() < 240.0 || pane.height() < 125.0 + text.size().y;
    let (outside, inside) = if small { (4.0, 8) } else { (16.0, 12) };
    let width = (pane.width() - 2.0 * outside).clamp(24.0, 448.0);
    let room = (width - 2.0 * f32::from(inside)).max(0.0);
    // Texts and buttons wrap, so the height is known only once they were drawn.
    let tall = ui.data(|d| d.get_temp(id)).unwrap_or(88.0_f32);
    let top = (pane.bottom() - outside - tall).max(pane.top());
    let place = pos2(pane.center().x - width / 2.0, top);
    let place = Rect::from_min_size(place, vec2(width, tall));
    let p = theme::palette(ui.ctx());
    let mut again = None;
    let drawn = ui.scope_builder(egui::UiBuilder::new().max_rect(place), |ui| {
        egui::Frame::new()
            .fill(p.card)
            .stroke((1.0, p.border))
            .corner_radius(8)
            .inner_margin(inside)
            .show(ui, |ui| {
                ui.set_width(room);
                let title = ui.label(RichText::new("Terminal exited").size(13.5).strong());
                if small {
                    let all = format!("Terminal exited. {detail}");
                    ui.ctx()
                        .accesskit_node_builder(title.id, |node| node.set_value(all));
                    title.on_hover_text(detail);
                } else {
                    ui.label(RichText::new(detail).size(12.0).weak());
                }
                let layout = if small {
                    Layout::left_to_right(Align::Center).with_main_wrap(true)
                } else {
                    Layout::right_to_left(Align::Center)
                };
                let row = vec2(room, ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(row, layout, |ui| {
                    if controls::primary_button(ui, true, "Restart").clicked() {
                        again = Some(true);
                    }
                    if controls::ghost_button(ui, true, "Close").clicked() {
                        again = Some(false);
                    }
                });
            });
    });
    let now = drawn.response.rect.height();
    if (now - tall).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_discard("the height of the exited card");
    }
    again
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn both_buttons_of_the_card_are_inside_a_pane_of_any_size() {
        let long = "The program could not be started, as its folder is gone. ".repeat(4);
        for (wide, tall, exit, small) in [
            (100., 300., "exit 1", true),
            (100., 120., "exit 1", true),
            (130., 300., "exit 1", true),
            (250., 300., "exit 1", false),
            (250., 150., &long, true),
            (250., 300., &long, false),
            (700., 300., "exit 1", false),
            (400., 90., "exit 1", true),
        ] {
            let exit = exit.to_owned();
            let mut h = Harness::builder().with_size(vec2(wide, tall)).build_state(
                move |ctx, again: &mut Option<bool>| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            let pane = ui.max_rect();
                            *again = card(ui, Id::new("card"), pane, &exit).or(*again);
                        });
                },
                None,
            );
            crate::configure_style(&h.ctx);
            h.run_steps(3);
            let pane = h.ctx.screen_rect();
            let rect = |label| h.get_by_label(label).rect();
            let (restart, close) = (rect("Restart"), rect("Close"));
            for button in [restart, close] {
                assert!(pane.contains_rect(button), "{wide}x{tall}: {button}");
            }
            assert!(!restart.intersects(close), "{wide}x{tall}");
            let title = h.get_by_label_contains("Terminal exited").rect();
            assert!(pane.contains_rect(title), "{wide}x{tall}: {title}");
            // Where there is no room for the reason, a screen reader still has it.
            let whole = h.query_by_label_contains("Terminal exited. The ");
            assert_eq!(whole.is_some(), small, "{wide}x{tall}");
            h.get_by_label("Close").click();
            h.run_steps(2);
            assert_eq!(*h.state(), Some(false));
        }
    }
}
