use crate::{Page, tests::window};
use egui_kittest::kittest::Queryable;
use ruca_sessions::{
    Uuid,
    chat::{
        Provider,
        schedule::local::{Save, Target, Timing},
    },
};
use rusqlite::{Connection, params};
use std::io;

#[test]
fn a_run_is_named_over_its_message_and_opens_its_automation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let cwd = app.workspace.clone().unwrap();
    let chats = app.sessions.chats()?;
    let job = chats.save_local_schedule(
        Save::Create { enabled: false },
        Target::Workspace {
            cwd: &cwd,
            provider: Provider::Codex,
        },
        "Nightly audit",
        "Check the build",
        Timing::Interval(3600),
    )?;
    let chat = chats.create(&cwd, Provider::Codex)?;
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    let at = 1_700_000_000_000_u64;
    db.execute(
        "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,?,?)",
        params![chat.to_string(), job.bot.to_string(), job.name, at],
    )
    .unwrap();
    db.execute(
        "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
        params![job.id.to_string(), at - 3_600_000, chat.to_string()],
    )
    .unwrap();
    for prompt in [job.prompt.as_str(), "My own question"] {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,'ok','completed',?)",
            params![chat.to_string(), Uuid::new_v4().to_string(), prompt, at],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO schedule_run_turns(run,chat,turn) VALUES(?1,?1,(SELECT min(number) FROM turns))",
        [chat.to_string()],
    )
    .unwrap();

    app.benches
        .entry(cwd)
        .or_default()
        .reveal(crate::tabs::Tab::Conversation(chat, "Audit".into()));
    app.page = Page::Workbench;
    h.run_steps(6);
    h.get_by_label("My own question");
    h.get_by_label("Scheduled · Nightly audit");
    h.get_by_label("· Due");
    h.get_by_label("Open automation").click();
    h.run_steps(4);
    assert!(h.state().page == Page::Automations);
    crate::automations::settled(&mut h);
    h.get_by_label("Close automation details");

    db.execute("DELETE FROM bot_schedules WHERE id=?", [job.id.to_string()])
        .unwrap();
    h.state_mut().page = Page::Workbench;
    h.run_steps(6);
    h.get_by_label("Scheduled · Nightly audit");
    assert!(h.query_by_label("Open automation").is_none());
    Ok(())
}
