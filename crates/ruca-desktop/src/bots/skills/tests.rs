//! A bot's skills in the real Settings page, on scratch profiles. No agent and no picker starts.
use super::*;
use crate::bots::tests::{Window, setup, wait};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::Uuid;
use std::fs;

#[track_caller]
fn shown(h: &mut Window, label: &str) {
    wait(h, |h| h.query_by_label(label).is_some());
}

#[track_caller]
fn click(h: &mut Window, label: &str) {
    wait(h, |h| {
        h.query_by_role_and_label(Role::Button, label).is_some()
    });
    h.get_by_role_and_label(Role::Button, label)
        .click_accesskit();
    h.run_steps(3);
}

fn with_bot(root: &Path, provider: Provider) -> io::Result<(Window, Uuid)> {
    let (mut h, alpha, ..) = setup(root)?;
    let role = ruca_sessions::chat::bots::Role {
        name: "Scribe".into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let chats = h.state().sessions.chats()?;
    let bot = chats.register_bot(&alpha, provider, role)?;
    h.state_mut().bot_list.invalidate();
    Ok((h, bot))
}

fn open(h: &mut Window, bot: Uuid) {
    let ctx = h.ctx.clone();
    let bot = h.state().sessions.chats().unwrap().bot(bot).unwrap();
    let app = h.state_mut();
    app.open_settings(&ctx, Some(crate::settings::Pane::Bots));
    let skills = app.bot_list.panel.skills.entry(bot.id).or_default();
    skills.show(&ctx, &app.sessions, &bot);
    shown(h, "Hide skills");
}

/// As if the picker gave `folder`.
fn pick(h: &mut Window, bot: Uuid, folder: &Path) {
    let ctx = h.ctx.clone();
    let skills = &mut h.state_mut().bot_list.panel.skills;
    skills.get_mut(&bot).unwrap().look(&ctx, folder.to_owned());
    h.run_steps(2);
}

#[test]
fn a_skill_is_copied_after_its_scripts_are_named_and_removed_after_a_question() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, one) = with_bot(root.path(), Provider::Claude)?;
    let source = root.path().join("pdf");
    fs::create_dir(&source)?;
    let chats = h.state().sessions.chats()?;
    open(&mut h, one);
    shown(&mut h, "No skills of its own yet.");
    shown(&mut h, "Add skill from a folder…");

    pick(&mut h, one, &source);
    shown(
        &mut h,
        "Couldn’t add this folder. The folder has no SKILL.md.",
    );
    fs::write(
        source.join("SKILL.md"),
        "---\nname: PDF tools\ndescription: Fills forms.\n---\n",
    )?;
    fs::write(source.join("run.sh"), "#!/bin/sh\n")?;
    pick(&mut h, one, &source);
    shown(&mut h, "Add PDF tools to Scribe?");
    shown(&mut h, "Fills forms.");
    shown(&mut h, "Ruca copies its 2 files.");
    shown(
        &mut h,
        "A skill can contain scripts that Scribe’s agent runs on this computer, so add only one you trust.",
    );
    assert!(!chats.bot_skills_folder(one).exists());
    click(&mut h, "Cancel");
    assert!(!chats.bot_skills_folder(one).exists());

    pick(&mut h, one, &source);
    // What is on show is copied, whatever happens to the folder now.
    shown(&mut h, "Add PDF tools to Scribe?");
    fs::write(source.join("later"), "")?;
    click(&mut h, "Add skill");
    shown(&mut h, "Remove… PDF tools");
    shown(&mut h, &format!("{REVEAL} PDF tools"));
    let copy = chats.bot_skills_folder(one).join("pdf");
    assert!(copy.join("run.sh").is_file() && !copy.join("later").exists());

    // Another folder with the same skill in it.
    let again = root.path().join("again");
    fs::rename(&source, &again)?;
    let long = "Fills forms. ".repeat(40);
    fs::write(
        again.join("SKILL.md"),
        format!("---\nname: PDF tools\ndescription: {long}\n---\n"),
    )?;
    pick(&mut h, one, &again);
    shown(
        &mut h,
        "Scribe already has a skill named PDF tools. Remove that one first.",
    );
    let add = h.get_by_role_and_label(Role::Button, "Add skill");
    assert!(add.accesskit_node().is_disabled());
    crate::controls::dialog_tests::fits_small(&mut h, "Cancel");
    click(&mut h, "Cancel");

    click(&mut h, "Remove… PDF tools");
    shown(&mut h, "Remove PDF tools?");
    click(&mut h, "Cancel");
    assert!(copy.exists());
    click(&mut h, "Remove… PDF tools");
    click(&mut h, "Remove");
    shown(&mut h, "No skills of its own yet.");
    assert!(!copy.exists() && again.join("SKILL.md").exists());
    Ok(())
}

#[test]
fn codex_shows_how_isolated_skills_are_loaded() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, one) = with_bot(root.path(), Provider::Codex)?;
    open(&mut h, one);
    shown(
        &mut h,
        "Codex loads these in a dedicated app-server for each turn. If it can’t load the skill folder with the selected permissions, the message stays unsent.",
    );
    shown(&mut h, "No skills of its own yet.");
    assert!(h.query_by_label("Add skill from a folder…").is_some());
    Ok(())
}
