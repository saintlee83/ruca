//! Orca's quiet mark on a workspace that no agent could name: why, with Try again and Dismiss.
use super::*;

/// Whether to try again, or else to leave it be, if either was asked for.
pub(super) fn show(
    ui: &Ui,
    p: &Palette,
    (at, id): (Rect, egui::Id),
    (why, busy): (&str, bool),
) -> Option<bool> {
    let sense = if busy { Sense::hover() } else { Sense::click() };
    let hit = ui.interact(at, id, sense);
    let label = if busy {
        "Naming this workspace…"
    } else {
        "Couldn’t name this workspace"
    };
    hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, !busy, label));
    if !busy {
        let ctx = ui.ctx();
        ctx.accesskit_node_builder(id, |node| node.set_description(why));
    }
    let (icon, ink) = match (busy, hit.hovered() || hit.has_focus()) {
        (true, _) => (Icon::Refresh, p.muted_foreground),
        (false, true) => (Icon::CircleAlert, p.foreground),
        (false, false) => (Icon::CircleAlert, p.muted_foreground),
    };
    icons::paint(ui.painter(), at.shrink(2.0), icon, ink);
    let asked = egui::Popup::menu(&hit).show(|ui| {
        ui.set_max_width(260.0);
        ui.strong(label);
        ui.add(Label::new(RichText::new(why).size(12.0)).wrap());
        ui.separator();
        let again = controls::menu_item(ui, Icon::Refresh, "Try again").clicked();
        let dismiss = controls::menu_item(ui, Icon::Close, "Dismiss").clicked();
        if again || dismiss {
            ui.close();
        }
        (again || dismiss).then_some(again)
    });
    hit.on_hover_text(if busy {
        label.to_owned()
    } else {
        format!("{label}\n{why}")
    });
    asked?.inner
}
