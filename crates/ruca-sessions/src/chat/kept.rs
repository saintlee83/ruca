//! One connection to the chats that a window keeps open, to see cheaply whether anything changed.
use super::{Chats, DATABASE, Store, current_wal_schema, db_err, io, schedule};
use crate::terminal_recovery::{FileId, entry_id};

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
            if !current_wal_schema(&self.chats.db)? {
                return Ok(false);
            }
            schedule::added_schema(&self.chats.db)?;
            self.checked = others;
        }
        Ok(true)
    }
}

impl Kept {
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

#[cfg(test)]
mod tests;
