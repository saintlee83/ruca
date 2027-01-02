//! This reader only runs after the app-server accepted a root item frame.
//! It never consumes or acknowledges a request.
use super::*;
use serde_json::Value;
use std::collections::BTreeSet;

pub(in crate::chat) struct Recorder {
    target: Target,
    session: Uuid,
    thread: String,
    owner: [u8; 32],
    seen: BTreeSet<[u8; 32]>,
}

fn parse(item: &Value) -> Option<Vec<Question>> {
    if item["delivery"] != "async" || item.get("status").is_some_and(|v| v != "completed") {
        return None;
    }
    let list = item["questions"]
        .as_array()
        .filter(|v| (1..=16).contains(&v.len()))?;
    let mut questions = Vec::with_capacity(list.len());
    for raw in list {
        let title = raw["title"].as_str().filter(|s| s.len() <= 4096)?;
        let mut options = Vec::new();
        if let Some(value) = raw.get("options") {
            for option in value.as_array().filter(|v| v.len() <= 16)? {
                options.push(option.as_str().filter(|s| s.len() <= 1024)?.to_owned());
            }
        }
        questions.push(Question {
            title: title.to_owned(),
            options,
        });
    }
    valid(&questions).then_some(questions)
}

impl Recorder {
    pub(in crate::chat) fn open(
        chats: &Chats,
        chat: Uuid,
        session: Uuid,
        thread: &str,
    ) -> io::Result<Self> {
        let target = Target::capture(chats, chat)?;
        let owner = target.question_scope(chats, Some(thread))?;
        Ok(Self {
            target,
            session,
            thread: thread.into(),
            owner,
            seen: BTreeSet::new(),
        })
    }

    pub(in crate::chat) fn completed(&mut self, chats: &Chats, params: &Value) -> io::Result<()> {
        let item = &params["item"];
        let key = |s: &Value| {
            s.as_str().is_some_and(|s| {
                !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
            })
        };
        if item["type"] != "agentMessage"
            || params["threadId"] != self.thread
            || !key(&params["turnId"])
            || !key(&item["id"])
        {
            return Ok(());
        }
        let origin = hash((&params["threadId"], &params["turnId"], &item["id"]))?;
        if self.seen.len() >= 2048 || !self.seen.insert(origin) {
            return Ok(());
        }
        let Some(questions) = parse(item) else {
            return Ok(());
        };
        let tx = Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let id = self.target.id;
        if chats
            .thread(id)?
            .as_deref()
            .is_some_and(|thread| thread != self.thread)
            || self.owner != self.target.question_scope(chats, Some(&self.thread))?
        {
            return Err(denied());
        }
        let chat = id.to_string();
        let session = self.session.to_string();
        let number: u64 = tx
            .query_row(
                &format!(
                    "SELECT number FROM turns t WHERE chat=?1 AND session=?2 AND state='running'
             AND number=(SELECT max(number) FROM turns WHERE chat=?1) AND NOT {COPIED}"
                ),
                params![chat, session],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?;
        if number <= self.target.boundary(chats)? || number > MAX_SEQUENCE {
            return Err(denied());
        }
        if tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_async_questions WHERE session=? AND origin=?)",
                params![session, origin.as_slice()],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Ok(());
        }
        tx.execute("UPDATE chat_async_questions SET state='retired',questions='[]' WHERE chat=? AND state!='retired'",
            [&chat]).map_err(db_err)?;
        let binding = hash((self.owner, number, &session))?;
        tx.execute("INSERT INTO chat_async_questions(chat,session,number,origin,binding,nonce,questions,state)
            VALUES(?,?,?,?,?,?,?,'open')",params![chat,session,number,origin.as_slice(),binding.as_slice(),
                Uuid::new_v4().to_string(),serde_json::to_string(&questions)?]).map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
}
