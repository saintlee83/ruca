//! Dialogs in the smallest windows. 380 by 240 points are the smallest one at 200 %.
use super::{
    destructive_button, dialog_body, dialog_frame, dialog_width, ghost_button, primary_button,
};
use crate::{Desktop, navigation::FailedOpen, sidebar::Prompt, tests::window};
use eframe::egui::{Align, Layout, Memory, Modal, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{cell::Cell, io, rc::Rc};

#[test]
fn an_open_dialog_gets_lower_with_the_window() {
    let lines = Rc::new(Cell::new(3));
    let count = lines.clone();
    let mut h = Harness::new(move |ctx| {
        let dialog = Modal::new("dialog".into()).frame(dialog_frame(ctx));
        dialog.show(ctx, |ui| {
            dialog_width(ui, 460.0);
            dialog_body(ui, 110.0, |ui| {
                for line in 0..count.get() {
                    ui.label(format!("Line {line}"));
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.button("Go"));
        });
    });
    let dialog = |h: &mut Harness, size| {
        h.set_size(size);
        h.run_steps(4);
        let layer = |m: &Memory| m.area_rect(m.top_modal_layer().unwrap().id);
        h.ctx.memory(layer).unwrap()
    };
    // One that says little takes no more than it needs.
    assert!(dialog(&mut h, vec2(1280.0, 800.0)).height() < 180.0);
    lines.set(60);
    for size in [vec2(1280.0, 800.0), vec2(640.0, 400.0), vec2(380.0, 240.0)] {
        let dialog = dialog(&mut h, size);
        let screen = h.ctx.screen_rect();
        assert!(screen.contains_rect(dialog), "{size:?}: {dialog:?}");
        assert!(dialog.contains_rect(h.get_by_label("Go").rect()));
    }
}

#[test]
fn a_coloured_button_goes_to_the_next_line_whole() {
    let mut h = Harness::new_ui(|ui| {
        ui.set_width(200.0);
        ui.horizontal_wrapped(|ui| {
            ghost_button(ui, true, "Cancel");
            primary_button(ui, true, "Keep this version");
            destructive_button(ui, true, "Quit without saving");
        });
    });
    h.run_steps(2);
    let [cancel, keep, quit] = ["Cancel", "Keep this version", "Quit without saving"]
        .map(|name| h.get_by_label(name).rect());
    assert_eq!(keep.top(), cancel.top());
    assert!(quit.top() >= keep.bottom() && quit.left() == cancel.left());
    assert_eq!(quit.height(), cancel.height());
}

#[test]
fn dialogs_keep_their_buttons_in_a_small_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    type Open = fn(&mut Desktop);
    let dialogs: [(Open, &[&str]); 5] = [
        (
            |app| app.quick_edit = Some((None, Default::default())),
            &["Add Quick Command", "Cancel", "Save"],
        ),
        (
            |app| app.prompt = Some(Prompt::RemoveProject(app.projects[0].clone())),
            &["Cancel", "Remove"],
        ),
        (
            |app| {
                let paths = (0..40)
                    .map(|n| format!("folder/entry {n}").into())
                    .collect();
                let workspace = app.workspace.clone().unwrap();
                app.prompt = Some(Prompt::TrashMany { workspace, paths });
            },
            &["Cancel", "Move to trash"],
        ),
        (
            |app| {
                app.open_failed = Some(FailedOpen {
                    workspace: app.workspace.clone().unwrap(),
                    path: "notes".into(),
                    second: false,
                    previews: false,
                    why: "This file is not text.".into(),
                });
            },
            &["Open anyway", "Open with default app", "Retry", "Cancel"],
        ),
        (|app| app.palette = Some(String::new()), &[]),
    ];
    for size in [vec2(640.0, 400.0), vec2(380.0, 240.0)] {
        for (open, labels) in &dialogs {
            open(h.state_mut());
            h.set_size(size);
            h.run_steps(6);
            let screen = h.ctx.screen_rect();
            let dialog = h
                .ctx
                .memory(|m| m.area_rect(m.top_modal_layer().unwrap().id));
            let dialog = dialog.unwrap();
            assert!(screen.contains_rect(dialog), "{labels:?} at {dialog:?}");
            for label in *labels {
                // What is out of the window is cut off its rectangle.
                let rect = h.get_by_label(label).rect();
                assert!(
                    screen.contains_rect(rect) && rect.height() >= 14.0,
                    "{label} in {size:?} at {rect:?}"
                );
            }
            let app = h.state_mut();
            (app.quick_edit, app.prompt) = (None, None);
            (app.open_failed, app.palette) = (None, None);
            h.run_steps(2);
        }
    }
    Ok(())
}
