use super::*;
use crate::controls;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::io;

/// A window with a list, a menu and a dialog, as the app draws them.
#[derive(Default)]
struct Window {
    rows: Vec<&'static str>,
    dialog: bool,
    picked: Vec<&'static str>,
}

fn harness(rows: Vec<&'static str>) -> Harness<'static, Window> {
    let window = Window {
        rows,
        ..Default::default()
    };
    Harness::builder()
        .with_size(egui::vec2(400.0, 300.0))
        .build_state(
            |ctx, w: &mut Window| {
                begin(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    if ui.button("Delete…").clicked() {
                        w.dialog = true;
                    }
                    let menu = ui.button("Menu");
                    egui::Popup::menu(&menu).show(|ui| {
                        for item in ["One", "Two", "Three"] {
                            if ui.button(item).clicked() {
                                w.picked.push(item);
                                ui.close();
                            }
                        }
                    });
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for row in w.rows.clone() {
                            let hit = ui.push_id(row, |ui| ui.button(row)).inner;
                            if hit.clicked() {
                                w.rows.retain(|r| *r != row);
                            }
                            hit.context_menu(|ui| {
                                if ui.button("Copy").clicked() {
                                    w.picked.push("Copy");
                                    ui.close();
                                }
                            });
                        }
                    });
                });
                if w.dialog {
                    let dialog = egui::Modal::new("dialog".into()).show(ctx, |ui| {
                        ui.heading("Delete the file?");
                        if ui.button("Delete").clicked() {
                            w.picked.push("Delete");
                            ui.close();
                        }
                    });
                    w.dialog = !dialog.should_close();
                }
                finish(ctx, false);
            },
            window,
        )
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    h.run_steps(5);
}

fn focused(h: &Harness<'_, Window>) -> String {
    let node = h.root().children_recursive().find(|n| n.is_focused());
    node.and_then(|n| n.accesskit_node().label())
        .unwrap_or_default()
}

#[test]
fn a_dialog_takes_the_keys_says_its_title_and_gives_them_back() {
    let mut h = harness(vec![]);
    h.get_by_label("Delete…").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    let dialog = h.get_by_role_and_label(accesskit::Role::Dialog, "Delete the file?");
    assert!(dialog.is_focused());
    // A key meant for the window presses nothing.
    press(&mut h, Key::Enter);
    press(&mut h, Key::Space);
    assert!(h.state().dialog && h.state().picked.is_empty());
    press(&mut h, Key::Tab);
    assert_eq!(focused(&h), "Delete");
    press(&mut h, Key::Escape);
    assert!(!h.state().dialog);
    assert_eq!(focused(&h), "Delete…");
    press(&mut h, Key::Enter);
    press(&mut h, Key::Tab);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().picked, ["Delete"]);
    assert_eq!(focused(&h), "Delete…");
}

#[test]
fn a_menu_is_walked_with_the_arrows_and_gives_the_keys_back() {
    // Rows lie under the menu, where egui's own arrows would go.
    let mut h = harness(vec!["a", "b", "c", "d"]);
    h.get_by_label("Menu").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    let mut seen = vec![focused(&h)];
    for key in [Key::ArrowDown, Key::ArrowDown, Key::ArrowDown, Key::End] {
        press(&mut h, key);
        seen.push(focused(&h));
    }
    assert_eq!(seen, ["One", "Two", "Three", "One", "Three"]);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().picked, ["Three"]);
    assert_eq!(focused(&h), "Menu");
    press(&mut h, Key::Enter);
    press(&mut h, Key::Escape);
    assert!(h.query_by_label("One").is_none());
    assert_eq!(focused(&h), "Menu");
}

#[test]
fn shift_f10_opens_the_menu_of_the_widget_with_the_focus() {
    let mut h = harness(vec!["a", "b"]);
    h.get_by_label("b").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(5);
    assert_eq!(focused(&h), "Copy");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().picked, ["Copy"]);
    assert_eq!(focused(&h), "b");
}

#[test]
fn shift_f10_on_a_widget_without_a_menu_leaves_nothing_open() {
    let mut h = harness(vec!["a"]);
    h.get_by_label("Delete…").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(focused(&h), "Delete…");
}

#[test]
fn the_row_after_a_deleted_one_has_the_focus_and_the_pointer_moves_none() {
    let mut h = harness(vec!["a", "b", "c"]);
    h.get_by_label("b").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().rows, ["a", "c"]);
    assert_eq!(focused(&h), "c");
    h.get_by_label("a").click();
    h.run_steps(5);
    assert_eq!(h.state().rows, ["c"]);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    h.get_by_label("Delete…").click();
    h.run_steps(5);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
}

#[test]
fn a_focused_widget_is_ringed_and_scrolled_to() {
    let rows = vec![
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
    ];
    let mut h = harness(rows);
    let last = h.get_by_label("p").rect();
    assert!(last.top() > 300.0);
    h.get_by_label("p").focus();
    h.run_steps(8);
    let shown = h.get_by_label("p").rect();
    assert!(shown.bottom() <= 300.0, "{shown:?}");
    let ink = theme::palette(&h.ctx).muted_foreground;
    let ringed = |h: &Harness<'_, Window>| {
        h.output().shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Rect(r)
                if r.stroke.color == ink && r.rect.center().distance(shown.center()) < 1.0)
        })
    };
    assert!(ringed(&h));
    h.get_by_label("Menu").click();
    h.run_steps(2);
    assert!(!ringed(&h));
}

#[test]
fn a_confirmation_starts_on_cancel() {
    let mut h = Harness::builder().build_state(
        |ctx, answers: &mut Vec<controls::Answer>| {
            begin(ctx);
            if answers.is_empty() {
                answers.extend(controls::confirm(
                    ctx,
                    "t",
                    "Delete?",
                    "Gone for good.",
                    "Delete",
                ));
            }
            finish(ctx, false);
        },
        vec![],
    );
    h.run_steps(3);
    assert!(h.get_by_label("Cancel").is_focused());
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state()[..], [controls::Answer::Cancel]);
}

/// The kinds and places of the controls a screen reader could say nothing about.
fn nameless(h: &Harness<'_, crate::Desktop>) -> Vec<String> {
    h.root()
        .children_recursive()
        .filter_map(|n| {
            let node = n.accesskit_node();
            let silent = |text: Option<String>| text.is_none_or(|t| t.trim().is_empty());
            let pressed = node.data().supports_action(accesskit::Action::Click);
            // egui's scroll bars.
            let bar = n
                .accesskit_node()
                .bounding_box()
                .is_none_or(|b| b.width() <= 2.0 || b.height() <= 2.0);
            (pressed
                && !bar
                && node.labelled_by().next().is_none()
                && silent(node.label())
                && silent(node.data().placeholder().map(str::to_owned))
                && (silent(node.value()) || node.role() == accesskit::Role::ComboBox))
                .then(|| format!("{:?} {:?}", node.role(), node.bounding_box()))
        })
        .collect()
}

#[test]
fn every_control_of_a_page_and_of_the_settings_has_a_name() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let mut silent = nameless(&h);
    for page in [
        crate::Page::Tasks,
        crate::Page::Skills,
        crate::Page::Artifacts,
    ] {
        h.state_mut().page = page;
        h.run_steps(3);
        silent.extend(nameless(&h).into_iter().map(|n| format!("{page:?}: {n}")));
    }
    h.set_size(egui::vec2(1280.0, 4000.0));
    h.state_mut().page = crate::Page::Settings;
    for pane in crate::settings::Pane::all() {
        h.state_mut().settings_pane = pane;
        h.run_steps(3);
        silent.extend(
            nameless(&h)
                .into_iter()
                .map(|n| format!("{}: {n}", pane.title())),
        );
    }
    assert!(silent.is_empty(), "{silent:#?}");
    Ok(())
}

#[test]
fn a_dialog_keeps_its_keys_from_the_list_and_the_page_under_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let ask = |h: &mut Harness<'_, crate::Desktop>| {
        let path = root.path().join("project/notes");
        h.state_mut().prompt = Some(crate::sidebar::Prompt::Trash(path));
        h.run_steps(5);
    };
    let card = h.state().card_order[0].clone();
    h.state_mut().list_cursor = Some(card.clone());
    ask(&mut h);
    h.key_press(Key::Escape);
    h.run_steps(5);
    assert!(h.state().prompt.is_none());
    assert!(h.state().list_cursor == Some(card));
    h.state_mut().list_cursor = None;
    h.state_mut().page = crate::Page::Skills;
    ask(&mut h);
    h.key_press(Key::Escape);
    h.run_steps(5);
    assert!(h.state().prompt.is_none());
    assert!(h.state().page == crate::Page::Skills);
    Ok(())
}
