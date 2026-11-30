//! Orca's toasts: short notices at the window's bottom right, and the error that waits there
//! until it is read.

use crate::theme::{self, STATUS_BAR_HEIGHT};
use eframe::egui::{self, Align2, Frame, Margin, RichText, vec2};

/// How long a notice stays, in seconds.
const STAYS: f64 = 4.0;

#[derive(Clone)]
struct Notice {
    text: String,
    shown_at: f64,
}

fn notices_id() -> egui::Id {
    egui::Id::new("ruca-toasts")
}

/// Shows `text` for a few seconds at the window's bottom right.
pub fn info(ctx: &egui::Context, text: impl Into<String>) {
    let notice = Notice {
        text: text.into(),
        shown_at: ctx.input(|i| i.time),
    };
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<Notice>>(notices_id())
            .push(notice)
    });
    ctx.request_repaint();
}

/// Copies `text` and says what was copied, as Orca's copy actions do.
pub fn copy(ctx: &egui::Context, text: impl Into<String>, what: &str) {
    ctx.copy_text(text.into());
    info(ctx, format!("Copied {what}"));
}

/// Draws the notices, newest last, under the error of the last action. The error waits
/// until dismissed; `quiet` holds it back while a dialog shows it in place.
pub fn show(ctx: &egui::Context, error: &mut Option<String>, quiet: bool) {
    let now = ctx.input(|i| i.time);
    let notices = ctx.data_mut(|d| {
        let list = d.get_temp_mut_or_default::<Vec<Notice>>(notices_id());
        list.retain(|n| now - n.shown_at < STAYS);
        list.clone()
    });
    let shown_error = error.clone().filter(|_| !quiet);
    if notices.is_empty() && shown_error.is_none() {
        return;
    }
    if !notices.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
    let p = theme::palette(ctx);
    let card = |stroke: egui::Color32| {
        Frame::new()
            .fill(p.popover)
            .stroke((1.0, stroke))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 10))
            .shadow(ctx.style().visuals.popup_shadow)
    };
    egui::Area::new(egui::Id::new("ruca-toast-stack"))
        .order(egui::Order::Foreground)
        .anchor(
            Align2::RIGHT_BOTTOM,
            vec2(-16.0, -(STATUS_BAR_HEIGHT + 12.0)),
        )
        .show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            if let Some(text) = &shown_error {
                card(theme::mix(p.destructive, 0.5, p.popover)).show(ui, |ui| {
                    ui.set_width(336.0);
                    ui.label(RichText::new(text).size(13.0).color(p.destructive));
                    ui.horizontal(|ui| {
                        if ui.small_button("Copy error details").clicked() {
                            ui.ctx().copy_text(text.clone());
                        }
                        if ui.small_button("Dismiss").clicked() {
                            *error = None;
                        }
                    });
                });
            }
            for notice in &notices {
                card(p.border).show(ui, |ui| {
                    ui.set_width(336.0);
                    ui.label(RichText::new(&notice.text).size(13.0).color(p.foreground));
                });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_leaves_after_a_few_seconds_and_an_error_waits_to_be_read() {
        let ctx = egui::Context::default();
        let at = |time: f64| egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let mut error = Some("It broke".to_owned());
        let count = |ctx: &egui::Context| {
            ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Notice>>(notices_id()).len())
        };
        let out = ctx.run(at(1.0), |ctx| {
            copy(ctx, "/a/b", "path");
            show(ctx, &mut error, false);
        });
        assert_eq!(count(&ctx), 1);
        let copied = out
            .platform_output
            .commands
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(text) if text == "/a/b"));
        assert!(copied);
        let _ = ctx.run(at(1.0 + STAYS + 0.5), |ctx| show(ctx, &mut error, false));
        assert_eq!(count(&ctx), 0);
        assert_eq!(error.as_deref(), Some("It broke"));
    }
}
