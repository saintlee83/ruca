//! One connection to the chats that a window keeps open, to see cheaply whether anything changed.
use super::{
    Chats, DATABASE, OptionalExtension, Store, TURN, Turn, Uuid, current_wal_schema, db_err, io,
    page, read_turn, schedule,
};
use crate::terminal_recovery::{FileId, entry_id};
use std::collections::HashMap;

/// What the chats stood at. Nothing was written between two equal ones, by anybody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stand {
    opened: u64,
    /// SQLite moves this for the commits of other connections, and only for those.
    others: i64,
    own: u64,
}

struct Open {
    chats: Chats,
    file: Option<FileId>,
    /// The `others` its schema was last checked at.
    checked: i64,
}

#[derive(Default)]
pub struct Kept {
    open: Option<Open>,
    opened: u64,
}

fn others(chats: &Chats) -> io::Result<i64> {
    chats
        .db
        .pragma_query_value(None, "data_version", |r| r.get(0))
        .map_err(db_err)
}

impl Open {
    /// Whether the connection still serves: a newer Ruca may have moved the schema on.
    fn current(&mut self) -> io::Result<bool> {
        let others = others(&self.chats)?;
        if others != self.checked {
            if !current_wal_schema(&self.chats.db)? || !schedule::has_added(&self.chats.db)? {
                return Ok(false);
            }
            self.checked = others;
        }
        Ok(true)
    }
}

impl Kept {
    /// Lets go of the file. The next look opens it anew, at a stand it never had.
    pub fn close(&mut self) {
        self.open = None;
    }

    /// The chats of `store`, and what they stand at before the caller reads: what is written
    /// meanwhile, by the caller too, shows in the next look.
    pub fn look(&mut self, store: &Store) -> io::Result<(&Chats, Stand)> {
        let path = store.root.join(DATABASE);
        // Another file can take the database's place, which the connection would never see.
        let file = entry_id(&path).ok();
        let mut open = self.open.take().filter(|open| {
            file.is_some() && open.file == file && open.chats.store.root == store.root
        });
        if !open
            .as_mut()
            .is_some_and(|open| open.current().unwrap_or(false))
        {
            drop(open);
            let chats = store.chats()?;
            self.opened += 1;
            open = Some(Open {
                file: file.or_else(|| entry_id(&path).ok()),
                checked: others(&chats)?,
                chats,
            });
        }
        let open = self.open.insert(open.expect("opened above"));
        let stand = Stand {
            opened: self.opened,
            others: open.checked,
            own: open.chats.db.total_changes(),
        };
        Ok((&open.chats, stand))
    }
}

/// What the turns that a window shows were like when it read them.
#[derive(Default)]
pub struct Known(HashMap<u64, Mark>);

/// Whose turn it is and its state, when it was over, the bytes of its answer, error and steps, and
/// whether the context was cleared after it. SQLite tells all that without reading the texts.
type Mark = (String, String, [i64; 4], bool);

impl Chats {
    /// Like [`Chats::history`], for a window that shows `turns` already, as `known` has them. Only
    /// what can have changed since is read: a turn that is over is at most added to, or an old
    /// picture of a tool goes from it, which leaves its steps with another length.
    pub fn history_again(
        &self,
        known: &mut Known,
        turns: &[Turn],
        id: Uuid,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Vec<Turn>> {
        self.info(id)?;
        self.reconcile(id)?;
        let cleared = self.cleared()?;
        let mut q = self
            .db
            .prepare(&format!(
                "SELECT number,session,state,coalesce(finished,-1),octet_length(answer),
                    coalesce(octet_length(error),-1),octet_length(steps),{cleared}
                 FROM turns WHERE chat=? AND number<? ORDER BY number DESC LIMIT ?"
            ))
            .map_err(db_err)?;
        let marks = q
            .query_map(page(id, before, limit), |r| {
                let numbers = [r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?];
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?, numbers, r.get(7)?)))
            })
            .and_then(Iterator::collect::<rusqlite::Result<Vec<(u64, Mark)>>>)
            .map_err(db_err)?;
        let mut q = self
            .db
            .prepare(&format!(
                "SELECT {TURN},{cleared} FROM turns WHERE number=?"
            ))
            .map_err(db_err)?;
        let mut fresh = Vec::with_capacity(marks.len());
        for (number, mark) in marks.iter().rev() {
            let over = !matches!(&*mark.1, "queued" | "running");
            let same = over && known.0.get(number) == Some(mark);
            let shown = turns.iter().find(|turn| same && turn.number == *number);
            if let Some(turn) = shown {
                fresh.push(turn.clone());
                continue;
            }
            #[cfg(test)]
            READ.set(READ.get() + 1);
            // It may be gone since. What it got since is read again next time.
            let read = q.query_row([number], |r| Ok(read_turn(r))).optional();
            fresh.extend(read.map_err(db_err)?.transpose()?);
        }
        known.0 = marks.into_iter().collect();
        Ok(fresh)
    }

    /// Whether something happened since the last look that nobody writes down: the worker of a turn
    /// died, or one of the `holds` on queued messages ran out.
    pub fn passed(&self, id: Uuid, holds: usize) -> io::Result<bool> {
        let written = self.db.total_changes();
        self.reconcile(id)?;
        Ok(self.db.total_changes() != written || self.queue_holds(id)?.len() != holds)
    }
}

#[cfg(test)]
thread_local! {
    /// How many turns were read whole.
    static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
