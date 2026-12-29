use super::super::page_tests::{Window, fixture, press, until};
use super::*;
use crate::Page;
use egui_kittest::kittest::Queryable;
use std::{fs, path::Path};

const CLAUDE: &str = "Claude, OpenCode";
const SHARED: &str = "Codex, Copilot, OpenCode, Gemini";

/// The button `does` of the place that `agents` read, once the change before it is through.
fn choose(h: &mut Window, does: &str, agents: &str) {
    let label = format!("{does} {agents}");
    crate::job::calm::settle(h);
    press(h, &label);
}

fn file(home: &Path, folder: &str) -> std::path::PathBuf {
    home.join(folder).join(NAME).join("SKILL.md")
}

#[test]
fn nothing_is_written_before_a_click_and_remove_asks_first() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let mut h = fixture(root.path())?;
    h.get_by_label("From Ruca");
    h.get_by_label("Not installed");
    press(&mut h, "Install…");
    controls::dialog_tests::fits_small(&mut h, "Close");
    let doc = file(&home, ".claude/skills");
    let shared = file(&home, ".agents/skills");
    assert!(!doc.exists() && !home.join(".agents").exists() && !home.join(".codex").exists());
    crate::job::calm::settle(&mut h);
    let top = |h: &Window| h.get_by_label_contains("Choose who gets it.").rect().top();
    let before = top(&h);
    choose(&mut h, "Install", CLAUDE);
    until(&mut h, |h| h.query_by_label("Installed").is_some());
    crate::job::calm::settle(&mut h);
    // The dialog does not scroll away under the pointer.
    assert_eq!(top(&h), before);
    assert!(fs::read_to_string(&doc)?.starts_with(&own_skill::text()));
    // Only the one that was chosen.
    assert!(!shared.exists());
    choose(&mut h, "Install", SHARED);
    until(&mut h, |h| h.query_all_by_label("Installed").count() == 2);
    assert!(shared.is_file());

    choose(&mut h, "Remove…", CLAUDE);
    h.get_by_label(&format!("Remove {NAME} for {CLAUDE}?"));
    h.get_by_label_contains(&format!("{NAME}\n\nThe SKILL.md in it is deleted."));
    press(&mut h, "Cancel");
    assert!(doc.is_file());
    choose(&mut h, "Remove…", CLAUDE);
    press(&mut h, "Remove");
    until(&mut h, |h| h.query_all_by_label("Installed").count() == 1);
    assert!(!doc.parent().unwrap().exists() && shared.is_file());
    assert!(home.join(".claude/skills/pdf/SKILL.md").is_file());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!h.state().skills.ruca.open);
    assert_eq!(h.state().page, Page::Skills);
    // The list has the file too, and the entry says who has it.
    until(&mut h, |h| h.query_by_label("3 skills").is_some());
    h.get_by_label(&format!("Installed for {SHARED}"));
    h.get_by_label("Manage…");
    Ok(())
}

#[test]
fn a_changed_or_foreign_file_is_replaced_only_after_a_yes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let mut h = fixture(root.path())?;
    let doc = file(&home, ".claude/skills");
    let shared = file(&home, ".agents/skills");
    press(&mut h, "Install…");
    choose(&mut h, "Install", CLAUDE);
    until(&mut h, |h| h.query_by_label("Installed").is_some());
    let mine = fs::read_to_string(&doc)?.replace("# The ruca command", "# Mine");
    fs::write(&doc, &mine)?;
    fs::create_dir_all(shared.parent().unwrap())?;
    fs::write(&shared, "theirs")?;
    // The page still shows what was there before: the click does nothing.
    choose(&mut h, "Remove…", CLAUDE);
    press(&mut h, "Remove");
    until(&mut h, |h| {
        h.query_by_label_contains("has changed in the meantime")
            .is_some()
    });
    assert_eq!(fs::read_to_string(&doc)?, mine);

    let replace = format!("Replace… {SHARED}");
    until(&mut h, |h| h.query_by_label(&replace).is_some());
    assert!(h.query_by_label(&format!("Remove… {SHARED}")).is_none());
    choose(&mut h, "Replace…", SHARED);
    h.get_by_label_contains("Ruca did not write it.");
    press(&mut h, "Cancel");
    choose(&mut h, "Replace…", CLAUDE);
    h.get_by_label_contains("Somebody changed it");
    assert_eq!(fs::read_to_string(&doc)?, mine);
    assert_eq!(fs::read_to_string(&shared)?, "theirs");
    press(&mut h, "Replace");
    until(&mut h, |h| h.query_by_label("Installed").is_some());
    assert!(fs::read_to_string(&doc)?.starts_with(&own_skill::text()));
    assert_eq!(fs::read_to_string(&shared)?, "theirs");
    Ok(())
}

#[test]
fn the_searches_of_the_page_and_of_the_settings_find_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    for (typed, there) in [
        ("dev server", true),
        ("ruca-cli", true),
        ("reads pdf", false),
    ] {
        h.state_mut().skills.search = typed.into();
        h.run_steps(3);
        assert_eq!(h.query_by_label("From Ruca").is_some(), there, "{typed}");
        assert!(h.query_by_label_contains("No skill").is_none(), "{typed}");
    }
    h.state_mut().skills.search.clear();
    for size in [egui::vec2(640.0, 400.0), egui::vec2(380.0, 400.0)] {
        h.set_size(size);
        h.run_steps(5);
        crate::narrow_tests::tidy(&h, "Install…");
    }
    let appearance = crate::settings::Pane::Appearance;
    for typed in ["ruca command", "skills for agents"] {
        assert!(
            appearance.matches_setting("Show Skills button", typed),
            "{typed}"
        );
        assert!(
            !appearance.matches_setting("Show Tasks button", typed),
            "{typed}"
        );
    }
    Ok(())
}

#[test]
fn the_text_of_another_version_is_offered_and_not_replaced_by_itself() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // As a Ruca with this text would have written it.
    let old = "Earlier\n\n<!-- Written by Ruca, which renews this file only while it is unchanged. \
               a72fd08ec7f3970dbb7413ec3b517d370ed22ecebf64536ae6880af85769b158 -->\n";
    let doc = file(&root.path().join("home"), ".claude/skills");
    fs::create_dir_all(doc.parent().unwrap())?;
    fs::write(&doc, old)?;
    let mut h = fixture(root.path())?;
    h.get_by_label(&format!("Update available for {CLAUDE}"));
    press(&mut h, "Update…");
    assert_eq!(fs::read_to_string(&doc)?, old);
    choose(&mut h, "Update", CLAUDE);
    until(&mut h, |h| h.query_by_label("Installed").is_some());
    assert!(fs::read_to_string(&doc)?.starts_with(&own_skill::text()));
    Ok(())
}

#[test]
fn an_agent_without_skills_is_told_so_beside_the_offer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = fixture(root.path())?;
    press(&mut h, "Gemini");
    h.get_by_label("From Ruca");
    h.get_by_label("No skill matches the current search and filters.");
    Ok(())
}

#[test]
fn the_keyboard_installs_and_a_folder_without_a_skill_loses_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let shared = file(&home, ".agents/skills");
    let notes = shared.with_file_name("notes.md");
    fs::create_dir_all(shared.parent().unwrap())?;
    fs::write(&notes, "mine")?;
    // A file in place of Codex's folder.
    fs::create_dir(home.join(".codex"))?;
    fs::write(home.join(".codex/skills"), "")?;
    let mut h = fixture(root.path())?;
    h.get_by_label("Install…").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    h.get_by_label(&format!("Install {CLAUDE}")).focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    until(&mut h, |h| h.query_by_label("Installed").is_some());
    assert!(file(&home, ".claude/skills").is_file());
    // Where it could not look, it says where that was. To Windows nothing is there.
    #[cfg(unix)]
    h.get_by_label(home.join(".codex/skills").to_str().unwrap());

    choose(&mut h, "Replace…", SHARED);
    h.get_by_label_contains("It has no SKILL.md. Ruca adds one");
    assert!(h.query_by_label_contains("is lost").is_none());
    press(&mut h, "Replace");
    until(&mut h, |h| h.query_all_by_label("Installed").count() == 2);
    assert!(shared.is_file());
    assert_eq!(fs::read_to_string(&notes)?, "mine");
    crate::job::calm::settle(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!h.state().skills.ruca.open);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_folder_that_two_agents_reach_by_a_link_is_one_row_and_names_both() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let shared = file(&home, ".agents/skills");
    fs::create_dir_all(home.join(".agents/skills"))?;
    fs::create_dir(home.join(".codex"))?;
    symlink(home.join(".agents/skills"), home.join(".codex/skills"))?;
    // The user keeps Claude's elsewhere.
    fs::create_dir_all(home.join(".claude/skills"))?;
    fs::create_dir(home.join("mine"))?;
    symlink(home.join("mine"), home.join(".claude/skills").join(NAME))?;
    let mut h = fixture(root.path())?;
    h.get_by_label(&format!("A link for {CLAUDE}"));
    press(&mut h, "Manage…");
    assert!(h.query_by_label("Install Codex").is_none());
    choose(&mut h, "Install", SHARED);
    until(&mut h, |h| h.query_by_label("Installed").is_some());
    choose(&mut h, "Remove…", SHARED);
    h.get_by_label(&format!("Remove {NAME} for {SHARED}?"));
    press(&mut h, "Remove");
    until(&mut h, |h| h.query_by_label("Installed").is_none());
    assert!(!shared.exists() && home.join("mine").is_dir());
    Ok(())
}
