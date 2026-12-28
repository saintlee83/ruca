//! The cursor of a pane: the user's own, unless a program asks for another shape (DECSCUSR), as
//! vim and zsh do for their modes.
use crate::theme::TerminalPrefs;
use eframe::egui::{self, Color32, Rect, Ui};
use ruca_terminal::CursorStyle;
use std::time::Duration;

/// The shape by its name in the settings, and whether it blinks.
fn look(style: CursorStyle, prefs: &TerminalPrefs) -> (&str, bool) {
    match style {
        CursorStyle::Default => (&prefs.cursor_shape, prefs.cursor_blink),
        CursorStyle::BlinkBlock => ("block", true),
        CursorStyle::SteadyBlock => ("block", false),
        CursorStyle::BlinkUnderline => ("underline", true),
        CursorStyle::SteadyUnderline => ("underline", false),
        CursorStyle::BlinkVerticalBar => ("bar", true),
        CursorStyle::SteadyVerticalBar => ("bar", false),
    }
}

/// Draws the cursor in its cell. In a pane without the keyboard it does not blink and a block is
/// an outline, as in Orca; the other shapes are no more than a line.
pub(super) fn paint(
    ui: &Ui,
    painter: &egui::Painter,
    cell: Rect,
    style: CursorStyle,
    prefs: &TerminalPrefs,
    color: Color32,
    active: bool,
) {
    let (shape, blink) = look(style, prefs);
    if active && blink {
        // Half a second shown, half hidden.
        crate::status_bar::animate(ui.ctx(), Duration::from_millis(500));
        if !((ui.input(|i| i.time) * 2.0) as u64).is_multiple_of(2) {
            return;
        }
    }
    let color = color.gamma_multiply(prefs.feel.cursor_opacity);
    match shape {
        "block" if active => {
            // It shows the character under it through its translucence.
            painter.rect_filled(cell, 0, color.gamma_multiply(0.5));
        }
        "block" => {
            painter.rect_stroke(cell, 0, (1.0, color), egui::StrokeKind::Inside);
        }
        "underline" => {
            painter.rect_filled(cell.with_min_y(cell.bottom() - 2.0), 0, color);
        }
        _ => {
            painter.rect_filled(cell.with_max_x(cell.left() + 2.0), 0, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Shape, pos2, vec2};

    #[test]
    fn a_program_s_shape_comes_before_the_user_s_and_a_block_without_the_keyboard_is_hollow() {
        let cell = Rect::from_min_size(pos2(10.0, 20.0), vec2(8.0, 16.0));
        let bar = Rect::from_min_size(cell.min, vec2(2.0, 16.0));
        let line = Rect::from_min_size(pos2(10.0, 34.0), vec2(8.0, 2.0));
        let prefs = TerminalPrefs {
            cursor_shape: "underline".into(),
            cursor_blink: true,
            ..Default::default()
        };
        // At a time when a blinking cursor is hidden.
        let drawn = |style, active, time| {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let ctx = egui::Context::default();
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let painter = ui.painter().clone();
                        paint(ui, &painter, cell, style, &prefs, Color32::RED, active);
                    });
            });
            let shapes = output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    // The panel paints its background.
                    Shape::Rect(shape) if shape.rect.width() < 100.0 => {
                        Some((shape.rect, shape.fill != Color32::TRANSPARENT))
                    }
                    _ => None,
                });
            shapes.collect::<Vec<_>>()
        };
        for (style, rect, blinks) in [
            (CursorStyle::Default, line, true),
            (CursorStyle::BlinkBlock, cell, true),
            (CursorStyle::SteadyBlock, cell, false),
            (CursorStyle::BlinkUnderline, line, true),
            (CursorStyle::SteadyUnderline, line, false),
            (CursorStyle::BlinkVerticalBar, bar, true),
            (CursorStyle::SteadyVerticalBar, bar, false),
        ] {
            assert_eq!(drawn(style, true, 4.1), [(rect, true)], "{style:?}");
            let hidden = drawn(style, true, 4.6);
            assert_eq!(hidden.is_empty(), blinks, "{style:?}");
            // Always there without the keyboard.
            for time in [4.1, 4.6] {
                assert_eq!(
                    drawn(style, false, time),
                    [(rect, rect != cell)],
                    "{style:?}"
                );
            }
        }
    }
}
