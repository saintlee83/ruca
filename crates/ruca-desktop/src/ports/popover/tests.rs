use super::*;
use crate::Store;
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs, io,
    time::{Duration, Instant},
};

fn port(port: u16, path: &Path) -> Listener {
    Listener {
        pid: port.into(),
        port,
        address: "127.0.0.1".into(),
        cwd: path.to_owned(),
    }
}

#[test]
fn ports_belong_to_the_most_specific_workspace_and_external_ports_are_not_counted() {
    let parent = Path::new("repo");
    let child = parent.join("worktrees").join("second");
    let rows = [
        port(5000, &child.join("api")),
        port(4000, parent),
        port(7777, Path::new("repo2")),
    ];
    let others = [child.clone(), child.clone(), parent.to_owned()];
    let list = List::new(&rows, parent, &others);
    assert_eq!(list.count, 2);
    assert_eq!(list.groups.len(), 2);
    assert_eq!(list.groups[0].root, parent);
    assert_eq!(list.groups[0].rows[0].port, 4000);
    assert_eq!(list.groups[1].root, child);
    assert_eq!(list.groups[1].rows[0].port, 5000);
    assert_eq!(list.external[0].port, 7777);
}

type Window = Harness<'static, Desktop>;

fn fixture(root: &Path) -> io::Result<Window> {
    let store = Store::new(root.join("profile"));
    fs::create_dir_all(root.join("Garden"))?;
    store.add(&root.join("Garden"))?;
    let mut app = Desktop::new(store)?;
    app.settings.links_in_ruca = Some(false);
    let current = app.workspace.clone().unwrap();
    app.ports.select_root(&current);
    app.ports.listed = vec![port(3300, &current), port(7700, root)];
    app.ports.names.insert(3300, "Example".into());
    // The fixture must never observe real listeners.
    app.ports.read = Some(Instant::now() + Duration::from_secs(3600));
    app.right_sidebar_open = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200., 690.))
        .build_state(|ctx, app: &mut Desktop| app.status_bar(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok(h)
}

#[test]
fn clicking_the_count_opens_a_popover_and_only_explicit_panel_navigation_opens_the_sidebar()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    h.get_by_label("Ports 1").click();
    h.run_steps(5);
    assert!(!h.state().right_sidebar_open);
    h.get_by_label(":3300");
    assert!(h.query_by_label(":7700").is_none());
    h.get_by_label("External (1)").click();
    h.run_steps(13);
    h.get_by_label(":7700");
    h.get_by_label("Copy address for port 3300").click();
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(
                "http://localhost:3300".into()
            ))
    );
    h.run_steps(3);
    h.get_by_label("Open Ports panel").click();
    h.run_steps(3);
    assert!(h.state().right_sidebar_open);
    assert!(h.state().activity == crate::right_sidebar::Activity::Ports);
    assert!(h.state().ports.job.is_none());
    Ok(())
}

/// The panel alone, with one listener on 3300.
fn panel(root: &Path) -> io::Result<Window> {
    let app = std::mem::replace(
        fixture(root)?.state_mut(),
        Desktop::new(Store::new(root.join("unused")))?,
    );
    let mut h = Harness::builder()
        .with_size(egui::vec2(600., 500.))
        .build_state(
            |ctx, app: &mut Desktop| {
                egui::CentralPanel::default().show(ctx, |ui| app.ports_panel(ui));
            },
            app,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok(h)
}

#[test]
fn the_panel_opens_a_port_where_links_open() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path())?;
    h.get_by_label("Port 3300").click();
    h.run_steps(1);
    assert!(h.output().platform_output.commands.iter().any(
        |c| matches!(c, egui::OutputCommand::OpenUrl(url) if url.url == "http://localhost:3300")
    ));
    Ok(())
}

#[test]
fn an_open_menu_stays_with_its_listener_when_a_scan_finds_another() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path())?;
    h.get_by_label("Port 3300").click_secondary();
    h.run_steps(3);
    let current = h.state().workspace.clone().unwrap();
    let above = port(2200, &current);
    h.state_mut().ports.listed.insert(0, above);
    h.run_steps(2);
    h.get_by_label("Stop Process").click();
    h.run_steps(3);
    assert_eq!(h.state().ports.stopping.as_ref().unwrap().port, 3300);
    Ok(())
}

#[test]
fn the_stop_question_stays_when_the_list_empties() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path())?;
    let ports = &mut h.state_mut().ports;
    ports.stopping = ports.listed.first().cloned();
    ports.listed.clear();
    h.run_steps(3);
    h.get_by_label("Stop Process?");
    h.get_by_label("Cancel");
    Ok(())
}

#[test]
fn the_stop_question_offers_no_choice_it_does_not_keep() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = panel(root.path())?;
    let ports = &mut h.state_mut().ports;
    ports.stopping = ports.listed.first().cloned();
    h.run_steps(3);
    h.get_by_label("Stop Process?");
    assert!(h.query_by_label("Don't ask again").is_none());
    Ok(())
}

#[test]
fn a_minimized_window_does_not_scan() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"));
    let mut ports = Ports::default();
    ports.select_root(root.path());
    let ctx = egui::Context::default();
    let mut input = egui::RawInput::default();
    input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .minimized = Some(true);
    let _ = ctx.run(input, |ctx| ports.refresh(ctx, &store, false, true));
    assert!(ports.job.is_none() && ports.read.is_none());
    Ok(())
}

#[test]
fn details_and_open_target_the_selected_loopback_url_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    h.state_mut().page = crate::Page::Settings;
    h.get_by_label("Ports 1").click();
    h.run_steps(4);
    h.get_by_label(":3300").click();
    h.run_steps(1);
    assert!(h.output().platform_output.commands.iter().any(
        |c| matches!(c,egui::OutputCommand::OpenUrl(url) if url.url=="http://localhost:3300")
    ));
    h.run_steps(4);
    assert!(!h.state().right_sidebar_open);
    assert!(h.state().page == crate::Page::Settings);
    h.get_by_label("Ports 1").click();
    h.run_steps(4);
    h.get_by_label("Show details for port 3300").click();
    h.run_steps(3);
    assert!(h.state().right_sidebar_open);
    assert_eq!(h.state().ports.details.as_ref().unwrap().port, 3300);
    assert!(h.state().ports.stopping.is_none() && h.state().ports.job.is_none());
    Ok(())
}

#[test]
fn the_details_of_a_port_in_a_deep_folder_fit_a_small_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = std::mem::replace(
        fixture(root.path())?.state_mut(),
        Desktop::new(Store::new(root.path().join("unused")))?,
    );
    let deep: std::path::PathBuf = ["a-folder-with-a-rather-long-name"; 12].iter().collect();
    app.ports.details = Some(port(3300, &root.path().join(deep)));
    let mut h = Harness::new_state(
        |ctx, app: &mut Desktop| {
            egui::CentralPanel::default().show(ctx, |ui| app.ports_panel(ui));
        },
        app,
    );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    controls::dialog_tests::fits_small(&mut h, "Close");
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn opening_an_embedded_port_from_an_app_page_returns_to_the_browser_tab() -> io::Result<()> {
    for (page, preference) in [
        (crate::Page::Settings, None),
        (crate::Page::Tasks, Some(true)),
    ] {
        let root = tempfile::tempdir()?;
        let mut h = fixture(root.path())?;
        h.state_mut().page = page;
        h.state_mut().settings.links_in_ruca = preference;
        h.get_by_label("Ports 1").click();
        h.run_steps(4);
        h.get_by_label(":3300").click();
        h.run_steps(3);
        assert!(h.state().page == crate::Page::Workbench);
        assert!(h.state_mut().browser.wants_front());
        assert!(
            h.state()
                .browser
                .address()
                .is_some_and(|url| url.contains("localhost:3300"))
        );
        assert!(!h.state().right_sidebar_open);
    }
    Ok(())
}

#[test]
fn the_keyboard_reaches_every_action_of_a_port() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = std::mem::replace(
        fixture(root.path())?.state_mut(),
        Desktop::new(Store::new(root.path().join("unused")))?,
    );
    app.right_sidebar_open = true;
    app.activity = crate::right_sidebar::Activity::Ports;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200., 690.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    // The menu's entry `down` rows below the first.
    let choose = |h: &mut Window, down: usize| {
        h.get_by_label("Port 3300").focus();
        h.run_steps(3);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
        h.run_steps(5);
        for _ in 0..down {
            h.key_press(egui::Key::ArrowDown);
            h.run_steps(3);
        }
        // Released a frame later, which would leave none of the press's commands.
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    };
    choose(&mut h, 0);
    let opened = |c: &egui::OutputCommand| matches!(c, egui::OutputCommand::OpenUrl(url) if url.url == "http://localhost:3300");
    assert!(h.output().platform_output.commands.iter().any(opened));
    h.run_steps(5);
    choose(&mut h, 1);
    let copied = egui::OutputCommand::CopyText("http://localhost:3300".into());
    assert!(h.output().platform_output.commands.contains(&copied));
    h.run_steps(5);
    choose(&mut h, 4);
    h.run_steps(5);
    h.get_by_label("Stop Process?");
    assert_eq!(h.state().ports.stopping.as_ref().unwrap().port, 3300);
    Ok(())
}
