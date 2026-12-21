//! Agent-level message receipts. Only a controlled, independent native chat
//! can take a message. A receipt never falls forward to the latest turn.
use super::{Chats, Conversation, PROMPT_LIMIT, Uuid, db_err, find::Target, invalid, now, params};
use crate::control::{file_id, open_directory};
use ring::digest::{SHA256, digest};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::{io, path::Path};

mod evidence;
#[cfg(test)]
mod tests;

/// The host must hold this worktree registration and its exact chat control
/// grant for the duration of each call, including every wait observation.
pub struct Access<'a> {
    pub chat: Uuid,
    pub runtime: &'a str,
    pub registration: &'a str,
    pub target: &'a Target,
}

struct Receipt {
    request: Uuid,
    chat: Uuid,
    operation: Uuid,
    fingerprint: Vec<u8>,
    binding: Vec<u8>,
    queued: bool,
    epoch: u64,
    fence: u64,
    native: Option<String>,
}

fn denied() -> io::Error {
    io::Error::from(io::ErrorKind::PermissionDenied)
}

fn conflict() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "This request ID belongs to another agent send",
    )
}

fn hash(text: &str) -> Vec<u8> {
    digest(&SHA256, text.as_bytes()).as_ref().to_vec()
}

fn epoch(db: &Connection, id: Uuid) -> io::Result<u64> {
    if !db
        .table_exists(None, "chat_context_clears")
        .map_err(db_err)?
    {
        return Ok(0);
    }
    db.query_row(
        "SELECT coalesce(max(after_turn),0) FROM chat_context_clears WHERE chat=?",
        [id.to_string()],
        |r| r.get(0),
    )
    .map_err(db_err)
}

impl Access<'_> {
    fn check(&self, chats: &Chats) -> io::Result<(Conversation, Vec<u8>)> {
        if self.chat.is_nil() || self.runtime.is_empty() || self.registration.is_empty() {
            return Err(denied());
        }
        self.target.validate(chats)?;
        if !chats.independent_chat(self.chat)? {
            return Err(denied());
        }
        let info = chats.info(self.chat)?;
        let account = if let Some(account) = &info.account {
            let selected = chats.select_agent_account(info.provider, &account.name)?;
            if !selected.bound(chats, self.chat)? {
                return Err(denied());
            }
            Some(selected.binding()?)
        } else {
            None
        };
        let directory = file_id(&open_directory(&info.cwd)?)?;
        let identity = digest(
            &SHA256,
            &serde_json::to_vec(&(
                self.runtime,
                self.registration,
                self.chat,
                info.provider,
                info.created_ms,
                info.cwd.as_os_str(),
                directory.as_slice(),
                account,
            ))?,
        );
        Ok((info, identity.as_ref().to_vec()))
    }
}

impl Receipt {
    fn load(db: &Connection, access: &Access<'_>, request: Uuid) -> io::Result<Option<Self>> {
        let row = db
            .query_row(
                "SELECT runtime,chat,operation,fingerprint,binding,queued,epoch,fence,native
             FROM chat_agent_sends WHERE request=?",
                [request.to_string()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                        r.get::<_, Vec<u8>>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, u64>(6)?,
                        r.get::<_, u64>(7)?,
                        r.get::<_, Option<String>>(8)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some((runtime, chat, operation, fingerprint, binding, queued, epoch, fence, native)) =
            row
        else {
            return Ok(None);
        };
        if runtime != access.runtime {
            return Err(denied());
        }
        if chat != access.chat.to_string() {
            return Err(conflict());
        }
        Ok(Some(Self {
            request,
            chat: access.chat,
            operation: operation.parse().map_err(io::Error::other)?,
            fingerprint,
            binding,
            queued,
            epoch,
            fence,
            native,
        }))
    }

    fn accepted(&self) -> Value {
        let delivery = if self.queued {
            "admitted_queued"
        } else {
            "admitted_submitted"
        };
        let mut result = json!({"status":"accepted","receipt":{
            "v":1,"kind":"chat","orcaSessionId":self.chat,"requestId":self.request,"delivery":delivery,
            "chat":{"sessionId":self.chat,"operationId":self.operation,"fingerprint":hex::encode(&self.fingerprint),
                    "epoch":self.epoch.to_string(),"fence":self.fence}
        }});
        if self.queued {
            result["notice"] = json!(
                "The message is queued. Delivery may need an open desktop or explicit submission."
            );
        }
        result
    }
}

impl Chats {
    pub fn send_agent_message(
        &self,
        access: Access<'_>,
        request: Uuid,
        text: &str,
        worker: &Path,
    ) -> io::Result<Value> {
        if request.is_nil()
            || text.trim().is_empty()
            || text.len() > PROMPT_LIMIT
            || text.contains('\0')
            || text
                .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                .starts_with(['/', '!'])
        {
            return Err(invalid(
                "Send a nonempty plain message with a new request UUID",
            ));
        }
        let chat = access.chat;
        self.reconcile(chat)?;
        let fingerprint = hash(text);
        // Serialize with a linked terminal's startup, then release the gate
        // before launching our own detached worker.
        let (record,launch)=self.store.with_starts_paused(||{
            let tx=Transaction::new_unchecked(&self.db,TransactionBehavior::Immediate).map_err(db_err)?;
            let (info,binding)=access.check(self)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS chat_agent_sends(
                    fence INTEGER PRIMARY KEY AUTOINCREMENT, request TEXT NOT NULL UNIQUE,
                    runtime TEXT NOT NULL,chat TEXT NOT NULL,operation TEXT NOT NULL UNIQUE,
                    fingerprint BLOB NOT NULL,binding BLOB NOT NULL,queued INTEGER NOT NULL,
                    epoch INTEGER NOT NULL,native TEXT
                )"
            ).map_err(db_err)?;
            if let Some(saved)=Receipt::load(&tx,&access,request)? {
                if saved.binding!=binding {return Err(denied());}
                if saved.fingerprint!=fingerprint {return Err(conflict());}
                return Ok((saved,None));
            }
            if self.linked_cli(chat,&info.cwd)? {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let previous=self.thread(chat)?;
            if previous.as_deref().is_some_and(|t| !info.provider.valid_session(t)
                || t.parse::<Uuid>().is_ok_and(|v|v.is_nil()))
            {
                return Err(denied());
            }
            let epoch=epoch(&tx,chat)?;
            let queued=self.queue_delivery_paused(chat)? || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND state IN ('queued','running')
                 UNION ALL SELECT 1 FROM chat_prompts WHERE chat=?1)",
                [chat.to_string()],|r|r.get::<_,bool>(0)
            ).map_err(db_err)?;
            let (operation,launch)=if queued {
                let card=self.queue_add(chat,text.to_owned())?;
                (card.id,None)
            } else {
                info.provider.executable()?;
                let program=worker.canonicalize()?;
                let session=Uuid::new_v4();
                let written=tx.execute(
                    "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'queued',?)",
                    params![chat.to_string(),session.to_string(),text,now()]
                ).map_err(db_err)?;
                if written!=1 {return Err(io::ErrorKind::WouldBlock.into());}
                (session,Some((info,program)))
            };
            tx.execute(
                "INSERT INTO chat_agent_sends(request,runtime,chat,operation,fingerprint,binding,queued,epoch,native)
                 VALUES(?,?,?,?,?,?,?,?,?)",params![request.to_string(),access.runtime,chat.to_string(),
                    operation.to_string(),fingerprint,binding,queued,epoch,previous]
            ).map_err(db_err)?;
            let record=Receipt{request,chat,operation,fingerprint,binding,queued,epoch,
                fence:tx.last_insert_rowid() as u64,native:previous};
            tx.commit().map_err(db_err)?;
            Ok((record,launch))
        })?;
        if let Some((info, worker)) = launch {
            // Admission already committed. A launch error is recorded against
            // this exact turn, and a retry must return the same receipt.
            if let Err(error) =
                self.start_provider_turn(record.operation, &info.cwd, info.provider, &worker)
            {
                let failed:bool=self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM turns WHERE session=? AND chat=? AND state='failed')",
                    params![record.operation.to_string(),chat.to_string()],|r|r.get(0)
                ).map_err(db_err)?;
                if !failed {
                    return Err(error);
                }
            }
        }
        Ok(record.accepted())
    }

    /// Only resolve the destination. The host must verify its grant again
    /// before reading the result. Ordinary chat or launch UUIDs cannot resolve.
    pub fn agent_send_chat(&self, runtime: &str, request: Uuid) -> io::Result<Uuid> {
        if request.is_nil()
            || !self
                .db
                .table_exists(None, "chat_agent_sends")
                .map_err(db_err)?
        {
            return Err(denied());
        }
        self.db
            .query_row(
                "SELECT chat FROM chat_agent_sends WHERE request=? AND runtime=?",
                params![request.to_string(), runtime],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?
            .parse()
            .map_err(io::Error::other)
    }
}
