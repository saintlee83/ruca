//! Human-directed, host-local group rooms. A member's native chat belongs to one room and one membership.
mod attached;
mod discussion;
pub mod management;
pub(super) mod seen;
mod view;
use super::*;
pub use discussion::Renamed;
use rusqlite::Transaction;
pub use seen::Unseen;
use std::{collections::BTreeSet, sync::Arc};

/// The longest text of one post, the files written into it included. Paired clients read no more.
pub const TEXT_LIMIT: usize = 64 * 1024;
/// The turns a post started, in the order its answers are listed.
const DELIVERIES: &str =
    "FROM bot_group_deliveries d JOIN turns t ON t.number=d.turn AND t.chat=d.chat
            JOIN bot_group_posts p ON p.seq=d.post
            JOIN bot_group_chats c ON c.chat=d.chat AND c.bot=d.bot AND c.g=p.g AND c.room=p.room
            WHERE d.post=? ORDER BY d.bot";

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS bot_groups(id TEXT PRIMARY KEY,name TEXT NOT NULL,revision INTEGER NOT NULL,created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS bot_group_members(g TEXT NOT NULL,bot TEXT NOT NULL,generation TEXT NOT NULL,PRIMARY KEY(g,bot));
        CREATE TABLE IF NOT EXISTS bot_group_rooms(id TEXT PRIMARY KEY,g TEXT NOT NULL,title TEXT NOT NULL,created INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS bot_group_rooms_g ON bot_group_rooms(g,created);
        CREATE TABLE IF NOT EXISTS bot_group_chats(room TEXT NOT NULL,g TEXT NOT NULL,bot TEXT NOT NULL,generation TEXT NOT NULL,
            chat TEXT NOT NULL UNIQUE,PRIMARY KEY(room,bot,generation));
        CREATE TABLE IF NOT EXISTS bot_group_posts(seq INTEGER PRIMARY KEY AUTOINCREMENT,request TEXT NOT NULL UNIQUE,
            g TEXT NOT NULL,room TEXT NOT NULL,revision INTEGER NOT NULL,audience TEXT NOT NULL,body TEXT NOT NULL,reply_to INTEGER,at INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS bot_group_posts_page ON bot_group_posts(room,seq);
        CREATE TABLE IF NOT EXISTS bot_group_deliveries(post INTEGER NOT NULL,bot TEXT NOT NULL,chat TEXT NOT NULL,
            turn INTEGER NOT NULL UNIQUE,PRIMARY KEY(post,bot));")
}

#[derive(Serialize)]
pub struct Group {
    #[serde(rename = "sidebarOrder", skip_serializing_if = "Option::is_none")]
    pub sidebar_order: Option<u32>,
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub members: Vec<String>,
}
#[derive(Serialize)]
pub struct Room {
    pub id: String,
    pub title: String,
    /// Separate from the roster revision. The main room follows the group name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}
#[derive(Serialize)]
pub struct Reply {
    #[serde(rename = "operationId", skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub bot: String,
    pub chat: String,
    pub turn: u64,
    pub state: String,
    pub answer: String,
    pub truncated: bool,
}
#[derive(Serialize)]
pub struct Post {
    pub sequence: u64,
    pub request_id: String,
    pub thread: String,
    pub author: &'static str,
    pub text: String,
    pub reply_to: Option<u64>,
    pub at_ms: u64,
    pub replies: Vec<Reply>,
    /// The post's pictures, and the member chat whose copies of them are shown.
    #[serde(skip)]
    pub images: Option<(Uuid, Vec<Uuid>)>,
    /// The post's files. As with the pictures, one member's copies stand for them all.
    #[serde(skip)]
    pub files: Vec<files::Attached>,
    /// The member that holds these copies, from the delivery record.
    #[serde(skip)]
    pub file_owner: Option<Uuid>,
}
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    OwnerNote,
    All,
    Bots(BTreeSet<Uuid>),
}
pub struct Message {
    pub group: Uuid,
    pub room: Option<Uuid>,
    pub revision: u64,
    pub request: Uuid,
    pub text: String,
    pub audience: Audience,
    pub reply_to: Option<u64>,
}
fn name(s: &str) -> io::Result<()> {
    if s.is_empty()
        || s != s.trim()
        || s.chars().any(char::is_control)
        || s.encode_utf16().count() > 80
    {
        return Err(invalid(
            "Use a single trimmed room or group name up to 80 UTF-16 units",
        ));
    }
    Ok(())
}
fn page(limit: u16) -> io::Result<()> {
    if !(1..=50).contains(&limit) {
        return Err(invalid("Use a group page size of 1 to 50"));
    }
    Ok(())
}
fn check_text(msg: &Message) -> io::Result<()> {
    if msg.text.trim().is_empty() || msg.text.len() > TEXT_LIMIT {
        return Err(invalid("Use 1–65536 bytes of owner-written text"));
    }
    Ok(())
}
pub(super) fn ids(db: &Connection, sql: &str, value: &str) -> io::Result<Vec<String>> {
    let mut q = db.prepare(sql).map_err(db_err)?;
    q.query_map([value], |r| r.get(0))
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)
}
const PAUSED: &str = "This bot is paused or unavailable. No other bot was substituted.";
const BUSY: &str = "A selected room member already has a running turn";

impl Chats {
    pub fn group(&self, id: Uuid) -> io::Result<Group> {
        let id = id.to_string();
        let order = management::order(&self.db)?;
        let (name,revision,list,sidebar_order):(String,u64,String,Option<u32>)=self.db.query_row(
            &format!("SELECT name,revision,(SELECT json_group_array(bot) FROM (SELECT bot FROM bot_group_members WHERE g=?1 ORDER BY bot)),{order}
                FROM bot_groups WHERE id=?1"),
            [&id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_err)?
            .ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"Unknown bot group"))?;
        let members = serde_json::from_str(&list)?;
        Ok(Group {
            sidebar_order,
            id,
            name,
            revision,
            members,
        })
    }
    pub fn groups(&self, after: Option<Uuid>, limit: u16) -> io::Result<Vec<Group>> {
        page(limit)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let order = management::order(&tx)?;
        let mut q=tx.prepare(&format!(
            "WITH ranked AS (SELECT id,coalesce({order},4294967296) AS position FROM bot_groups)
             SELECT id FROM ranked WHERE ?1 IS NULL OR (position,id)>(SELECT position,id FROM ranked WHERE id=?1)
             ORDER BY position,id LIMIT ?2"
        )).map_err(db_err)?;
        let ids = q
            .query_map(params![after.map(|u| u.to_string()), limit], |r| {
                r.get::<_, String>(0)
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        ids.into_iter()
            .map(|s| self.group(s.parse().map_err(io::Error::other)?))
            .collect()
    }
    fn roster(&self, members: &[Uuid]) -> io::Result<BTreeSet<String>> {
        let ids: BTreeSet<_> = members.iter().map(Uuid::to_string).collect();
        if !(1..=32).contains(&ids.len()) || ids.len() != members.len() {
            return Err(invalid("Choose 1–32 distinct local bot IDs"));
        }
        for id in members {
            self.bot(*id)?;
        }
        Ok(ids)
    }
    pub fn create_group(&self, title: &str, members: &[Uuid]) -> io::Result<Group> {
        self.create_group_once(None, title, members)
    }
    pub fn create_group_once(
        &self,
        slot: Option<Uuid>,
        title: &str,
        members: &[Uuid],
    ) -> io::Result<Group> {
        name(title)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let members = self.roster(members)?;
        let mut claim = None;
        if let Some(slot) = slot {
            if slot.is_nil() {
                return Err(invalid("Choose a nonempty group slot"));
            }
            let hash = ring::digest::digest(
                &ring::digest::SHA256,
                &serde_json::to_vec(&(title, &members))?,
            );
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS paired_group_creations(
                slot TEXT PRIMARY KEY, hash BLOB NOT NULL, group_id TEXT NOT NULL UNIQUE)",
            )
            .map_err(db_err)?;
            let saved: Option<(Vec<u8>, String)> = tx
                .query_row(
                    "SELECT hash,group_id FROM paired_group_creations WHERE slot=?",
                    [slot.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_err)?;
            if let Some((digest, saved)) = saved {
                if digest != hash.as_ref() {
                    return Err(invalid("The group slot has already been used"));
                }
                let group = self.group(saved.parse().map_err(io::Error::other)?)?;
                // A later owner edit must not reveal unapproved membership
                // through replaying an old group creation.
                if group.members.iter().any(|member| !members.contains(member)) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                return Ok(group);
            }
            claim = Some((slot, hash));
        }
        let id = Uuid::new_v4();
        let g = id.to_string();
        tx.execute(
            "INSERT INTO bot_groups VALUES(?,?,1,?)",
            params![g, title, now()],
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO bot_group_rooms VALUES(?,?,?,?)",
            params![g, g, title, now()],
        )
        .map_err(db_err)?;
        for m in members {
            tx.execute(
                "INSERT INTO bot_group_members VALUES(?,?,?)",
                params![g, m, Uuid::new_v4().to_string()],
            )
            .map_err(db_err)?;
        }
        if let Some((slot, hash)) = claim {
            tx.execute(
                "INSERT INTO paired_group_creations(slot,hash,group_id) VALUES(?,?,?)",
                params![slot.to_string(), hash.as_ref(), g],
            )
            .map_err(db_err)?;
        }
        let result = self.group(id)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
    pub fn update_group(
        &self,
        id: Uuid,
        revision: u64,
        title: Option<&str>,
        members: &[Uuid],
    ) -> io::Result<Group> {
        if title.is_none() && members.is_empty() {
            return Err(invalid("Specify a name or a full new roster"));
        }
        if let Some(title) = title {
            name(title)?
        }
        for chat in ids(
            &self.db,
            "SELECT c.chat FROM bot_group_chats c JOIN turns t ON t.chat=c.chat WHERE c.g=? AND t.state IN ('queued','running')",
            &id.to_string(),
        )? {
            self.reconcile(chat.parse().map_err(io::Error::other)?)?;
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let group = self.group(id)?;
        if revision != group.revision {
            return Err(invalid("Group revision changed"));
        }
        let g = &group.id;
        if !members.is_empty() {
            let new = self.roster(members)?;
            let old = group.members.into_iter().collect::<BTreeSet<_>>();
            for removed in old.difference(&new) {
                // Stop a not-yet-admitted turn atomically. An already-running owner-started turn
                // must be stopped explicitly so roster updates cannot silently erase its work.
                let active:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM bot_group_chats c JOIN turns t ON t.chat=c.chat
                    JOIN bot_group_members m ON m.g=c.g AND m.bot=c.bot AND m.generation=c.generation
                    WHERE c.g=? AND c.bot=? AND t.state='running')",params![g,removed],|r|r.get(0)).map_err(db_err)?;
                if active {
                    return Err(invalid(
                        "Stop the member's active group turn before removing it",
                    ));
                }
                tx.execute("UPDATE turns SET state='canceled',error='Removed from group before start' WHERE state='queued' AND chat IN
                    (SELECT chat FROM bot_group_chats WHERE g=? AND bot=?)",params![g,removed]).map_err(db_err)?;
                tx.execute(
                    "DELETE FROM bot_group_members WHERE g=? AND bot=?",
                    params![g, removed],
                )
                .map_err(db_err)?;
            }
            for added in new.difference(&old) {
                tx.execute(
                    "INSERT INTO bot_group_members VALUES(?,?,?)",
                    params![g, added, Uuid::new_v4().to_string()],
                )
                .map_err(db_err)?;
            }
        }
        tx.execute(
            "UPDATE bot_groups SET name=coalesce(?,name),revision=revision+1 WHERE id=?",
            params![title, g],
        )
        .map_err(db_err)?;
        if let Some(title) = title {
            tx.execute(
                "UPDATE bot_group_rooms SET title=? WHERE id=?",
                params![title, g],
            )
            .map_err(db_err)?;
        }
        let result = self.group(id)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
    pub fn group_rooms(&self, id: Uuid, after: Option<Uuid>, limit: u16) -> io::Result<Vec<Room>> {
        page(limit)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        self.group(id)?;
        let revision = discussion::revision_sql(&tx)?;
        let mut q = tx
            .prepare(&format!("SELECT id,title,{revision} FROM bot_group_rooms r WHERE g=? AND id>? ORDER BY id LIMIT ?"))
            .map_err(db_err)?;
        q.query_map(
            params![
                id.to_string(),
                after.map(|u| u.to_string()).unwrap_or_default(),
                limit
            ],
            |r| {
                Ok(Room {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    revision: r.get(2)?,
                })
            },
        )
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)
    }
    pub fn new_group_room(&self, g: Uuid, title: &str) -> io::Result<Uuid> {
        name(title)?;
        let id = Uuid::new_v4();
        if self
            .db
            .execute(
                "INSERT INTO bot_group_rooms SELECT ?1,id,?3,?4 FROM bot_groups WHERE id=?2",
                params![id.to_string(), g.to_string(), title, now()],
            )
            .map_err(db_err)?
            != 1
        {
            return Err(invalid("Unknown bot group"));
        }
        Ok(id)
    }
    fn require_group_room(&self, g: &str, room: &str) -> io::Result<()> {
        let ok: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_group_rooms WHERE g=? AND id=?)",
                [g, room],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !ok {
            return Err(invalid("Thread does not belong to the selected group"));
        }
        Ok(())
    }
    fn group_chat(&self, g: &str, room: &str, bot: &bots::Bot) -> io::Result<Uuid> {
        let id = bot.id.to_string();
        let generation: String = self
            .db
            .query_row(
                "SELECT generation FROM bot_group_members WHERE g=? AND bot=?",
                params![g, id],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let old: Option<String> = self
            .db
            .query_row(
                "SELECT chat FROM bot_group_chats WHERE room=? AND bot=? AND generation=?",
                params![room, id, generation],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(chat) = old {
            return chat.parse().map_err(io::Error::other);
        }
        let chat = self.insert_chat(&bot.cwd, bot.provider)?;
        self.db
            .execute(
                "INSERT INTO bot_group_chats VALUES(?,?,?,?,?)",
                params![room, g, id, generation, chat.to_string()],
            )
            .map_err(db_err)?;
        self.start_with_settings(chat, bot)?;
        Ok(chat)
    }
    fn group_replies(&self, post: u64) -> io::Result<Vec<Reply>> {
        let mut q=self.db.prepare(&format!("SELECT d.bot,d.chat,t.number,t.state,substr(t.answer,1,4096),length(t.answer)>4096,t.session {DELIVERIES}")).map_err(db_err)?;
        q.query_map([post], |r| {
            Ok(Reply {
                operation_id: Some(r.get(6)?),
                bot: r.get(0)?,
                chat: r.get(1)?,
                turn: r.get(2)?,
                state: r.get(3)?,
                answer: r.get(4)?,
                truncated: r.get(5)?,
            })
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)
    }
    fn group_post(&self, g: &str, room: &str, seq: u64) -> io::Result<Post> {
        let res=self.db.query_row("SELECT request,body,reply_to,at FROM bot_group_posts WHERE g=? AND room=? AND seq=?",params![g,room,seq],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_err)?.ok_or_else(||invalid("Unknown post in selected room"))?;
        let (images, files, file_owner) = self.group_attachments(seq)?;
        Ok(Post {
            sequence: seq,
            request_id: res.0,
            thread: room.to_string(),
            author: "owner",
            text: res.1,
            reply_to: res.2,
            at_ms: res.3,
            replies: self.group_replies(seq)?,
            images,
            files,
            file_owner,
        })
    }
    pub fn group_history(
        &self,
        id: Uuid,
        thread: Option<Uuid>,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Vec<Post>> {
        page(limit)?;
        let g = id.to_string();
        let room = thread.unwrap_or(id).to_string();
        self.require_group_room(&g, &room)?;
        self.refresh_group_room(&room)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let mut q=tx.prepare("SELECT seq FROM bot_group_posts WHERE room=?1 AND (?2 IS NULL OR seq<?2) ORDER BY seq DESC LIMIT ?3").map_err(db_err)?;
        let seqs = q
            .query_map(params![room, before, limit], |r| r.get::<_, u64>(0))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        seqs.into_iter()
            .rev()
            .map(|seq| self.group_post(&g, &room, seq))
            .collect()
    }
    fn refresh_group_room(&self, room: &str) -> io::Result<()> {
        for chat in ids(
            &self.db,
            "SELECT c.chat FROM bot_group_chats c JOIN turns t ON t.chat=c.chat WHERE c.room=? AND t.state IN ('queued','running')",
            room,
        )? {
            self.reconcile(chat.parse().map_err(io::Error::other)?)?;
        }
        Ok(())
    }
    pub fn post_group(&self, msg: Message, worker: &Path) -> io::Result<Post> {
        self.post_group_with_images(msg, &[], worker)
    }
    /// Posts with pictures, each a name and its PNG or JPEG bytes. Every recipient's turn gets
    /// them all, or nothing is posted. A repeated request returns its post, whatever `images` holds.
    pub fn post_group_with_images(
        &self,
        msg: Message,
        images: &[(String, Arc<[u8]>)],
        worker: &Path,
    ) -> io::Result<Post> {
        self.publish(&msg, &msg.text, images, &Default::default(), worker)
    }
    /// The post that the request of `msg` already has.
    fn posted(&self, msg: &Message) -> io::Result<Option<u64>> {
        let g = msg.group.to_string();
        let room = msg.room.unwrap_or(msg.group).to_string();
        let audience = serde_json::to_string(&msg.audience)?;
        let previous:Option<(u64,bool)>=self.db.query_row("SELECT seq,g=?2 AND room=?3 AND revision=?4 AND audience=?5 AND body=?6 AND reply_to IS ?7
            FROM bot_group_posts WHERE request=?1",params![msg.request.to_string(),g,room,msg.revision,audience,msg.text,msg.reply_to],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(db_err)?;
        match previous {
            Some((_, false)) => Err(invalid(
                "Request ID already belongs to a different group operation",
            )),
            previous => Ok(previous.map(|(seq, _)| seq)),
        }
    }
    /// The bots that answer `msg`, for the group as its sender saw it.
    fn recipients(&self, msg: &Message, attached: bool) -> io::Result<Vec<String>> {
        let group = self.group(msg.group)?;
        if msg.revision != group.revision {
            return Err(invalid("Group revision changed"));
        }
        let targets = match &msg.audience {
            Audience::OwnerNote => Vec::new(),
            Audience::All => group.members.clone(),
            Audience::Bots(ids) => {
                if ids.is_empty() || ids.len() > 32 {
                    return Err(invalid("Select 1–32 member bots"));
                }
                ids.iter().map(Uuid::to_string).collect()
            }
        };
        if targets.iter().any(|id| !group.members.contains(id)) {
            return Err(invalid("Target is not a current member of this group"));
        }
        if targets.is_empty() && attached {
            return Err(invalid(
                "Pictures and files go only to the bots that answer. Choose who replies, or remove them",
            ));
        }
        Ok(targets)
    }
    /// `words` go to the agents with what is `laid` for each, and the text of `msg` into the room.
    fn publish(
        &self,
        msg: &Message,
        words: &str,
        images: &[(String, Arc<[u8]>)],
        laid: &attached::Laid,
        worker: &Path,
    ) -> io::Result<Post> {
        check_text(msg)?;
        let g = msg.group.to_string();
        let room = msg.room.unwrap_or(msg.group).to_string();
        let audience = serde_json::to_string(&msg.audience)?;
        self.require_group_room(&g, &room)?;
        self.refresh_group_room(&room)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if let Some(seq) = self.posted(msg)? {
            return self.group_post(&g, &room, seq);
        }
        let targets = self.recipients(msg, !images.is_empty() || !laid.is_empty())?;
        let mut prompt = words.to_owned();
        if let Some(seq) = msg.reply_to {
            let previous = self.group_post(&g, &room, seq)?;
            if !targets.is_empty() {
                let excerpt = previous.text.chars().take(2048).collect::<String>();
                let replies:Vec<_>=previous.replies.into_iter().filter(|r|r.state=="completed")
                    .map(|r|serde_json::json!({"bot":r.bot,"text":r.answer.chars().take(512).collect::<String>()})).collect();
                let quote =
                    serde_json::json!({"owner_message":excerpt,"completed_member_replies":replies});
                prompt = format!(
                    "Quoted discussion selected by the owner, for context:\n{quote}\n\nOwner's new message:\n{words}"
                );
                if prompt.len() > PROMPT_LIMIT {
                    return Err(invalid("Selected quoted discussion exceeds the turn limit"));
                }
            }
        }
        tx.execute("INSERT INTO bot_group_posts(request,g,room,revision,audience,body,reply_to,at) VALUES(?,?,?,?,?,?,?,?)",
            params![msg.request.to_string(),g,room,msg.revision,audience,msg.text,msg.reply_to,now()]).map_err(db_err)?;
        let seq = tx.last_insert_rowid() as u64;
        let mut launches = Vec::new();
        for target in targets {
            let bot = self.bot(target.parse().map_err(io::Error::other)?)?;
            // As in Orca, the others answer and this one says why it does not.
            if !bot.paused {
                bot.provider.executable()?;
            }
            let chat = self.group_chat(&g, &room, &bot)?;
            let prompt = format!("{prompt}{}", self.laid_notes(laid, &target, chat)?);
            if prompt.len() > PROMPT_LIMIT {
                return Err(invalid("The message with its files is too long for a turn"));
            }
            // shortcut: each member keeps its own copy of a picture, share the stored bytes once groups fill the attachment store.
            let copies = images
                .iter()
                .map(|(name, bytes)| attachments::store(&tx, chat, name, bytes))
                .collect::<io::Result<Vec<_>>>()?;
            if launches.is_empty() {
                super::images::validate(&tx, chat, &copies)?;
            }
            let sid = Uuid::new_v4();
            let added=tx.execute("INSERT INTO turns(chat,session,prompt,state,created,image_ids,error,finished) SELECT ?1,?2,?3,iif(?6,'failed','queued'),?4,?5,iif(?6,?7,NULL),iif(?6,?4,NULL) WHERE NOT EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND state IN ('queued','running'))",
                params![chat.to_string(),sid.to_string(),prompt,now(),serde_json::to_string(&copies)?,bot.paused,PAUSED]).map_err(db_err)?;
            if added != 1 {
                return Err(invalid(BUSY));
            }
            let turn = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO bot_group_deliveries VALUES(?,?,?,?)",
                params![seq, target, chat.to_string(), turn],
            )
            .map_err(db_err)?;
            if !bot.paused {
                launches.push((sid, bot));
            }
        }
        tx.commit().map_err(db_err)?;
        // Each reserved turn has its own durable admission. A retry only reads the original receipt.
        for (at, (sid, bot)) in launches.iter().enumerate() {
            // A reader ends a turn without a worker after LATEST_START, which the earlier members use up.
            for (waiting, _) in &launches[at..] {
                self.db
                    .execute(
                        "UPDATE turns SET created=? WHERE session=? AND state='queued'",
                        params![now(), waiting.to_string()],
                    )
                    .map_err(db_err)?;
            }
            if let Err(e) = self.start_provider_turn(*sid, &bot.cwd, bot.provider, worker) {
                self.db.execute("UPDATE turns SET state='failed',error=? WHERE session=? AND state='queued'",params![e.to_string(),sid.to_string()]).map_err(db_err)?;
            }
        }
        self.group_post(&g, &room, seq)
    }

    pub fn stop_group_post(
        &self,
        id: Uuid,
        room: Option<Uuid>,
        seq: u64,
        bot: Option<Uuid>,
    ) -> io::Result<usize> {
        let group = id.to_string();
        let room = room.unwrap_or(id).to_string();
        self.group_post(&group, &room, seq)?;
        let replies = self.group_replies(seq)?;
        if bot.is_some_and(|id| !replies.iter().any(|r| r.bot == id.to_string())) {
            return Err(invalid("This bot was not a recipient of that post"));
        }
        let turns: Vec<_> = replies
            .into_iter()
            .filter(|r| bot.is_none_or(|id| id.to_string() == r.bot))
            .map(|r| r.turn)
            .collect();
        self.stop_owned_turns(&turns, "Stopped by group owner")
    }
}
