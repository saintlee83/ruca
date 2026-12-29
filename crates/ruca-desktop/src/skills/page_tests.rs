use super::*;
use crate::Page;
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

pub(super) type Window = Harness<'static, Desktop>;

/// The Skills page over a home folder with the Claude skills `pdf` and `docs`.
pub(super) fn fixture(root: &Path) -> io::Result<Window> {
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
    until(&mut h, |h| h.query_by_label("Global skills").is_some());
    Ok(h)
}

pub(super) fn until(h: &mut Window, ready: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        if ready(h) {
            // What came moves a dialog in the next frame, and a press before that misses.
            h.run_steps(2);
            return;
        }
        assert!(Instant::now() < deadline, "the page never got there");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A modal's row takes pointer presses, not accessibility clicks.
pub(super) fn press(h: &mut Window, name: &str) {
    let pos = h.get_by_label(name).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    // On its own: a dialog scrolls with a pointer that moves while it is pressed.
    h.step();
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
    h.get_by_label("Global · Claude, OpenCode");
    assert!(
        h.query_by_label_contains("Add to Global · Claude")
            .is_none()
    );
    assert_eq!(h.query_all_by_label("Installed").count(), 1);
    let middle = |label| h.get_by_label(label).rect().center().y;
    assert!((middle("Global · Codex") - middle("Add to Global · Codex")).abs() < 2.0);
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
fn the_buttons_under_a_skill_stay_apart_in_the_smallest_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    press(&mut h, "Inspect skill: pdf");
    until(&mut h, |h| h.query_by_label("About this skill").is_some());
    h.set_size(egui::vec2(380.0, 240.0));
    h.run_steps(5);
    let [manage, close] = ["Manage installs", "Close"].map(|name| h.get_by_label(name).rect());
    assert!(!manage.intersects(close), "{manage:?} {close:?}");
    assert!(h.ctx.screen_rect().contains_rect(close));
    Ok(())
}

#[test]
fn the_bar_of_a_selection_fits_a_narrow_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    h.state_mut().sidebar_open = false;
    press(&mut h, "Select skills");
    for size in [egui::vec2(640.0, 400.0), egui::vec2(360.0, 400.0)] {
        h.set_size(size);
        h.run_steps(5);
        h.get_by_label("Manage installs");
        crate::narrow_tests::tidy(&h, "Gemini");
    }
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

#[test]
fn a_workspace_below_the_top_shows_what_is_above_it_and_who_reads_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let repo = ruca_workspace::canonical_path(root.path())?;
    // The window's workspace is a folder of the repository then.
    std::fs::create_dir(repo.join(".git"))?;
    for (at, name) in [
        (".github/skills/deploy", "deploy"),
        ("project/.agents/skills/lint", "lint"),
        ("home/.gemini/skills/draw", "draw"),
    ] {
        let folder = repo.join(at);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("SKILL.md"), format!("---\nname: {name}\n---\n"))?;
    }
    press(&mut h, "Refresh");
    until(&mut h, |h| h.query_by_label("5 skills").is_some());
    let headings = ["Global skills", "project", &repo.display().to_string()];
    let tops = headings.map(|heading| {
        let found = h.get_all_by_label(heading).last().unwrap();
        found.rect().top()
    });
    assert!(tops.is_sorted(), "{tops:?}");
    h.get_by_label("Codex, Copilot, OpenCode, Gemini");
    assert_eq!(h.query_all_by_label("Claude, OpenCode").count(), 2);

    let shown = |h: &Window| -> Vec<_> {
        let names = ["deploy", "docs", "draw", "lint", "pdf"].into_iter();
        names
            .filter(|name| {
                h.query_by_label(&format!("Inspect skill: {name}"))
                    .is_some()
            })
            .collect()
    };
    for (agent, seen) in [
        ("Claude", &["docs", "pdf"][..]),
        ("Codex", &["lint"][..]),
        ("Copilot", &["deploy", "lint"][..]),
        ("OpenCode", &["docs", "lint", "pdf"][..]),
        ("Gemini", &["draw", "lint"][..]),
        ("All", &["deploy", "docs", "draw", "lint", "pdf"][..]),
    ] {
        press(&mut h, agent);
        assert_eq!(shown(&h), seen, "{agent}");
    }

    // Gemini gets it in the folder it shares with the others, not once more in its own.
    press(&mut h, "Actions for pdf");
    press(&mut h, "Manage installs");
    let shared = "Global · Codex, Copilot, OpenCode, Gemini";
    until(&mut h, |h| h.query_by_label(shared).is_some());
    assert!(h.query_by_label("Global · Gemini").is_none());
    press(&mut h, &format!("Add to {shared}"));
    press(&mut h, "Copy here");
    until(&mut h, |h| h.query_all_by_label("Installed").count() == 2);
    assert!(repo.join("home/.agents/skills/pdf/SKILL.md").is_file());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    // One in a folder without a row of its own says where it is.
    press(&mut h, "Actions for draw");
    press(&mut h, "Manage installs");
    until(&mut h, |h| h.query_by_label(shared).is_some());
    h.get_by_label_contains(".gemini");
    h.get_by_label_contains("read by Gemini.");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_folder_that_is_a_link_to_another_one_gets_one_copy_and_never_itself() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    let home = root.path().join("home");
    // Codex's folder is the shared one.
    let shared = home.join(".agents/skills");
    std::fs::create_dir_all(&shared)?;
    std::fs::create_dir(home.join(".codex"))?;
    std::os::unix::fs::symlink(&shared, home.join(".codex/skills"))?;
    // The project's leads into the skill that is copied.
    let project = root.path().join("project/.codex");
    std::fs::create_dir_all(&project)?;
    std::os::unix::fs::symlink(home.join(".claude/skills/pdf"), project.join("skills"))?;
    press(&mut h, "Actions for pdf");
    press(&mut h, "Manage installs");
    until(&mut h, |h| {
        h.query_by_label("Add to Global · Codex").is_some()
    });
    h.get_by_label_contains(".codex/skills leads out of the workspace");
    press(&mut h, "Add to Global · Codex");
    press(&mut h, "Copy here");
    until(&mut h, |h| h.query_all_by_label("Installed").count() == 3);
    assert_eq!(std::fs::read_dir(&shared)?.count(), 1);
    assert_eq!(
        std::fs::read_dir(home.join(".claude/skills/pdf"))?.count(),
        1
    );
    Ok(())
}
