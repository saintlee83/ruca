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
