use super::{
    Admission, Chats, Connection, OptionalExtension, PROMPT_LIMIT, Uuid, db_err, invalid, now,
    params,
};
use serde::Serialize;
use std::{io, path::Path};

#[derive(Serialize)]
pub struct Queued {
    pub id: Uuid,
    pub revision: u32,
    pub prompt: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub image_attachments: Vec<Uuid>,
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
    })
}

pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS chat_prompts(id TEXT PRIMARY KEY,chat TEXT NOT NULL,prompt TEXT NOT NULL,revision INTEGER NOT NULL,created INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS chat_prompts_order ON chat_prompts(chat,created,id);
        CREATE TRIGGER IF NOT EXISTS consume_saved_chat_prompt AFTER INSERT ON turns BEGIN DELETE FROM chat_prompts WHERE id=NEW.session AND chat=NEW.chat; END;").map_err(db_err)
}
fn validate(s: &str) -> io::Result<()> {
    if s.trim().is_empty() || s.len() > PROMPT_LIMIT {
        return Err(invalid("Queue a nonempty prompt up to 128 KiB"));
    }
    Ok(())
}
impl Chats {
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
        let id = Uuid::new_v4();
        let stored = serde_json::to_string(images)?;
        let n=self.db.execute(
            "INSERT INTO chat_prompts(id,chat,prompt,revision,created,image_ids)
             SELECT ?1,?2,?3,1,?4,?5 WHERE (SELECT count(*) FROM chat_prompts WHERE chat=?2)<128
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
        })
    }
    pub fn queue_list(&self, chat: Uuid) -> io::Result<Vec<Queued>> {
        self.info(chat)?;
        let mut stmt = self
            .db
            .prepare(
                "SELECT id,revision,prompt,image_ids FROM chat_prompts WHERE chat=?1 ORDER BY created,id",
            )
            .map_err(db_err)?;
        stmt.query_map([chat.to_string()], row)
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)
    }
    pub fn queue_edit(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        prompt: Option<String>,
    ) -> io::Result<()> {
        let changed=if let Some(text)=prompt{
            validate(&text)?;
            self.db.execute("UPDATE chat_prompts SET prompt=?1,revision=revision+1 WHERE chat=?2 AND id=?3 AND revision=?4",params![text,chat.to_string(),id.to_string(),revision])
        }else{
            self.db.execute("DELETE FROM chat_prompts WHERE chat=?1 AND id=?2 AND revision=?3",params![chat.to_string(),id.to_string(),revision])
        }.map_err(db_err)?;
        if changed != 1 {
            return Err(invalid(
                "Queued prompt changed, was sent, or belongs to another chat",
            ));
        }
        Ok(())
    }
    pub(super) fn queue_receipt(&self, chat: Uuid, id: Uuid) -> io::Result<Option<u64>> {
        self.db
            .query_row(
                "SELECT number FROM turns WHERE chat=?1 AND session=?2",
                params![chat.to_string(), id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }
    pub fn queue_send(
        &self,
        chat: Uuid,
        id: Uuid,
        revision: u32,
        worker: &Path,
    ) -> io::Result<u64> {
        self.check_manual(chat)?;
        if let Some(n) = self.queue_receipt(chat, id)? {
            return Ok(n);
        }
        let queued = self
            .db
            .query_row(
                "SELECT id,revision,prompt,image_ids FROM chat_prompts WHERE chat=?1 AND id=?2 AND revision=?3",
                params![chat.to_string(), id.to_string(), revision],
                row,
            )
            .optional()
            .map_err(db_err)?;
        let Some(queued) = queued else {
            return self
                .queue_receipt(chat, id)?
                .ok_or_else(|| invalid("Queued prompt has changed or was removed"));
        };
        self.admit_turn(
            chat,
            &queued.prompt,
            worker,
            Admission::Queued(id, revision),
            &queued.image_attachments,
        )
    }
}
