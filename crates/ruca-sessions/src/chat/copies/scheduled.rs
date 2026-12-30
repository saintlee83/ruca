//! Editing and running a chat automation with its owner-approved files.
use super::{
    Chats, Connection, Saved, Upload, Uuid, attachments, changed, db_err, files, invalid, io,
    params, put, stored,
};
use crate::chat::{PROMPT_LIMIT, schedule::Schedule};
use ring::digest::{SHA256, digest};
use rusqlite::OptionalExtension;

/// Previously saved copies to keep and files the owner added in the editor.
pub struct Changes<'a> {
    pub keep: &'a [Saved],
    pub attach: &'a [Upload],
}

impl Changes<'_> {
    pub(in crate::chat) fn save(self, db: &Connection, id: Uuid, old: &[Saved]) -> io::Result<()> {
        if self.keep.len() + self.attach.len() > files::MAX {
            return Err(invalid("An automation takes up to 16 files."));
        }
        if !old.iter().filter(|f| self.keep.contains(f)).eq(self.keep) {
            return Err(changed());
        }
        for copy in old.iter().filter(|f| !self.keep.contains(f)) {
            let deleted = db
                .execute(
                    "DELETE FROM owner_file_copies WHERE kind='schedule' AND owner=? AND id=?",
                    params![id.to_string(), copy.id.to_string()],
                )
                .map_err(db_err)?;
            if deleted != 1 {
                return Err(changed());
            }
        }
        put(db, "schedule", id, self.attach)
    }
}

fn revision(files: &[Saved], target: &str) -> io::Result<String> {
    let ids: Vec<_> = files
        .iter()
        .map(|file| (file.id, &file.name, file.size, &file.sha))
        .collect();
    let bytes = serde_json::to_vec(&(ids, target))?;
    Ok(hex::encode(digest(&SHA256, &bytes)))
}

fn review_required() -> io::Error {
    invalid("Review the files for this automation’s current bot, agent and workspace in Ruca.")
}

impl Chats {
    fn copy_target(&self, bot: Uuid) -> io::Result<String> {
        let bot = self.bot(bot)?;
        let asks = bot.settings.permission.as_deref() == Some("ask");
        let key = serde_json::to_vec(&(bot.id, bot.provider, bot.cwd.as_os_str(), asks))?;
        Ok(hex::encode(digest(&SHA256, &key)))
    }

    pub(in crate::chat) fn approve_copies(
        &self,
        job: Uuid,
        bot: Uuid,
        any: bool,
    ) -> io::Result<()> {
        if any {
            self.db.execute(
                "INSERT OR REPLACE INTO schedule_copy_destinations(schedule,destination_hash) VALUES(?,?)",
                params![job.to_string(),self.copy_target(bot)?],
            ).map_err(db_err)?;
        } else {
            self.db
                .execute(
                    "DELETE FROM schedule_copy_destinations WHERE schedule=?",
                    [job.to_string()],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }

    pub(in crate::chat) fn approved_copy_target(
        &self,
        job: Uuid,
        bot: Uuid,
    ) -> io::Result<Option<String>> {
        let approved = self
            .db
            .query_row(
                "SELECT destination_hash FROM schedule_copy_destinations WHERE schedule=?",
                [job.to_string()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?;
        let current = self.copy_target(bot)?;
        Ok(approved.filter(|target| target == &current))
    }

    /// No run may pick up a different set from an edit after it was claimed.
    pub(in crate::chat) fn review_run_copies(&self, job: &Schedule, run: Uuid) -> io::Result<()> {
        if job.files.is_empty() {
            return Ok(());
        }
        if job.options.terminal {
            return Err(invalid("Run an automation with attachments in Chat."));
        }
        let target = self
            .approved_copy_target(job.id, job.bot)?
            .ok_or_else(review_required)?;
        self.db
            .execute(
                "INSERT INTO schedule_copy_reviews(run,copies) VALUES(?,?)",
                params![run.to_string(), revision(&job.files, &target)?],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The caller has verified the original prompt and holds the transaction
    /// publishing the run. Stamp copies into the actual conversation, even
    /// when a later slot continues an earlier chat.
    pub(in crate::chat) fn attach_run_copies(
        &self,
        run: Uuid,
        chat: Uuid,
        turn: u64,
    ) -> io::Result<files::Publication> {
        let row = self
            .db
            .query_row(
                "SELECT s.schedule, r.copies FROM scheduled_work s
             LEFT JOIN schedule_copy_reviews r ON r.run=s.chat WHERE s.chat=?",
                [run.to_string()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((schedule, expected)) = row else {
            return Ok(files::Publication::default());
        };
        let copies = stored(&self.db, "schedule", &schedule)?;
        if copies.is_empty() && expected.is_none() {
            return Ok(files::Publication::default());
        }
        let job = self.schedule_by_id(schedule.parse().map_err(io::Error::other)?)?;
        let target = self
            .approved_copy_target(job.id, job.bot)?
            .ok_or_else(review_required)?;
        let actual = revision(&copies, &target)?;
        if expected.as_ref() != Some(&actual)
            || self.db.is_autocommit()
            || self.info(chat)?.provider != self.bot(job.bot)?.provider
        {
            return Err(changed());
        }
        if copies.iter().map(Saved::size).sum::<u64>() > self.attachment_room()? {
            return Err(invalid(
                "Free up disk space before running this automation.",
            ));
        }
        let mut saved = vec![];
        for file in copies {
            let bytes = self.read_copy(&file)?;
            let id = attachments::store(&self.db, chat, &file.name, &bytes)?;
            saved.push(self.stage_copy(chat, id, &file.name, &bytes)?);
        }
        let labels: Vec<_> = saved.iter().map(|copy| copy.file.clone()).collect();
        let note = files::notes(&labels);
        let updated = self
            .db
            .execute(
                "UPDATE turns SET prompt=prompt||?1 WHERE number=?2 AND chat=?3 AND state='queued'
             AND length(CAST(prompt AS BLOB))+length(CAST(?1 AS BLOB))<=?4",
                params![note, turn, chat.to_string(), PROMPT_LIMIT],
            )
            .map_err(db_err)?;
        if updated != 1 {
            return Err(invalid(
                "The automation and its files exceed 128 KiB of prompt text.",
            ));
        }
        files::Publication::publish(saved)
    }
}
