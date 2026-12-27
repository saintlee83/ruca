use super::*;
use crate::{
    bots::{
        Ask, HOME, Visit,
        tests::{Window, pressed, setup, wait},
    },
    tabs::Tab,
};
use eframe::egui::accesskit::Role::ComboBox;
use egui_kittest::kittest::{By, Queryable};
use std::{fs, io, os::unix::fs::PermissionsExt};

fn says(h: &Window, text: &'static str) -> bool {
    h.query_all(
        By::new().predicate(move |node| node.value().is_some_and(|value| value.contains(text))),
    )
    .next()
    .is_some()
}

/// Opens the bot's editor and chooses Claude in it.
fn choose(h: &mut Window, bot: Uuid) {
    let ctx = h.ctx.clone();
    h.state_mut().bot_action(&ctx, Ask::Edit(bot));
    h.run_steps(4);
    h.get_by_label("Role details").click();
    h.run_steps(20);
    h.get_by_role_and_label(ComboBox, "Bot agent · Codex")
        .click();
    h.run_steps(3);
    h.get_by_label("Claude").click();
    h.run_steps(3);
}

#[test]
fn the_editor_asks_before_it_switches_the_agent_and_the_old_home_says_whose_it_is() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let bin = root.path().join("bin");
    fs::create_dir(&bin)?;
    fs::write(bin.join("claude"), "#!/bin/sh\n")?;
    fs::set_permissions(bin.join("claude"), fs::Permissions::from_mode(0o755))?;
    h.state_mut().installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    chats.set_bot_settings(
        zebra,
        &ruca_sessions::chat::bots::settings::Settings {
            model: Some("gpt-5.6-terra".into()),
            permission: Some("ask".into()),
            ..Default::default()
        },
    )?;
    let home = chats.open_bot_thread(zebra, HOME)?;
    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    let turn = |state: &str| {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Go',?,?)",
            rusqlite::params![
                home.to_string(),
                Uuid::new_v4().to_string(),
                state,
                crate::sidebar::now_ms() + 60_000
            ],
        )
        .unwrap();
    };
    let folder = chats.bot(zebra)?.cwd;
    h.state_mut()
        .request_bot(Visit::home(zebra, folder.clone()));
    h.run_steps(3);

    // Nothing is saved before the question is answered, and Cancel keeps what was chosen.
    turn("running");
    choose(&mut h, zebra);
    pressed(&mut h, "Save");
    wait(&mut h, |h| says(h, "This bot is working."));
    pressed(&mut h, "Switch to Claude");
    assert_eq!(chats.bot(zebra)?.provider, Provider::Codex);
    pressed(&mut h, "Cancel");
    h.get_by_role_and_label(ComboBox, "Bot agent · Claude");
    db.execute("UPDATE turns SET state='completed'", [])
        .unwrap();

    pressed(&mut h, "Save");
    wait(&mut h, |h| says(h, "Home Chat starts fresh on Claude"));
    assert!(says(&h, "Its 1 chat so far goes on with Codex."));
    assert!(says(&h, "back to the default of Claude"));
    assert!(!says(&h, "permission mode") && !says(&h, "Turned off"));
    crate::controls::dialog_tests::fits_small(&mut h, "Cancel");
    // An error is in view, also where the rest has to scroll.
    let switch = |h: &mut Window, lines: Vec<String>, error: Option<String>| {
        let switch = h.state_mut().new_bot.as_mut().unwrap().switch.as_mut();
        let switch = switch.unwrap();
        switch.shown.as_mut().unwrap().automations = lines;
        switch.error = error;
        h.run_steps(8);
    };
    let size = h.ctx.screen_rect().size();
    h.set_size(egui::vec2(380.0, 240.0));
    let lines = vec!["Read the letters".into(); 40];
    switch(&mut h, lines, Some("The disk is full.".into()));
    let [error, cancel] = ["The disk is full.", "Cancel"].map(|label| h.get_by_label(label).rect());
    assert!(error.bottom() <= cancel.top(), "{error:?} {cancel:?}");
    h.set_size(size);
    switch(&mut h, vec![], None);
    pressed(&mut h, "Switch to Claude");
    wait(&mut h, |h| h.state().new_bot.is_none());
    let bot = chats.bot(zebra)?;
    assert_eq!(bot.provider, Provider::Claude);
    assert_eq!(bot.settings.model, None);
    assert_eq!(bot.settings.permission.as_deref(), Some("ask"));

    let key = Tab::Conversation(home, String::new()).key();
    assert_eq!(
        h.state().benches[&a].titles[&key],
        "Zebra · Home Chat · Codex"
    );
    // The chat with the agent so far still opens, and Home is another one.
    h.state_mut().request_bot(Visit::recorded(
        zebra,
        folder.clone(),
        home,
        "Home Chat · Codex".into(),
    ));
    h.run_steps(3);
    assert_eq!(h.state().error, None);
    h.state_mut().request_bot(Visit::home(zebra, folder));
    h.run_steps(3);
    assert_eq!(h.state().error, None);
    let fresh = chats.open_bot_thread(zebra, HOME)?;
    assert!(matches!(h.state().front_tab(), Some(Tab::Conversation(id, _)) if *id == fresh));
    assert_eq!(chats.info(fresh)?.provider, Provider::Claude);
    Ok(())
}
