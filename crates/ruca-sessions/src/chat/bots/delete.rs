//! Deleting a bot with everything it holds, as its owner on this computer.
//! No agent is started or stopped, and no agent session, folder or file is touched but the copies
//! of its skills.
use super::{Bot, Chats, TransactionBehavior, Uuid, db_err, inbox, invalid, io, now, params};
use crate::chat::{
    attachments,
    groups::{self, management::GoneChat},
    idle_compaction, rewind, titles, vault_titles,
};
use rusqlite::{Connection, OptionalExtension, Transaction};
use std::{ffi::OsString, path::PathBuf};

#[cfg(test)]
mod tests;

/// What the owner was shown. A bot that holds something else by then is not deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    /// What each of the numbers below counts, one by one: as many others are something else.
    named: Vec<Vec<String>>,
    role: String,
    /// Its name when it was read, for the question.
    pub name: String,
    /// Conversations with messages. They stay as ordinary chats.
    pub chats: u64,
    /// Messages still waiting to be sent in those.
    pub queued: u64,
    /// Conversations without a message, which go.
    pub silent: u64,
    pub items: u64,
    pub memories: u64,
    pub automations: u64,
    pub groups: u64,
    pub skills: u64,
    pub tool_and_skill_names: Vec<String>,
    managed: Option<ruca_workspace::skill_copy::FolderVersion>,
    /// Names, sizes and IDs of saved copies and of attachments in the
    /// empty chats being removed. The private snapshot also binds revisions.
    pub saved_copies: Vec<String>,
}

pub(in crate::chat) const CHATS: &str =
    "(SELECT chat FROM bot_threads WHERE bot=?1 UNION SELECT chat FROM bot_work WHERE bot=?1
    UNION SELECT chat FROM bot_group_chats WHERE bot=?1)";
const SCHEDULES: &str = "(SELECT id FROM bot_schedules WHERE bot=?1)";
const TRIGGERS: &str = "(SELECT id FROM bot_event_triggers WHERE bot=?1)";
/// The slots of runs that are no longer in the history of its automations.
const REMOVED_RUNS: &str = "(SELECT id FROM bot_schedules WHERE bot=?1) AND chat LIKE '-%'";
/// Items no other bot ever held. Another bot's board counts its own events of an item that moved.
const ITEMS: &str = "(SELECT number FROM bot_items i WHERE bot=?1
    AND NOT EXISTS(SELECT 1 FROM bot_item_events e WHERE e.item=i.number AND e.bot!=i.bot))";

/// Each table and the column that names what goes, in an order that keeps what a later one asks.
const GOES: &[(&str, &str, &str)] = &[
    ("bot_schedule_chats", "chat", CHATS),
    ("bot_schedule_chats", "schedule", SCHEDULES),
    ("bot_look_reads", "run", CHATS),
    ("bot_look_sources", "schedule", SCHEDULES),
    ("schedule_copy_reviews", "run", CHATS),
    ("schedule_copy_destinations", "schedule", SCHEDULES),
    ("schedule_terminal_roles", "schedule", SCHEDULES),
    ("scheduled_work", "chat", CHATS),
    ("scheduled_work", "schedule", REMOVED_RUNS),
    ("schedule_run_options", "chat", CHATS),
    ("schedule_run_setups", "chat", CHATS),
    ("schedule_run_turns", "run", CHATS),
    ("schedule_terminal_runs", "run", CHATS),
    ("manual_schedule_runs", "chat", CHATS),
    ("manual_schedule_runs", "schedule", REMOVED_RUNS),
    ("schedule_plans", "schedule", SCHEDULES),
    ("schedule_run_cancellations", "bot", "(?1)"),
    ("bot_schedules", "bot", "(?1)"),
    ("bot_event_queue", "chat", CHATS),
    ("bot_external_work", "chat", CHATS),
    ("bot_events", "trigger_id", TRIGGERS),
    ("bot_event_triggers", "bot", "(?1)"),
    ("bot_item_snoozes", "item", ITEMS),
    ("bot_item_links", "item", ITEMS),
    ("bot_item_owner_assignments", "bot", "(?1)"),
    ("bot_item_activity_marks", "bot", "(?1)"),
    ("bot_item_activity_events", "bot", "(?1)"),
    ("bot_item_activity_state", "bot", "(?1)"),
    ("bot_group_members", "bot", "(?1)"),
    ("bot_handoffs", "sender", "(?1)"),
    ("bot_handoffs", "target", "(?1)"),
    ("bot_handoff_grants", "sender", "(?1)"),
    ("bot_handoff_grants", "target", "(?1)"),
    ("bot_gates", "bot", "(?1)"),
    ("bot_prompts", "bot", "(?1)"),
    ("bot_composio_tools", "bot", "(?1)"),
    ("bot_memory_facts", "bot", "(?1)"),
    ("bot_memory_history", "bot", "(?1)"),
    ("bot_avatars", "bot", "(?1)"),
    ("bot_next", "bot", "(?1)"),
    ("bot_look_arounds", "bot", "(?1)"),
    ("bot_look_suggestions", "bot", "(?1)"),
    ("bot_look_focus", "bot", "(?1)"),
    ("bot_settings", "bot", "(?1)"),
    ("bot_tools", "bot", "(?1)"),
    ("bot_skill_projects", "bot", "(?1)"),
    ("bot_tidy_ups", "bot", "(?1)"),
    ("bot_chat_seen", "bot", "(?1)"),
    ("bot_board_seen", "bot", "(?1)"),
    ("bot_session_starts", "bot", "(?1)"),
    ("bot_unstarted_runs", "bot", "(?1)"),
    // The same file can be imported again.
    ("bot_profile_imports", "bot", "(?1)"),
    ("chat_by_hand", "chat", CHATS),
    ("bot_threads", "bot", "(?1)"),
    ("bot_work", "bot", "(?1)"),
];

pub(in crate::chat) fn count(db: &Connection, sql: &str, key: &str) -> io::Result<u64> {
    db.query_row(sql, [key], |r| r.get(0)).map_err(db_err)
}

/// A reassigned item follows its current owner. Its old events can remain
/// as history after leaving the board, but no saved file is orphaned.
const SAVED_COPIES: &str =
    "(kind='schedule' AND owner IN (SELECT id FROM bot_schedules WHERE bot=?1))
    OR (kind='item' AND owner IN (SELECT e.request FROM bot_item_events e
        JOIN bot_items i ON i.number=e.item WHERE i.bot=?1))";

/// Empty chats lose all their uploads, including unfinished ones. A chat
/// with turns survives as an independent conversation. Its history files
/// must stay out of this list. Compare every field again under the writer
/// lock, including partial upload progress and completion.
fn reviewed_files(db: &Connection, key: &str) -> io::Result<(Vec<String>, Vec<String>)> {
    let mut query = db
        .prepare(&format!(
            "SELECT id,name,length(body),length(body),1,
                json_array(kind,owner,id,name,length(body),hex(sha))
         FROM owner_file_copies WHERE {SAVED_COPIES}
         UNION ALL
         SELECT a.id,a.name,a.size,a.received,a.ready,
                json_array('chat',a.chat,a.id,a.name,a.size,a.received,a.ready,a.sha,a.updated)
         FROM chat_attachments a WHERE a.chat IN {CHATS}
            AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.chat=a.chat)
         ORDER BY 6"
        ))
        .map_err(db_err)?;
    let rows = query
        .query_map([key], |row| {
            let id: String = row.get(0)?;
            let name: String = row.get(1)?;
            let size: u64 = row.get(2)?;
            let received: u64 = row.get(3)?;
            let complete: bool = row.get(4)?;
            let revision: String = row.get(5)?;
            let status = if complete {
                format!("{size} bytes")
            } else {
                format!("{received} of {size} bytes uploaded")
            };
            Ok((revision, format!("{name} · {status} · {id}")))
        })
        .map_err(db_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map(|files| files.into_iter().unzip())
        .map_err(db_err)
}

fn contents(
    db: &Connection,
    bot: &Bot,
    managed: Option<ruca_workspace::skill_copy::FolderVersion>,
) -> io::Result<Contents> {
    let key = bot.id.to_string();
    let (copy_ids, saved_copies) = reviewed_files(db, &key)?;
    let skills = managed
        .as_ref()
        .map(|folder| folder.names.clone())
        .unwrap_or_default();
    let mut tool_and_skill_names = skills
        .iter()
        .map(|name| format!("Skill · {name}"))
        .collect::<Vec<_>>();
    let mut revisions = vec![];
    let mut tools = db
        .prepare("SELECT name,server FROM bot_tools WHERE bot=? ORDER BY name")
        .map_err(db_err)?;
    let rows = tools
        .query_map([&key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(db_err)?;
    for row in rows {
        let (name, server) = row.map_err(db_err)?;
        tool_and_skill_names.push(format!("Tool · {name}"));
        let data = serde_json::to_vec(&(name, server))?;
        revisions.push(hex::encode(ring::digest::digest(
            &ring::digest::SHA256,
            &data,
        )));
    }
    let linked = groups::ids(
        db,
        "SELECT hex(project) FROM bot_skill_projects WHERE bot=?1 ORDER BY 1",
        &key,
    )?;
    if !linked.is_empty() {
        tool_and_skill_names.push(format!(
            "Linked skill projects · {} (source files stay in place)",
            linked.len()
        ));
    }
    let mut named = vec![skills, copy_ids, revisions, linked];
    let mut count = |sql: &str| -> io::Result<u64> {
        let found = groups::ids(db, &format!("{sql} ORDER BY 1"), &key)?;
        let count = found.len() as u64;
        named.push(found);
        Ok(count)
    };
    let mut contents = Contents {
        named: vec![],
        role: bot.role.revision()?,
        name: bot.role.name.clone(),
        chats: count(
            "SELECT chat FROM (SELECT chat FROM bot_threads WHERE bot=?1 UNION SELECT chat FROM bot_work WHERE bot=?1) c
             WHERE EXISTS(SELECT 1 FROM turns WHERE chat=c.chat)",
        )?,
        silent: count(&format!(
            "SELECT chat FROM {CHATS} c WHERE NOT EXISTS(SELECT 1 FROM turns WHERE chat=c.chat)"
        ))?,
        queued: count(&format!("SELECT id||' '||revision FROM chat_prompts WHERE chat IN {CHATS}"))?,
        items: count("SELECT number||' '||revision FROM bot_items WHERE bot=?1")?,
        memories: count("SELECT id||' '||version FROM bot_memory_facts WHERE bot=?1 AND text IS NOT NULL")?,
        // Not when they run next, which goes on while the owner reads.
        automations: count(
            "SELECT id||' '||name||' '||prompt FROM bot_schedules WHERE bot=?1
             UNION ALL SELECT id||' '||name||' '||prompt FROM bot_event_triggers WHERE bot=?1",
        )?,
        groups: count("SELECT g FROM bot_group_members WHERE bot=?1")?,
        skills: named[0].len() as u64,
        tool_and_skill_names,managed,
        saved_copies,
    };
    contents.named = named;
    Ok(contents)
}

/// Whether a queued message of one of these chats is being edited somewhere.
pub(in crate::chat) fn edited(db: &Connection, chats: &str, key: &str) -> io::Result<bool> {
    Ok(inbox::has(db, "chat_edit_holds")?
        && db
            .query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM chat_edit_holds WHERE chat IN {chats} AND expires>?2)"),
                params![key, now()],
                |r| r.get(0),
            )
            .map_err(db_err)?)
}

/// Refuses while a turn of the bot runs or waits. `then` is what the owner wants to do.
pub(super) fn working(db: &Connection, key: &str, then: &str) -> io::Result<()> {
    let active = |sql: String| count(db, &sql, key).map(|n| n > 0);
    if active(format!(
        "SELECT count(*) FROM turns WHERE state IN ('queued','running') AND chat IN {CHATS}"
    ))? {
        return Err(invalid(&format!(
            "This bot is working. Stop it or wait until it is done, then {then}."
        )));
    }
    if inbox::has(db, "schedule_run_options")?
        && active(format!(
            "SELECT count(*) FROM schedule_run_options WHERE state IN ('waiting','running') AND chat IN {CHATS}"
        ))?
    {
        return Err(invalid(&format!(
            "An automation of this bot is being checked before it runs. Wait until that is done, then {then}."
        )));
    }
    if inbox::has(db, "schedule_run_setups")?
        && active(format!(
            "SELECT count(*) FROM schedule_run_setups WHERE state IN ('waiting','running') AND chat IN {CHATS}"
        ))?
    {
        return Err(invalid(&format!(
            "The setup script of an automation of this bot is running. Stop that run or wait until it is done, then {then}."
        )));
    }
    Ok(())
}

/// Why the bot has to stay for now.
fn refuse(db: &Connection, key: &str) -> io::Result<()> {
    working(db, key, "delete the bot")?;
    if count(
        db,
        "SELECT count(*) FROM bot_handoffs h JOIN turns t ON t.number=h.turn
         WHERE h.sender=?1 AND t.state IN ('queued','running')",
        key,
    )? > 0
    {
        return Err(invalid(
            "Another bot is working on a task from this bot. Stop it or wait until it is done, then delete this bot.",
        ));
    }
    let run: Option<String> = db
        .query_row(
            "SELECT coalesce((SELECT objective FROM local_runs WHERE id=k.run),k.run) FROM run_tasks k
             WHERE bot=?1 ORDER BY seq DESC LIMIT 1",
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    if let Some(run) = run {
        let run = vault_titles::display_text(&run, 96).unwrap_or(run);
        return Err(invalid(&format!(
            "This bot has a task in the run “{run}”, which needs it. Pause or hide the bot instead."
        )));
    }
    let alone: Option<String> = db
        .query_row(
            "SELECT g.name FROM bot_groups g JOIN bot_group_members m ON m.g=g.id
             WHERE m.bot=?1 AND (SELECT count(*) FROM bot_group_members WHERE g=g.id)=1 LIMIT 1",
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    if let Some(group) = alone {
        return Err(invalid(&format!(
            "This bot is the only one in the group “{group}”. Add another bot to it or delete the group first."
        )));
    }
    if edited(db, CHATS, key)? {
        return Err(invalid(
            "A queued message of this bot is being edited. Finish that first, then delete the bot.",
        ));
    }
    Ok(())
}

/// A chat that loses its bot or group keeps its messages and `name`, and nothing starts in it
/// by itself any more. One without any message is removed, and the answer is the folder it was in
/// and the name of its provider account.
pub(in crate::chat) fn release(
    tx: &Connection,
    chat: &str,
    name: Option<&str>,
) -> io::Result<Option<(PathBuf, Option<String>)>> {
    let run = |sql: &str| tx.execute(sql, [chat]).map_err(db_err);
    if count(tx, "SELECT count(*) FROM turns WHERE chat=?", chat)? == 0 {
        let cwd: Option<Vec<u8>> = tx
            .query_row("SELECT cwd FROM chats WHERE id=?", [chat], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        let cwd = cwd.map_or(Ok(OsString::new()), |cwd| serde_json::from_slice(&cwd))?;
        let account = "SELECT name FROM chat_account_homes WHERE chat=?";
        let account = tx.query_row(account, [chat], |r| r.get(0)).optional();
        let account = account.map_err(db_err)?;
        run(
            "DELETE FROM chat_attachment_chunks WHERE id IN (SELECT id FROM chat_attachments WHERE chat=?)",
        )?;
        let tables = groups::ids(
            tx,
            "SELECT m.name FROM sqlite_schema m JOIN pragma_table_info(m.name) c
             WHERE m.type='table' AND m.name!='bot_items' AND c.name=?",
            "chat",
        )?;
        for table in tables {
            run(&format!("DELETE FROM {table} WHERE chat=?"))?;
        }
        run("DELETE FROM chats WHERE id=?")?;
        // It had some until a rewind that could still be undone.
        rewind::end(tx, chat)?;
        return Ok(Some((cwd.into(), account)));
    }
    if let Some(name) = name {
        titles::keep(tx, chat.parse().map_err(io::Error::other)?, name)?;
    }
    let had = groups::ids(
        tx,
        "SELECT DISTINCT a.id FROM chat_attachments a JOIN chat_prompts q ON q.chat=a.chat
             AND (instr(q.prompt,a.id) OR instr(q.image_ids,a.id)) WHERE a.chat=?",
        chat,
    )?;
    run("DELETE FROM chat_prompts WHERE chat=?")?;
    let owner = chat.parse().map_err(io::Error::other)?;
    for id in had {
        attachments::forget(tx, owner, id.parse().map_err(io::Error::other)?, true)?;
    }
    if inbox::has(tx, "chat_queue_batches")? {
        run("DELETE FROM chat_queue_batch_items WHERE request IN
             (SELECT request FROM chat_queue_batches WHERE chat=? AND recovery='pending')")?;
        run("DELETE FROM chat_queue_batches WHERE chat=? AND recovery='pending'")?;
    }
    if inbox::has(tx, "chat_usage_limits")? {
        run(
            "UPDATE chat_usage_limits SET auto=3 WHERE session IN (SELECT session FROM turns WHERE chat=?)",
        )?;
    }
    if inbox::has(tx, "chat_prompt_cache")? {
        idle_compaction::forget(tx, chat)?;
    }
    Ok(None)
}

impl Chats {
    /// Settles the turns and setups whose worker is gone, so that only live ones count as running.
    pub(in crate::chat) fn settle(&self, chats: &str, key: &str) -> io::Result<()> {
        self.settle_setups()?;
        for chat in groups::ids(
            &self.db,
            &format!(
                "SELECT DISTINCT chat FROM turns WHERE state IN ('queued','running') AND chat IN {chats}"
            ),
            key,
        )? {
            self.reconcile(chat.parse().map_err(io::Error::other)?)?;
        }
        Ok(())
    }

    fn settle_bot(&self, key: &str) -> io::Result<()> {
        self.settle(CHATS, key)?;
        self.settle("(SELECT child FROM bot_handoffs WHERE sender=?1)", key)
    }

    /// What deleting this bot takes with it, or why it cannot be deleted now.
    pub fn review_bot_deletion(&self, id: Uuid) -> io::Result<Contents> {
        let key = id.to_string();
        self.settle_bot(&key)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let bot = self.bot(id)?;
        refuse(&tx, &key)?;
        contents(&tx, &bot, self.managed_skills(id)?)
    }

    /// Returns its chats that had no message and are gone, with their folders.
    pub fn delete_bot(&self, id: Uuid, shown: &Contents) -> io::Result<Vec<GoneChat>> {
        let key = id.to_string();
        self.settle_bot(&key)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let bot = self.bot(id)?;
        refuse(&tx, &key)?;
        if contents(&tx, &bot, self.managed_skills(id)?)? != *shown {
            return Err(invalid(
                "This bot changed since you were asked and was not deleted. Check it again.",
            ));
        }
        super::lifecycle::fence(&tx)?;
        let chats = tx
            .prepare(&format!(
                "SELECT c.chat,coalesce((SELECT title FROM bot_work WHERE chat=c.chat),
                                        (SELECT name FROM bot_threads WHERE chat=c.chat)) FROM {CHATS} c"
            ))
            .map_err(db_err)?
            .query_map([&key], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<(String, Option<String>)>>>()
            .map_err(db_err)?;
        if inbox::has(&tx, "user_webhooks")? {
            let hooks = tx
                .prepare(&format!(
                    "SELECT id,trigger_id FROM user_webhooks WHERE trigger_id IN {TRIGGERS}"
                ))
                .map_err(db_err)?
                .query_map([&key], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(db_err)?
                .collect::<rusqlite::Result<Vec<(String, String)>>>()
                .map_err(db_err)?;
            for (hook, trigger) in hooks {
                self.drop_webhook(&tx, &hook, &trigger)?;
            }
        }
        // An event source stays set up and leads to no bot.
        tx.execute(
            &format!(
                "UPDATE bot_external_scopes SET trigger_id=NULL WHERE trigger_id IN {TRIGGERS}"
            ),
            [&key],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE bot_groups SET revision=revision+1 WHERE id IN (SELECT g FROM bot_group_members WHERE bot=?)",
            [&key],
        )
        .map_err(db_err)?;
        tx.execute(
            &format!("DELETE FROM owner_file_copies WHERE {SAVED_COPIES}"),
            [&key],
        )
        .map_err(db_err)?;
        for (table, column, what) in GOES {
            if inbox::has(&tx, table)? {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE {column} IN {what}"),
                    [&key],
                )
                .map_err(db_err)?;
            }
        }
        // An item another bot once held keeps its row: a new item under its number would run
        // into that bot's events. No board shows it.
        let items = groups::ids(&tx, &format!("SELECT number||'' FROM {ITEMS}"), &key)?;
        for item in items {
            for sql in [
                "DELETE FROM bot_items WHERE number=?",
                "DELETE FROM bot_item_events WHERE item=?",
            ] {
                tx.execute(sql, [&item]).map_err(db_err)?;
            }
        }
        let mut gone = vec![];
        for (chat, name) in chats {
            let name = name.map(|name| match name.as_str() {
                "home" => format!("{} · Home Chat", bot.role.name),
                _ => name,
            });
            if let Some((cwd, account)) = release(&tx, &chat, name.as_deref())? {
                gone.push((chat.parse().map_err(io::Error::other)?, cwd, account));
            }
        }
        tx.execute(
            "INSERT INTO retired_bots(bot,revision) VALUES(?,?)",
            params![key, shown.role],
        )
        .map_err(db_err)?;
        tx.execute("DELETE FROM bots WHERE id=?", [&key])
            .map_err(db_err)?;
        self.commit_without_skills(id, shown.managed.as_ref(), || tx.commit().map_err(db_err))?;
        self.tidy_files();
        Ok(gone)
    }
}
