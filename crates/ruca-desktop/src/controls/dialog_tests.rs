//! Dialogs in the smallest windows. 380 by 240 points are the smallest one at 200 %.
use super::{
    destructive_button, dialog_body, dialog_error, dialog_frame, dialog_width, ghost_button,
    primary_button,
};
use crate::{Desktop, navigation::FailedOpen, sidebar::Prompt, tests::window};
use eframe::egui::{Align, Event, Layout, Memory, Modal, MouseWheelUnit, Rect, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    cell::Cell,
    io,
    rc::Rc,
    time::{Duration, Instant},
};

#[test]
fn an_open_dialog_gets_lower_with_the_window() {
    let lines = Rc::new(Cell::new(3));
    let count = lines.clone();
    let build = Harness::builder().with_max_steps(20);
    let mut h = build.build(move |ctx| {
        let dialog = Modal::new("dialog".into()).frame(dialog_frame(ctx));
        dialog.show(ctx, |ui| {
            dialog_width(ui, 460.0);
            dialog_body(ui, 110.0, |ui| {
                for line in 0..count.get() {
                    ui.label(format!("Line {line}"));
                }
            });
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.button("Go"));
            });
        });
    });
    let dialog = |h: &mut Harness, size| {
        h.set_size(size);
        // It asks for the frames it needs to find its size and place.
        h.run();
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

fn front<S>(h: &Harness<'_, S>) -> Rect {
    let dialog = |m: &Memory| m.area_rect(m.top_modal_layer().unwrap().id);
    h.ctx.memory(dialog).unwrap()
}

/// The dialog in front is higher in a narrow window, and then no higher than before in the old one.
pub(crate) fn gets_low_again<S>(h: &mut Harness<'_, S>) {
    let (size, before) = (h.ctx.screen_rect().size(), front(h).height());
    // So narrow that a line wraps however wide the digits of an ID are.
    h.set_size(vec2(240.0, size.y));
    h.run_steps(4);
    assert!(front(h).height() > before);
    h.set_size(size);
    h.run_steps(4);
    assert_eq!(front(h).height(), before);
}

/// The dialog in front is whole in a small window, with `button` at its foot.
pub(crate) fn fits_small<S>(h: &mut Harness<'_, S>, button: &str) {
    let size = h.ctx.screen_rect().size();
    for small in [vec2(640.0, 400.0), vec2(380.0, 240.0)] {
        h.set_size(small);
        // An error and a new size at once take it some frames.
        h.run_steps(8);
        let (dialog, screen) = (front(h), h.ctx.screen_rect());
        assert!(screen.contains_rect(dialog), "{small:?}: {dialog:?}");
        let mut feet = h.query_all_by_label(button).map(|node| node.rect());
        assert!(
            feet.any(|foot| foot.height() > 14.0
                && dialog.contains_rect(foot)
                && dialog.bottom() - foot.bottom() < 30.0),
            "{small:?}: {dialog:?}"
        );
    }
    h.set_size(size);
    h.run_steps(4);
}

#[test]
fn a_long_question_scrolls_in_a_small_window() {
    let mut h = Harness::new(|ctx| {
        super::confirm(ctx, "long", "Go on?", &"This is lost. ".repeat(80), "Go");
    });
    h.run_steps(3);
    fits_small(&mut h, "Cancel");
}

#[test]
fn the_session_history_fits_a_small_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    // One whose worker did not start is listed too.
    assert!(app.sessions.start(&path, &[], &path).is_err());
    app.history_open = Some((path, false));
    let until = Instant::now() + Duration::from_secs(60);
    while h.query_by_label("Transcript").is_none() {
        assert!(Instant::now() < until, "the session is not listed");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(1);
    }
    h.run_steps(4);
    gets_low_again(&mut h);
    fits_small(&mut h, "Close");
    Ok(())
}

#[test]
fn a_dialog_opens_at_its_start_and_a_long_error_leaves_its_buttons() {
    let said = Rc::new(Cell::new((true, 0)));
    let shown = said.clone();
    let mut h = Harness::new(move |ctx| {
        let (open, errors) = shown.get();
        if !open {
            return;
        }
        let dialog = Modal::new("dialog".into()).frame(dialog_frame(ctx));
        dialog.show(ctx, |ui| {
            dialog_width(ui, 460.0);
            dialog_body(ui, 110.0, |ui| {
                for line in 0..60 {
                    ui.label(format!("Line {line}"));
                }
            });
            if errors > 0 {
                dialog_error(ui, &"Git said this. ".repeat(errors));
            }
            ui.horizontal(|ui| ui.button("Go"));
        });
    });
    h.set_size(vec2(640.0, 400.0));
    h.run_steps(3);
    let visible = |h: &Harness<'_>, label: &str| {
        let rect = h.query_by_label(label).map(|node| node.rect());
        rect.is_some_and(|rect| h.ctx.screen_rect().contains_rect(rect) && rect.height() > 10.0)
    };
    assert!(visible(&h, "Line 0"));
    let inside = h.ctx.screen_rect().center();
    h.input_mut().events.push(Event::PointerMoved(inside));
    h.input_mut().events.push(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        modifiers: Default::default(),
    });
    h.run_steps(30);
    assert!(!visible(&h, "Line 0"));
    for (open, errors) in [(false, 0), (true, 0), (true, 20), (true, 400)] {
        said.set((open, errors));
        h.run_steps(3);
        assert_eq!(visible(&h, "Line 0"), open);
        assert_eq!(visible(&h, "Go"), open, "{errors} errors");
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
    let dialogs: [(Open, &[&str]); 6] = [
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
                app.prompt = Some(Prompt::RemoveProject(app.projects[0].clone()));
                app.error = Some("Git could not lock its file. ".repeat(40));
            },
            &["Cancel", "Remove"],
        ),
        (
            |app| {
                app.error = None;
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
