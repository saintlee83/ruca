//! What a bar does when its pane is too narrow for all it holds: it folds the least needed
//! buttons into its menu, shows a switch as a menu, or goes on in another row.

use super::{hairline_below, name, truncated};
use crate::theme;
use eframe::egui::{self, Color32, Frame, Ui, vec2};

/// Which parts of a bar stay in it when there is `room` for them, the most needed first. The
/// others are entries of the bar's menu, as in Orca's app rail. A part is `None` while it is
/// not offered at all.
pub fn staying<const N: usize>(room: f32, parts: [Option<f32>; N]) -> [bool; N] {
    let mut used = 0.0;
    parts.map(|wide| {
        used += wide.unwrap_or_default();
        wide.is_some() && used <= room
    })
}

/// Draws a part of a bar if it stays. Folded it takes its ID all the same: what comes after it
/// would get another one, and lose the keyboard or its open menu.
pub fn part(ui: &mut Ui, stays: bool, draw: impl FnOnce(&mut Ui)) {
    if stays {
        ui.scope(draw);
    } else {
        ui.skip_ahead_auto_ids(1);
    }
}

/// The entries of a menu. They scroll in a window too low for them and for `rest`, which is what
/// else the menu has, and start at the first one each time it opens.
pub fn menu_entries<R>(ui: &mut Ui, rest: f32, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let tall = (ui.ctx().screen_rect().height() - rest).max(60.0);
    let mut area = egui::ScrollArea::vertical()
        .max_height(tall)
        // Else it keeps to the height of the frame before, when it had fewer.
        .min_scrolled_height(tall);
    let (id, pass) = (ui.id().with("entries"), ui.ctx().cumulative_pass_nr());
    let last = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default(id), pass));
    if last + 1 < pass {
        area = area.vertical_scroll_offset(0.0);
    }
    area.show(ui, draw).inner
}

/// How wide a button with this label is.
pub fn button_width(ui: &Ui, label: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = truncated(ui, label, font, Color32::PLACEHOLDER, f32::INFINITY);
    text.size().x + 2.0 * ui.spacing().button_padding.x
}

/// How wide a chooser is that shows this, where its row leaves it that much.
pub fn chooser_width(ui: &Ui, shown: &str) -> f32 {
    // Rounded down by a hair, the room would cut the last letter.
    button_width(ui, shown) + ui.spacing().icon_spacing + ui.spacing().icon_width + 1.0
}

/// Goes on in the next row of a layout that wraps when `wide` does not fit in this one. A frame
/// or a scope has only the rest of the row: it does not go there by itself.
pub fn row_for(ui: &mut Ui, wide: f32) {
    let layout = ui.layout();
    if layout.is_horizontal()
        && layout.main_wrap()
        && wide > ui.available_size_before_wrap().x
        && ui.cursor().left() > ui.max_rect().left()
    {
        ui.end_row();
    }
}

/// Lets the rest of this scope be `wide` at most: a chooser or a label cuts its text there.
pub fn limit(ui: &mut Ui, wide: f32) {
    let wide = wide.min(ui.available_width()).max(0.0);
    ui.set_max_width(wide);
    ui.spacing_mut().combo_width = ui.spacing().combo_width.min(wide);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
}

/// [`limit`] in a scope of its own.
pub fn within<R>(ui: &mut Ui, wide: f32, draw: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        limit(ui, wide);
        draw(ui)
    })
    .inner
}

/// A [`toolbar`](super::toolbar) that goes on in another row where one is too narrow for it.
/// What wraps as a whole in it asks for its room with [`row_for`].
pub fn toolbar_rows<R>(ui: &mut Ui, fill: Color32, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let bar = Frame::new()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(12, 0))
        .show(ui, |ui| {
            let row = vec2(ui.available_width(), theme::TOOLBAR_HEIGHT);
            ui.set_min_size(row);
            let layout = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true);
            let rows = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                // Without room below the first row, a scope in the next ones has no height to
                // center its content in.
                ui.set_max_height(10.0 * row.y);
                ui.set_row_height(row.y);
                draw(ui)
            };
            ui.allocate_ui_with_layout(row, layout, rows).inner
        });
    hairline_below(ui, bar.response.rect);
    bar.inner
}

/// The ways of [`segmented`](super::segmented) as a menu, where they do not fit side by side.
pub(super) fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    room: f32,
    current: T,
    options: &[(T, &str)],
) -> Option<T> {
    let shown = options.iter().find(|(value, _)| *value == current);
    let shown = shown.map_or("", |(_, label)| *label);
    let mut picked = current;
    row_for(ui, room.min(ui.spacing().combo_width));
    // The frame of the switch takes two.
    ui.skip_ahead_auto_ids(1);
    within(ui, room, |ui| {
        let menu = egui::ComboBox::from_id_salt(("choice", options.first().map(|o| o.1)))
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for &(value, label) in options {
                    ui.selectable_value(&mut picked, value, label);
                }
            });
        name(&menu.response, "View");
        menu.response
            .ctx
            .accesskit_node_builder(menu.response.id, |node| {
                node.set_value(shown);
            });
    });
    (picked != current).then_some(picked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{PaletteRow, palette, segmented};
    use egui::accesskit::Role;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    #[test]
    fn the_least_needed_parts_of_a_bar_go_first() {
        let parts = [Some(50.0), None, Some(20.0), Some(60.0), Some(10.0)];
        assert_eq!(staying(140.0, parts), [true, false, true, true, true]);
        // The last one would fit, but it is needed less than the one before it.
        assert_eq!(staying(80.0, parts), [true, false, true, false, false]);
        assert_eq!(staying(-5.0, parts), [false; 5]);
    }

    #[test]
    fn a_bar_is_as_high_as_its_rows_and_each_is_centered() {
        let mut h = Harness::new_ui(|ui| {
            ui.set_width(200.0);
            toolbar_rows(ui, Color32::WHITE, |ui| {
                for name in ["One", "Two"] {
                    row_for(ui, 120.0);
                    let button = egui::Button::new(name).min_size(vec2(120.0, 22.0));
                    ui.scope(|ui| ui.add(button));
                }
            });
            ui.add(egui::Button::new("Under"));
        });
        crate::configure_style(&h.ctx);
        h.run_steps(3);
        let [one, two, under] = ["One", "Two", "Under"].map(|name| h.get_by_label(name).rect());
        assert_eq!(two.center().y - one.center().y, theme::TOOLBAR_HEIGHT);
        assert_eq!(two.left(), one.left());
        let gap = under.top() - two.center().y - theme::TOOLBAR_HEIGHT / 2.0;
        assert!((0.0..10.0).contains(&gap), "{gap}");
    }

    #[test]
    fn a_switch_too_wide_for_its_row_is_a_menu_with_the_same_ways() {
        let ways = [(1, "First way"), (2, "Second way"), (3, "Third way")];
        let mut h = Harness::new_ui_state(
            |ui, way: &mut i32| {
                ui.set_width(150.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(chosen) = segmented(ui, *way, &ways) {
                        *way = chosen;
                    }
                });
            },
            1,
        );
        crate::configure_style(&h.ctx);
        h.run_steps(3);
        let menu = h.get_by_role_and_label(Role::ComboBox, "View");
        assert_eq!(menu.accesskit_node().value().as_deref(), Some("First way"));
        assert!(menu.rect().width() <= 150.0);
        menu.click();
        h.run_steps(3);
        h.get_by_label("Second way").click();
        h.run_steps(3);
        assert_eq!(*h.state(), 2);
    }

    #[test]
    fn the_row_the_keys_are_on_has_an_edge() {
        let mut h = Harness::new(|ctx| {
            let rows = |_: &str| vec![PaletteRow::new("One", ""), PaletteRow::new("Two", "")];
            let field = |ui: &mut Ui, edit: egui::TextEdit<'_>| ui.add(edit);
            let mut query = String::new();
            palette(ctx, "p", "Search", "Nothing", None, &mut query, field, rows);
        });
        crate::configure_style(&h.ctx);
        h.run_steps(3);
        let ring = theme::palette(&h.ctx).ring;
        let row = h.get_by_label("One").rect();
        let edges = |shape: &egui::Shape| match shape {
            egui::Shape::Rect(rect) => rect.stroke.color == ring && rect.rect == row,
            _ => false,
        };
        let shapes = &h.output().shapes;
        assert_eq!(shapes.iter().filter(|s| edges(&s.shape)).count(), 1);
    }
}
