//! Questions authorize one reply from one peer. Incoming questions and
//! outgoing authorizations live on opposite hosts. Neither is a bot prompt.
use super::{Devices, now};
use crate::{
    peer_mail::{Address, FAILED, dialog::Reply},
    shares::{DENIED, Fault},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS server_mail_questions(
    peer TEXT NOT NULL,message TEXT NOT NULL,reply TEXT,body TEXT,answered INTEGER,
    acknowledged INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(peer,message),UNIQUE(peer,reply),
    FOREIGN KEY(peer,message) REFERENCES server_mail(peer,message));
CREATE TABLE IF NOT EXISTS server_mail_outgoing(
    message TEXT PRIMARY KEY,peer TEXT NOT NULL,bot TEXT NOT NULL,conversation TEXT NOT NULL,
    fingerprint BLOB NOT NULL,sequence INTEGER,reply TEXT,body TEXT,received INTEGER,
    UNIQUE(peer,reply));
";

const CONFLICT: Fault = (
    "request_conflict",
    "The question or reply was already recorded with different contents",
);

type Result<T> = std::result::Result<T, Fault>;

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Reply>> {
    let Some(raw) = row.get::<_, Option<String>>(0)? else {
        return Ok(None);
    };
    let id = raw.parse().map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(Some(Reply {
        id,
        body: row.get(1)?,
    }))
}

// Confirm the original recipient and both live grants in the transaction
// that will store, return or acknowledge its answer.
fn incoming(db: &Connection, peer: &str, a: &Address) -> Result<(i64, Option<Reply>, bool)> {
    db.query_row(
        "SELECT q.reply,q.body,m.sequence,q.acknowledged FROM server_mail m
         JOIN server_mail_questions q ON q.peer=m.peer AND q.message=m.message
         JOIN server_mail_grants g ON g.peer=m.peer AND g.bot=m.bot
         JOIN server_allowances s ON s.peer=m.peer AND s.bot=m.bot
         WHERE m.peer=? AND m.message=? AND m.bot=? AND m.conversation=?",
        params![
            peer,
            a.message_id.to_string(),
            a.bot.to_string(),
            a.conversation.to_string()
        ],
        |r| Ok((r.get(2)?, read(r)?, r.get(3)?)),
    )
    .optional()
    .map_err(|_| FAILED)?
    .ok_or(DENIED)
}

fn outgoing(db: &Connection, peer: &str, a: &Address) -> Result<(Option<i64>, Option<Reply>)> {
    db.query_row(
        "SELECT reply,body,sequence FROM server_mail_outgoing
         WHERE peer=? AND message=? AND bot=? AND conversation=?",
        params![
            peer,
            a.message_id.to_string(),
            a.bot.to_string(),
            a.conversation.to_string()
        ],
        |r| Ok((r.get(2)?, read(r)?)),
    )
    .optional()
    .map_err(|_| FAILED)?
    .ok_or(DENIED)
}

impl Devices {
    /// Reserve the request ID before the first network operation. An answer
    /// cannot be accepted until this exact delivery was confirmed.
    pub(crate) fn reserve_question(
        &mut self,
        peer: &str,
        a: &Address,
        fingerprint: &[u8],
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        let values = params![
            a.message_id.to_string(),
            peer,
            a.bot.to_string(),
            a.conversation.to_string(),
            fingerprint
        ];
        tx.execute(
            "INSERT INTO server_mail_outgoing(message,peer,bot,conversation,fingerprint)
             VALUES(?,?,?,?,?) ON CONFLICT(message) DO NOTHING",
            values,
        )
        .map_err(|_| FAILED)?;
        let same: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM server_mail_outgoing
             WHERE message=? AND peer=? AND bot=? AND conversation=? AND fingerprint=?)",
                values,
                |r| r.get(0),
            )
            .map_err(|_| FAILED)?;
        if !same {
            return Err(CONFLICT);
        }
        tx.commit().map_err(|_| FAILED)
    }

    pub(crate) fn confirm_question(&self, peer: &str, a: &Address, sequence: i64) -> Result<()> {
        let changed=self.0.execute(
            "UPDATE server_mail_outgoing SET sequence=?1 WHERE peer=?2 AND message=?3 AND bot=?4
             AND conversation=?5 AND (sequence IS NULL OR sequence=?1) AND ?1>0",
            params![sequence,peer,a.message_id.to_string(),a.bot.to_string(),a.conversation.to_string()]
        ).map_err(|_|FAILED)?;
        if changed != 1 {
            return Err(CONFLICT);
        }
        Ok(())
    }

    pub(crate) fn answer_question(
        &mut self,
        peer: &str,
        a: &Address,
        reply: &Reply,
    ) -> Result<(i64, bool, bool)> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        let (sequence, previous, acked) = incoming(&tx, peer, a)?;
        if let Some(saved) = previous {
            if saved != *reply {
                return Err(CONFLICT);
            }
            return Ok((sequence, true, acked));
        }
        let changed = tx
            .execute(
                "UPDATE OR IGNORE server_mail_questions SET reply=?,body=?,answered=?
             WHERE peer=? AND message=? AND reply IS NULL",
                params![
                    reply.id.to_string(),
                    reply.body,
                    now().map_err(|_| FAILED)?,
                    peer,
                    a.message_id.to_string()
                ],
            )
            .map_err(|_| FAILED)?;
        if changed != 1 {
            return Err(CONFLICT);
        }
        tx.commit().map_err(|_| FAILED)?;
        Ok((sequence, false, false))
    }

    pub(crate) fn pending_reply(
        &self,
        peer: &str,
        a: &Address,
    ) -> Result<(i64, Option<Reply>, bool)> {
        incoming(&self.0, peer, a)
    }

    pub(crate) fn saved_reply(&self, peer: &str, a: &Address) -> Result<(i64, Option<Reply>)> {
        let (sequence, reply) = outgoing(&self.0, peer, a)?;
        Ok((sequence.ok_or(DENIED)?, reply))
    }

    /// Persist before sending an acknowledgment. If an acknowledgment is
    /// lost, both pull and push can be retried without changing the answer.
    pub(crate) fn accept_reply(
        &mut self,
        peer: &str,
        a: &Address,
        sequence: i64,
        reply: &Reply,
    ) -> Result<bool> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        let (expected, prior) = outgoing(&tx, peer, a)?;
        if expected != Some(sequence) || sequence <= 0 {
            return Err(DENIED);
        }
        if let Some(prior) = prior {
            if prior != *reply {
                return Err(CONFLICT);
            }
            return Ok(false);
        }
        let changed = tx
            .execute(
                "UPDATE OR IGNORE server_mail_outgoing SET reply=?,body=?,received=?
             WHERE peer=? AND message=? AND reply IS NULL",
                params![
                    reply.id.to_string(),
                    reply.body,
                    now().map_err(|_| FAILED)?,
                    peer,
                    a.message_id.to_string()
                ],
            )
            .map_err(|_| FAILED)?;
        if changed != 1 {
            return Err(CONFLICT);
        }
        tx.commit().map_err(|_| FAILED)?;
        Ok(true)
    }

    /// A reply acknowledgment is independent of the local inbox's read
    /// cursor. It can never advance a different question's delivery state.
    pub(crate) fn confirm_reply(
        &mut self,
        peer: &str,
        a: &Address,
        sequence: i64,
        id: Uuid,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        let (actual, reply, acked) = incoming(&tx, peer, a)?;
        if sequence != actual || reply.is_none_or(|r| r.id != id) {
            return Err(DENIED);
        }
        if !acked {
            tx.execute(
                "UPDATE server_mail_questions SET acknowledged=1 WHERE peer=? AND message=?",
                params![peer, a.message_id.to_string()],
            )
            .map_err(|_| FAILED)?;
        }
        tx.commit().map_err(|_| FAILED)
    }
}
