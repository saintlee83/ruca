//! The whole dialog on a temporary profile and a made-up app folder. Nothing is started.
use super::*;
use crate::bots::tests::{pressed, setup, wait};
use egui_kittest::kittest::Queryable;
use std::fs;

#[test]
fn a_found_bot_is_reviewed_then_made_once_even_after_a_failure() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join(".openclaw/workspace");
    fs::create_dir_all(&source)?;
    let soul = "You keep the release notes.\n\n- Write short\n- password: hunter2\n";
    fs::write(source.join("SOUL.md"), soul)?;
    fs::write(source.join("USER.md"), "Lives in Busan")?;
    let (mut h, folder, ..) = setup(root.path())?;
    h.state_mut().installed_agents = vec![];
    pressed(&mut h, "New bot or group");
    pressed(&mut h, "Import bot…");
    wait(&mut h, |h| {
        h.query_by_label("No OpenClaw, Hermes or OpenBot bots found on this computer.")
            .is_some()
    });
    let roots = vec![("OpenClaw", root.path().join(".openclaw"))];
    let find = Find::within(&h.ctx, roots);
    h.state_mut().bot_list.import = Some(find);
    wait(&mut h, |h| h.query_by_label("Main · OpenClaw").is_some());
    pressed(&mut h, "Main · OpenClaw");
    wait(&mut h, |h| h.state().new_bot.is_some());
    for shown in [
        "SOUL.md · 2",
        "Write short",
        "USER.md · 1",
        "Lives in Busan",
        "Passages that look like they hold a password or key: 1",
    ] {
        assert!(h.query_by_label(shown).is_some(), "{shown}");
    }
    assert!(h.query_by_label_contains("hunter2").is_none());
    let bots = |h: &crate::bots::tests::Window| h.state().sessions.chats().unwrap().bots().unwrap();
    let before = bots(&h).len();
    // Without an installed agent the bot can't be made.
    pressed(&mut h, "Import");
    assert!(
        !h.state()
            .new_bot
            .as_ref()
            .unwrap()
            .import
            .as_ref()
            .unwrap()
            .saving()
    );

    let purpose =
        |h: &crate::bots::tests::Window| h.state().new_bot.as_ref().unwrap().purpose.clone();
    pressed(&mut h, "SOUL.md · 2");
    assert_eq!(purpose(&h), "", "the purpose was read from that file");
    pressed(&mut h, "SOUL.md · 0");
    assert_eq!(purpose(&h), "You keep the release notes.");

    pressed(&mut h, "USER.md · 1");
    assert!(h.query_by_label("Lives in Busan").is_none());
    let bin = root.path().join("bin");
    fs::create_dir(&bin)?;
    let program = bin.join(if cfg!(windows) { "codex.exe" } else { "codex" });
    fs::write(&program, "")?;
    #[cfg(unix)]
    fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )?;
    h.state_mut().installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    h.state_mut().new_bot.as_mut().unwrap().provider = ruca_sessions::chat::Provider::Codex;

    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    db.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON bot_memory_facts WHEN NEW.text='You keep the release notes.'
         BEGIN SELECT RAISE(ABORT,'disk full'); END;",
    )
    .map_err(io::Error::other)?;
    pressed(&mut h, "Import");
    wait(&mut h, |h| {
        h.state()
            .new_bot
            .as_ref()
            .is_some_and(|draft| draft.error.is_some())
    });
    assert_eq!(bots(&h).len(), before, "a failed import leaves no bot");
    db.execute_batch("DROP TRIGGER full")
        .map_err(io::Error::other)?;
    pressed(&mut h, "Import");
    wait(&mut h, |h| h.state().new_bot.is_none());

    let made: Vec<_> = bots(&h)
        .into_iter()
        .filter(|bot| bot.role.name == "Main")
        .collect();
    assert_eq!((made.len(), bots(&h).len()), (1, before + 1));
    assert_eq!(made[0].role.purpose, "You keep the release notes.");
    assert_eq!(made[0].cwd, folder.canonicalize()?);
    let chats = h.state().sessions.chats()?;
    let facts: Vec<_> = chats
        .memory_facts(made[0].id, None, 100)?
        .into_iter()
        .map(|fact| fact.text)
        .collect();
    assert_eq!(facts, ["You keep the release notes.", "Write short"]);
    assert!(h.state().sessions.list()?.is_empty(), "nothing was started");
    assert_eq!(fs::read_to_string(source.join("SOUL.md"))?, soul);
    assert_eq!(fs::read_dir(&source)?.count(), 2);
    Ok(())
}
