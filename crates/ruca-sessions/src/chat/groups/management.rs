use super::*;

pub(super) fn order(db: &Connection) -> io::Result<&'static str> {
    Ok(if bots::inbox::has(db, "bot_group_order")? {
        "(SELECT position FROM bot_group_order WHERE g=bot_groups.id)"
    } else {
        "NULL"
    })
}

impl Chats {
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
        tx.execute_batch("CREATE TABLE IF NOT EXISTS retired_bot_groups(g TEXT PRIMARY KEY,revision INTEGER NOT NULL);
            CREATE TRIGGER IF NOT EXISTS refuse_retired_group_room BEFORE INSERT ON bot_group_rooms
            WHEN EXISTS(SELECT 1 FROM retired_bot_groups WHERE g=NEW.g)
            BEGIN SELECT RAISE(ABORT,'Group has been removed'); END;").map_err(db_err)?;
        let removed: bool = tx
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
        let key = id.to_string();
        if bots::inbox::has(&tx, "bot_group_order")? {
            tx.execute("DELETE FROM bot_group_order WHERE g=?", [&key])
                .map_err(db_err)?;
        }
        for statement in [
            "DELETE FROM bot_group_members WHERE g=?",
            "DELETE FROM bot_group_rooms WHERE g=?",
            "DELETE FROM bot_groups WHERE id=?",
        ] {
            tx.execute(statement, [&key]).map_err(db_err)?;
        }
        tx.execute(
            "INSERT INTO retired_bot_groups(g,revision) VALUES(?,?)",
            params![key, expected],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
}
