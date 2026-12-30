use super::super::{Pane, agent_docs, general};
use crate::{Desktop, tests::window};
use eframe::egui::{Color32, Event, OutputCommand, Pos2, Shape, vec2};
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
    h.set_size(vec2(width, 8000.0));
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
    s.notify_sound = "bong".into();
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
            // Drawn only with overrides, or with several projects.
            if ["Reset shortcuts", "Project name"].contains(name) {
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

/// The other way round: a row nobody listed could not be found. A row's name is drawn at 14
/// points at the left edge of its card.
#[test]
fn the_search_lists_every_row_that_is_drawn() -> io::Result<()> {
    fn names(shape: &Shape, weak: Color32, found: &mut Vec<(f32, String)>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|s| names(s, weak, found)),
            Shape::Text(text) if !text.galley.text().is_empty() => {
                let format = &text.galley.job.sections[0].format;
                if format.font_id == crate::theme::sans(14.0) && format.color != weak {
                    found.push((text.pos.x, text.galley.text().to_owned()));
                }
            }
            _ => {}
        }
    }
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    let weak = h.ctx.style().visuals.weak_text_color();
    let mut drawn = vec![];
    for pane in Pane::all() {
        open(&mut h, pane);
        let mut found = vec![];
        for clipped in &h.output().shapes {
            names(&clipped.shape, weak, &mut found);
        }
        drawn.extend(found.into_iter().map(|(x, name)| (pane, x, name)));
    }
    let edge = drawn.iter().find(|row| row.2 == "Terminal attention");
    let edge = edge.unwrap().1;
    drawn.retain(|row| (row.1 - edge).abs() < 1.0);
    let rows = drawn.len();
    let mut missing = vec![];
    for (pane, _, name) in drawn {
        // Not settings: the version, a value, the tools and apps, the quick commands themselves.
        let other = name.starts_with("Ruca ")
            || name.ends_with('%')
            || name.contains(" CLI · ")
            || crate::sidebar::editors()
                .iter()
                .any(|(app, _)| *app == name)
            || pane == Pane::QuickCommands;
        if !other && !pane.settings().contains(&name.as_str()) {
            missing.push((pane.title(), name));
        }
    }
    assert!(rows > 80, "only {rows} rows were recognized");
    assert!(missing.is_empty(), "{missing:#?}");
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
                rect.x1 <= 744.0 || rect.x0 < 280.0 || rect.y0 > 7960.0,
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
    let page = h.state().project_page(project.clone());
    h.state_mut().settings_project = Some(page);
    h.run_steps(6);
    inside(&h, "Project");
    let page = repository_page(&h, project);
    h.state_mut().settings_project = Some(page);
    h.run_steps(6);
    h.get_by_label("Sync now");
    inside(&h, "Repository");
    Ok(())
}

/// The page of a project as it would be for a fork on GitHub, with a folder of its own whose
/// whole path takes more than one line of a narrow window.
fn repository_page(
    h: &Harness<'_, Desktop>,
    project: crate::Project,
) -> crate::sidebar::ProjectPage {
    let mut page = h.state().project_page(project);
    page.project.kind = ruca_workspace::ProjectKind::Git;
    page.location = "a-long-name/".repeat(3);
    let fork = ruca_workspace::index::remote::Fork {
        upstream: "upstream-organization/repository".into(),
        origin: "me/repository".into(),
    };
    page.fork = super::super::fork_sync::Look::Fork(fork, false);
    page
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
    // Missing agents have their own install action. Nothing starts on this page.
    h.get_by_label("Install openclaude");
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

/// A hint disappears with the first letter and a label beside a field is not tied to it.
#[test]
fn every_field_and_slider_has_a_name() -> io::Result<()> {
    use eframe::egui::accesskit::Role;
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    let mut nameless = vec![];
    // Every section, then the project's page.
    for pane in Pane::all().map(Some).chain([None]) {
        if let Some(pane) = pane {
            open(&mut h, pane);
        } else {
            let project = h.state().projects[0].clone();
            let mut page = repository_page(&h, project);
            page.presets.push(Default::default());
            h.state_mut().settings_project = Some(page);
            h.run_steps(6);
        }
        if let Some(folded) = match pane {
            Some(Pane::Agents) => Some("Details"),
            Some(Pane::Git) => Some("Action recipes"),
            _ => None,
        } {
            h.get_all_by_label(folded).next().unwrap().click();
            h.run_steps(12);
        }
        for role in [Role::TextInput, Role::MultilineTextInput, Role::Slider] {
            for node in h.query_all(By::new().role(role)) {
                let node = node.accesskit_node();
                let named = node.label().is_some_and(|name| !name.trim().is_empty());
                if !named {
                    nameless.push(format!(
                        "{:?}: {role:?} {:?}",
                        pane.map(Pane::title),
                        node.placeholder()
                    ));
                }
            }
        }
    }
    assert!(nameless.is_empty(), "{nameless:#?}");
    Ok(())
}

#[test]
fn diagnostics_are_read_off_the_ui_thread() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    h.state_mut().settings_pane = Pane::Advanced;
    h.step();
    assert!(h.state().diagnosing.is_some() && h.state().diagnostics.is_none());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    while h.state().diagnostics.is_none() {
        assert!(std::time::Instant::now() < deadline, "no diagnostics");
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step();
    }
    h.step();
    assert!(h.query_by_label("Checking…").is_none());
    assert!(!h.state().diagnostics.as_ref().unwrap().2.is_empty());
    Ok(())
}

#[test]
fn a_quick_command_is_deleted_only_after_it_is_confirmed() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    open(&mut h, Pane::QuickCommands);
    for (answer, left) in [("Cancel", 1), ("Delete", 0)] {
        h.get_by_label("Delete").click();
        h.run_steps(4);
        h.get_by_label_contains("This quick command will be removed");
        let button = h.get_all_by_label(answer).last().unwrap();
        button.click();
        h.run_steps(4);
        assert_eq!(h.state().settings.quick_commands.len(), left, "{answer}");
    }
    Ok(())
}

#[test]
fn the_default_shell_keeps_the_typed_one_for_a_change_back() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    h.state_mut().settings.terminal_shell = "/opt/fish".into();
    open(&mut h, Pane::Terminal);
    h.get_by_label("Default shell").click();
    h.run_steps(3);
    assert!(h.state().settings.terminal_shell.is_empty());
    assert!(h.query_by_label("Custom shell program").is_none());
    h.get_by_label("Custom shell").click();
    h.run_steps(3);
    assert_eq!(h.state().settings.terminal_shell, "/opt/fish");
    // Emptied to type another one, the field stays.
    h.get_by_label("Custom shell program").click();
    h.run_steps(2);
    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::A);
    h.key_press(eframe::egui::Key::Backspace);
    h.run_steps(3);
    assert!(h.state().settings.terminal_shell.is_empty());
    h.input_mut().events.push(Event::Text("/bin/sh".into()));
    h.run_steps(3);
    assert_eq!(h.state().settings.terminal_shell, "/bin/sh");
    Ok(())
}

#[test]
fn the_git_name_the_totals_and_imported_themes_are_read_off_the_ui_thread() -> io::Result<()> {
    use crate::{job::Job, terminal_themes::CustomTheme};
    let tmp = tempfile::tempdir()?;
    let mut h = settings(tmp.path(), 1200.0)?;
    assert!(h.state().reading_username.is_some());
    h.state_mut().settings_pane = Pane::Stats;
    h.step();
    assert!(h.state().reading_stats.is_some() && h.state().stats.is_none());
    let theme = CustomTheme {
        name: "Mine".into(),
        palette: crate::terminal_themes::BUILT_IN[0].palette(),
    };
    let job = Job::start(&h.ctx, move || Ok(vec![theme]));
    h.state_mut().importing_themes = Some(job);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    // The themes are taken although their page is not opened again.
    for pane in [Pane::Stats, Pane::Git, Pane::Appearance] {
        h.state_mut().settings_pane = pane;
        while match pane {
            Pane::Stats => h.query_by_label("Agents spawned").is_none(),
            Pane::Git => h.state().git_username.is_none(),
            _ => h.state().importing_themes.is_some(),
        } {
            assert!(std::time::Instant::now() < deadline, "{}", pane.title());
            std::thread::sleep(std::time::Duration::from_millis(20));
            h.step();
        }
        h.run_steps(3);
    }
    assert!(h.state().importing_themes.is_none());
    assert_eq!(h.state().settings.custom_terminal_themes[0].name, "Mine");

    // And quitting waits for them.
    let late = CustomTheme {
        name: "Late".into(),
        palette: crate::terminal_themes::BUILT_IN[0].palette(),
    };
    let job = Job::start(&h.ctx, move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        Ok(vec![late])
    });
    h.state_mut().importing_themes = Some(job);
    let ctx = h.ctx.clone();
    h.state_mut().window_writes.remember_context(&ctx);
    h.state_mut().finish_window_writes();
    let (saved, _) = crate::state::Saved::load(h.state().store.profile_dir());
    assert_eq!(saved.settings.custom_terminal_themes[1].name, "Late");
    Ok(())
}
