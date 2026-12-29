//! What the bars of a narrow window hold, read from the tree a screen reader gets. 640 by 400
//! points are the smallest window at 120 %, 380 by 240 at 200 %, and the tabs keep 320 of them.
use crate::{
    Desktop, Page, Store, diff::Note, issues, launch::AgentLaunch, navigation::Navigation,
    tabs::Tab, tests::window as plain,
};
use eframe::egui::{self, Event, Key, Rect, Vec2, accesskit::Role, vec2};
use egui_kittest::{
    Harness, Node,
    kittest::{NodeT, Queryable},
};
use std::{fs, io, path::Path, time::Duration, time::Instant};

type Window = Harness<'static, Desktop>;

/// The second leaves the tabs, with the rail beside them, their 320 points.
const SMALL: [Vec2; 2] = [vec2(640.0, 400.0), vec2(360.0, 400.0)];
const WIDE: Vec2 = vec2(1280.0, 800.0);

fn sized(h: &mut Window, size: Vec2) {
    h.set_size(size);
    h.run_steps(5);
}

/// Whether the window draws its next frame by itself, and now.
fn at_once(h: &Window) -> bool {
    let root = &h.output().viewport_output[&egui::ViewportId::ROOT];
    root.repaint_delay < Duration::from_millis(100)
}

fn is_control(node: &Node) -> bool {
    use Role::{Button, CheckBox, ComboBox, RadioButton, TextInput};
    let role = node.accesskit_node().role();
    matches!(role, Button | CheckBox | ComboBox | RadioButton | TextInput)
}

fn said(node: &Node) -> String {
    let node = node.accesskit_node();
    node.label().or(node.value()).unwrap_or_default()
}

/// The controls from the top of the page down to `foot`, without the rail's.
fn held<S>(h: &Harness<'_, S>, bars: Rect) -> Vec<(String, Rect)> {
    (h.root().children_recursive())
        .filter(is_control)
        .map(|node| (said(&node), node.rect()))
        .filter(|(_, rect)| bars.contains(rect.center()))
        .collect()
}

/// Every control in `bars` is in the window, and beside the others or around them.
pub(crate) fn apart<S>(h: &Harness<'_, S>, bars: Rect, what: &str) {
    let screen = h.ctx.screen_rect().expand(0.5);
    let all = held(h, bars);
    for (at, (name, rect)) in all.iter().enumerate() {
        assert!(screen.contains_rect(*rect), "{what}: {name} at {rect:?}");
        for (other, there) in &all[at + 1..] {
            let both = rect.intersect(*there);
            assert!(
                both.width() < 1.0 || both.height() < 1.0,
                "{what}: {name} {rect:?} and {other} {there:?}"
            );
        }
    }
}

/// The page from its top down to the foot of `last`.
fn down_to(h: &Window, last: &str) -> Rect {
    let foot = h.get_by_label(last).rect().bottom();
    Rect::from_x_y_ranges(
        crate::rail::WIDTH..=f32::INFINITY,
        crate::theme::HEADER_HEIGHT..=foot,
    )
}

/// [`apart`] for the bars of the page, down to `last`.
pub(crate) fn tidy(h: &Window, last: &str) {
    apart(h, down_to(h, last), last);
}

/// A menu's or a dialog's rows take pointer presses, not accessibility clicks.
fn press(h: &mut Window, name: &str) {
    let nodes: Vec<_> = h.query_all_by_label(name).map(|node| node.rect()).collect();
    let pos = nodes.last().unwrap_or_else(|| panic!("no {name}")).center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run_steps(4);
}

fn git(repo: &Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .current_dir(repo)
        .env("HOME", repo)
        .env("GIT_CONFIG_GLOBAL", repo.join("none"))
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}");
}

/// A repository with a Markdown file, a page and a text, on the tabs alone.
fn repository(root: &Path) -> io::Result<Window> {
    let repo = root.join("project");
    fs::create_dir(&repo)?;
    let files = ["plan.md", "page.html", "a file with a rather long name.txt"];
    for name in files {
        fs::write(repo.join(name), "# One\n")?;
    }
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "Start"]);
    let store = Store::new(root.join("state"));
    store.add(&repo)?;
    crate::tests::save_tool_tabs(&store)?;
    let mut app = Desktop::new(store)?;
    (app.sidebar_open, app.right_sidebar_open) = (false, false);
    app.settings.autosave = false;
    let mut h = Harness::builder()
        .with_size(WIDE)
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok(h)
}

/// Opens the file and leaves it unsaved.
fn write_in(h: &mut Window, name: &str) {
    h.state_mut().next = Some(Navigation::File(name.into()));
    h.run_steps(6);
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    let at = explorer.active;
    assert_eq!(explorer.documents[at].path, Path::new(name));
    explorer.documents[at].text.push_str("More\n");
    h.run_steps(3);
}

#[test]
fn the_editors_bar_keeps_the_name_and_its_state_and_folds_the_rest() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    let name = |h: &Window| {
        let mut nodes = h.root().children_recursive();
        let name = nodes
            .find(|node| node.accesskit_node().description().as_deref() == Some("Rename file"));
        name.unwrap().rect()
    };
    for file in ["plan.md", "page.html", "a file with a rather long name.txt"] {
        write_in(&mut h, file);
        for size in SMALL {
            sized(&mut h, size);
            tidy(&h, "Save");
            let name = name(&h);
            // Whole, or enough of it to know it by.
            assert!(name.width() > 45.0, "{file} in {size:?}: {name:?}");
            let state = h.get_by_value("Unsaved").rect();
            assert!(state.left() >= name.right(), "{state:?} over {name:?}");
            for node in h.root().children_recursive().filter(is_control) {
                let rect = node.rect();
                assert!(
                    (rect.center().y - state.center().y).abs() > 12.0
                        || rect.left() >= state.right()
                        || rect.right() <= name.left(),
                    "{} over the name or its state",
                    said(&node)
                );
            }
            h.get_by_label("Save");
            h.get_by_label("More actions");
        }
        sized(&mut h, WIDE);
        // With room for all, the menu has none of them.
        h.get_by_role_and_label(Role::Button, "Reload");
        h.get_by_role_and_label(Role::Button, "Changes");
        press(&mut h, "More actions");
        h.get_by_label("Word Wrap");
        assert_eq!(h.query_all_by_label("Reload").count(), 1);
        h.key_press(Key::Escape);
        h.run_steps(3);
    }
    Ok(())
}

#[test]
fn what_the_editors_bar_folds_is_in_its_menu_for_the_pointer_and_the_keys() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    write_in(&mut h, "plan.md");
    sized(&mut h, SMALL[1]);
    let root = h.state().workspace.clone().unwrap();
    assert!(h.query_by_label("Reload").is_none() && h.query_by_label("Changes").is_none());
    press(&mut h, "More actions");
    for entry in ["Changes", "Table of Contents", "Reload", "Word Wrap"] {
        h.get_by_label(entry);
    }
    press(&mut h, "Changes");
    assert!(h.query_by_label("Word Wrap").is_none(), "the menu closed");
    assert!(
        h.state().benches[&root]
            .changes
            .contains_key(Path::new("plan.md"))
    );
    // Back to the text, by the keys alone.
    h.get_by_label("More actions").focus();
    h.run_steps(3);
    h.key_press(Key::Enter);
    h.run_steps(6);
    for _ in 0..12 {
        let mut nodes = h.root().children_recursive();
        if nodes.any(|node| node.is_focused() && said(&node) == "Source") {
            break;
        }
        drop(nodes);
        h.key_press(Key::ArrowDown);
        h.run_steps(3);
    }
    h.key_press(Key::Enter);
    h.run_steps(5);
    assert!(h.state().benches[&root].changes.is_empty());
    press(&mut h, "More actions");
    press(&mut h, "Preview");
    assert!(h.state().previews.contains(Path::new("plan.md")));
    // An entry says what its button says.
    write_in(&mut h, "page.html");
    press(&mut h, "More actions");
    h.get_by_label("Preview HTML").hover();
    h.run_steps(10);
    h.get_by_label("Open the saved page in Ruca Browser");
    Ok(())
}

#[test]
fn the_changes_tab_has_its_lists_in_a_menu_where_they_do_not_fit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let note = |text: &str| Note {
        path: "plan.md".into(),
        source: None,
        line: 1,
        start_line: None,
        selected_text: None,
        text: text.into(),
        sent: false,
    };
    let app = h.state_mut();
    let notes = vec![note("one"), note(&"a long one ".repeat(12))];
    app.review.notes.insert(workspace.clone(), notes);
    app.benches
        .get_mut(&workspace)
        .unwrap()
        .reveal(Tab::Changes);
    h.run_steps(4);
    h.get_by_role_and_label(Role::RadioButton, "Pull requests");
    for size in SMALL {
        sized(&mut h, size);
        tidy(&h, "Clear Notes");
        h.get_by_label("Side by side");
        h.get_by_label("Send to new agent");
    }
    let view = h.get_by_role_and_label(Role::ComboBox, "View");
    assert_eq!(view.accesskit_node().value().as_deref(), Some("Unstaged"));
    press(&mut h, "View");
    press(&mut h, "Staged");
    let view = h.get_by_role_and_label(Role::ComboBox, "View");
    assert_eq!(view.accesskit_node().value().as_deref(), Some("Staged"));
    Ok(())
}

#[test]
fn the_chats_header_cuts_a_title_and_not_the_buttons_beside_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    for size in SMALL {
        sized(&mut h, size);
        tidy(&h, "Chat settings");
    }
    // The choosers, cut by now, take all that the icons leave them.
    let mut row = held(&h, down_to(&h, "Chat settings"));
    row.sort_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()));
    for pair in row.windows(2) {
        let gap = pair[1].1.left() - pair[0].1.right();
        assert!(gap < 16.0, "{gap} points between {pair:?}");
    }
    // A sidebar that is asked for leaves even less, about 100 points.
    h.state_mut().show_side(crate::side_room::Side::Left);
    sized(&mut h, vec2(380.0, 240.0));
    let settings = h.get_by_label("Chat settings").rect();
    assert!(h.ctx.screen_rect().contains_rect(settings), "{settings:?}");
    h.state_mut().sidebar_open = false;
    let chats = h.state().sessions.chats()?;
    let id = chats.create(&workspace, ruca_sessions::chat::Provider::Codex)?;
    let before = chats.chat_title(id)?.revision;
    let title = "Why the windows of the smallest size lose the buttons at their right edge";
    let title = ruca_sessions::chat::titles::Change::Rename(title.into());
    chats.change_title(id, before, title)?;
    let app = h.state_mut();
    let panes = app.chat_panes.entry(workspace.clone()).or_default();
    panes.open(id);
    app.benches.get_mut(&workspace).unwrap().reveal(Tab::Chat);
    h.run_steps(5);
    for size in SMALL.into_iter().chain([vec2(900.0, 600.0)]) {
        sized(&mut h, size);
        tidy(&h, "Chat settings");
        for name in ["Conversation", "Find in chat", "Open in new tab"] {
            h.get_by_label(name);
        }
    }
    sized(&mut h, SMALL[1]);
    // An icon by now, that does the same.
    let new = h.get_by_label("New conversation").rect();
    assert!(new.width() < 30.0, "{new:?}");
    press(&mut h, "New conversation");
    assert!(matches!(h.state().front_tab(), Some(Tab::Draft(_))));
    Ok(())
}

#[test]
fn the_bar_of_tasks_goes_on_in_a_second_row() -> io::Result<()> {
    use issues::{Source::*, View};
    let root = tempfile::tempdir()?;
    let mut h = plain(root.path())?;
    h.state_mut().sidebar_open = false;
    for (view, source, hint) in [
        (View::PRs, GitHub, Some("Search GitHub PRs")),
        (View::Issues, GitHub, Some("Search GitHub issues")),
        (View::Projects, GitHub, None),
        (View::PRs, GitLab, Some("Search merge requests or !123")),
        (View::PRs, Linear, None),
        // The field of the second bar, up to what its hint says it takes.
        (View::PRs, Jira, Some("Project key")),
    ] {
        h.state_mut().tasks = issues::Tasks::new(view, source);
        h.state_mut().page = Page::Tasks;
        for size in SMALL.into_iter().chain([vec2(380.0, 240.0), WIDE]) {
            sized(&mut h, size);
            tidy(&h, "Refresh");
            if size == WIDE {
                // One row, as high as any other bar.
                let bar = h.get_by_label("Refresh").rect().center().y;
                assert_eq!(bar, crate::theme::HEADER_HEIGHT + 16.0);
            }
            if let Some(filters) = h.query_by_label("Filters") {
                let [filters, refresh] = [filters, h.get_by_label("Refresh")].map(|n| n.rect());
                assert!(filters.y_range().contains(refresh.center().y), "{size:?}");
            }
            if let Some(hint) = hint {
                let font = egui::TextStyle::Body.resolve(&h.ctx.style());
                let text = h
                    .ctx
                    .fonts(|fonts| fonts.layout_no_wrap(hint.into(), font, Default::default()));
                let mut nodes = h.root().children_recursive();
                let field = nodes.find(|node| node.accesskit_node().role() == Role::TextInput);
                let field = field.unwrap().rect();
                assert!(
                    field.width() >= text.size().x + 7.0,
                    "{hint} in {size:?}: {field:?}"
                );
                let row = h.query_by_label("Saved filters").map(|node| node.rect());
                let same = row.is_none_or(|row| row.y_range().contains(field.center().y));
                assert!(same || size != WIDE, "{hint} in a row of its own");
            }
        }
    }
    // The field gives way before Refresh, which goes on in another row with it only.
    h.state_mut().tasks = issues::Tasks::new(View::PRs, GitLab);
    for width in (380..700).step_by(10) {
        sized(&mut h, vec2(width as f32, 400.0));
        let field = h.get_by_role(Role::TextInput).rect();
        let refresh = h.get_by_label("Refresh").rect().center().y;
        assert!(field.y_range().contains(refresh), "{width}: {field:?}");
    }
    Ok(())
}

#[test]
fn the_time_range_of_artifacts_is_in_view() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = plain(root.path())?;
    h.state_mut().page = Page::Artifacts;
    for size in SMALL.into_iter().chain([vec2(380.0, 240.0)]) {
        sized(&mut h, size);
        tidy(&h, "Time range");
    }
    Ok(())
}

#[test]
fn the_rail_folds_into_more_what_a_low_window_has_no_room_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = plain(root.path())?;
    let rail = |h: &Window, name: &str| {
        let mut found = h.query_all_by_label(name).map(|node| node.rect());
        found.find(|rect| rect.right() <= crate::rail::WIDTH)
    };
    // All of it is there, and the menu is for what the rail shows.
    for name in [
        "Tasks",
        "Automations",
        "Customize",
        "Reveal current",
        "Account",
    ] {
        assert!(rail(&h, name).is_some(), "{name}");
    }
    sized(&mut h, vec2(380.0, 240.0));
    let mut last = f32::MIN;
    for name in ["Workspaces", "Activity", "More", "Account"] {
        let rect = rail(&h, name).unwrap_or_else(|| panic!("no {name}"));
        assert_eq!(rect.size(), vec2(28.0, 28.0), "{name} is whole");
        assert!(rect.top() >= last, "{name} at {rect:?}");
        assert!(h.ctx.screen_rect().contains_rect(rect));
        last = rect.bottom();
    }
    for name in ["Tasks", "Automations", "Reveal current", "Customize"] {
        assert!(rail(&h, name).is_none(), "{name}");
    }
    press(&mut h, "More");
    h.get_by_label("Auto-hide rail");
    // The page's entry, over the switch that shows it in the rail.
    let entry = h.query_all_by_label("Tasks").next().unwrap();
    assert_ne!(entry.accesskit_node().role(), Role::CheckBox);
    let pos = entry.rect().center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run_steps(4);
    assert_eq!(h.state().page, Page::Tasks);
    // The menu says what is open in it.
    assert!(rail(&h, "More, Tasks").is_some());
    // Nothing is open that it could show in the list.
    h.state_mut().page = Page::Workbench;
    h.state_mut().workspace = None;
    sized(&mut h, vec2(WIDE.x, 240.0));
    assert!(h.state().sidebar_open);
    press(&mut h, "More");
    h.get_by_label("Reveal current").hover();
    h.run_steps(10);
    h.get_by_label("Nothing is open");
    h.key_press(Key::Escape);
    sized(&mut h, WIDE);
    assert!(rail(&h, "Tasks").is_some() && rail(&h, "Customize").is_some());
    Ok(())
}

#[test]
fn the_menu_of_a_workspace_reaches_its_last_item_in_a_low_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    h.state_mut().sidebar_open = true;
    let open = |h: &mut Window, size| {
        sized(h, size);
        // The branch in the status bar has this name too.
        h.query_all_by_label_contains("main")
            .find(|node| node.rect().left() > crate::rail::WIDTH && node.rect().bottom() < 270.0)
            .expect("the workspace's card")
            .focus();
        h.run_steps(3);
        h.key_press_modifiers(egui::Modifiers::SHIFT, Key::F10);
        h.run_steps(4);
    };
    // With room enough it is as wide as its longest entry, and all are in view.
    open(&mut h, WIDE);
    let [long, short] = ["Remove Project from Ruca", "Edit Details…"].map(|name| {
        let rect = h.get_by_label(name).rect();
        assert!(h.ctx.screen_rect().contains_rect(rect), "{name}: {rect:?}");
        rect
    });
    assert_eq!(long.height(), short.height());
    h.key_press(Key::Escape);
    h.run_steps(3);
    open(&mut h, vec2(640.0, 300.0));
    h.get_by_label("Edit Details…");
    h.get_by_label_contains("Project Group").focus();
    h.run_steps(6);
    let last = h.get_by_label_contains("Project Group").rect();
    assert!(h.ctx.screen_rect().contains_rect(last), "{last:?}");
    Ok(())
}

#[test]
fn the_launch_dialogs_buttons_stay_apart_and_each_page_starts_at_its_top() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = plain(root.path())?;
    let bin = root.path().join("bin");
    fs::create_dir(&bin)?;
    let codex = bin.join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    fs::write(&codex, "")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o700))?;
    }
    let app = h.state_mut();
    let agent = ruca_terminal::agents::installed_on(bin.as_os_str()).remove(0);
    app.agents = vec![agent; 30];
    app.agent_launch = Some(AgentLaunch::new(app.workspace.clone().unwrap()));
    sized(&mut h, vec2(380.0, 240.0));
    let pos = h.ctx.screen_rect().center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.input_mut().events.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -2000.0),
        modifiers: Default::default(),
    });
    h.run_steps(30);
    h.get_by_label("Blank Terminal");
    let dialog = h
        .ctx
        .memory(|m| m.area_rect(m.top_modal_layer().unwrap().id));
    let dialog = dialog.unwrap();
    let configure = h.query_all_by_label("Configure codex").last().unwrap();
    assert!(dialog.contains_rect(configure.rect()));
    press(&mut h, "Configure codex");
    // Without the button's tip.
    h.input_mut().events.push(Event::PointerGone);
    h.run_steps(3);
    // Its first line, right under the title.
    let title = h.query_all_by_value("Configure codex").next().unwrap();
    let title = title.rect();
    let mut fields = h.query_all_by_role(Role::TextInput).map(|node| node.rect());
    let search = fields.find(|rect| dialog.contains_rect(*rect));
    let search = search.expect("the models' search is out of view");
    let under = search.top() - title.bottom();
    assert!((0.0..30.0).contains(&under), "{search:?} under {title:?}");
    drop(fields);
    let footer = ["Open as terminal", "Open as chat", "Launch terminal"];
    let [a, b, go] = footer.map(|name| h.get_by_label(name).rect());
    assert!(
        a.right() <= b.left() && go.top() >= b.bottom() - 1.0,
        "{b:?} {go:?}"
    );
    let screen = h.ctx.screen_rect();
    assert!(go.right() <= screen.right() && go.bottom() <= screen.bottom());
    Ok(())
}

#[test]
fn the_question_about_unsaved_changes_keeps_its_buttons_under_a_long_error() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    write_in(&mut h, "plan.md");
    let app = h.state_mut();
    app.next = Some(Navigation::Close);
    app.error = Some("The disk is full. ".repeat(60));
    let end = Instant::now() + Duration::from_secs(60);
    while h.query_by_label("Unsaved Changes").is_none() {
        assert!(Instant::now() < end, "nothing asked");
        h.run_steps(2);
    }
    crate::controls::dialog_tests::fits_small(&mut h, "Don't Save");
    // The notice with the same words would lie over the buttons.
    assert!(h.query_by_label("Dismiss").is_none());
    h.key_press(Key::Escape);
    // It comes back by itself, without another key or a move of the pointer.
    h.step();
    while at_once(&h) && h.query_by_label("Dismiss").is_none() {
        h.step();
    }
    h.get_by_label("Dismiss");
    Ok(())
}

/// Leaves the file as it is on the disk.
fn save_all(h: &mut Window) {
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents.iter_mut().for_each(|doc| doc.discard());
}

/// Makes the window so narrow that the unsaved file has no room for Reload, but a saved one has.
fn just_too_narrow(h: &mut Window) {
    for width in (400..1000).rev().step_by(10) {
        sized(h, vec2(width as f32, 400.0));
        if h.query_by_label("Reload").is_none() {
            return;
        }
    }
    panic!("the bar never folds");
}

#[test]
fn the_bars_are_settled_at_once_at_every_width() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    write_in(&mut h, "plan.md");
    let workspace = h.state().workspace.clone().unwrap();
    for (tab, last) in [
        (Tab::File("plan.md".into()), "Save"),
        (Tab::Changes, "Refresh"),
        (Tab::Chat, "Chat settings"),
    ] {
        let bench = h.state_mut().benches.get_mut(&workspace).unwrap();
        bench.reveal(tab);
        h.run_steps(4);
        for width in (360..=1000).step_by(20) {
            h.set_size(vec2(width as f32, 400.0));
            h.run_steps(2);
            let first = held(&h, down_to(&h, last));
            assert!(first.len() > 2);
            tidy(&h, last);
            h.run_steps(2);
            assert_eq!(first, held(&h, down_to(&h, last)), "{last} at {width}");
        }
    }
    Ok(())
}

#[test]
fn a_button_keeps_the_keyboard_while_others_come_and_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    write_in(&mut h, "plan.md");
    just_too_narrow(&mut h);
    let focused = |h: &Window| {
        let mut nodes = h.root().children_recursive();
        nodes.find(|node| node.is_focused()).map(|node| said(&node))
    };
    for name in ["Preview", "Table of Contents", "More actions"] {
        h.get_by_label(name).focus();
        h.run_steps(3);
        assert_eq!(focused(&h).as_deref(), Some(name));
        // As by a save with the keys.
        save_all(&mut h);
        h.run_steps(3);
        h.get_by_label("Reload");
        assert_eq!(focused(&h).as_deref(), Some(name));
        write_in(&mut h, "plan.md");
        assert!(h.query_by_label("Reload").is_none());
    }
    // The lists of the Changes tab, as a switch and as a menu.
    let workspace = h.state().workspace.clone().unwrap();
    let bench = h.state_mut().benches.get_mut(&workspace).unwrap();
    bench.reveal(Tab::Changes);
    sized(&mut h, WIDE);
    h.get_by_label("Side by side").focus();
    h.run_steps(3);
    sized(&mut h, SMALL[1]);
    h.get_by_role_and_label(Role::ComboBox, "View");
    assert_eq!(focused(&h).as_deref(), Some("Side by side"));
    Ok(())
}

#[test]
fn nothing_leaves_an_open_menu_for_the_bar() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    write_in(&mut h, "plan.md");
    just_too_narrow(&mut h);
    press(&mut h, "More actions");
    let wrap = h.get_by_label("Word Wrap").rect();
    // Autosave ends while the pointer is on its way: there is room for Reload now.
    save_all(&mut h);
    h.run_steps(3);
    assert_eq!(h.get_by_label("Word Wrap").rect().top(), wrap.top());
    let reload = h.get_by_label("Reload").rect();
    assert!(reload.top() > h.get_by_label("Save").rect().bottom());
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Word Wrap").is_none());
    let reload = h.get_by_label("Reload").rect();
    assert!(reload.top() < h.get_by_label("Save").rect().bottom());
    // The rail's menu, in a window that gets higher.
    sized(&mut h, vec2(640.0, 240.0));
    press(&mut h, "More");
    h.get_by_label("Auto-hide rail");
    sized(&mut h, vec2(640.0, 300.0));
    h.get_by_label("Auto-hide rail");
    Ok(())
}

#[test]
fn the_editors_menu_is_whole_or_scrolls() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = repository(root.path())?;
    fs::write(
        root.path().join("project/front.md"),
        "---\na: b\n---\n# One\n",
    )?;
    write_in(&mut h, "front.md");
    h.state_mut().previews.insert("front.md".into());
    let seen = |h: &Window, name: &str| {
        let menu = h.ctx.memory(|m| {
            let layers = m.areas().visible_layer_ids();
            let mut menus = layers.iter().filter(|l| l.order == egui::Order::Foreground);
            menus.next().map(|layer| m.area_rect(layer.id).unwrap())
        });
        let menu = menu.unwrap();
        assert!(h.ctx.screen_rect().contains_rect(menu), "{menu:?}");
        // The page may have a button of that name.
        let mut found = h.query_all_by_label(name).map(|node| node.rect());
        found.any(|rect| menu.contains_rect(rect))
    };
    // A high window has room for all of it.
    sized(&mut h, vec2(360.0, 900.0));
    press(&mut h, "More actions");
    assert!(seen(&h, "Changes") && seen(&h, "Front Matter"));
    h.key_press(Key::Escape);
    sized(&mut h, vec2(380.0, 240.0));
    for _ in 0..2 {
        press(&mut h, "More actions");
        assert!(seen(&h, "Changes") && !seen(&h, "Front Matter"));
        h.input_mut().events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -900.0),
            modifiers: Default::default(),
        });
        h.run_steps(20);
        assert!(seen(&h, "Front Matter"));
        // It opens at its top again.
        h.key_press(Key::Escape);
        h.run_steps(3);
    }
    Ok(())
}
