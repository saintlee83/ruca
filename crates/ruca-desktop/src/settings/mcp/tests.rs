use crate::{Desktop, Page, tests::window};
use eframe::egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs, io,
    time::{Duration, Instant},
};

fn until(h: &mut Harness<'_, Desktop>, what: &str, done: impl Fn(&Harness<'_, Desktop>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(h) {
        assert!(Instant::now() < deadline, "{what}: {:?}", h.state().error);
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
}

#[test]
fn a_project_s_configs_are_listed_opened_and_the_first_one_created() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.set_size(vec2(1200.0, 3000.0));
    let project = h.state().projects[0].clone();
    let config = project.path.join(".mcp.json");
    let show = |h: &mut Harness<'_, Desktop>| {
        let page = h.state().project_page(project.clone());
        h.state_mut().page = Page::Settings;
        h.state_mut().settings_project = Some(page);
        until(h, "the configs are read", |h| {
            h.query_by_label_contains(" detected · ").is_some()
        });
    };
    show(&mut h);
    h.get_by_label("0 detected · 0 servers");
    h.get_by_label("Checked: .mcp.json, .cursor/mcp.json, .claude.json, .claude/mcp.json");
    h.get_by_label("Add MCP config").click();
    h.run_steps(2);
    assert!(!config.exists());
    h.get_by_label("Create empty config").click();
    until(&mut h, "the new config opens", |h| {
        h.state().page == Page::Workbench
    });
    let explorer = h.state().explorer.as_ref().unwrap();
    assert!(
        explorer
            .documents
            .iter()
            .any(|d| d.path.ends_with(".mcp.json"))
    );

    fs::write(
        &config,
        r#"{"mcpServers":{"docs":{"command":"docs-mcp","env":{"TOKEN":"hidden"}}}}"#,
    )?;
    fs::write(project.path.join(".claude.json"), "{")?;
    show(&mut h);
    h.get_by_label("2 detected · 1 server");
    h.get_by_label("docs");
    h.get_by_label("docs-mcp");
    h.get_by_label("env: TOKEN");
    assert!(h.query_by_label_contains("hidden").is_none());
    h.get_by_label_contains("Invalid JSON");
    // With a config there, none is made.
    assert!(h.query_by_label("Add MCP config").is_none());
    h.get_by_label("Open .mcp.json").click();
    until(&mut h, "the config opens", |h| {
        h.state().page == Page::Workbench
    });
    assert_eq!(h.state().error, None);
    Ok(())
}
