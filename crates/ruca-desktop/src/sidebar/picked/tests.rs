//! Clicks on the cards of real temporary repositories. Nothing is started.
use super::super::force_delete::tests::{Window, git, press, press_at, says, until, window};
use super::*;
use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton};
use egui_kittest::kittest::{NodeT, Queryable};
use std::fs;

/// The linked worktrees a, b, c, d and `topic`, in this order after `main`, which is open.
fn list(root: &Path) -> io::Result<Window> {
    let (mut h, _) = window(root)?;
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    for name in ["a", "b", "c", "d"] {
        app.store
            .create_worktree(&project, name, Some(&root.join(name)))?;
    }
    app.settings.view.sort = Sort::Name;
    app.next = Some(Navigation::Refresh);
    until(&mut h, |h| !h.state().busy());
    Ok(h)
}

/// In its own lane if it is pinned too.
fn button(h: &mut Window, title: &str, button: PointerButton, modifiers: Modifiers) {
    let cards = h.query_all_by_role_and_label(Role::Button, title);
    let card = cards.map(|card| card.rect());
    let card = card.max_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    let pos = card.left_center() + vec2(60., -4.);
    h.input_mut().modifiers = modifiers;
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        });
        h.step();
    }
    h.input_mut().modifiers = Modifiers::NONE;
    h.step();
}

fn click(h: &mut Window, title: &str, modifiers: Modifiers) {
    button(h, title, PointerButton::Primary, modifiers);
}

fn menu(h: &mut Window, title: &str) {
    button(h, title, PointerButton::Secondary, Modifiers::NONE);
    h.run_steps(2);
}

fn picked(h: &Window) -> Vec<String> {
    let name = |path: PathBuf| path.file_name().unwrap().to_string_lossy().into_owned();
    h.state().picked.chosen().into_keys().map(name).collect()
}

/// The ticked rows of the review once everything was read, of all its rows.
fn reviewed(h: &mut Window) -> (Vec<String>, usize) {
    until(h, |h| h.state().cleanup.reviewed().is_some());
    h.state().cleanup.reviewed().unwrap()
}

#[test]
fn modifier_clicks_select_cards_and_only_a_plain_click_opens_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let open = h.state().workspace.clone();
    click(&mut h, "b", Modifiers::COMMAND);
    click(&mut h, "d", Modifiers::COMMAND);
    assert_eq!(picked(&h), ["b", "d"]);
    let said = |h: &Window, title: &str| {
        let card = h.get_by_role_and_label(Role::Button, title);
        card.accesskit_node().description()
    };
    assert_eq!(said(&h, "b").as_deref(), Some("Selected"));
    assert_eq!(said(&h, "c"), None);
    click(&mut h, "b", Modifiers::COMMAND);
    assert_eq!(picked(&h), ["d"]);
    // From the card clicked last, both ways.
    click(&mut h, "d", Modifiers::SHIFT);
    assert_eq!(picked(&h), ["b", "c", "d"]);
    click(&mut h, "a", Modifiers::SHIFT);
    assert_eq!(picked(&h), ["a", "b"]);
    // The main checkout cannot be deleted, so it is never among them.
    click(&mut h, "main", Modifiers::COMMAND);
    assert_eq!(picked(&h), ["a", "b"]);
    assert_eq!(h.state().workspace, open);

    click(&mut h, "c", Modifiers::NONE);
    h.run_steps(2);
    assert!(picked(&h).is_empty());
    assert_eq!(h.state().workspace, Some(open.unwrap().with_file_name("c")));
    // A double-click renames, but not with a modifier.
    let card = h.get_by_role_and_label(Role::Button, "c").rect();
    let pos = card.left_center() + vec2(60., -4.);
    let modifiers = Modifiers::COMMAND;
    h.input_mut().modifiers = modifiers;
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false, true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        });
    }
    h.step();
    h.input_mut().modifiers = Modifiers::NONE;
    assert!(h.state().renaming.is_none());
    // The plain click is where a range starts.
    click(&mut h, "a", Modifiers::SHIFT);
    assert_eq!(picked(&h), ["a", "b", "c"]);
    // A click beside the list ends it.
    press_at(&mut h, pos2(700., 400.));
    h.run_steps(1);
    assert!(picked(&h).is_empty());
    Ok(())
}

#[test]
fn a_list_that_moves_as_a_card_is_pressed_keeps_what_is_selected() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    click(&mut h, "b", Modifiers::COMMAND);
    let pressed = h.get_by_role_and_label(Role::Button, "a").rect();
    // A note above the list comes with the very frame of the press.
    h.state_mut().cards_intro = true;
    click(&mut h, "a", Modifiers::COMMAND);
    let first = h.get_by_role_and_label(Role::Button, "repo").rect();
    assert!(first.top() > pressed.bottom());
    assert_eq!(picked(&h), ["a", "b"]);
    Ok(())
}

#[test]
fn a_range_starts_and_ends_at_the_card_that_was_clicked_not_at_its_pinned_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let b = app.workspaces.iter().find(|w| w.path.ends_with("b"));
    let pin = Patch {
        pinned: Some(true),
        ..Default::default()
    };
    app.store.workspace_metadata(&project, b.unwrap(), pin)?;
    app.settings.cards.repeat_pinned = true;
    app.settings.view.group = Group::Project;
    app.next = Some(Navigation::Refresh);
    until(&mut h, |h| !h.state().busy());
    let copies = h.query_all_by_role_and_label(Role::Button, "b").count();
    assert_eq!(copies, 2);
    click(&mut h, "b", Modifiers::COMMAND);
    click(&mut h, "c", Modifiers::SHIFT);
    assert_eq!(picked(&h), ["b", "c"]);
    click(&mut h, "d", Modifiers::COMMAND);
    click(&mut h, "b", Modifiers::SHIFT);
    assert_eq!(picked(&h), ["b", "c", "d"]);
    Ok(())
}

#[test]
fn what_is_selected_goes_with_the_card_it_was_selected_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let all = |h: &mut Window| {
        click(h, "a", Modifiers::COMMAND);
        click(h, "topic", Modifiers::SHIFT);
        assert_eq!(picked(h), ["a", "b", "c", "d", "topic"]);
    };
    all(&mut h);
    // Filtered out of view, and back in view it is not selected again.
    h.state_mut().filter = "topic".into();
    h.run_steps(2);
    assert_eq!(picked(&h), ["topic"]);
    h.state_mut().filter.clear();
    h.run_steps(2);
    assert_eq!(picked(&h), ["topic"]);
    h.state_mut().picked.clear();
    all(&mut h);
    let app = h.state_mut();
    app.workspaces.retain(|w| !w.path.ends_with("b"));
    let other = app.workspaces.iter_mut().find(|w| w.path.ends_with("c"));
    other.unwrap().branch = Some("elsewhere".into());
    h.run_steps(2);
    assert_eq!(picked(&h), ["a", "d", "topic"]);
    // Folded away with its project.
    let project = h.state().project.clone().unwrap();
    h.state_mut().collapsed.insert(project.path);
    h.run_steps(2);
    assert!(picked(&h).is_empty());
    Ok(())
}

#[test]
fn the_menu_of_several_leads_to_the_review_of_just_these() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    fs::write(root.path().join("b/notes"), "x")?;
    for title in ["a", "b", "c"] {
        click(&mut h, title, Modifiers::COMMAND);
    }
    // A card that is not among them has its own menu, and ends the selection.
    menu(&mut h, "d");
    assert!(says(&h, "Edit Details…") && !says(&h, "Delete 3 Workspaces"));
    assert!(picked(&h).is_empty());
    h.key_press(Key::Escape);
    h.run_steps(2);
    for title in ["a", "b", "c"] {
        click(&mut h, title, Modifiers::COMMAND);
    }
    menu(&mut h, "b");
    assert!(!says(&h, "Edit Details…"));
    // Switched to another branch since the list was read.
    git(
        &root.path().join("c"),
        &["checkout", "-q", "-b", "elsewhere"],
    )?;
    press(&mut h, "Delete 3 Workspaces");
    let (chosen, rows) = reviewed(&mut h);
    assert_eq!((&*chosen, rows), (&["a".to_owned(), "b".to_owned()][..], 3));
    assert!(says(&h, "2 selected · 1 with changes · up to "));
    // Nothing goes before the confirmation, which names what is lost.
    press(&mut h, "Delete 2…");
    until(&mut h, |h| says(h, "Delete 2 workspaces?"));
    assert!(says(&h, "1 untracked file: notes"));
    assert!(root.path().join("a/readme").is_file());
    press(&mut h, "Delete permanently");
    until(&mut h, |h| says(h, "2 workspaces removed"));
    let there = |name: &str| root.path().join(name).join("readme").is_file();
    assert_eq!(
        ["a", "b", "c", "d", "topic"].map(there),
        [false, false, true, true, true]
    );
    press(&mut h, "Done");
    h.run_steps(2);
    assert_eq!(picked(&h), ["c"]);
    Ok(())
}
