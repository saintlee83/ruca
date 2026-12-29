//! A command that schedules a bot never starts it, even outside a chat.
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Provider,
        bots::Role,
        schedule::{Proposed, local::BotTarget},
    },
};
use std::{io, process::Command};

#[test]
fn a_bot_waits_for_the_window_after_creation_and_after_a_change() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let chats = Store::at(&profile)?.chats()?;
    let bot = chats.register_bot(
        temp.path(),
        Provider::Claude,
        Role {
            name: "Planner".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    chats.save_prompt(bot, "nightly", "Check it")?;
    let target = || BotTarget::capture(&chats.bot(bot).unwrap()).unwrap();
    let run = |agent: bool, args: &[&str], ok: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        cmd.env("RUCA_HOME", &profile)
            .env_remove("RUCA_TURN")
            .env_remove("RUCA_CHAT_ID");
        if agent {
            cmd.env("RUCA_TURN", "agent");
        }
        let out = cmd.arg("bot").args(args).output().unwrap();
        assert_eq!(out.status.success(), ok, "{args:?} {out:?}");
        String::from_utf8(if ok { out.stdout } else { out.stderr })
            .unwrap()
            .trim()
            .to_string()
    };
    let owner = bot.to_string();
    let schedule = ["schedule", &owner, "--saved", "nightly"];
    for (agent, cadence) in [
        (false, ["--every-seconds", "60", "--start-now"]),
        (true, ["--schedule", "daily", "--disabled"]),
    ] {
        let id = run(agent, &[&schedule[..], &cadence].concat(), true);
        let uuid: Uuid = id.parse().unwrap();
        let get = || chats.schedule_by_id(uuid).unwrap();
        let made = get();
        assert!(!made.enabled);
        assert_eq!(made.proposed, Some(Proposed::Created));
        assert!(run(false, &["enable", &id], false).contains("Automations"));
        assert!(chats.set_schedule_enabled(uuid, true).is_err());
        let read = target();
        let mut settings = chats.bot(bot)?.settings;
        settings.permission = if settings.permission.is_none() {
            Some("ask".into())
        } else {
            None
        };
        chats.set_bot_settings(bot, &settings)?;
        assert!(chats.switch_on_proposed(&made, &read).is_err());
        assert!(!get().enabled);
        chats.switch_on_proposed(&made, &target())?;
        assert!(get().enabled);
        let change = ["schedule-options", &id, "--precheck", "check"];
        run(true, &change, true);
        let changed = get();
        assert!(!changed.enabled);
        assert_eq!(changed.proposed, Some(Proposed::Changed));
        assert!(chats.switch_on_proposed(&made, &target()).is_err());
        chats.switch_on_proposed(&changed, &target())?;
        run(false, &change, true);
        assert!(get().enabled);
        run(false, &["enable", &id], true);
        run(false, &["disable", &id], true);
        assert!(run(true, &["enable", &id], false).contains("Resume"));
        assert!(!get().enabled);
    }
    // Event triggers have no approval screen. Only the owner can register or resume one.
    let event = [
        "trigger",
        &owner,
        "--saved",
        "nightly",
        "--on",
        "webhook.call",
    ];
    run(true, &event, false);
    assert!(chats.event_triggers(Some(bot))?.is_empty());
    let id = run(false, &[&event[..], &["--disabled"]].concat(), true);
    run(true, &["enable", &id], false);
    assert!(!chats.event_triggers(Some(bot))?[0].enabled);
    run(false, &["enable", &id], true);
    assert!(chats.event_triggers(Some(bot))?[0].enabled);
    Ok(())
}
