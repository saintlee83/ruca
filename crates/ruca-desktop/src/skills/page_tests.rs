use super::*;
use crate::Page;
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

type Window = Harness<'static, Desktop>;

/// The Skills page over a home folder with the Claude skills `pdf` and `docs`.
fn fixture(root: &Path) -> io::Result<Window> {
    let home = root.join("home");
    for name in ["pdf", "docs"] {
        let folder = home.join(".claude/skills").join(name);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Reads {name}\n---\n"),
        )?;
    }
    let mut h = crate::tests::window(root)?;
    h.state_mut().skills.own.home = Some(home);
    h.state_mut().page = Page::Skills;
    until(&mut h, |h| h.query_by_label("2 skills").is_some());
    Ok(h)
}

fn until(h: &mut Window, ready: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        if ready(h) {
            return;
        }
        assert!(Instant::now() < deadline, "the page never got there");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A modal's row takes pointer presses, not accessibility clicks.
fn press(h: &mut Window, name: &str) {
    let pos = h.get_by_label(name).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run_steps(3);
}

#[test]
fn a_skill_is_added_to_another_agent_after_its_destination_is_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let dest = root.path().join("home/.codex/skills/pdf");
    press(&mut h, "Actions for pdf");
    press(&mut h, "Manage installs");
    until(&mut h, |h| {
        h.query_by_label("Add to Global · Codex").is_some()
    });
    crate::controls::dialog_tests::fits_small(&mut h, "Close");
    // It is in Claude's folder already.
    assert!(h.query_by_label("Add to Global · Claude").is_none());
    assert_eq!(h.query_all_by_label("Installed").count(), 1);
    press(&mut h, "Add to Global · Codex");
    let shown = ruca_workspace::canonical_path(root.path())?.join("home/.codex/skills/pdf");
    // Joined again, for the separators the system itself writes.
    let shown: PathBuf = shown.components().collect();
    h.get_by_label(&shown.display().to_string());
    assert!(!dest.exists());
    press(&mut h, "Copy here");
    until(&mut h, |h| h.query_all_by_label("Installed").count() == 2);
    assert!(dest.join("SKILL.md").is_file());
    assert!(h.query_by_label("Add to Global · Codex").is_none());
    // The list behind shows the copy too.
    until(&mut h, |h| h.query_by_label("3 skills").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().skills.installs.is_none());
    assert_eq!(h.state().page, Page::Skills);
    Ok(())
}

#[test]
fn a_different_skill_of_that_name_offers_no_add() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let other = root.path().join("home/.codex/skills/pdf");
    std::fs::create_dir_all(&other)?;
    std::fs::write(other.join("SKILL.md"), "mine")?;
    press(&mut h, "Actions for pdf");
    press(&mut h, "Manage installs");
    until(&mut h, |h| h.query_by_label("Other content").is_some());
    assert!(h.query_by_label("Add to Global · Codex").is_none());
    press(&mut h, "Add to project · Codex");
    press(&mut h, "Copy here");
    let copy = root.path().join("project/.codex/skills/pdf/SKILL.md");
    until(&mut h, |_| copy.is_file());
    assert_eq!(std::fs::read_to_string(other.join("SKILL.md"))?, "mine");
    Ok(())
}

#[test]
fn selected_skills_are_managed_together_and_escape_ends_the_selection() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    press(&mut h, "Select skills");
    press(&mut h, "Reads pdf");
    h.get_by_label("1 selected");
    press(&mut h, "Select docs");
    h.get_by_label("2 selected");
    press(&mut h, "Select docs");
    h.get_by_label("1 selected");
    // The keyboard reaches the box itself.
    for selected in ["2 selected", "1 selected"] {
        h.get_by_label("Select docs").focus();
        h.run_steps(2);
        h.key_press(egui::Key::Space);
        h.run_steps(3);
        h.get_by_label(selected);
    }
    // One that the search hides stays selected, with those found by the next one.
    h.state_mut().skills.search = "docs".into();
    h.run_steps(3);
    h.get_by_label("1 selected");
    press(&mut h, "Select all 1");
    h.get_by_label("2 selected");
    press(&mut h, "Manage installs");
    until(&mut h, |h| {
        h.query_by_label("Add to Global · Codex").is_some()
    });
    press(&mut h, "Add to Global · Codex");
    press(&mut h, "Copy here");
    until(&mut h, |h| {
        ["pdf", "docs"]
            .iter()
            .all(|name| h.query_all_by_label(&format!("{name}: Installed")).count() == 2)
    });
    for name in ["pdf", "docs"] {
        let copy = root.path().join("home/.codex/skills").join(name);
        assert!(copy.join("SKILL.md").is_file());
    }
    for (selecting, page) in [
        (true, Page::Skills),
        (false, Page::Skills),
        (false, Page::Workbench),
    ] {
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().skills.picked.is_some(), selecting);
        assert_eq!(h.state().page, page);
    }
    Ok(())
}

#[test]
fn a_plugin_s_skills_are_listed_apart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let (claude, plugin) = (root.path().join("home/.claude"), root.path().join("market"));
    std::fs::create_dir_all(claude.join("plugins"))?;
    std::fs::create_dir_all(plugin.join("skills/chart"))?;
    std::fs::write(plugin.join("skills/chart/SKILL.md"), "# Chart\n")?;
    std::fs::write(
        claude.join("settings.json"),
        r#"{"enabledPlugins":{"viz@market":true}}"#,
    )?;
    let installs =
        serde_json::json!({"plugins": {"viz@market": [{"scope": "user", "installPath": plugin}]}});
    std::fs::write(
        claude.join("plugins/installed_plugins.json"),
        installs.to_string(),
    )?;
    press(&mut h, "Refresh");
    until(&mut h, |h| h.query_by_label("3 skills").is_some());
    h.get_by_label("Plugin skills");
    h.get_by_label("Claude plugin · viz");
    Ok(())
}

#[test]
fn a_codex_plugin_s_skills_are_listed_and_open() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let codex = root.path().join("home/.codex");
    let plugin = codex.join("plugins/cache/market/viz/1.0.0");
    std::fs::create_dir_all(plugin.join("skills/chart"))?;
    std::fs::create_dir(plugin.join(".codex-plugin"))?;
    std::fs::write(plugin.join("skills/chart/SKILL.md"), "# Chart\n")?;
    std::fs::write(plugin.join(".codex-plugin/plugin.json"), "{}")?;
    std::fs::write(codex.join("config.toml"), "[plugins.\"viz@market\"]\n")?;
    press(&mut h, "Refresh");
    until(&mut h, |h| h.query_by_label("3 skills").is_some());
    h.get_by_label("Plugin skills");
    h.get_by_label("Codex plugin · viz");
    press(&mut h, "Actions for chart");
    press(&mut h, "View details");
    h.get_by_label("About this skill");
    h.get_by_label_contains("Plugin skill · Codex plugin · viz");
    Ok(())
}

#[test]
fn a_search_without_a_match_does_not_say_there_are_no_skills() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    h.state_mut().skills.search = "nothing like it".into();
    h.run_steps(3);
    h.get_by_label("No skill matches the current search and filters.");
    assert!(h.query_by_label("No skills found").is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_skill_that_cannot_be_read_is_named_on_the_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let broken = root.path().join("home/.claude/skills/broken");
    std::fs::create_dir(&broken)?;
    std::os::unix::fs::symlink("SKILL.md", broken.join("SKILL.md"))?;
    press(&mut h, "Refresh");
    until(&mut h, |h| {
        h.query_by_label_contains("Could not read ").is_some()
    });
    h.get_by_label("2 skills");
    Ok(())
}

#[test]
fn a_row_opens_by_keyboard_and_a_long_skill_shows_its_start() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let file = root.path().join("home/.claude/skills/pdf/SKILL.md");
    let text = std::fs::read_to_string(&file)?;
    let long = format!(
        "{text}Its first words\n\n<!--{}-->\n",
        "é".repeat(150 << 10)
    );
    std::fs::write(&file, long)?;
    h.get_by_label("Inspect skill: pdf").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    until(&mut h, |h| h.query_by_label("Its first words").is_some());
    h.get_by_label("About this skill");
    h.get_by_label_contains("Only the start is shown.");
    Ok(())
}

#[test]
fn escape_in_the_search_field_leaves_the_field_and_not_the_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    h.get_all_by_role(egui::accesskit::Role::TextInput)
        .last()
        .unwrap()
        .focus();
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().page, Page::Skills);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().page, Page::Workbench);
    Ok(())
}
