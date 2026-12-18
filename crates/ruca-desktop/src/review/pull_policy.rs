//! Git's repository settings affect pulls in a terminal. Ruca's own Pull
//! and Sync stay fast-forward-only, regardless of which command is copied.
use super::{Icon, Path, Ui, controls, egui, theme};
use std::time::Duration;

const OPTIONS: [(&str, &str, &str); 3] = [
    (
        "Merge",
        "Create a merge commit when local and remote both changed.",
        "git config pull.ff true && git config pull.rebase false",
    ),
    (
        "Rebase",
        "Replay local commits on top of the remote branch.",
        "git config pull.ff true && git config pull.rebase true",
    ),
    (
        "Fast-forward only",
        "Stop when a merge or rebase would be needed. The branches stay diverged.",
        "git config pull.ff only",
    ),
];

pub(super) fn show(ui: &mut Ui, worktree: &Path) {
    let p = theme::palette(ui.ctx());
    let id = ui.id().with(("pull-policy", worktree));
    let now = ui.input(|i| i.time);
    let copied = ui.data(|data| data.get_temp::<(usize, f64)>(id));
    egui::Frame::new()
        .fill(p.card)
        .corner_radius(6)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal_wrapped(|ui| {
                ui.strong("Pull needs a policy");
                ui.colored_label(p.destructive, "Diverged");
            });
            ui.label(egui::RichText::new(
                "This branch has local and remote commits. Ruca only fast-forwards. These commands set the repository default for terminal pulls. A branch-specific rebase setting takes priority. Reconcile the branches before retrying Pull or Sync."
            ).size(12.0));
            egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height((ui.ctx().screen_rect().height() * 0.38).clamp(110.0, 325.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for (index, (label, reason, command)) in OPTIONS.iter().copied().enumerate() {
                        let checked = copied.is_some_and(|(at, until)| at == index && now < until);
                        let (icon, tip) = if checked {
                            (Icon::Check, "Copied")
                        } else {
                            (Icon::Copy, "Copy command")
                        };
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.strong(label);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                // Keep the button out of the floating scrollbar hit area.
                                ui.add_space(10.0);
                                let name = format!("Copy {} pull policy command", label.to_lowercase());
                                if controls::small_icon_button_tip(ui, icon, &name, tip).clicked() {
                                    ui.ctx().copy_text(command.to_owned());
                                    ui.data_mut(|data| data.insert_temp(id, (index, now + 1.4)));
                                    ui.ctx().request_repaint_after(Duration::from_millis(1400));
                                }
                            });
                        });
                        ui.label(egui::RichText::new(reason).size(11.5).weak());
                        ui.add(egui::Label::new(egui::RichText::new(command).monospace().size(11.5)).wrap());
                    }
                });
        });
}

#[cfg(test)]
mod tests;
