use super::*;
use std::path::PathBuf;

pub(super) fn order(db: &Connection) -> io::Result<&'static str> {
    Ok(if bots::inbox::has(db, "bot_group_order")? {
        "(SELECT position FROM bot_group_order WHERE g=bot_groups.id)"
    } else {
        "NULL"
    })
}

const CHATS: &str = "(SELECT chat FROM bot_group_chats WHERE g=?1)";

/// What the owner was shown. A group that holds something else by then is not deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    revision: u64,
    pub threads: u64,
    /// What the owner wrote and the answers to it.
    pub messages: u64,
    /// The bots' own conversations behind those. They stay as ordinary chats.
    pub chats: u64,
    /// Those without any message, which go.
    pub silent: u64,
}

/// A chat that is gone, its folder, and its provider account if it had one.
pub type GoneChat = (Uuid, PathBuf, Option<String>);

/// What went with a bot or a group, for whoever keeps something of it elsewhere.
#[derive(Debug, Default, PartialEq)]
pub struct Gone {
    /// The chats that had no message.
    pub chats: Vec<GoneChat>,
    /// The threads of a group.
    pub threads: Vec<Uuid>,
}

fn retire(tx: &Transaction<'_>, key: &str, revision: u64) -> io::Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS retired_bot_groups(g TEXT PRIMARY KEY,revision INTEGER NOT NULL);
        CREATE TRIGGER IF NOT EXISTS refuse_retired_group_room BEFORE INSERT ON bot_group_rooms
        WHEN EXISTS(SELECT 1 FROM retired_bot_groups WHERE g=NEW.g)
        BEGIN SELECT RAISE(ABORT,'Group has been removed'); END;").map_err(db_err)?;
    if bots::inbox::has(tx, "bot_group_order")? {
        tx.execute("DELETE FROM bot_group_order WHERE g=?", [key])
            .map_err(db_err)?;
    }
    for statement in [
        "DELETE FROM bot_group_members WHERE g=?",
        "DELETE FROM bot_group_rooms WHERE g=?",
        "DELETE FROM bot_groups WHERE id=?",
    ] {
        tx.execute(statement, [key]).map_err(db_err)?;
    }
    tx.execute(
        "INSERT INTO retired_bot_groups(g,revision) VALUES(?,?)",
        params![key, revision],
    )
    .map_err(db_err)?;
    Ok(())
}

impl Chats {
    fn group_contents(&self, id: Uuid) -> io::Result<Contents> {
        let group = self.group(id)?;
        let active: bool = self
            .db
            .query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM turns WHERE state IN ('queued','running') AND chat IN {CHATS})"),
                [&group.id],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if active {
            return Err(invalid(
                "A bot is still answering in this group. Stop it or wait until it is done, then delete the group.",
            ));
        }
        if bots::delete::edited(&self.db, CHATS, &group.id)? {
            return Err(invalid(
                "A queued message of this group is being edited. Finish that first, then delete the group.",
            ));
        }
        self.db
            .query_row(
                "SELECT (SELECT count(*) FROM bot_group_rooms WHERE g=?1),
                        (SELECT count(*) FROM bot_group_posts WHERE g=?1)
                        +(SELECT count(*) FROM bot_group_deliveries d JOIN bot_group_posts p ON p.seq=d.post WHERE p.g=?1),
                        (SELECT count(*) FROM bot_group_chats c WHERE g=?1 AND EXISTS(SELECT 1 FROM turns WHERE chat=c.chat)),
                        (SELECT count(*) FROM bot_group_chats c WHERE g=?1 AND NOT EXISTS(SELECT 1 FROM turns WHERE chat=c.chat))",
                [&group.id],
                |r| {
                    Ok(Contents {
                        revision: group.revision,
                        threads: r.get(0)?,
                        messages: r.get(1)?,
                        chats: r.get(2)?,
                        silent: r.get(3)?,
                    })
                },
            )
            .map_err(db_err)
    }

    /// What deleting this group takes with it, or why it cannot be deleted now.
    pub fn review_group_deletion(&self, id: Uuid) -> io::Result<Contents> {
        self.settle(CHATS, &id.to_string())?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let shown = self.group_contents(id)?;
        tx.commit().map_err(db_err)?;
        Ok(shown)
    }

    /// Deletes a group with its threads and messages, as the owner on this computer. Its bots stay.
    /// Returns the chats that are gone, those without any message.
    pub fn delete_group(&self, id: Uuid, shown: &Contents) -> io::Result<Gone> {
        let key = id.to_string();
        self.settle(CHATS, &key)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if self.group_contents(id)? != *shown {
            return Err(invalid(
                "This group changed since you were asked. Nothing was deleted. Check it again.",
            ));
        }
        let chats = tx
            .prepare(
                "SELECT c.chat,r.title||coalesce(' · '||(SELECT json_extract(role,'$.name') FROM bots WHERE id=c.bot),'')
                 FROM bot_group_chats c LEFT JOIN bot_group_rooms r ON r.id=c.room WHERE c.g=?",
            )
            .map_err(db_err)?
            .query_map([&key], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<(String, Option<String>)>>>()
            .map_err(db_err)?;
        if bots::inbox::has(&tx, "bot_thread_titles")? {
            tx.execute(
                "DELETE FROM bot_thread_titles WHERE room IN (SELECT id FROM bot_group_rooms WHERE g=?)",
                [&key],
            )
            .map_err(db_err)?;
        }
        for statement in [
            "DELETE FROM bot_group_answers_seen WHERE turn IN (SELECT d.turn FROM bot_group_deliveries d
                 JOIN bot_group_posts p ON p.seq=d.post WHERE p.g=?)",
            "DELETE FROM bot_group_deliveries WHERE post IN (SELECT seq FROM bot_group_posts WHERE g=?)",
            "DELETE FROM bot_group_posts WHERE g=?",
            "DELETE FROM bot_group_chats WHERE g=?",
        ] {
            tx.execute(statement, [&key]).map_err(db_err)?;
        }
        let mut gone = Gone::default();
        for room in ids(&tx, "SELECT id FROM bot_group_rooms WHERE g=?", &key)? {
            gone.threads.push(room.parse().map_err(io::Error::other)?);
        }
        for (chat, name) in chats {
            if let Some((cwd, account)) = bots::delete::release(&tx, &chat, name.as_deref())? {
                let chat = chat.parse().map_err(io::Error::other)?;
                gone.chats.push((chat, cwd, account));
            }
        }
        retire(&tx, &key, shown.revision)?;
        tx.commit().map_err(db_err)?;
        self.tidy_files();
        Ok(gone)
    }

    /// Assign one stable sort key. Equal keys use the group UUID and
    /// unranked rooms follow the ranked groups in their original order.
    pub fn reorder_group(&self, id: Uuid, expected: u64, position: u32) -> io::Result<Group> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let group = self.group(id)?;
        if group.revision != expected {
            return Err(invalid("Group revision changed"));
        }
        if group.sidebar_order == Some(position) {
            return Ok(group);
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS bot_group_order(g TEXT PRIMARY KEY,position INTEGER NOT NULL CHECK(position>=0))").map_err(db_err)?;
        tx.execute(
            "INSERT INTO bot_group_order(g,position) VALUES(?1,?2)
            ON CONFLICT(g) DO UPDATE SET position=excluded.position",
            params![id.to_string(), position],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE bot_groups SET revision=revision+1 WHERE id=?1",
            [id.to_string()],
        )
        .map_err(db_err)?;
        let changed = self.group(id)?;
        tx.commit().map_err(db_err)?;
        Ok(changed)
    }

    /// Empty groups have one default room, no posts and no member
    /// conversations. Removing one never drops a message or a bot.
    pub fn check_empty_group(&self, id: Uuid, expected: u64) -> io::Result<()> {
        let empty: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_groups WHERE id=?1 AND revision=?2)
             AND NOT EXISTS(SELECT 1 FROM bot_group_rooms WHERE g=?1 AND id!=?1)
             AND NOT EXISTS(SELECT 1 FROM bot_group_posts WHERE g=?1)
             AND NOT EXISTS(SELECT 1 FROM bot_group_chats WHERE g=?1)",
                params![id.to_string(), expected],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !empty {
            return Err(invalid(
                "Review the current group revision and remove only an empty group",
            ));
        }
        Ok(())
    }
    pub fn delete_empty_group(&self, id: Uuid, expected: u64) -> io::Result<()> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let removed: bool = bots::inbox::has(&tx, "retired_bot_groups")?
            && tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM retired_bot_groups WHERE g=?1 AND revision=?2)",
                    params![id.to_string(), expected],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
        if removed {
            return Ok(());
        }
        self.check_empty_group(id, expected)?;
        retire(&tx, &id.to_string(), expected)?;
        tx.commit().map_err(db_err)
    }
}

#[cfg(test)]
mod tests;
