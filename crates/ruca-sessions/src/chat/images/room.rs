//! Room for a new picture of a tool. Once the files of all chats take the limit, the oldest pictures
//! of tools go, without a question. So only one goes that a step names as given back by its tool and
//! that nothing else has: a file of the user's can be called "Tool image.png" too.
use super::{TOOL, attachments, db_err, invalid};
use rusqlite::{Connection, params};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
};

/// The most that goes in one transaction, in bytes and in pictures: whoever else writes waits
/// meanwhile, and gives up after 3 seconds.
const BYTES: u64 = attachments::MAX_BYTES;
const COUNT: usize = 1000;

/// What a step says of a picture that went, and of several. A window reads a turn again when its
/// steps have another length, so these are not as long as what they take the place of.
const ONE: &str = "Older image deleted to make room.";
const SEVERAL: &str = "Older images deleted to make room.";

/// What can be a tool's by its name and was there before the latest turn of its chat. What a rewind
/// took away is in no chat for as long as it can come back.
const EARLIER: &str = "FROM chat_attachments a
    WHERE a.ready=1 AND a.name IN (?1||'.png',?1||'.jpg')
        AND EXISTS(SELECT 1 FROM chats WHERE id=a.chat)
        AND a.updated<(SELECT created FROM turns WHERE chat=a.chat ORDER BY number DESC LIMIT 1)";

/// By the number of the turn that shows them.
type Gone = BTreeMap<u64, HashSet<String>>;

/// Deletes the oldest pictures of tools until `new` more bytes fit into `limit`, in the caller's
/// transaction, which is to be rolled back on an error. False if more has to go in another one. The
/// `first` makes sure that there is enough for all of them, as what went does not come back.
pub(super) fn make(tx: &Connection, new: u64, limit: u64, first: bool) -> io::Result<bool> {
    attachments::drop_stale(tx)?;
    let over = (attachments::stored(tx)? + new).saturating_sub(limit);
    if over == 0 {
        return Ok(true);
    }
    let all = format!("SELECT coalesce(sum(a.size),0) {EARLIER}");
    let all: u64 = tx.query_row(&all, [TOOL], |r| r.get(0)).map_err(db_err)?;
    let found = if all < over {
        None
    } else {
        oldest(tx, over, first)?
    };
    let (gone, enough) = found.ok_or_else(|| {
        invalid(
            "The files in your chats take 1 GB, and there is no older image of a tool to delete.",
        )
    })?;
    for (turn, ids) in gone {
        let steps = "SELECT steps FROM turns WHERE number=?";
        let steps: String = tx.query_row(steps, [turn], |r| r.get(0)).map_err(db_err)?;
        let mut steps = serde_json::from_str(&steps)?;
        each(&mut steps, &mut |step| take_out(step, &ids));
        let store = "UPDATE turns SET steps=? WHERE number=?";
        tx.execute(store, params![steps.to_string(), turn])
            .map_err(db_err)?;
        for id in ids {
            attachments::remove(tx, &id)?;
        }
    }
    Ok(enough)
}

/// The oldest pictures of tools that take `over` bytes, or as many as go at once, and whether that
/// is enough. None if there are too few, which with `all` is found out beyond those too.
fn oldest(tx: &Connection, over: u64, all: bool) -> io::Result<Option<(Gone, bool)>> {
    let (mut gone, mut freed, mut count, mut enough) = (Gone::new(), 0, 0, true);
    let mut chats: HashMap<String, Returned> = HashMap::new();
    let mut q = tx
        .prepare(&format!(
            "SELECT a.id,a.chat,a.size {EARLIER} ORDER BY a.rowid"
        ))
        .map_err(db_err)?;
    let mut rows = q.query([TOOL]).map_err(db_err)?;
    while freed < over {
        enough = freed < BYTES && count < COUNT;
        if !enough && !all {
            break;
        }
        let Some(row) = rows.next().map_err(db_err)? else {
            return Ok(None);
        };
        let read = || Ok((row.get(0)?, row.get(1)?, row.get(2)?));
        let (id, chat, size): (String, String, u64) = read().map_err(db_err)?;
        let Some(turn) = chats.entry(chat.clone()).or_default().by(tx, &chat, &id)? else {
            continue;
        };
        if elsewhere(tx, &chat, &id)? {
            continue;
        }
        if enough {
            gone.entry(turn).or_default().insert(id);
        }
        freed += size;
        count += 1;
    }
    Ok(Some((gone, enough)))
}

/// The pictures that the steps of a chat's earlier turns name as given back by a tool, with the
/// number of the turn, as far as they were read. The steps of a long chat can take hundreds of
/// megabytes, and its oldest pictures are in the first ones.
#[derive(Default)]
struct Returned {
    pictures: HashMap<String, u64>,
    /// The last turn that was read.
    to: u64,
}

impl Returned {
    /// The turn that shows the picture. Those of the chat's latest turn, and of one that runs, stay.
    fn by(&mut self, tx: &Connection, chat: &str, id: &str) -> io::Result<Option<u64>> {
        let mut q = tx
            .prepare_cached(
                "SELECT number,steps FROM turns WHERE chat=?1 AND number>?2
                    AND state NOT IN ('queued','running')
                    AND number<(SELECT max(number) FROM turns WHERE chat=?1)
                    AND instr(steps,'\"returned\":') ORDER BY number",
            )
            .map_err(db_err)?;
        let mut rows = q.query(params![chat, self.to]).map_err(db_err)?;
        while !self.pictures.contains_key(id) {
            let Some(row) = rows.next().map_err(db_err)? else {
                self.to = i64::MAX as u64;
                break;
            };
            self.to = row.get(0).map_err(db_err)?;
            let steps = row.get_ref(1).map_err(db_err)?.as_str();
            // What cannot be read keeps its pictures.
            let Ok(mut steps) = serde_json::from_str(steps.map_err(io::Error::other)?) else {
                continue;
            };
            each(&mut steps, &mut |step| {
                let ids = step["returned"].as_array().into_iter().flatten();
                let ids = ids.filter_map(|id| Some((id.as_str()?.to_owned(), self.to)));
                self.pictures.extend(ids);
            });
        }
        Ok(self.pictures.get(id).copied())
    }
}

/// Goes over the steps of a turn and those of the subagents among them.
fn each(steps: &mut Value, act: &mut impl FnMut(&mut Value)) {
    for step in steps.as_array_mut().into_iter().flatten() {
        act(step);
        if let Some(steps) = step.pointer_mut("/agent/steps") {
            each(steps, act);
        }
    }
}

/// Whether a message, an answer, a draft or an agent's folder has the picture too.
fn elsewhere(tx: &Connection, chat: &str, id: &str) -> io::Result<bool> {
    let (Ok(chat), Ok(uuid)) = (chat.parse(), id.parse()) else {
        return Ok(true);
    };
    let sql = "SELECT EXISTS(SELECT 1 FROM chat_unsent_files WHERE id=?1
        UNION ALL SELECT 1 FROM chat_fork_files WHERE id=?1 OR from_id=?1)";
    let laid: bool = tx.query_row(sql, [id], |r| r.get(0)).map_err(db_err)?;
    Ok(laid || attachments::in_use(tx, chat, uuid, true)?)
}

/// Has a step say that it had the pictures among `ids`, in the place of those.
fn take_out(step: &mut Value, ids: &HashSet<String>) {
    let Some(shown) = step.get_mut("returned").and_then(Value::as_array_mut) else {
        return;
    };
    let before = shown.len();
    shown.retain(|id| !id.as_str().is_some_and(|id| ids.contains(id)));
    let (went, empty) = (before - shown.len(), shown.is_empty());
    if went == 0 {
        return;
    }
    if empty && let Some(step) = step.as_object_mut() {
        step.remove("returned");
    }
    let said = step["withheld"].as_str().unwrap_or_default();
    let other = said.trim_end_matches(SEVERAL).trim_end_matches(ONE);
    let note = match went > 1 || other.len() < said.len() {
        true => SEVERAL,
        false => ONE,
    };
    let line = if other.is_empty() || other.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    step["withheld"] = format!("{other}{line}{note}").into();
}

#[cfg(test)]
mod tests;
