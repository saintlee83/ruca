use super::super::{Pane, agent_docs, general};
use crate::{Desktop, tests::window};
use eframe::egui::{Event, OutputCommand, Pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{By, NodeT, Queryable},
};
use ruca_terminal::agents::supported;
use std::io;

/// Settings with everything that is only drawn for some choices.
fn settings<'a>(profile: &std::path::Path, width: f32) -> io::Result<Harness<'a, Desktop>> {
    let mut h = window(profile)?;
    let bin = profile.join("bin");
    std::fs::create_dir(&bin)?;
    for name in ["claude", "mcode"] {
        let file = bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, "")?;
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    }
    crate::configure_style(&h.ctx);
    // Tall enough for every row of a page to be in view.
    h.set_size(vec2(width, 6000.0));
    let app = h.state_mut();
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    assert_eq!(app.installed_agents.len(), 2);
    app.agents = app.installed_agents.clone();
    app.agent_preferences.default_tui_agent = Some("claude".into());
    let s = &mut app.settings;
    s.agents_open_as = "per-agent".into();
    let env = vec![("NOT-A-NAME".to_owned(), "value".to_owned())];
    s.agent_env.insert("claude".into(), env);
    s.cache_timer = true;
    s.sidebar_tinted = true;
    s.autosave = true;
    s.terminal_shell = "/bin/zsh".into();
    s.quick_commands.push(crate::state::QuickCommand {
        label: "Dev server".into(),
        ..Default::default()
    });
    app.page = crate::Page::Settings;
    h.run_steps(3);
    Ok(h)
}

fn open(h: &mut Harness<'_, Desktop>, pane: Pane) {
    h.state_mut().settings_pane = pane;
    for _ in 0..12 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn the_search_lands_on_every_setting_it_lists() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    for pane in Pane::all() {
        open(&mut h, pane);
        for name in pane.settings() {
            // Drawn only with overrides, and only on macOS.
            if *name == "Reset shortcuts" || *name == "Option as Alt" && !cfg!(target_os = "macos")
            {
                continue;
            }
            h.state_mut().settings_sub = general::destination(pane, name);
            h.state_mut().settings_target = Some(((*name).to_owned(), None));
            h.run_steps(2);
            let landed = matches!(h.state().settings_target, Some((_, Some(_))));
            assert!(landed, "{} › {name}", pane.title());
        }
    }
    Ok(())
}

#[test]
fn a_narrow_window_cuts_no_row_off() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 760.0)?;
    let inside = |h: &Harness<'_, Desktop>, page: &str| {
        // Neither the navigation on the left nor the status bar at the bottom.
        for node in h.query_all(By::new()) {
            let access = node.accesskit_node();
            let Some(rect) = access.bounding_box() else {
                continue;
            };
            assert!(
                rect.x1 <= 744.0 || rect.x0 < 280.0 || rect.y0 > 5960.0,
                "{page}: {:?} {:?} reaches {rect:?}",
                access.label(),
                access.value(),
            );
        }
    };
    for pane in Pane::all() {
        open(&mut h, pane);
        if pane == Pane::Agents {
            let details = h.get_all_by_label("Details").next().unwrap();
            details.click();
            h.run_steps(12);
            h.get_by_label("Not a variable name");
        }
        inside(&h, pane.title());
    }
    let project = h.state().projects[0].clone();
    let page = h.state().project_page(project);
    h.state_mut().settings_project = Some(page);
    h.run_steps(6);
    inside(&h, "Project");
    Ok(())
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: eframe::egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }
}

#[test]
fn agents_that_are_not_installed_lead_to_their_own_page() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    open(&mut h, Pane::Agents);
    h.get_by_label("Available to install");
    // What is installed is not offered, and nothing here installs an agent.
    for absent in ["claude docs", "minimax-code docs", "Install"] {
        assert!(h.query_by_label(absent).is_none(), "{absent}");
    }
    let at: Pos2 = h.get_by_label("openclaude docs").rect().center();
    let mut opened = None;
    for event in [Event::PointerMoved(at), button(at, true), button(at, false)] {
        h.input_mut().events.push(event);
        h.step();
        let commands = &h.output().platform_output.commands;
        opened = opened.or(commands.iter().find_map(|c| match c {
            OutputCommand::OpenUrl(open) => Some(open.url.clone()),
            _ => None,
        }));
    }
    assert_eq!(opened.as_deref(), Some("https://openclaude.gitlawb.com/"));
    Ok(())
}

#[test]
fn every_agent_page_is_of_an_agent_ruca_can_start() {
    for (index, (id, page)) in agent_docs::PAGES.iter().enumerate() {
        assert!(supported(id), "{id}");
        assert!(page.starts_with("https://"), "{id}");
        assert!(
            agent_docs::PAGES[..index]
                .iter()
                .all(|(other, _)| other != id)
        );
    }
}
