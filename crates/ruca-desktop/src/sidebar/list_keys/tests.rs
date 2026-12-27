//! A list that is longer than its window, of workspaces that Git knows nothing of.
use super::*;
use crate::{Store, configure_style};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::io;

type Window = Harness<'static, Desktop>;

const VIEW: f32 = 260.0;

/// Three projects of eight workspaces. The middle one is folded.
fn list(root: &Path) -> io::Result<Window> {
    let store = Store::new(root.join("state"));
    let mut projects = vec![];
    for name in ["first", "middle", "last"] {
        std::fs::create_dir(root.join(name))?;
        projects.push(store.add(&root.join(name))?);
    }
    let mut app = Desktop::new(store)?;
    let cards = |project: &Project| -> Vec<Workspace> {
        (0..8)
            .map(|n| workspace(project, &format!("{} {n}", project.name)))
            .collect()
    };
    app.projects = projects.clone();
    app.project = Some(projects[0].clone());
    app.workspaces = cards(&projects[0]);
    app.workspace = Some(app.workspaces[0].path.clone());
    app.metadata.clear();
    app.listings.clear();
    for project in &projects[1..] {
        let listing = Listing {
            workspaces: cards(project),
            ..Default::default()
        };
        app.listings.insert(project.path.clone(), listing);
    }
    app.listings_stale = false;
    app.readings = Default::default();
    app.settings.view.sort = Sort::Manual;
    app.settings.hide_sleeping_workspaces = false;
    app.scroll_to_current = false;
    app.collapsed.clear();
    app.collapsed.insert(projects[1].path.clone());
    let mut h = Harness::builder().with_size(vec2(300.0, VIEW)).build_state(
        |ctx, app: &mut Desktop| {
            let p = theme::palette(ctx);
            egui::CentralPanel::default()
                .frame(Frame::new())
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let fill = RowFill {
                            hover: p.hover(p.sidebar),
                            current: p.sidebar_accent,
                        };
                        app.project_list(ui, &p, fill);
                    });
                });
        },
        app,
    );
    configure_style(&h.ctx);
    h.run_steps(4);
    assert_eq!(h.state().card_order.len(), 16);
    Ok(h)
}

fn workspace(project: &Project, name: &str) -> Workspace {
    Workspace {
        path: project.path.join(name),
        branch: Some(name.into()),
        head: None,
        is_main: false,
    }
}

fn mark(h: &mut Window, at: usize) {
    h.state_mut().list_cursor = Some(h.state().card_order[at].clone());
    h.run_steps(3);
}

fn marked(h: &Window) -> Option<String> {
    let on = h.state().list_cursor.as_ref()?;
    Some(on.1.file_name()?.to_str()?.to_owned())
}

/// The texts that are drawn, with their places: a node's own place is cut off at the window's.
fn texts(h: &Window) -> Vec<(String, Rect)> {
    let shapes = h.output().shapes.iter();
    shapes
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => {
                let name = text.galley.text().to_owned();
                Some((name, text.visual_bounding_rect()))
            }
            _ => None,
        })
        .collect()
}

fn in_window(h: &Window, at: Rect) -> bool {
    h.ctx.screen_rect().contains_rect(at)
}

/// Whether the name of a card or a header can be read.
fn shows(h: &Window, name: &str) -> bool {
    let mut texts = texts(h).into_iter();
    texts.any(|(text, at)| text == name && in_window(h, at))
}

/// Whether the marked card is this one, and the whole of it is in the window.
fn marks(h: &Window, name: &str) -> bool {
    let ring = theme::palette(&h.ctx).ring;
    let rings = h.output().shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.stroke.color == ring => Some(r.rect),
        _ => None,
    });
    let rings: Vec<_> = rings.collect();
    marked(h).as_deref() == Some(name)
        && shows(h, name)
        && matches!(rings[..], [ring] if in_window(h, ring))
}

fn press(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(2);
}

fn wheel(h: &mut Window, by: f32) {
    let events = &mut h.input_mut().events;
    events.push(Event::PointerMoved(pos2(150.0, 100.0)));
    events.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, by),
        modifiers: Modifiers::NONE,
    });
    h.run_steps(30);
}

fn down(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn up(key: Key) -> Event {
    let mut event = down(key);
    if let Event::Key { pressed, .. } = &mut event {
        *pressed = false;
    }
    event
}

#[test]
fn the_list_goes_with_its_mark_also_over_a_folded_project() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let names: Vec<_> = ["first", "last"]
        .iter()
        .flat_map(|project| (0..8).map(move |n| format!("{project} {n}")))
        .collect();
    mark(&mut h, 0);
    assert!(!shows(&h, &names[7]));
    for name in &names[1..] {
        press(&mut h, Key::ArrowDown);
        assert!(marks(&h, name), "{name}");
    }
    // The way back shows the header over the first card, too.
    for name in names[8..15].iter().rev() {
        press(&mut h, Key::ArrowUp);
        assert!(marks(&h, name), "{name}");
    }
    assert!(shows(&h, "last"));
    press(&mut h, Key::Home);
    assert!(marks(&h, "first 0") && shows(&h, "first"));
    // From the first card up is the last one.
    press(&mut h, Key::ArrowUp);
    assert!(marks(&h, "last 7"));
    press(&mut h, Key::Home);
    press(&mut h, Key::End);
    assert!(marks(&h, "last 7"));
    Ok(())
}

#[test]
fn what_the_user_scrolled_away_stays_away_and_gets_no_key() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let delete = |h: &mut Window| {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Backspace);
        h.run_steps(2);
        h.state().removal.is_some()
    };
    let open = |h: &mut Window| {
        press(h, Key::Enter);
        h.state().next.is_some()
    };
    for act in [&delete as &dyn Fn(&mut Window) -> bool, &open] {
        mark(&mut h, 1);
        wheel(&mut h, -400.0);
        assert!(!shows(&h, "first 1"));
        let before = texts(&h);
        h.run_steps(20);
        assert_eq!(texts(&h), before);
        // The key only brings the card back. The next one is for it.
        assert!(!act(&mut h));
        assert!(marks(&h, "first 1"));
        assert!(act(&mut h));
    }
    // So does the command that folds what is under a card.
    mark(&mut h, 1);
    wheel(&mut h, -400.0);
    h.state_mut().toggle_children();
    // Only the frames that the list asks for.
    h.run();
    assert!(marks(&h, "first 1"));
    // An arrow goes on from the mark, wherever the list was scrolled to.
    wheel(&mut h, -400.0);
    press(&mut h, Key::ArrowDown);
    assert!(marks(&h, "first 2"));
    // So does the command that marks a card, if it marks the same one.
    let ctx = h.ctx.clone();
    for _ in 0..2 {
        h.state_mut().run_command(&ctx, Command::FocusWorkspaces);
        h.run_steps(3);
        assert!(marks(&h, "first 0"));
        wheel(&mut h, -400.0);
        assert!(!shows(&h, "first 0"));
    }
    Ok(())
}

#[test]
fn a_list_that_changes_keeps_the_marked_card_in_view() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let more = |h: &mut Window, name: &str| {
        let project = h.state().projects[0].clone();
        let rows = (0..9).map(|n| workspace(&project, &format!("{name} {n}")));
        h.state_mut().workspaces.splice(0..0, rows);
        h.run_steps(3);
    };
    mark(&mut h, 3);
    let before = texts(&h);
    more(&mut h, "new");
    assert!(marks(&h, "first 3"));
    assert!(before != texts(&h));
    // A window that gets lower takes it along.
    h.set_size(vec2(300.0, 120.0)).run_steps(3);
    assert!(marks(&h, "first 3"));
    h.set_size(vec2(300.0, VIEW)).run_steps(3);
    // But not one that the user scrolled away.
    wheel(&mut h, 900.0);
    assert!(!shows(&h, "first 3"));
    more(&mut h, "newer");
    assert!(!shows(&h, "first 3"));
    Ok(())
}

#[test]
fn what_comes_before_a_jump_is_drawn_does_not_send_the_list_too_far() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let project = h.state().projects[0].clone();
    let rows = (0..60).map(|n| workspace(&project, &format!("new {n}")));
    h.state_mut().workspaces.splice(0..0, rows);
    h.run_steps(3);
    let jump = |h: &mut Window| {
        mark(h, 0);
        h.state_mut().list_cursor = Some(h.state().card_order[25].clone());
        h.run_steps(1);
    };
    jump(&mut h);
    h.input_mut().events.push(down(Key::ArrowDown));
    h.run_steps(5);
    assert!(marks(&h, "new 26"));
    jump(&mut h);
    let row = workspace(&project, "newest");
    h.state_mut().workspaces.insert(0, row);
    h.run_steps(5);
    assert!(marks(&h, "new 25"));
    Ok(())
}

#[test]
fn a_key_is_for_the_card_that_was_marked_when_it_was_pressed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let opens = |h: &mut Window, keys: &[Event]| {
        h.input_mut().events.extend_from_slice(keys);
        h.run_steps(3);
        match h.state_mut().next.take() {
            Some(Navigation::Workspace(path) | Navigation::Open(_, path)) => {
                Some(path.file_name().unwrap().to_str().unwrap().to_owned())
            }
            Some(_) => panic!("something else was opened"),
            None => None,
        }
    };
    let (next, enter) = (down(Key::ArrowDown), down(Key::Enter));
    let (let_go, entered) = (up(Key::ArrowDown), up(Key::Enter));
    // All in one frame, as when the window was busy.
    mark(&mut h, 0);
    let keys = [next.clone(), let_go.clone(), next.clone(), let_go.clone()];
    let keys = [&keys[..], &[enter.clone(), entered.clone(), next.clone()]].concat();
    assert_eq!(opens(&mut h, &keys).as_deref(), Some("first 2"));
    assert_eq!(marked(&h), None);
    h.input_mut().events.push(let_go.clone());
    h.run_steps(1);
    // A card that was not in view then is not opened, but comes into view.
    mark(&mut h, 0);
    let keys = [up(Key::ArrowUp), down(Key::ArrowUp), enter.clone(), entered];
    assert_eq!(opens(&mut h, &keys), None);
    assert!(marks(&h, "last 7"));
    // A key that is still held down since it was pressed for something else does nothing.
    h.state_mut().list_cursor = None;
    assert_eq!(opens(&mut h, std::slice::from_ref(&enter)), None);
    mark(&mut h, 1);
    assert_eq!(opens(&mut h, std::slice::from_ref(&enter)), None);
    assert_eq!(marked(&h).as_deref(), Some("first 1"));
    h.input_mut().events.push(up(Key::Enter));
    h.run_steps(1);
    // Nor is the workspace opened that takes the place of one that went in the same moment.
    h.state_mut().workspaces.remove(1);
    assert_eq!(opens(&mut h, &[enter]), None);
    assert_eq!(marked(&h), None);
    // An arrow goes past one that went in the same moment.
    mark(&mut h, 1);
    h.state_mut().workspaces.remove(2);
    press(&mut h, Key::ArrowDown);
    assert!(marks(&h, "first 4"));
    // The command that deletes comes before the list: it waits for an arrow beside it.
    mark(&mut h, 1);
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::DeleteWorkspace);
    assert!(h.state_mut().removal.take().is_some());
    ctx.input_mut(|i| i.events.push(next));
    h.state_mut().run_command(&ctx, Command::DeleteWorkspace);
    assert!(h.state().removal.is_none());
    Ok(())
}

#[test]
fn a_screen_reader_hears_the_marked_card_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = list(root.path())?;
    let said = |h: &Window| -> Vec<String> {
        h.query_all_by(|node| node.live() != Live::Off)
            .filter_map(|node| node.accesskit_node().value())
            .collect()
    };
    assert_eq!(said(&h), [""; 0]);
    mark(&mut h, 1);
    assert_eq!(said(&h), ["first 1, in first"]);
    // What happens to it while the user is elsewhere is told when they come to it again.
    let path = h.state().card_order[1].1.clone();
    h.state_mut().metadata.entry(path).or_default().unread = true;
    h.run_steps(2);
    h.get_by_label("first 1, unread");
    assert_eq!(said(&h), ["first 1, in first"]);
    press(&mut h, Key::ArrowDown);
    assert_eq!(said(&h), ["first 2"]);
    press(&mut h, Key::ArrowUp);
    assert_eq!(said(&h), ["first 1, unread"]);
    press(&mut h, Key::End);
    assert_eq!(said(&h), ["last 7, in last"]);
    press(&mut h, Key::Escape);
    assert_eq!(said(&h), [""; 0]);
    Ok(())
}
