use super::*;
use crate::controls;
use crate::right_sidebar::Activity;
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
                                ui.menu_button("More", |ui| {
                                    if ui.button("Deep").clicked() {
                                        w.picked.push("Deep");
                                        ui.close();
                                    }
                                });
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
fn right_opens_a_submenu_and_left_closes_it() {
    let mut h = harness(vec!["a", "b"]);
    h.get_by_label("a").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(5);
    // A row without a submenu keeps the focus, and Left does not leave the menu.
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::ArrowLeft);
    assert_eq!(focused(&h), "Copy");
    press(&mut h, Key::ArrowDown);
    let more = focused(&h);
    assert!(more.starts_with("More"), "{more:?}");
    press(&mut h, Key::ArrowRight);
    assert_eq!(focused(&h), "Deep");
    press(&mut h, Key::ArrowLeft);
    assert!(h.query_by_label("Deep").is_none());
    assert_eq!(focused(&h), more);
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().picked, ["Deep"]);
    assert_eq!(focused(&h), "a");
}

#[test]
fn tab_passes_over_a_scroll_area_and_its_bar() {
    let rows = vec![
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
    ];
    let mut h = harness(rows);
    h.run_steps(3);
    h.get_by_label("Menu").focus();
    h.run_steps(2);
    press(&mut h, Key::Tab);
    assert_eq!(focused(&h), "a");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(5);
    assert_eq!(focused(&h), "Menu");
    h.get_by_label("p").focus();
    h.run_steps(5);
    press(&mut h, Key::Tab);
    assert_eq!(focused(&h), "Delete…");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(5);
    assert_eq!(focused(&h), "p");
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
pub(crate) fn nameless<S>(h: &Harness<'_, S>) -> Vec<String> {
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
            // What one of these holds does not tell what it is for.
            let field = matches!(
                node.role(),
                accesskit::Role::ComboBox
                    | accesskit::Role::SpinButton
                    | accesskit::Role::Slider
                    | accesskit::Role::ColorWell
            );
            (pressed
                && !bar
                && silent(node.label())
                && silent(node.data().placeholder().map(str::to_owned))
                && (silent(node.value()) || field))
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
        crate::Page::Automations,
    ] {
        h.state_mut().page = page;
        h.run_steps(3);
        crate::automations::settled(&mut h);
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

/// A window beside whose workspace a repository with a changed file in a folder is open.
fn repository(root: &std::path::Path) -> io::Result<Harness<'static, crate::Desktop>> {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("src"))?;
    std::fs::write(repo.join("src/kept"), "one\n")?;
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("src/kept"), "two\n")?;
    let store = ruca_workspace::Store::new(root.join("state"));
    store.add(&repo)?;
    let mut app = crate::Desktop::new(store)?;
    app.activity = Activity::SourceControl;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 900.0))
        .build_state(|ctx, app: &mut crate::Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    wait_for(&mut h, "src/kept");
    Ok(h)
}

#[track_caller]
fn wait_for(h: &mut Harness<'_, crate::Desktop>, label: &str) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.query_by_label(label).is_none() {
        assert!(std::time::Instant::now() < until, "missing {label:?}");
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn every_control_of_the_panels_and_dialogs_has_a_name() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    let mut silent = vec![];
    let mut look = |h: &mut Harness<'_, crate::Desktop>, place: &str| {
        h.run_steps(4);
        silent.extend(nameless(h).into_iter().map(|n| format!("{place}: {n}")));
    };
    h.get_by_label("src/kept").click();
    wait_for(&mut h, "Refresh file diff");
    look(&mut h, "Diff");
    for (activity, place) in [
        (Activity::SourceControl, "Source Control"),
        (Activity::Explorer, "Explorer"),
        (Activity::Checks, "Checks"),
        (Activity::Ports, "Ports"),
        (Activity::Agents, "Agents"),
    ] {
        h.state_mut().activity = activity;
        look(&mut h, place);
    }
    let app = h.state_mut();
    let project = app.projects[0].clone();
    let workspace = app.workspaces[0].clone();
    app.next = Some(crate::navigation::Navigation::File("src/kept".into()));
    look(&mut h, "Editor");
    h.set_size(egui::vec2(1280.0, 2000.0));
    h.state_mut().open_details(workspace);
    look(&mut h, "Workspace details");
    h.get_by_label("Add link…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    look(&mut h, "Workspace links");
    h.state_mut().prompt = None;
    let app = h.state_mut();
    app.open_worktree_form_with_shell(Some(project.clone()), false);
    if let Some(crate::Form::Worktree { more, .. }) = &mut app.form {
        more.0 = true;
    }
    look(&mut h, "New worktree");
    let app = h.state_mut();
    app.form = None;
    app.page = crate::Page::Settings;
    app.settings_project = Some(app.project_page(project));
    look(&mut h, "Project settings");
    assert!(silent.is_empty(), "{silent:#?}");
    Ok(())
}

#[test]
fn the_buttons_of_a_changed_file_and_of_its_folder_are_reached_with_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    let focused = |h: &Harness<'_, crate::Desktop>| {
        let node = h.root().children_recursive().find(|n| n.is_focused());
        node.and_then(|n| n.accesskit_node().label())
            .unwrap_or_default()
    };
    let walk = |h: &mut Harness<'_, crate::Desktop>, from: &str, keys: usize| {
        h.get_by_label(from).focus();
        h.run_steps(5);
        let mut seen = vec![];
        for _ in 0..keys {
            h.key_press(Key::Tab);
            h.run_steps(5);
            seen.push(focused(h));
        }
        seen
    };
    assert!(h.query_by_label("Stage src/kept").is_none());
    assert_eq!(
        walk(&mut h, "src/kept", 3),
        ["Open src/kept", "Stage src/kept", "Discard src/kept"]
    );
    h.get_by_label("Stage src/kept").focus();
    h.run_steps(5);
    h.key_press(Key::Enter);
    wait_for(&mut h, "Staged changes, 1 files");
    // A project's own two buttons.
    let seen = walk(&mut h, "repo", 4);
    for button in ["Project actions", "Create workspace"] {
        assert!(seen.iter().any(|s| s == button), "{seen:?}");
    }
    Ok(())
}

#[test]
fn a_dialog_keeps_its_keys_from_the_list_and_the_page_under_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let ask = |h: &mut Harness<'_, crate::Desktop>| {
        let workspace = h.state().workspace.clone().unwrap();
        let path = "notes".into();
        h.state_mut().prompt = Some(crate::sidebar::Prompt::Trash { workspace, path });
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
