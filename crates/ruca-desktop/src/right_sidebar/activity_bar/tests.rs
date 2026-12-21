use super::*;
use crate::{Store, state::Settings};
use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};

fn keys(items: &[Item]) -> Vec<&'static str> {
    items.iter().map(|i| i.4).collect()
}

#[test]
fn a_narrow_strip_keeps_the_active_icon_and_keyboard_access_to_a_hidden_tab() {
    let mut settings: Settings = serde_json::from_str("{}").unwrap();
    assert!(!settings.activity_bar_side);
    let top = LayoutItems::new(&settings, items(true), Activity::Ports, false, 3);
    assert_eq!(keys(&top.strip), ["explorer", "ports"]);
    assert_eq!(keys(&top.overflow), ["agents", "source-control", "checks"]);
    settings.activity_hidden = vec!["ports".to_owned()];
    for side in [false, true] {
        let bar = LayoutItems::new(&settings, items(true), Activity::Ports, side, 8);
        assert_eq!(
            keys(&bar.strip),
            ["explorer", "agents", "source-control", "checks"]
        );
        assert_eq!(keys(&bar.overflow), ["ports"]);
    }
    settings
        .activity_hidden
        .extend(["agents".into(), "explorer".into()]);
    let folder = LayoutItems::new(&settings, items(false), Activity::Explorer, true, 8);
    assert!(folder.strip.is_empty());
    assert_eq!(keys(&folder.overflow), ["explorer"]);
}

type Window = Harness<'static, Desktop>;

fn window(root: &Path) -> io::Result<Window> {
    let project = root.join("Project");
    std::fs::create_dir_all(&project)?;
    std::fs::write(project.join("file.txt"), "sample")?;
    let store = Store::new(root.join("profile"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    app.activity = Activity::Explorer;
    app.right_sidebar_open = true;
    let mut h = Harness::builder().with_size(vec2(900., 600.)).build_state(
        |ctx, app: &mut Desktop| {
            if app.right_sidebar_open {
                app.right_sidebar(ctx);
            }
        },
        app,
    );
    crate::configure_style(&h.ctx);
    h.run_steps(5);
    Ok(h)
}

fn menu(h: &mut Window, label: &str) {
    let pos = h.get_by_role_and_label(Role::Button, label).rect().center();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Secondary,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(3);
    h.get_by_label("Activity Bar Position");
}

fn choose(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(5);
}

#[test]
fn switching_orientation_keeps_panel_width_and_moves_the_active_choice_to_its_neighbour_on_hide()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = window(tmp.path())?;
    let button =
        |h: &Window, label: &str| h.get_by_role_and_label(Role::Button, label).rect().center();
    let before = button(&h, "Toggle right sidebar");
    assert_eq!(button(&h, "Explorer").y, button(&h, "Agents").y);
    menu(&mut h, "Explorer");
    h.get_by_label("Move right");
    choose(&mut h, "Side");
    assert!(h.state().settings.activity_bar_side);
    let after = button(&h, "Toggle right sidebar");
    assert!((before.x - after.x - 40.0).abs() < 1.);
    assert_eq!(button(&h, "Explorer").x, button(&h, "Agents").x);
    assert!(button(&h, "Explorer").y < button(&h, "Agents").y);
    h.get_by_label("EXPLORER");
    menu(&mut h, "Explorer");
    choose(&mut h, "Move down");
    assert!(button(&h, "Explorer").y > button(&h, "Agents").y);
    menu(&mut h, "Explorer");
    h.get_by_label("Move up");
    choose(&mut h, "Hide");
    assert!(h.state().activity == Activity::Ports);
    h.get_by_label("PORTS");
    let restored: Settings = serde_json::from_str(&serde_json::to_string(&h.state().settings)?)?;
    assert!(restored.activity_bar_side);
    assert_eq!(restored.activity_hidden, ["explorer"]);
    assert_eq!(
        restored.activity_order,
        ["agents", "explorer", "source-control", "checks", "ports"]
    );
    menu(&mut h, "Agents");
    choose(&mut h, "Show Explorer");
    menu(&mut h, "Agents");
    choose(&mut h, "Reset tab order");
    assert!(h.state().settings.activity_bar_side);
    assert!(button(&h, "Explorer").y < button(&h, "Agents").y);
    menu(&mut h, "Agents");
    choose(&mut h, "Top");
    assert!(!h.state().settings.activity_bar_side);
    assert_eq!(button(&h, "Toggle right sidebar"), before);
    assert!(h.state().activity == Activity::Ports);
    choose(&mut h, "Toggle right sidebar");
    assert!(!h.state().right_sidebar_open);
    Ok(())
}

#[test]
fn a_drag_uses_the_active_orientation_and_preserves_the_open_panel() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = window(tmp.path())?;
    for side in [false, true] {
        if side {
            menu(&mut h, "Explorer");
            choose(&mut h, "Side");
        }
        let start = h
            .get_by_role_and_label(Role::Button, "Explorer")
            .rect()
            .center();
        let end = h
            .get_by_role_and_label(Role::Button, "Agents")
            .rect()
            .center();
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        for event in [
            egui::Event::PointerMoved(start),
            press(start, true),
            egui::Event::PointerMoved(start.lerp(end, 0.4)),
            egui::Event::PointerMoved(end),
            press(end, false),
        ] {
            h.input_mut().events.push(event);
            h.step();
        }
        h.run_steps(3);
        let explorer = h
            .get_by_role_and_label(Role::Button, "Explorer")
            .rect()
            .center();
        let agents = h
            .get_by_role_and_label(Role::Button, "Agents")
            .rect()
            .center();
        assert!(if side {
            explorer.y < agents.y
        } else {
            explorer.x > agents.x
        });
        assert!(h.state().activity == Activity::Explorer);
    }
    Ok(())
}

#[test]
fn moving_icons_leaves_unavailable_hidden_and_overflow_slots_in_place() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = window(tmp.path())?;
    let app = h.state_mut();
    app.settings.activity_hidden.push("agents".into());
    let top = LayoutItems::new(&app.settings, items(true), Activity::Ports, false, 3);
    top.apply(app, Edit::Move("explorer", "ports"));
    assert_eq!(
        app.settings.activity_order,
        ["ports", "agents", "source-control", "checks", "explorer"]
    );
    let folder = LayoutItems::new(&app.settings, items(false), Activity::Explorer, true, 12);
    folder.apply(app, Edit::Move("explorer", "ports"));
    assert_eq!(
        app.settings.activity_order,
        ["explorer", "agents", "source-control", "checks", "ports"]
    );
    folder.apply(app, Edit::Hide("ports"));
    let only = LayoutItems::new(&app.settings, items(false), Activity::Explorer, true, 12);
    only.apply(app, Edit::Hide("explorer"));
    assert_eq!(app.settings.activity_hidden, ["agents", "ports"]);
    Ok(())
}
