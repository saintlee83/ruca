//! Opaque upload IDs only. A paired client cannot supply a pathname or
//! substitute an attachment that originated in a local message.
use super::{Chats, MAX, Publication, Uuid, attachments, db_err, invalid, io, notes};
use rusqlite::params;

impl Chats {
    /// The caller owns the queue transaction. Only read metadata until the
    /// complete prompt and the queue entry have both been accepted.
    pub(in crate::chat) fn paired_message(
        &self,
        chat: Uuid,
        mut prompt: String,
        ids: &[Uuid],
    ) -> io::Result<(String, Vec<attachments::Attachment>)> {
        if ids.is_empty() {
            return Ok((prompt, vec![]));
        }
        self.require_paired_files(chat, ids)?;
        let mut chosen = Vec::with_capacity(ids.len());
        let mut labels = vec![];
        let mut room = attachments::free(&self.db)?;
        for &id in ids {
            let item = attachments::get(&self.db, chat, id)?;
            room = room
                .checked_sub(item.size)
                .ok_or_else(|| invalid("Not enough disk space for the files."))?;
            labels.push(self.copy_label(chat, id, &item.name, item.size)?);
            chosen.push(item);
        }
        prompt.push_str(&notes(&labels));
        crate::chat::queued::validate(&prompt)?;
        Ok((prompt, chosen))
    }

    pub(in crate::chat) fn publish_paired_files(
        &self,
        chat: Uuid,
        items: Vec<attachments::Attachment>,
    ) -> io::Result<Publication> {
        let mut staged = vec![];
        for item in items {
            let bytes = attachments::verified_bytes(&self.db, &item)?;
            staged.push(self.stage_copy(chat, item.id, &item.name, &bytes)?);
        }
        Publication::publish(staged)
    }

    fn require_paired_files(&self, chat: Uuid, ids: &[Uuid]) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let rejected = || io::Error::from(io::ErrorKind::PermissionDenied);
        if ids.len() > MAX
            || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
        {
            return Err(invalid("Choose up to 16 different files"));
        }
        let known: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master
             WHERE type='table' AND name='paired_file_uploads')",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !known {
            return Err(rejected());
        }
        let mut query = self.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM paired_file_uploads p JOIN chat_attachments a ON a.id=p.id
             WHERE a.chat=?1 AND a.id=?2 AND a.ready=1 AND instr(a.name,':')=0)"
        ).map_err(db_err)?;
        for id in ids {
            let allowed: bool = query
                .query_row(params![chat.to_string(), id.to_string()], |r| r.get(0))
                .map_err(db_err)?;
            if !allowed {
                return Err(rejected());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Store,
        chat::{Provider, files::split},
    };

    #[test]
    fn paired_copies_belong_to_the_chat_and_a_retry_does_not_recreate_them() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let chat = chats.create(root.path(), Provider::Claude)?;
        let other = chats.create(root.path(), Provider::Claude)?;
        let start = |owner| -> io::Result<Uuid> {
            let id = chats.attachment_start(owner, "report.bin", 3, None)?.id;
            chats.attachment_append(owner, id, 0, b"a\0b")?;
            Ok(id)
        };
        let private = start(chat)?;
        chats.attachment_commit(chat, private)?;
        let request = Uuid::new_v4();
        let send =
            |files: &[Uuid]| chats.queue_once_with_files(chat, request, String::new(), &[], files);
        assert!(send(&[private]).is_err());
        let remote = start(other)?;
        chats.attachment_commit_from_peer(other, remote, None)?;
        let candidate = start(chat)?;
        assert!(send(&[candidate]).is_err());
        chats.attachment_commit_from_peer(chat, candidate, None)?;
        for refused in [
            &[private][..],
            &[remote],
            &[candidate, candidate],
            &[candidate, remote],
        ] {
            assert!(send(refused).is_err());
        }
        assert!(chats.queue_list(chat)?.is_empty());
        // A rejected complete prompt leaves neither a copy nor a draft flag.
        let limit = "a".repeat(crate::chat::PROMPT_LIMIT);
        assert!(
            chats
                .queue_once_with_files(chat, request, limit, &[], &[candidate])
                .is_err()
        );
        let copy = chats.copy_label(chat, candidate, "report.bin", 3)?;
        assert!(!std::path::Path::new(&copy.path).exists());
        let drafts: usize = chats
            .db
            .query_row(
                "SELECT count(*) FROM chat_unsent_files WHERE id=?",
                [candidate.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        assert_eq!(drafts, 0);
        assert_eq!(chats.verified_attachment(chat, candidate, 3)?.1, b"a\0b");
        let id = send(&[candidate])?;
        let listed = chats.queue_list(chat)?;
        assert_eq!(listed.len(), 1);
        let copy = split(&listed[0].prompt).1.remove(0);
        assert_eq!(copy.id, candidate);
        assert_eq!(std::fs::read(&copy.path)?, b"a\0b");
        let serialized = serde_json::to_string(&listed)?;
        assert!(serialized.contains("report.bin") && !serialized.contains("chat-files"));
        assert_eq!(send(&[candidate])?, id);
        assert!(send(&[private]).is_err());
        chats.queue_delete(chat, id, 1)?;
        chats.remove_attachment(chat, candidate, false)?;
        assert_eq!(send(&[candidate])?, id);
        assert!(chats.queue_list(chat)?.is_empty());
        assert!(chats.require_paired_files(chat, &[candidate]).is_err());
        Ok(())
    }
}
