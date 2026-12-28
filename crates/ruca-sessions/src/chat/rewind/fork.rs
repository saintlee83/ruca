//! Orca's Fork from this response: a new chat with a chat's turns up to a reply, whose agent knows
//! those and nothing that came later.
//!
//! It is made as if the chat had been taken back to just after that reply, so its first turn
//! forks the agent's session as after a rewind. The old chat and its session are only read.
//!
//! Orca's side chat, `/btw`, is such a chat too, with the question for it in its queue.
use super::{
    Chats, Point, Provider, Unshown, Uuid, accounts, codex, db_err, inbox, invalid, params,
};
use crate::chat::{
    attachments,
    files::DIRECTORY,
    idle_compaction::COMMAND,
    now, outputs, plans,
    queued::{self, BatchItem, Queued},
    steps::COMPACTING,
    titles,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
use std::{collections::HashMap, io, mem, path::MAIN_SEPARATOR, thread, time::Duration};

/// `chat_forks`: the chat a fork is from, and the last turn it has from there.
/// `chat_fork_files`: a fork's own attachment, and the one of another chat whose copy on the disk
/// its agent knows it by.
pub(super) const TABLES: &str = "CREATE TABLE IF NOT EXISTS chat_forks(
        chat TEXT PRIMARY KEY,source TEXT NOT NULL,through INTEGER NOT NULL);
     CREATE TABLE IF NOT EXISTS chat_fork_files(
        id TEXT PRIMARY KEY,from_chat TEXT NOT NULL,from_id TEXT NOT NULL);
     CREATE TRIGGER IF NOT EXISTS chat_fork_file_gone AFTER DELETE ON chat_attachments
     BEGIN DELETE FROM chat_fork_files WHERE id=OLD.id; END;";

/// Whether turn `t` is a fork's copy of one that ran in another chat, where it is counted and
/// told of.
pub(in crate::chat) const COPIED: &str =
    "EXISTS(SELECT 1 FROM chat_forks f WHERE f.chat=t.chat AND t.number<=f.through)";

/// Where a chat was forked from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forked {
    /// The chat and its name. None once it is gone.
    pub source: Option<(Uuid, Option<String>)>,
    /// The last turn that came along, unless all of them were taken back.
    pub through: Option<u64>,
    /// It goes on with a session of a terminal, and does not show all of it.
    pub terminal: Option<Unshown>,
}

/// A turn that comes along, with its text as the new chat has it.
struct CopiedTurn {
    old: String,
    prompt: String,
    images: String,
    steps: String,
    /// What it asked, and what the user said to it.
    asks: Vec<(String, Option<String>)>,
}

/// The attachments of the old chat, with the ID that the new one's own copy of each has.
struct Attached {
    from: String,
    to: String,
    ids: HashMap<String, String>,
    used: HashMap<String, String>,
}

impl Attached {
    fn renew(&mut self, id: &mut String) {
        if let Some(own) = self.ids.get(id.as_str()) {
            let old = mem::replace(id, own.clone());
            self.used.insert(old, own.clone());
        }
    }

    /// The files of a message or an answer, by the lines about them.
    fn in_message(&mut self, text: &mut String) {
        if !text.contains(DIRECTORY) {
            return;
        }
        for (id, own) in &self.ids {
            let place = format!("{}{MAIN_SEPARATOR}{id}", self.from);
            if text.contains(&place) {
                *text = text.replace(&place, &format!("{}{MAIN_SEPARATOR}{own}", self.to));
                self.used.insert(id.clone(), own.clone());
            }
        }
    }

    /// Pictures stand in the steps by their ID alone. What a tool was told of a file stays.
    fn in_steps(&mut self, value: &mut Value) {
        match value {
            Value::String(id) => self.renew(id),
            Value::Array(all) => all.iter_mut().for_each(|value| self.in_steps(value)),
            Value::Object(step) => {
                if step.get("steer").is_some_and(|steer| !steer.is_null())
                    && let Some(Value::String(said)) = step.get_mut("target")
                {
                    self.in_message(said);
                }
                step.values_mut().for_each(|value| self.in_steps(value));
            }
            _ => {}
        }
    }
}

fn changed() -> io::Error {
    invalid("The chat changed while it was being forked. Try again.")
}

fn copy_turn(tx: &Transaction, turn: CopiedTurn, id: &str) -> io::Result<()> {
    let session = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO turns(chat,session,state,prompt,answer,error,created,finished,image_ids,steps)
         SELECT ?1,?2,state,?3,answer,error,created,finished,?4,?5 FROM turns WHERE session=?6",
        params![id, session, turn.prompt, turn.images, turn.steps, turn.old],
    )
    .map_err(db_err)?;
    tx.execute(
        "INSERT INTO chat_turn_ends(session,thread,message,home)
         SELECT ?1,thread,message,home FROM chat_turn_ends WHERE session=?2",
        [&session, &turn.old],
    )
    .map_err(db_err)?;
    outputs::share(tx, &session, &turn.old)?;
    // Codex counts what the whole thread spent, so the first new turn is what comes on top.
    if inbox::has(tx, "chat_token_usage")? {
        tx.execute(
            "INSERT INTO chat_token_usage(session,input,output,cached,written,reasoning)
             SELECT ?1,input,output,cached,written,reasoning FROM chat_token_usage WHERE session=?2",
            [&session, &turn.old],
        )
        .map_err(db_err)?;
    }
    for (ask, said) in turn.asks {
        let item = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
             SELECT ?1,?2,?3,created,label,state,?5 FROM chat_asks WHERE item=?4",
            params![item, id, session, ask, said],
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO chat_plans(id,plan) SELECT ?1,plan FROM chat_plans WHERE id=?2",
            [&item, &ask],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

impl Chats {
    /// Where the agent ended the reply, or why no chat can go on from there.
    fn fork_point(&self, chat: Uuid, turn: u64) -> io::Result<(Provider, Point)> {
        let info = self.info(chat)?;
        let agent = info.provider;
        if !agent.forks() || !self.rewinds(chat)? {
            return Err(invalid("This chat can't be forked."));
        }
        if info.account.is_some_and(|account| !account.active) {
            return Err(accounts::revoked());
        }
        let (session, works): (String, bool) = self
            .db
            .query_row(
                "SELECT session,state IN ('queued','running') FROM turns WHERE chat=? AND number=?",
                params![chat.to_string(), turn],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("This message is no longer in the chat."))?;
        if works {
            return Err(invalid(&format!(
                "{agent:?} is not done with this reply. Wait until it is, then try again."
            )));
        }
        // Its first message would be refused, as Claude could not fork from before the summary.
        let summarizes = format!(
            "SELECT EXISTS(SELECT 1 FROM turns t WHERE t.chat=? AND t.state IN ('queued','running')
                AND ({COMMAND} OR json_extract(t.steps,'$[#-1].action')=?))"
        );
        if agent == Provider::Claude
            && self
                .db
                .query_row(&summarizes, params![chat.to_string(), COMPACTING], |r| {
                    r.get(0)
                })
                .map_err(db_err)?
        {
            return Err(invalid(
                "Claude is summarizing the conversation. After that it can't go back to this reply. Stop it to fork from here, or wait and choose a later reply.",
            ));
        }
        let point = self.turn_end(&session)?.ok_or_else(|| {
            invalid(&format!(
                "Ruca has no record of where in {agent:?}'s conversation this reply is: its turn ran in an earlier Ruca, or {agent:?} kept nothing of it. Choose another reply."
            ))
        })?;
        Ok((agent, point))
    }

    /// Makes a chat that goes on from the end of `turn`, all of it or nothing. No agent starts.
    pub fn fork(&self, chat: Uuid, turn: u64) -> io::Result<Uuid> {
        self.fork_asking(chat, turn, None).map(|(id, _)| id)
    }

    /// The same with the new chat's first message in its queue, for the caller to send: no window
    /// that closes in between can lose the question or leave a chat without it.
    pub fn fork_asking(
        &self,
        chat: Uuid,
        turn: u64,
        question: Option<String>,
    ) -> io::Result<(Uuid, Option<BatchItem>)> {
        if let Some(question) = &question {
            queued::validate(question)?;
        }
        self.reconcile(chat)?;
        if self.info(chat)?.provider == Provider::Codex && self.rewinds(chat)? {
            self.find_codex_reply(chat, turn)?;
        }
        let from = self.fork_point(chat, turn)?;
        self.check_place(chat, from.0, &from.1)?;
        let end = if from.0 == Provider::Codex {
            codex::check_version()?;
            self.codex_reply_end(chat, turn, &from.1)?
        } else {
            from.1.message.clone()
        };
        let id = Uuid::new_v4();
        let (turns, attached) = self.turns_to_copy(chat, id, turn)?;
        let made = self
            .copy_bytes(&attached)
            .and_then(|()| self.make_fork((chat, turn), &from, &end, turns, &attached, question));
        if made.is_err() {
            for own in attached.used.values().filter_map(|own| own.parse().ok()) {
                let _ = self.abort_attachment(id, own);
            }
        }
        let (files, question) = made?;
        for file in files {
            // The user finds it where the message says. The agent has its own place for it.
            let _ = self.lay_file(id, file);
        }
        Ok((id, question))
    }

    /// The reply a side question goes on from, the newest that is finished, or why there is none.
    /// The summary of `/compact` counts too: Claude can't go back behind it.
    pub fn newest_reply(&self, chat: Uuid) -> io::Result<Result<u64, &'static str>> {
        let from = chat.to_string();
        let since = self.last_clear(&from, i64::MAX as u64)?;
        let find = |which: &str| {
            let sql = format!(
                "SELECT number FROM turns t WHERE chat=? AND number>? AND {which}
                 ORDER BY number DESC LIMIT 1"
            );
            let found = self.db.query_row(&sql, params![from, since], |r| r.get(0));
            found.optional().map_err(db_err)
        };
        let blank = "char(9,10,13,32)";
        let said = format!(
            "state NOT IN ('queued','running') AND (trim(answer,{blank})<>'' OR
                state='completed' AND {COMMAND} AND session IN (SELECT session FROM chat_turn_ends))"
        );
        Ok(match find(&said)? {
            Some(turn) => Ok(turn),
            None if find("state IN ('queued','running')")?.is_some() => {
                Err("Available when this reply finishes.")
            }
            None => Err("Available after the first reply."),
        })
    }

    /// The last turn before the last time the context was cleared, looking only before `turn`.
    pub(super) fn last_clear(&self, chat: &str, turn: u64) -> io::Result<u64> {
        if !inbox::has(&self.db, "chat_context_clears")? {
            return Ok(0);
        }
        self.db
            .query_row(
                "SELECT coalesce(max(after_turn),0) FROM chat_context_clears WHERE chat=? AND after_turn<?",
                params![chat, turn],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// The finished turns the agent knows at the end of `turn`: nothing from before the last clear.
    fn turns_to_copy(
        &self,
        chat: Uuid,
        id: Uuid,
        turn: u64,
    ) -> io::Result<(Vec<CopiedTurn>, Attached)> {
        let from = chat.to_string();
        let since = self.last_clear(&from, turn)?;
        let ids: Vec<String> = self
            .db
            .prepare("SELECT id FROM chat_attachments WHERE chat=? AND ready=1")
            .and_then(|mut q| q.query_map([&from], |r| r.get(0))?.collect())
            .map_err(db_err)?;
        let mut turns: Vec<CopiedTurn> = self
            .db
            .prepare(
                "SELECT session,prompt,image_ids,steps FROM turns
                 WHERE chat=? AND number>? AND number<=? ORDER BY number",
            )
            .and_then(|mut q| {
                q.query_map(params![from, since, turn], |r| {
                    Ok(CopiedTurn {
                        old: r.get(0)?,
                        prompt: r.get(1)?,
                        images: r.get(2)?,
                        steps: r.get(3)?,
                        asks: vec![],
                    })
                })?
                .collect()
            })
            .map_err(db_err)?;
        let mut attached = Attached {
            from,
            to: id.to_string(),
            ids: ids
                .into_iter()
                .map(|old| (old, Uuid::new_v4().to_string()))
                .collect(),
            used: HashMap::new(),
        };
        for turn in &mut turns {
            turn.asks = self
                .db
                .prepare_cached("SELECT item,said FROM chat_asks WHERE session=? ORDER BY rowid")
                .and_then(|mut q| {
                    q.query_map([&turn.old], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect()
                })
                .map_err(db_err)?;
        }
        if !attached.ids.is_empty() {
            for turn in &mut turns {
                attached.in_message(&mut turn.prompt);
                for said in turn.asks.iter_mut().filter_map(|(_, said)| said.as_mut()) {
                    attached.in_message(said);
                }
                for json in [&mut turn.images, &mut turn.steps] {
                    let mut value = serde_json::from_str(json)?;
                    attached.in_steps(&mut value);
                    *json = value.to_string();
                }
            }
        }
        Ok((turns, attached))
    }

    /// Copies the pictures and files before there is a chat, each in a transaction of its own: a
    /// turn of another chat that has to write meanwhile gives up after 3 seconds. If Ruca ends
    /// here, they are uploads that were never finished, which go after a day.
    fn copy_bytes(&self, attached: &Attached) -> io::Result<()> {
        let used = serde_json::to_string(&attached.used.keys().collect::<Vec<_>>())?;
        let sizes: Vec<(String, u64)> = self
            .db
            .prepare(
                "SELECT id,size FROM chat_attachments WHERE id IN (SELECT value FROM json_each(?))",
            )
            .and_then(|mut q| {
                q.query_map([used], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .map_err(db_err)?;
        let bytes: u64 = sizes.iter().map(|(_, size)| size).sum();
        // A file is stored and has a copy beside.
        if bytes > 0 && attachments::free(&self.db)? / 2 < bytes {
            return Err(invalid(
                "The disk is nearly full, so the new chat can't have its own pictures and files. Free up disk space, then try again.",
            ));
        }
        let mut written = 0;
        for (old, size) in sizes {
            let own = &attached.used[&old];
            let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                .map_err(db_err)?;
            tx.execute(
                "INSERT INTO chat_attachments(id,chat,name,size,received,sha,updated)
                 SELECT ?1,?2,name,size,received,sha,?4 FROM chat_attachments WHERE id=?3",
                params![own, attached.to, old, now()],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT INTO chat_attachment_chunks(id,pos,data)
                 SELECT ?1,pos,data FROM chat_attachment_chunks WHERE id=?2",
                [own, &old],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            written += size;
            if written >= attachments::MAX_BYTES {
                // SQLite looks every tenth of a second whether one that waits can write.
                thread::sleep(Duration::from_millis(110));
                written = 0;
            }
        }
        Ok(())
    }

    /// Everything but the goal, which was for the old chat's work, and what waits or runs there.
    /// Gives the attachments that have a copy on the disk.
    fn make_fork(
        &self,
        (chat, turn): (Uuid, u64),
        from: &(Provider, Point),
        end: &str,
        turns: Vec<CopiedTurn>,
        attached: &Attached,
        question: Option<String>,
    ) -> io::Result<(Vec<Uuid>, Option<BatchItem>)> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if self.fork_point(chat, turn)? != *from {
            return Err(changed());
        }
        let (old, id) = (&attached.from, &attached.to);
        tx.execute(
            "INSERT INTO chats(id,cwd,provider,created) SELECT ?1,cwd,provider,?3 FROM chats WHERE id=?2",
            params![id, old, now()],
        )
        .map_err(db_err)?;
        for (table, sql) in [
            (
                "chat_provider_accounts",
                "INSERT INTO chat_provider_accounts(chat,account)
                 SELECT ?1,account FROM chat_provider_accounts WHERE chat=?2",
            ),
            // Which folder the account's has to be, so that no other takes its place.
            (
                "paired_agent_homes",
                "INSERT INTO paired_agent_homes(chat,identity)
                 SELECT ?1,identity FROM paired_agent_homes WHERE chat=?2",
            ),
            (
                "chat_options",
                "INSERT INTO chat_options(chat,model,permission,fast)
                 SELECT ?1,model,permission,fast FROM chat_options WHERE chat=?2",
            ),
            (
                "chat_codex_effort",
                "INSERT INTO chat_codex_effort(chat,model,effort)
                 SELECT ?1,model,effort FROM chat_codex_effort WHERE chat=?2",
            ),
            (
                "chat_plans",
                "INSERT INTO chat_plans(id) SELECT ?1 FROM chat_plans WHERE id=?2 AND plan IS NULL",
            ),
        ] {
            if inbox::has(&tx, table)? {
                tx.execute(sql, [id, old]).map_err(db_err)?;
            }
        }
        for turn in turns {
            copy_turn(&tx, turn, id)?;
        }
        tx.execute(
            "UPDATE chat_turn_ends SET message=?2 WHERE session=
                (SELECT session FROM turns WHERE chat=?1 ORDER BY number DESC LIMIT 1)",
            [id.as_str(), end],
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO chat_forks(chat,source,through)
             SELECT ?1,?2,max(number) FROM turns WHERE chat=?1",
            [id, old],
        )
        .map_err(db_err)?;
        // The session of a terminal can go on, which its first message then has to look for.
        tx.execute(
            "INSERT INTO chat_cli_sessions(chat,source,message,size,earlier,summarized)
             SELECT ?1,source,message,size,earlier,summarized FROM chat_cli_sessions
             WHERE chat=?2 AND source=?3 AND message=?4",
            [id, old, &from.1.thread, end],
        )
        .map_err(db_err)?;
        let new = id.parse().map_err(io::Error::other)?;
        titles::fork(&tx, chat, new)?;
        let laid = self.own_attachments(&tx, attached)?;
        tx.execute(
            "INSERT INTO chat_rewinds(chat,thread,message) VALUES(?,?,?)",
            params![id, from.1.thread, end],
        )
        .map_err(db_err)?;
        let question = match question {
            Some(text) if plans::on(&tx, id)? => Some(self.insert_planned(new, text, &[])?),
            Some(text) => Some(self.insert_queued(new, text, &[])?),
            None => None,
        };
        tx.commit().map_err(db_err)?;
        let item = |Queued { id, revision, .. }| BatchItem { id, revision };
        Ok((laid, question.map(item)))
    }

    /// Makes the copied attachments the new chat's own, and keeps the copies on the disk that its
    /// agent knows them by.
    fn own_attachments(&self, tx: &Transaction, attached: &Attached) -> io::Result<Vec<Uuid>> {
        let ready = tx
            .execute(
                "UPDATE chat_attachments SET ready=1,updated=? WHERE chat=?",
                params![now(), attached.to],
            )
            .map_err(db_err)?;
        if ready != attached.used.len() {
            return Err(changed());
        }
        let copy = self.store.root.join(DIRECTORY).join(&attached.from);
        let mut laid = vec![];
        for (old, own) in &attached.used {
            // A fork of a fork: the agent knows the first one's.
            let mut known = tx
                .execute(
                    "INSERT INTO chat_fork_files(id,from_chat,from_id)
                     SELECT ?1,from_chat,from_id FROM chat_fork_files WHERE id=?2",
                    [own, old],
                )
                .map_err(db_err)?;
            if known == 0 && copy.join(old).is_dir() {
                known = tx
                    .execute(
                        "INSERT INTO chat_fork_files(id,from_chat,from_id) VALUES(?,?,?)",
                        [own, &attached.from, old],
                    )
                    .map_err(db_err)?;
            }
            if known > 0 {
                laid.push(own.parse().map_err(io::Error::other)?);
            }
        }
        Ok(laid)
    }

    /// Where the chat was forked from, if it was.
    pub fn forked_from(&self, chat: Uuid) -> io::Result<Option<Forked>> {
        let row: Option<(String, Option<u64>)> = self
            .db
            .query_row(
                "SELECT source,(SELECT max(number) FROM turns WHERE chat=?1 AND number<=through)
                 FROM chat_forks WHERE chat=?1",
                [chat.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((source, through)) = row else {
            return Ok(None);
        };
        let source = source.parse().map_err(io::Error::other)?;
        let source = match titles::shown(&self.db, source) {
            Ok(name) => Some((source, name)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Some(Forked {
            source,
            through,
            terminal: self.unshown(chat)?,
        }))
    }

    /// The copies on the disk that the agent of a fork knows from before it, by chat and ID.
    pub(in crate::chat) fn fork_files(&self, chat: Uuid) -> io::Result<Vec<(String, String)>> {
        self.db
            .prepare(
                "SELECT from_chat,from_id FROM chat_fork_files
                 WHERE id IN (SELECT id FROM chat_attachments WHERE chat=?)",
            )
            .and_then(|mut q| {
                q.query_map([chat.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .map_err(db_err)
    }
}

#[cfg(test)]
mod tests;
