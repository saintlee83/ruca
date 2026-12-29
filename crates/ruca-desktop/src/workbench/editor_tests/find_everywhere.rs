//! Find by its keys outside of the editor's own text: on the pages with a search field, in the
//! tab of a diff, and in the lines a file's Changes view shows as removed.
use super::{
    changes_mode::{fixture, git, toggle, wait},
    *,
};
use crate::{
    find::HIGHLIGHT,
    review::file::{Source, Target, View},
};

fn press(h: &mut Window, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

fn query(h: &Window) -> egui::Id {
    let field = h.ctx.memory(|m| m.focused()).expect("a field");
    assert!(egui::TextEdit::load_state(&h.ctx, field).is_some());
    field
}

#[test]
fn find_goes_to_the_search_of_the_page_in_front_but_not_past_a_dialog() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(temp.path(), [("a.txt", "a"), ("b.txt", "b")], false)?;
    h.state_mut().page = Page::Skills;
    h.run_steps(4);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    command(&mut h, Key::F);
    type_text(&mut h, "first");
    let field = query(&h);
    command(&mut h, Key::F);
    type_text(&mut h, "second");
    assert!(h.query_all_by_value("first").next().is_none());
    assert!(h.query_all_by_value("second").next().is_some());
    assert_eq!(query(&h), field);
    h.ctx.memory_mut(|m| m.surrender_focus(field));
    h.state_mut().palette = Some(String::new());
    h.run_steps(3);
    let palette = query(&h);
    command(&mut h, Key::F);
    assert_eq!(query(&h), palette);
    h.state_mut().palette = None;
    h.run_steps(3);
    assert_ne!(h.ctx.memory(|m| m.focused()), Some(field));
    // The files have the keys again on their own page, and their own bar.
    h.state_mut().page = Page::Workbench;
    h.run_steps(3);
    click_source(&mut h, "a.txt");
    command(&mut h, Key::F);
    type_text(&mut h, "a");
    assert_eq!(h.state().find.as_ref().unwrap().query, "a");
    Ok(())
}

#[test]
fn escape_closes_the_search_of_a_diff_before_it_leaves_the_page() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(temp.path(), [("a.txt", "a"), ("b.txt", "b")], false)?;
    h.state_mut().page = Page::Skills;
    h.run_steps(4);
    // As the files of a pull request in Tasks do while their search is open.
    crate::diff::note_open_find(&h.ctx, egui::Id::NULL, true);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().page == Page::Skills);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().page == Page::Workbench);
    Ok(())
}

#[test]
fn escape_somewhere_else_leaves_the_search_of_a_file_open() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(temp.path(), [("a.txt", "a"), ("b.txt", "b")], false)?;
    click_source(&mut h, "a.txt");
    command(&mut h, Key::F);
    type_text(&mut h, "a");
    h.get_by_role_and_label(Role::Button, "Tasks").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().find.is_some());
    click_source(&mut h, "a.txt");
    // It closes the menu above the search first.
    let menus = h.get_all_by_label("More actions");
    let left = |a: &egui_kittest::Node<'_>, b: &egui_kittest::Node<'_>| {
        a.rect().left().total_cmp(&b.rect().left())
    };
    menus.min_by(left).unwrap().click();
    h.run_steps(4);
    for (menu, find) in [(true, true), (false, true), (false, false)] {
        assert_eq!(egui::Popup::is_any_open(&h.ctx), menu);
        assert_eq!(h.state().find.is_some(), find);
        press(&mut h, Modifiers::NONE, Key::Escape);
    }
    Ok(())
}

/// The unstaged change of a file in a tab of its own, beside the editor of another.
fn diff(root: &Path) -> io::Result<Window> {
    let mut h = fixture(root)?;
    let target = Target {
        path: "right.txt".into(),
        old_path: None,
        source: Source::Unstaged,
    };
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let at = tabs.list.len();
    tabs.reveal(Tab::Diff(View::new(target, false)));
    assert_eq!(tabs.front, at);
    wait(&mut h, "Collapse file");
    Ok(h)
}

fn settle(h: &mut Window, label: &str) {
    wait(h, label);
    h.run_steps(3);
}

#[test]
fn the_keys_of_find_open_and_step_the_search_of_a_diff_in_front() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = diff(temp.path())?;
    assert!(h.state().palette_lists(&h.ctx, Command::Find));
    command(&mut h, Key::F);
    type_text(&mut h, "only");
    settle(&mut h, "2 found");
    let shifted = |keys: Modifiers| keys | Modifiers::SHIFT;
    // On a Mac, Shift with the second key shows Source Control while no search is open.
    let (keys, key) = match cfg!(target_os = "macos") {
        true => (Modifiers::COMMAND, Key::G),
        false => (Modifiers::NONE, Key::F3),
    };
    // Both with the keyboard in the bar and without it.
    press(&mut h, Modifiers::NONE, Key::F3);
    settle(&mut h, "1 of 2");
    let field = query(&h);
    h.ctx.memory_mut(|m| m.surrender_focus(field));
    press(&mut h, keys, key);
    settle(&mut h, "2 of 2");
    press(&mut h, shifted(keys), key);
    settle(&mut h, "1 of 2");
    assert!(!h.state().right_sidebar_open);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("Close find").is_none());

    // The editor in the other group has the keys while it is in front.
    click_source(&mut h, "left.md");
    command(&mut h, Key::F);
    type_text(&mut h, "Header");
    h.get_by_label("1 found");
    assert_eq!(h.state().find.as_ref().unwrap().query, "Header");
    Ok(())
}

#[test]
fn enter_goes_to_the_next_match_or_on_in_the_editor_but_never_both() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = diff(temp.path())?;
    let edited = |h: &Window| matches!(h.state().front_tab(), Some(Tab::File(_)));
    command(&mut h, Key::F);
    type_text(&mut h, "only");
    settle(&mut h, "2 found");
    // The steps between changes, which Enter goes on from, work beside the bar.
    press(&mut h, Modifiers::NONE, Key::F7);
    for count in ["1 of 2", "2 of 2"] {
        press(&mut h, Modifiers::NONE, Key::Enter);
        settle(&mut h, count);
        assert!(!edited(&h));
    }
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("Close find").is_none() && !edited(&h));
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(edited(&h));
    Ok(())
}

#[test]
fn escape_closes_the_search_of_a_diff_before_the_board_beside_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = diff(temp.path())?;
    h.state_mut().settings.workspace_board = true;
    for typing in [true, false] {
        command(&mut h, Key::F);
        type_text(&mut h, "only");
        settle(&mut h, "2 found");
        if !typing {
            let field = query(&h);
            h.ctx.memory_mut(|m| m.surrender_focus(field));
        }
        h.state_mut().board_open = true;
        h.run_steps(3);
        press(&mut h, Modifiers::NONE, Key::Escape);
        assert!(h.query_by_label("Close find").is_none());
        assert!(h.state().board_open, "{typing}");
        press(&mut h, Modifiers::NONE, Key::Escape);
        assert!(!h.state().board_open);
    }
    Ok(())
}

#[test]
fn the_palette_opens_the_search_of_a_diff() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = diff(temp.path())?;
    h.state_mut().palette = Some("find in".into());
    h.run_steps(4);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state().palette.is_none());
    h.run_steps(3);
    type_text(&mut h, "disk");
    settle(&mut h, "1 found");
    Ok(())
}

#[test]
fn the_page_of_all_changes_and_the_graph_have_the_key_as_well() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let path = h.state().workspace.clone().unwrap();
    let show = |h: &mut Window, tab| {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.reveal(tab);
    };
    show(&mut h, Tab::Changes);
    assert!(!h.state().palette_lists(&h.ctx, Command::Find));
    wait(&mut h, "Mark right.txt as viewed");
    assert!(h.state().palette_lists(&h.ctx, Command::Find));
    command(&mut h, Key::F);
    type_text(&mut h, "disk");
    settle(&mut h, "1 found");
    show(&mut h, Tab::Graph);
    h.run_steps(4);
    command(&mut h, Key::F);
    type_text(&mut h, "a commit");
    let filter = query(&h);
    assert!(h.query_all_by_value("a commit").next().is_some());
    // The search of the changes is still there, and took nothing of it.
    show(&mut h, Tab::Changes);
    settle(&mut h, "1 found");
    assert_ne!(h.ctx.memory(|m| m.focused()), Some(filter));
    Ok(())
}

/// Where matches are painted: all of them, and the outline of the current one.
fn marks(h: &Window) -> (usize, Vec<Rect>) {
    fn within(shape: &egui::Shape, found: &mut (usize, Vec<Rect>)) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| within(shape, found)),
            egui::Shape::Rect(rect) if rect.fill == HIGHLIGHT.gamma_multiply(0.25) => found.0 += 1,
            egui::Shape::Rect(rect) if rect.stroke.color == HIGHLIGHT => found.1.push(rect.rect),
            _ => {}
        }
    }
    let mut found = (0, vec![]);
    for shape in &h.output().shapes {
        within(&shape.shape, &mut found);
    }
    found
}

#[test]
fn the_changes_of_a_file_are_searched_with_the_lines_that_were_removed() -> io::Result<()> {
    for (side, wrap) in [(false, false), (true, false), (false, true)] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        let root = h.state().workspace.clone().unwrap();
        // The old text ends with a line that is not in the draft, far below.
        let shared = "shared\n".repeat(200);
        let long = "wide ".repeat(100);
        let old = format!("한 word\n{shared}gone {long}word\n");
        fs::write(root.join("right.txt"), &old)?;
        git(&root, &["add", "right.txt"]);
        git(&root, &["commit", "-qm", "long"]);
        h.state_mut().review.invalidate();
        h.state_mut().settings.split_diff = side;
        h.state_mut().settings.diff_word_wrap = wrap;
        click_source(&mut h, "right.txt");
        command(&mut h, Key::A);
        let draft = format!("new word\n{shared}");
        type_text(&mut h, &draft);
        super::brackets::select(&mut h, "right.txt", 0, 0);
        toggle(&mut h);
        wait(&mut h, "한 word");
        command(&mut h, Key::F);
        type_text(&mut h, "word");
        h.run_steps(2);
        h.get_by_label("3 found");
        assert_eq!(marks(&h).0, 2);
        // The removed line, the new one in its place, and the last one of the old text.
        for label in ["1 of 3", "2 of 3", "3 of 3"] {
            press(&mut h, Modifiers::NONE, Key::Enter);
            h.run_steps(3);
            h.get_by_label(label);
            let (_, current) = marks(&h);
            assert_eq!(current.len(), 1, "{label} {side} {wrap}");
            let pane = source(&h, "right.txt").interact_rect;
            assert!(pane.y_range().contains(current[0].center().y), "{label}");
            let left = current[0].right() < pane.left();
            assert_eq!(left, side && label != "2 of 3", "{label} {current:?}");
        }
        press(&mut h, Modifiers::SHIFT, Key::Enter);
        h.get_by_label("2 of 3");
        assert_eq!(texts(&h)[1], draft);
        // Nothing of it is left once the text is edited as usual.
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.get_by_label("Edit").click();
        h.run_steps(3);
        h.get_by_label("1 found");
    }
    Ok(())
}

#[test]
fn a_syllable_is_not_found_in_another_one_of_a_removed_line_either() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    let apart = "\u{1112}\u{1161}\u{11ab}";
    fs::write(root.join("right.txt"), format!("{apart} old\n"))?;
    git(&root, &["add", "right.txt"]);
    git(&root, &["commit", "-qm", "apart"]);
    h.state_mut().review.invalidate();
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "new\n");
    super::brackets::select(&mut h, "right.txt", 0, 0);
    toggle(&mut h);
    wait(&mut h, &format!("{apart} old"));
    command(&mut h, Key::F);
    type_text(&mut h, "한");
    h.run_steps(2);
    h.get_by_label("1 found");
    command(&mut h, Key::A);
    type_text(&mut h, "하");
    h.run_steps(2);
    h.get_by_label("No results");
    Ok(())
}

#[test]
fn a_removed_line_costs_a_frame_no_more_than_its_matches_in_view() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    let long = "a".repeat(20_000);
    fs::write(root.join("right.txt"), format!("{long}\n"))?;
    git(&root, &["add", "right.txt"]);
    git(&root, &["commit", "-qm", "long"]);
    h.state_mut().review.invalidate();
    h.state_mut().settings.diff_word_wrap = true;
    click_source(&mut h, "right.txt");
    toggle(&mut h);
    wait(&mut h, &long);
    command(&mut h, Key::F);
    type_text(&mut h, "a");
    h.run_steps(2);
    h.get_by_label("20000 found");
    crate::find::PLACES.set(0);
    h.step();
    let looked = crate::find::PLACES.get();
    assert!((50..15_000).contains(&looked), "{looked}");
    Ok(())
}
