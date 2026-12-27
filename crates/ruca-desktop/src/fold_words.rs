//! Says aloud whether a fold is open. AccessKit has a property for it, which the folds set, but
//! none of its adapters passes it on (accesskit_macos 0.20, accesskit_windows 0.27 and
//! accesskit_atspi_common 0.12): a screen reader heard nothing of it. So the window adds it to
//! the names of all of them, once they are drawn.
use eframe::egui::{Context, Id, accesskit::Role};
use std::sync::Arc;

pub(crate) fn install(ctx: &Context) {
    ctx.on_end_pass("fold-words", Arc::new(add));
}

fn add(ctx: &Context) {
    let folds: Vec<(Id, bool)> = ctx.viewport(|view| {
        let nodes = view.this_pass.accesskit_state.iter().flat_map(|s| &s.nodes);
        // A field that offers something below it is named for what is typed there.
        nodes
            .filter(|(_, node)| node.role() != Role::TextInput)
            .filter_map(|(id, node)| Some((*id, node.is_expanded()?)))
            .collect()
    });
    for (id, open) in folds {
        ctx.accesskit_node_builder(id, |node| {
            let word = if open { "expanded" } else { "collapsed" };
            if let Some(name) = node.label().map(|name| format!("{name}, {word}")) {
                node.set_label(name);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn a_fold_says_whether_it_is_open_and_nothing_else_does() {
        let mut open = false;
        let mut h = Harness::new_ui(|ui| {
            let row = ui.button("Work");
            controls::folds(&row, open);
            open ^= row.clicked();
            let more = eframe::egui::CollapsingHeader::new("More");
            controls::section(ui, more, "more", |ui| ui.label("Inside"));
            _ = ui.button("Plain");
        });
        install(&h.ctx);
        h.run_steps(2);
        h.get_by_label("Plain");
        h.get_by_label("Work, collapsed").click();
        h.get_by_label("More, collapsed").click();
        h.run_steps(3);
        h.get_by_label("Work, expanded");
        h.get_by_label("More, expanded");
    }
}
