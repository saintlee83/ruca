//! Move the owner's idle, ordinary conversations with an identified local
//! project. Bot jobs and terminal processes keep their own launch identities.
use super::{Chats, Uuid, db_err, invalid};
use crate::State;
use ruca_workspace::reconnect::WorkspaceMove;
use rusqlite::{Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// Identities only. The reconnect request never contains chat text.
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
pub struct Chat {
    pub id: Uuid,
    pub workspace: usize,
    pub account: Option<String>,
    created: u64,
}

impl Chats {
    fn movable(&self, tx: &Transaction<'_>, path: &Path) -> io::Result<Vec<Chat>> {
        // Include sleeping conversations, which the normal chat list omits.
        let encoded = serde_json::to_vec(path.as_os_str())?;
        let mut statement = tx
            .prepare(
                "SELECT id FROM chats WHERE cwd=?1
             AND NOT EXISTS (SELECT 1 FROM bot_threads WHERE chat=chats.id)
             AND NOT EXISTS (SELECT 1 FROM bot_group_chats WHERE chat=chats.id)
             AND NOT EXISTS (SELECT 1 FROM bot_work WHERE chat=chats.id)
             AND NOT EXISTS (SELECT 1 FROM scheduled_work WHERE chat=chats.id)
             AND NOT EXISTS (SELECT 1 FROM run_workers WHERE chat=chats.id)
             ORDER BY id",
            )
            .map_err(db_err)?;
        let ids = statement
            .query_map([encoded], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        let mut chats = Vec::new();
        for id in ids {
            let id = id.map_err(db_err)?.parse().map_err(io::Error::other)?;
            if Self::contact_waiting(tx, id)? {
                return Err(invalid(
                    "Finish pending conversations and queued messages before reconnecting.",
                ));
            }
            let info = self.info(id)?;
            chats.push(Chat {
                id,
                workspace: 0,
                account: info.account.map(|a| a.name),
                created: info.created_ms,
            });
        }
        Ok(chats)
    }

    fn clear_to_move(&self, from: &Path, to: &Path) -> io::Result<()> {
        if from == to
            || !from.is_absolute()
            || !to.is_absolute()
            || from.try_exists()?
            || to.canonicalize()? != to
        {
            return Err(invalid(
                "The selected folders changed. Locate the project again.",
            ));
        }
        let inside = |path: &Path| {
            [from, to].iter().any(|dir| {
                ruca_workspace::simplified_path(path)
                    .starts_with(ruca_workspace::simplified_path(dir))
            })
        };
        for (session, owner) in self.store.list_for_desktop(|_| false)? {
            if let Some(why) = session.unplaced_reason() {
                return Err(io::Error::other(why));
            }
            if matches!(session.state, State::Starting | State::Running)
                && (inside(&session.cwd) || owner.as_deref().is_some_and(inside))
            {
                return Err(invalid(
                    "Stop running terminals and agents in this folder before reconnecting.",
                ));
            }
        }
        Ok(())
    }

    fn destination(&self, tx: &Transaction<'_>, path: &Path) -> io::Result<Vec<Chat>> {
        let chats = self.movable(tx, path)?;
        let encoded = serde_json::to_vec(path.as_os_str())?;
        let (total, bots): (usize, bool) = tx
            .query_row(
                "SELECT (SELECT count(*) FROM chats WHERE cwd=?1),
                    EXISTS(SELECT 1 FROM bots WHERE cwd=?1)",
                [encoded],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(db_err)?;
        if total != chats.len() || bots {
            return Err(invalid(
                "The destination already has bot or automation history.",
            ));
        }
        Ok(chats)
    }

    /// All folders are read under the same snapshot, including linked
    /// worktrees whose directories moved along with the project.
    fn move_rows(
        &self,
        tx: &Transaction<'_>,
        paths: &[WorkspaceMove],
    ) -> io::Result<(Vec<Chat>, Vec<Chat>)> {
        let (mut before, mut after) = (vec![], vec![]);
        for (i, pair) in paths.iter().enumerate() {
            let attach = |mut chat: Chat| {
                chat.workspace = i;
                chat
            };
            before.extend(self.movable(tx, &pair.from)?.into_iter().map(attach));
            after.extend(self.destination(tx, &pair.to)?.into_iter().map(attach));
        }
        Ok((before, after))
    }

    fn check_move_roots(&self, paths: &[WorkspaceMove]) -> io::Result<()> {
        let first = paths
            .first()
            .ok_or_else(|| invalid("Missing project location"))?;
        self.clear_to_move(&first.from, &first.to)?;
        for child in &paths[1..] {
            let suffix = child
                .from
                .strip_prefix(&first.from)
                .map_err(io::Error::other)?;
            if suffix.as_os_str().is_empty()
                || child.to != first.to.join(suffix)
                || child.check_destination().is_err()
            {
                return Err(invalid("A nested workspace changed."));
            }
        }
        Ok(())
    }

    /// Check the same inbox and directory constraints at review and at restart.
    pub fn review_moved_chats(&self, paths: &[WorkspaceMove]) -> io::Result<Vec<Chat>> {
        self.check_move_roots(paths)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let (before, after) = self.move_rows(&tx, paths)?;
        if !after.is_empty() {
            return Err(invalid(
                "The destination already has conversations. Choose a folder without another history.",
            ));
        }
        Ok(before)
    }

    /// Recheck the reviewed set under the writer lock. A recovery may find the
    /// whole previous transaction committed. It may never merge two histories.
    pub fn reconnect_chats<T>(
        &self,
        paths: &[WorkspaceMove],
        reviewed: &[Chat],
        recovering: bool,
        transfer: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        self.check_move_roots(paths)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let (before, after) = self.move_rows(&tx, paths)?;
        if before == reviewed && after.is_empty() {
            let mut update = tx
                .prepare("UPDATE chats SET cwd=?1 WHERE id=?2 AND cwd=?3")
                .map_err(db_err)?;
            for chat in &before {
                let pair = &paths[chat.workspace];
                let old = serde_json::to_vec(pair.from.as_os_str())?;
                let new = serde_json::to_vec(pair.to.as_os_str())?;
                if update
                    .execute(params![new, chat.id.to_string(), old])
                    .map_err(db_err)?
                    != 1
                {
                    return Err(invalid("A conversation moved during review."));
                }
            }
        } else if !(recovering && before.is_empty() && after == reviewed) {
            return Err(invalid(
                "The conversations changed since review. Locate the project again.",
            ));
        }
        let result = transfer()?;
        // A newly occupied archive slot must also roll back the chat move.
        for pair in paths {
            pair.check_destination()?;
        }
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, chat::Provider};

    #[test]
    fn history_follows_the_folder_exactly_once_and_rolls_back_on_error() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let from = root.path().join("before");
        std::fs::create_dir(&from)?;
        let from = from.canonicalize()?;
        let to = root.path().join("after");
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(&from, Provider::Codex)?;
        std::fs::rename(&from, &to)?;
        let to = to.canonicalize()?;
        let paths = [WorkspaceMove::live(from.clone(), to.clone())];
        let rows = chats.review_moved_chats(&paths)?;
        assert_eq!(rows[0].id, id);
        let fail = || Err::<(), _>(io::Error::other("cannot save tabs"));
        assert!(chats.reconnect_chats(&paths, &rows, false, fail).is_err());
        assert_eq!(chats.info(id)?.cwd, from);
        chats.reconnect_chats(&paths, &rows, false, || Ok(()))?;
        assert_eq!(chats.info(id)?.cwd, to);
        assert!(chats.review_moved_chats(&paths).is_err());
        chats.reconnect_chats(&paths, &rows, true, || Ok(()))?;
        assert_eq!(chats.list_in(&to)?.len(), 1);
        Ok(())
    }

    #[test]
    fn pending_work_and_a_new_recipient_block_relocation() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let from = root.path().join("before");
        std::fs::create_dir(&from)?;
        let from = from.canonicalize()?;
        let to = root.path().join("after");
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(&from, Provider::Codex)?;
        std::fs::rename(&from, &to)?;
        let to = to.canonicalize()?;
        let paths = [WorkspaceMove::live(from.clone(), to.clone())];
        let rows = chats.review_moved_chats(&paths)?;
        let item = chats.queue_add(id, "keep these words".into())?;
        assert!(
            chats
                .reconnect_chats(&paths, &rows, false, || Ok(()))
                .is_err()
        );
        chats.queue_delete(id, item.id, item.revision)?;
        chats.create(&to, Provider::Codex)?;
        assert!(
            chats
                .reconnect_chats(&paths, &rows, false, || Ok(()))
                .is_err()
        );
        assert_eq!(chats.info(id)?.cwd, from);
        Ok(())
    }
}
