//! Files of any kind with a post, as in a chat (`chat::files`). Each bot that answers has them in its
//! own chat of the room: no agent is let into another's folder, and what one does with its copy, or
//! how long it works, concerns nobody else. They stay as long as that chat.
use super::{files::Attached, *};
use std::collections::BTreeMap;

#[cfg(all(test, unix))]
mod tests;

/// By bot, its chat in the room and the files that are ready there.
pub(super) type Laid = BTreeMap<String, (Uuid, Vec<Attached>)>;

type Attachments = (Option<(Uuid, Vec<Uuid>)>, Vec<Attached>, Option<Uuid>);

impl Post {
    /// What the owner wrote: nothing where `text` only has the names of the files.
    pub fn words(&self) -> &str {
        match self.text == files::listed(&self.files) {
            true => "",
            false => &self.text,
        }
    }
}

impl Chats {
    /// Posts with pictures, and with files, each a name and its bytes. Every recipient gets them all,
    /// or nothing is posted. The text can be empty when there are files; the post then shows their
    /// names. A repeated request returns its post, whatever is in the files.
    pub fn post_group_with_files(
        &self,
        mut msg: Message,
        images: &[(String, Arc<[u8]>)],
        files: &[(String, Arc<[u8]>)],
        worker: &Path,
    ) -> io::Result<Post> {
        let mut words = msg.text.clone();
        if words.trim().is_empty() {
            words.clear();
            let names: Vec<_> = files.iter().map(|(name, _)| files::name(name)).collect();
            msg.text = names.join(", ");
        }
        let (mut laid, mut stored) = (Laid::new(), vec![]);
        let post = self
            .lay_for_members(&msg, files, &mut laid, &mut stored)
            .and_then(|()| self.publish(&msg, &words, images, &laid, worker));
        // The same request can have been posted from elsewhere meanwhile.
        let used = |post: &Post| laid.values().any(|(_, files)| *files == post.files);
        if !post.as_ref().is_ok_and(used) {
            for (chat, id) in stored {
                self.discard_unused_attachments(chat, [id]);
            }
            for (chat, _) in laid.values() {
                // One that has a message stays, and so does one where another post has its files.
                if self.attachments(*chat).is_ok_and(|left| left.is_empty()) {
                    let _ = self.discard_unsent(*chat);
                }
            }
        }
        post
    }

    /// Stores and lays `files` for each recipient. `laid` and `stored` also have what there is when
    /// it fails.
    fn lay_for_members(
        &self,
        msg: &Message,
        files: &[(String, Arc<[u8]>)],
        laid: &mut Laid,
        stored: &mut Vec<(Uuid, Uuid)>,
    ) -> io::Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        if files.len() > files::MAX {
            return Err(invalid("Choose up to 16 files"));
        }
        check_text(msg)?;
        let g = msg.group.to_string();
        let room = msg.room.unwrap_or(msg.group).to_string();
        self.require_group_room(&g, &room)?;
        if self.posted(msg)?.is_some() {
            return Ok(());
        }
        // Refused before anything is copied, and looked at again by `publish`.
        let targets = self.recipients(msg, true)?;
        if let Some(quoted) = msg.reply_to {
            self.group_post(&g, &room, quoted)?;
        }
        let size: u64 = files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
        let needed = size * targets.len() as u64;
        // shortcut: each member keeps its own copy, share one per room once agents can be let into two folders.
        if needed > self.attachment_room()? {
            return Err(invalid(&format!(
                "The disk has too little room: each of the {} bots that answer gets its own copy, which takes {} in all. Free up disk space, or choose fewer bots or smaller files",
                targets.len(),
                // Each is stored and laid.
                files::size(2 * needed),
            )));
        }
        self.refresh_group_room(&room)?;
        let immediate =
            || Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err);
        let tx = immediate()?;
        let mut chats = Laid::new();
        for target in targets {
            let bot = self.bot(target.parse().map_err(io::Error::other)?)?;
            if !bot.paused {
                bot.provider.executable()?;
            }
            let chat = self.group_chat(&g, &room, &bot)?;
            let busy =
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('queued','running'))";
            if tx
                .query_row(busy, [chat.to_string()], |r| r.get(0))
                .map_err(db_err)?
            {
                return Err(invalid(BUSY));
            }
            chats.insert(target, (chat, vec![]));
        }
        tx.commit().map_err(db_err)?;
        *laid = chats;
        self.tidy_files();
        for (chat, copies) in laid.values_mut() {
            for (name, bytes) in files {
                // One at a time: whoever else writes waits only for a few seconds.
                let tx = immediate()?;
                let id = attachments::store(&tx, *chat, &files::name(name), bytes)?;
                tx.execute(
                    "INSERT INTO chat_unsent_files(id) VALUES(?)",
                    [id.to_string()],
                )
                .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                stored.push((*chat, id));
                copies.push(self.lay(*chat, id)?);
            }
        }
        Ok(())
    }

    /// The end of the prompt for `bot`, in the transaction that sends it to `chat`.
    pub(super) fn laid_notes(&self, laid: &Laid, bot: &str, chat: Uuid) -> io::Result<String> {
        if laid.is_empty() {
            return Ok(String::new());
        }
        let ours = laid.get(bot).filter(|(of, _)| *of == chat);
        let (_, files) = ours.ok_or_else(|| {
            invalid("This room changed while its files were copied. Send the message again")
        })?;
        let ids: Vec<_> = files.iter().map(|file| file.id).collect();
        self.renew_attachments(chat, &ids)?;
        Ok(files::notes(files))
    }

    /// Every recipient got the same pictures and files, so the first one's stand for them all.
    pub(super) fn group_attachments(&self, post: u64) -> io::Result<Attachments> {
        let first: Option<(String, String, String)> = self
            .db
            .query_row(
                &format!("SELECT d.chat,t.image_ids,t.prompt {DELIVERIES} LIMIT 1"),
                [post],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((chat, ids, prompt)) = first else {
            return Ok((None, vec![], None));
        };
        let ids: Vec<Uuid> = serde_json::from_str(&ids)?;
        let chat = chat.parse().map_err(io::Error::other)?;
        let images = (!ids.is_empty()).then_some((chat, ids));
        let files = files::split(&prompt).1;
        let owner = (!files.is_empty()).then_some(chat);
        Ok((images, files, owner))
    }
}
