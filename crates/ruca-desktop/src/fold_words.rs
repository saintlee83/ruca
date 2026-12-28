//! Says aloud whether a fold is open. AccessKit has a property for it, which the folds set, but
//! none of its adapters passes it on (accesskit_macos 0.20, accesskit_windows 0.27 and
//! accesskit_atspi_common 0.12): a screen reader heard nothing of it. So the window adds it to
//! the names of all of them, once they are drawn.
use eframe::egui::{Context, Id, accesskit::Role, collapsing_header::CollapsingState};
use std::sync::Arc;

pub(crate) fn install(ctx: &Context) {
    ctx.on_end_pass("fold-words", Arc::new(add));
}

fn add(ctx: &Context) {
    // Not a field that offers something below it, which has the property too: its name goes with
    // what is typed there.
    let buttons: Vec<(Id, Option<bool>)> = ctx.viewport(|view| {
        let nodes = view.this_pass.accesskit_state.iter().flat_map(|s| &s.nodes);
        nodes
            .filter(|(_, node)| node.role() == Role::Button)
            .map(|(id, node)| (*id, node.is_expanded()))
            .collect()
    });
    for (id, told) in buttons {
        // egui's own folds do not set it. Their header has the id of their state.
        let kept = || CollapsingState::load(ctx, id).map(|state| state.is_open());
        let Some(open) = told.or_else(kept) else {
            continue;
        };
        ctx.accesskit_node_builder(id, |node| {
            let word = if open { "expanded" } else { "collapsed" };
            if let Some(name) = node.label().map(|name| format!("{name}, {word}")) {
                node.set_label(name);
            }
            // For Windows AccessKit takes the press away from what has it.
            node.clear_expanded();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls;
    use eframe::egui::CollapsingHeader;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    #[test]
    fn a_fold_says_whether_it_is_open_and_nothing_else_does() {
        let mut open = false;
        let mut h = Harness::new_ui(|ui| {
            let row = ui.selectable_label(false, "Work");
            controls::folds(&row, open);
            open ^= row.clicked();
            let more = CollapsingHeader::new("More");
            controls::section(ui, more, "more", |ui| ui.label("Inside"));
            ui.collapsing("Plain fold", |ui| ui.label("Below"));
            _ = ui.button("Plain");
        });
        install(&h.ctx);
        h.run_steps(2);
        for (from, to) in [("collapsed", "expanded"), ("expanded", "collapsed")] {
            h.get_by_label("Plain");
            for name in ["Work", "More", "Plain fold"] {
                let told = format!("{name}, {from}");
                let fold = h.get_by_label(&told);
                // Else no screen reader on Windows can press it.
                assert!(fold.accesskit_node().is_invocable(), "{name}");
                fold.click();
                h.run_steps(3);
                h.get_by_label(&format!("{name}, {to}"));
            }
        }
    }
}
