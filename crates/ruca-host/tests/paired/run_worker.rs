use super::{bots::register, *};
use ruca_sessions::chat::{Chats, Provider, runs::Plan};
use rusqlite::{Connection, params};
use uuid::Uuid;

pub(super) struct Worker {
    pub(super) run: Uuid,
    pub(super) task: Uuid,
    pub(super) session: Uuid,
}

impl Worker {
    // No external provider is required for checking runtime grants.
    pub(super) fn seed(chats: &Chats, db: &Connection, root: &Path, done: bool) -> Result<Self> {
        let run = Uuid::new_v4();
        let task = Uuid::new_v4();
        let session = Uuid::new_v4();
        let bot = register(chats, root, &format!("bot-{task}"))?;
        chats.save_prompt(bot, "check", "private instructions")?;
        let runs = chats.runs(root)?;
        runs.create(run, "project check")?;
        runs.add_task(
            run,
            Plan {
                id: task,
                bot,
                saved: "check".into(),
                parent: None,
                requires: vec![],
            },
        )?;
        let chat = chats.create(root, Provider::Claude)?.to_string();
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,'check',1)",
            params![chat, bot.to_string()],
        )?;
        tx.execute(
            "INSERT INTO turns(chat,session,prompt,state,created)
            VALUES(?,?,'private instructions','queued',CAST(unixepoch('subsec')*1000 AS INTEGER))",
            params![chat, session.to_string()],
        )?;
        let turn = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,1)",
            params![task.to_string(), chat, turn],
        )?;
        if done {
            tx.execute(
                "UPDATE turns SET state='completed',answer='private result',
                finished=CAST(unixepoch('subsec')*1000 AS INTEGER) WHERE number=?",
                [turn],
            )?;
        }
        tx.commit()?;
        Ok(Self { run, task, session })
    }
}
