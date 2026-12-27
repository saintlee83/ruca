//! Pull and Sync go by Git's own settings. Where those do not say how a branch that has moved on
//! here and there is brought together, the user chooses for this once, or makes a setting.
use super::{Icon, Path, Ui, controls, egui, theme};
use ruca_workspace::index::remote::Bring;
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

/// Says why nothing was pulled, and gives back what the user chose. `rewritten` if the remote only
/// has what the user's own rewriting took off the branch, `pushes` if a push is to follow.
pub(super) fn show(ui: &mut Ui, worktree: &Path, rewritten: bool, pushes: bool) -> Option<Bring> {
    let mut chosen = None;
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
                ui.strong(if rewritten {
                    "The remote has the old commits"
                } else {
                    "Pull needs a policy"
                });
                ui.colored_label(p.destructive, "Diverged");
            });
            let why = if rewritten {
                "The remote still has the commits from before you rewrote this branch, for example by a rebase or an amend. Nothing was pulled, as that would bring them back. Force Push… puts the new ones in their place: it names what it replaces, and asks first. Merge and Rebase bring the old ones back."
            } else {
                "This branch has local and remote commits, and your Git settings do not say how to bring them together, or ask for what only a terminal can do. Choose for this once, or make a setting with one of these commands: Ruca follows it as Git does. A setting of the branch itself goes first."
            };
            ui.label(egui::RichText::new(why).size(12.0));
            ui.horizontal(|ui| {
                let then = if pushes { ", and then push" } else { "" };
                for (label, how, tip) in [
                    ("Merge now", Bring::Merge, "Make a merge commit"),
                    ("Rebase now", Bring::Rebase, "Put your commits on top of the remote ones"),
                ] {
                    let button = controls::ghost_button(ui, true, label);
                    if button.on_hover_text(format!("{tip}{then}")).clicked() {
                        chosen = Some(how);
                    }
                }
            });
            if rewritten {
                return;
            }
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
    chosen
}

#[cfg(test)]
mod tests;
