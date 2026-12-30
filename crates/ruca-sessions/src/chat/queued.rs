use super::{
    Admission, Chats, Connection, OptionalExtension, PROMPT_LIMIT, StillCurrent, Uuid, db_err,
    files, invalid, mentions, now, params,
};
use serde::{Deserialize, Serialize};
mod background;
pub use background::QueuePass;
mod batch;
pub use batch::BatchReceipt;
mod delivery;
pub use delivery::{Change as DeliveryChange, Delivery, Review as QueueReview, is_delivery_paused};
mod holds;
pub use holds::{EditAction, EditHold, is_edit_held};
pub(super) mod steers;
pub(super) mod upcoming;
use std::{io, path::Path};
pub use steers::Steerable;
pub use upcoming::Upcoming;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchItem {
    pub id: Uuid,
    pub revision: u32,
}

impl std::str::FromStr for BatchItem {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let error = "Specify a queued message as UUID:REVISION";
        let (id, revision) = value.split_once(':').ok_or(error)?;
        let id = id.parse::<Uuid>().map_err(|_| error)?;
        let revision = revision.parse::<u32>().map_err(|_| error)?;
        if id.is_nil() || revision == 0 {
            return Err(error);
        }
        Ok(Self { id, revision })
    }
}

#[derive(Debug, Serialize)]
pub struct Queued {
    pub id: Uuid,
    pub revision: u32,
    #[serde(serialize_with = "super::mentions::serialize")]
    pub prompt: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub image_attachments: Vec<Uuid>,
    /// Written in Plan mode, which it is sent in whatever the chat is in by then.
    #[serde(skip)]
    pub plan: bool,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Queued> {
    let id: String = r.get(0)?;
    let stored: String = r.get(3)?;
    Ok(Queued {
        id: id.parse().map_err(|_| rusqlite::Error::InvalidQuery)?,
        revision: r.get(1)?,
        prompt: r.get(2)?,
        image_attachments: serde_json::from_str(&stored).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
        })?,
        plan: r.get(4)?,
    })
}

pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS chat_prompts(id TEXT PRIMARY KEY,chat TEXT NOT NULL,prompt TEXT NOT NULL,revision INTEGER NOT NULL,created INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS chat_prompts_order ON chat_prompts(chat,created,id);
        CREATE TRIGGER IF NOT EXISTS consume_saved_chat_prompt AFTER INSERT ON turns BEGIN DELETE FROM chat_prompts WHERE id=NEW.session AND chat=NEW.chat; END;").map_err(db_err)
}
pub(super) fn validate(s: &str) -> io::Result<()> {
    if s.trim().is_empty() || s.len() > PROMPT_LIMIT {
        return Err(invalid("Queue a nonempty prompt up to 128 KiB"));
    }
    Ok(())
}
impl Chats {
    /// Publish a new local conversation and all prompts collected during
    /// checkout in a single transaction. Normal queue delivery owns dispatch.
    pub fn create_queued_workspace(
        &self,
        cwd: &Path,
        provider: super::Provider,
        permission: &str,
        prompts: Vec<String>,
    ) -> io::Result<Uuid> {
        let known = super::options::permissions(provider);
        if !known.contains(&permission) {
            return Err(invalid(&format!("Choose {}", known.join(" or "))));
        }
        if !(1..=128).contains(&prompts.len()) {
            return Err(invalid("Choose between 1 and 128 queued prompts"));
        }
        for text in &prompts {
            validate(text)?;
        }
        let cwd = cwd.canonicalize()?;
        if !cwd.is_dir() {
            return Err(invalid("Chat workspace must be a directory"));
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_err)?;
        let id = if provider == super::Provider::Codex {
            self.insert_codex_chat(&cwd, None, Some(permission))?
        } else {
            let id = self.insert_chat(&cwd, provider)?;
            self.set_permission(id, Some(permission))?;
            id
        };
        for text in prompts {
            self.insert_queued(id, text, &[])?;
        }
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    pub fn queue_add(&self, chat: Uuid, prompt: String) -> io::Result<Queued> {
        self.queue_add_with_images(chat, prompt, &[])
    }

    /// Save the exact image order with the text. Validate pixels before
    /// taking a write lock, then verify ownership again in the insert.
    pub fn queue_add_with_images(
        &self,
        chat: Uuid,
        prompt: String,
        images: &[Uuid],
    ) -> io::Result<Queued> {
        validate(&prompt)?;
        self.check_manual(chat)?;
        if self.info(chat)?.imported.is_some() {
            return Err(invalid("Imported chats are read-only"));
        }
        super::images::validate(&self.db, chat, images)?;
        if !self.attended {
            return self.insert_queued(chat, prompt, images);
        }
        let plan = self.plan_mode(chat)? == Some(true);
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_err)?;
        let queued = if plan {
            self.insert_planned(chat, prompt, images)?
        } else {
            self.insert_queued(chat, prompt, images)?
        };
        super::bots::by_hand::mark(&tx, chat, queued.id)?;
        tx.commit().map_err(db_err)?;
        Ok(queued)
    }

    /// A message that is sent in Plan mode. Caller holds the transaction.
    pub(super) fn insert_planned(
        &self,
        chat: Uuid,
        prompt: String,
        images: &[Uuid],
    ) -> io::Result<Queued> {
        let mut queued = self.insert_queued(chat, prompt, images)?;
        super::plans::set(&self.db, &queued.id.to_string(), true)?;
        queued.plan = true;
        Ok(queued)
    }

    /// Idempotent admission for a paired sender. A retry after editing, removal
    /// or dispatch returns the original ID without ever recreating the prompt.
    pub fn queue_once(
        &self,
        chat: Uuid,
        request: Uuid,
        prompt: String,
        images: &[Uuid],
    ) -> io::Result<Uuid> {
        self.queue_once_with_files(chat, request, prompt, images, &[])
    }

    /// The receipt describes the exact uploaded IDs in order, independently
    /// of the host profile's path. A retry reads it before laying any copy.
    pub fn queue_once_with_files(
        &self,
        chat: Uuid,
        request: Uuid,
        prompt: String,
        images: &[Uuid],
        files: &[Uuid],
    ) -> io::Result<Uuid> {
        use ring::digest;
        if files.is_empty() {
            validate(&prompt)?;
        } else if files.len() > files::MAX
            || prompt.len() > PROMPT_LIMIT
            || files.iter().any(|id| images.contains(id))
        {
            return Err(invalid("Choose up to 16 files separate from any images"));
        }
        self.check_manual(chat)?;
        if self.info(chat)?.imported.is_some() {
            return Err(invalid("Imported chats are read-only"));
        }
        let body = if files.is_empty() {
            serde_json::to_vec(&(&prompt, images))?
        } else {
            serde_json::to_vec(&(&prompt, images, files))?
        };
        let fingerprint = digest::digest(&digest::SHA256, &body);
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS paired_queue_receipts(
            chat TEXT NOT NULL, request TEXT NOT NULL, item TEXT NOT NULL, fingerprint BLOB NOT NULL,
            PRIMARY KEY(chat,request))").map_err(db_err)?;
        let recorded = || -> io::Result<Option<Uuid>> {
            let receipt:Option<(String,Vec<u8>)>=self.db.query_row(
                "SELECT item,fingerprint FROM paired_queue_receipts WHERE chat=?1 AND request=?2",
                params![chat.to_string(),request.to_string()],|r|Ok((r.get(0)?,r.get(1)?))
            ).optional().map_err(db_err)?;
            receipt
                .map(|(id, old)| {
                    if old != fingerprint.as_ref() {
                        return Err(invalid("Request ID belongs to another queued prompt"));
                    }
                    id.parse().map_err(io::Error::other)
                })
                .transpose()
        };
        if let Some(id) = recorded()? {
            return Ok(id);
        }
        super::images::validate(&self.db, chat, images)?;
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_err)?;
        if let Some(id) = recorded()? {
            return Ok(id);
        }
        if batch::request_used(&self.db, request)? {
            return Err(invalid("Request ID belongs to a queued batch"));
        }
        let (prompt, chosen) = self.paired_message(chat, prompt, files)?;
        let id = self.insert_queued(chat, prompt, images)?.id;
        tx.execute(
            "INSERT INTO paired_queue_receipts(chat,request,item,fingerprint) VALUES(?,?,?,?)",
            params![
                chat.to_string(),
                request.to_string(),
                id.to_string(),
                fingerprint.as_ref()
            ],
        )
        .map_err(db_err)?;
        self.publish_paired_files(chat, chosen)?.commit(tx)?;
        Ok(id)
    }

    /// With [`Chats::of_draft`], the caller holds a transaction.
    pub(super) fn insert_queued(
        &self,
        chat: Uuid,
        prompt: String,
        images: &[Uuid],
    ) -> io::Result<Queued> {
        self.note_draft(&self.db)?;
        self.insert_queued_as(Uuid::new_v4(), chat, prompt, images)
    }

    fn insert_queued_as(
        &self,
        id: Uuid,
        chat: Uuid,
        prompt: String,
        images: &[Uuid],
    ) -> io::Result<Queued> {
        let stored = serde_json::to_string(images)?;
        // After those on their way into the running turn too: what it does not read comes back.
        let n=self.db.execute(
            "INSERT INTO chat_prompts(id,chat,prompt,revision,created,image_ids)
             SELECT ?1,?2,?3,1,max(?4,coalesce((SELECT max(created)+1 FROM
                (SELECT created FROM chat_prompts WHERE chat=?2 UNION ALL SELECT created FROM chat_steers WHERE chat=?2)),0)),?5 WHERE (SELECT count(*) FROM chat_prompts WHERE chat=?2)<128
               AND NOT EXISTS(SELECT 1 FROM json_each(?5) i WHERE NOT EXISTS(
                  SELECT 1 FROM chat_attachments a WHERE a.id=i.value AND a.chat=?2 AND a.ready=1))",
            params![id.to_string(),chat.to_string(),&prompt,now(),stored]).map_err(db_err)?;
        if n == 0 {
            for &image in images {
                super::attachments::get(&self.db, chat, image)?;
            }
            return Err(invalid("Conversation already has 128 queued prompts"));
        }
        Ok(Queued {
            id,
            revision: 1,
            prompt,
            image_attachments: images.to_vec(),
            plan: false,
        })
    }
    /// Cheap status sampling without materializing the prompt text or image list.
    pub fn queue_revisions(&self, chat: Uuid) -> io::Result<Vec<(String, u32)>> {
        let mut q = self
            .db
            .prepare_cached(
                "SELECT id,revision FROM chat_prompts WHERE chat=? ORDER BY created,id LIMIT 128",
            )
            .map_err(db_err)?;
        q.query_map([chat.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)
    }

    pub fn queue_list(&self, chat: Uuid) -> io::Result<Vec<Queued>> {
        // A standalone list may be the first read after a detached worker died.
        // queue_review already reconciled before opening its read snapshot.
        if self.db.is_autocommit() {
            self.reconcile_queue_batch(chat)?;
        }
        self.info(chat)?;
        let mut stmt = self
            .db
            .prepare(
                "SELECT id,revision,prompt,image_ids,EXISTS(SELECT 1 FROM chat_plans p WHERE p.id=chat_prompts.id) FROM chat_prompts WHERE chat=?1 ORDER BY created,id",
            )
            .map_err(db_err)?;
        stmt.query_map([chat.to_string()], row)
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)
    }
    /// Move before a named neighbor or to the end. Invalidate all displaced
    /// revisions so a desktop still displaying the previous head cannot send it.
    pub fn queue_move(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        before: Option<Uuid>,
    ) -> io::Result<u32> {
        self.check_manual(chat)?;
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_err)?;
        let next = Self::move_in(&tx, chat, id, revision, before)?;
        tx.commit().map_err(holds::edit_error)?;
        Ok(next)
    }

    fn move_in(
        tx: &rusqlite::Transaction<'_>,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        before: Option<Uuid>,
    ) -> io::Result<u32> {
        // With those on their way into the running turn: one it does not read comes back between
        // the same messages.
        let mut q = tx
            .prepare(
                "SELECT id,revision,created,1 FROM chat_prompts WHERE chat=?1
                 UNION ALL SELECT id,revision,created,0 FROM chat_steers WHERE chat=?1
                 ORDER BY created,id",
            )
            .map_err(db_err)?;
        let mut queue = q
            .query_map([chat.to_string()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, u64>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        drop(q);
        let changed = || invalid("Queued prompt or destination changed");
        let old = queue
            .iter()
            .position(|r| r.3 && r.0 == id.to_string() && r.1 == revision)
            .ok_or_else(changed)?;
        let start = queue[0].2;
        let before = before.map(|next| next.to_string());
        if queue[old + 1..].iter().find(|r| r.3).map(|r| &r.0) == before.as_ref() {
            return Ok(revision);
        }
        let entry = queue.remove(old);
        let new = match before {
            Some(next) => queue
                .iter()
                .position(|r| r.3 && r.0 == next)
                .ok_or_else(changed)?,
            None => queue.len(),
        };
        queue.insert(new, entry);
        upcoming::keep_times(tx, chat)?;
        let moved = old.min(new)..=old.max(new);
        // created is the existing queue ordering key. Assign distinct values
        // even for older prompts saved in the same millisecond.
        for (position, (key, _, _, queued)) in queue.iter().enumerate() {
            let created = start + position as u64;
            if *queued {
                tx.execute(
                    "UPDATE chat_prompts SET created=?1,revision=revision+?2 WHERE chat=?3 AND id=?4",
                    params![created, moved.contains(&position), chat.to_string(), key],
                )
                .map_err(holds::edit_error)?;
            } else {
                tx.execute(
                    "UPDATE chat_steers SET created=? WHERE id=?",
                    params![created, key],
                )
                .map_err(db_err)?;
            }
        }
        revision.checked_add(1).ok_or_else(changed)
    }

    /// Saves another text, or deletes the message for none. Files it no longer has go too.
    pub fn queue_edit(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        prompt: Option<String>,
    ) -> io::Result<()> {
        let files = self.change_queued(chat, id, revision, prompt, None)?;
        self.discard_unused_attachments(chat, files);
        Ok(())
    }

    /// Deletes a message at once. Its attachments can be large, and the caller discards them.
    pub fn queue_delete(&self, chat: Uuid, id: Uuid, revision: u32) -> io::Result<()> {
        self.change_queued(chat, id, revision, None, None).map(drop)
    }

    /// The files and pictures that the message had before and has no more. Without `images` it
    /// keeps its pictures.
    fn change_queued(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        prompt: Option<String>,
        images: Option<&[Uuid]>,
    ) -> io::Result<Vec<Uuid>> {
        let (owner, item) = (chat.to_string(), id.to_string());
        let which = params![owner, item, revision];
        let old: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT prompt,image_ids FROM chat_prompts WHERE chat=? AND id=? AND revision=?",
                which,
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let (old, had) = old.unwrap_or_default();
        // Who names the pictures knows of the files as well, and can have taken off the last one.
        let prompt = prompt.map(|text| match images {
            Some(_) => text,
            None => mentions::kept(&old, text),
        });
        let mut files = files::split(&old).1;
        if let Some(text) = &prompt {
            files.retain(|file| !text.contains(&file.id.to_string()));
        }
        let changed=if let Some(text)=prompt{
            validate(&text)?;
            // A new text loses the mark; only the owner's edit of their own message keeps it.
            let mine: bool = self.attended && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_by_hand WHERE id=?)",[&item],|r|r.get(0)).map_err(db_err)?;
            let images = images.map(serde_json::to_string).transpose()?;
            let changed=self.db.execute("UPDATE chat_prompts SET prompt=?1,image_ids=coalesce(?5,image_ids),revision=revision+1
                WHERE chat=?2 AND id=?3 AND revision=?4 AND NOT EXISTS(SELECT 1 FROM json_each(?5) i WHERE NOT EXISTS(
                    SELECT 1 FROM chat_attachments a WHERE a.id=i.value AND a.chat=?2 AND a.ready=1))",
                params![text,owner,item,revision,images]);
            if mine && matches!(changed,Ok(1)) {
                // Unless somebody else changed it since.
                self.db.execute("INSERT OR IGNORE INTO chat_by_hand(id,chat) SELECT id,chat FROM chat_prompts
                    WHERE chat=?1 AND id=?2 AND revision=?3+1",which).map_err(db_err)?;
            }
            changed
        }else{
            self.db.execute("DELETE FROM chat_prompts WHERE chat=?1 AND id=?2 AND revision=?3",which)
        }.map_err(holds::edit_error)?;
        if changed != 1 {
            return Err(invalid(
                "Queued prompt changed, was sent, or belongs to another chat",
            ));
        }
        let mut gone: Vec<_> = files.into_iter().map(|file| file.id).collect();
        if let Some(images) = images {
            let had: Vec<Uuid> = serde_json::from_str(&had)?;
            gone.extend(had.into_iter().filter(|id| !images.contains(id)));
        }
        Ok(gone)
    }
    pub(super) fn queue_receipt(&self, chat: Uuid, id: Uuid) -> io::Result<Option<u64>> {
        let direct = self
            .db
            .query_row(
                "SELECT number FROM turns WHERE chat=?1 AND session=?2",
                params![chat.to_string(), id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        match direct {
            Some(number) => Ok(Some(number)),
            None => batch::item_receipt(&self.db, chat, id),
        }
    }
    pub fn queue_send(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        worker: &Path,
    ) -> io::Result<u64> {
        self.queue_send_if(chat, id, revision, worker, None)?
            .ok_or_else(|| invalid("turn is no longer current"))
    }

    /// None when the message no longer is what `still_current` asks for.
    fn queue_send_if(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        worker: &Path,
        still_current: Option<StillCurrent<'_>>,
    ) -> io::Result<Option<u64>> {
        self.check_manual(chat)?;
        if let Some(n) = self.queue_receipt(chat, id)? {
            return Ok(Some(n));
        }
        let held = || -> io::Result<bool> {
            Ok(self
                .queue_holds(chat)?
                .iter()
                .any(|row| row.id == id && row.revision == revision))
        };
        if held()? {
            return Err(holds::busy());
        }
        let queued = self
            .db
            .query_row(
                "SELECT id,revision,prompt,image_ids,EXISTS(SELECT 1 FROM chat_plans p WHERE p.id=chat_prompts.id) FROM chat_prompts WHERE chat=?1 AND id=?2 AND revision=?3",
                params![chat.to_string(), id.to_string(), revision],
                row,
            )
            .optional()
            .map_err(db_err)?;
        let Some(queued) = queued else {
            return match self.queue_receipt(chat, id)? {
                None => Err(invalid("Queued prompt has changed or was removed")),
                sent => Ok(sent),
            };
        };
        if delivery::paused(&self.db, chat)? {
            return Err(delivery::busy());
        }
        let result = self.admit_if_current(
            chat,
            &queued.prompt,
            worker,
            Admission::Queued(id, revision),
            &queued.image_attachments,
            still_current,
        );
        if matches!(&result,Err(e) if e.kind()==io::ErrorKind::WouldBlock) {
            if held()? {
                return Err(holds::busy());
            }
            if delivery::paused(&self.db, chat)? {
                return Err(delivery::busy());
            }
        }
        result
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;
    use crate::{Store, chat::Provider};

    #[test]
    fn creating_a_chat_publishes_the_queue_in_order_without_sending_anything() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let sessions = Store::at(&tmp.path().join("store"))?;
        let chats = sessions.chats()?;
        for provider in [
            Provider::Claude,
            Provider::Codex,
            Provider::Gemini,
            Provider::OpenCode,
        ] {
            let messages = vec!["첫째".to_owned(), "second".to_owned()];
            let id =
                chats.create_queued_workspace(tmp.path(), provider, "ask", messages.clone())?;
            let conversation = chats.info(id)?;
            assert_eq!(conversation.cwd, tmp.path().canonicalize()?);
            assert_eq!(conversation.provider, provider);
            assert_eq!(
                chats
                    .queue_list(id)?
                    .into_iter()
                    .map(|row| row.prompt)
                    .collect::<Vec<_>>(),
                messages
            );
            let permission: String = chats
                .db
                .query_row(
                    "SELECT permission FROM chat_options WHERE chat=?1",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(permission, "ask");
        }
        assert!(sessions.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn a_failed_queue_insert_rolls_back_the_conversation_and_earlier_messages() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let sessions = Store::at(tmp.path())?;
        let chats = sessions.chats()?;
        chats.db.execute_batch("CREATE TEMP TRIGGER reject_second BEFORE INSERT ON chat_prompts WHEN NEW.prompt='reject' BEGIN SELECT RAISE(ABORT,'queue unavailable'); END;").unwrap();
        for prompts in [
            vec![],
            vec!["a".to_owned(), "".to_owned()],
            vec!["a".to_owned(), "reject".to_owned()],
            vec!["a".to_owned(); 129],
        ] {
            assert!(
                chats
                    .create_queued_workspace(tmp.path(), Provider::Codex, "ask", prompts)
                    .is_err()
            );
        }
        for table in ["chats", "chat_options", "chat_prompts"] {
            let n: i64 = chats
                .db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0);
        }
        Ok(())
    }
}
