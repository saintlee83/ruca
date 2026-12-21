use super::{Devices, now};
use crate::{
    peer_mail::{FAILED, Request, receipt_value},
    shares::{self, Fault},
};
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS server_mail_grants(bot TEXT NOT NULL,peer TEXT NOT NULL,PRIMARY KEY(bot,peer));
CREATE TRIGGER IF NOT EXISTS revoke_mail_after_introduction AFTER DELETE ON server_allowances BEGIN
    DELETE FROM server_mail_grants WHERE bot=OLD.bot AND peer=OLD.peer;
END;
CREATE TABLE IF NOT EXISTS server_mail(
    peer TEXT NOT NULL, bot TEXT NOT NULL, conversation TEXT NOT NULL,
    message TEXT NOT NULL, sequence INTEGER NOT NULL, environment TEXT NOT NULL,
    subject TEXT NOT NULL, body TEXT NOT NULL, created INTEGER NOT NULL,
    PRIMARY KEY(peer,message),UNIQUE(peer,bot,conversation,sequence));
CREATE INDEX IF NOT EXISTS server_mail_inbox ON server_mail(bot,peer,conversation);
CREATE TABLE IF NOT EXISTS server_mail_ack(
    peer TEXT NOT NULL,bot TEXT NOT NULL,conversation TEXT NOT NULL,through INTEGER NOT NULL,
    PRIMARY KEY(peer,bot,conversation));
";

impl Devices {
    pub(crate) fn set_mail_grant(&mut self, bot: Uuid, peer: &str, allow: bool) -> Result<Value> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if allow {
            let already_approved: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM server_allowances WHERE bot=? AND peer=?)",
                params![bot.to_string(), peer],
                |r| r.get(0),
            )?;
            ensure!(
                already_approved,
                "First approve this peer for this bot with introductions allow"
            );
            tx.execute(
                "INSERT OR IGNORE INTO server_mail_grants(bot,peer) VALUES(?,?)",
                params![bot.to_string(), peer],
            )?;
        } else {
            tx.execute(
                "DELETE FROM server_mail_grants WHERE bot=? AND peer=?",
                params![bot.to_string(), peer],
            )?;
        }
        tx.commit()?;
        Ok(json!({"bot":bot,"serverKey":peer,"allowed":allow}))
    }

    pub(crate) fn mail_grants(&self, bot: Uuid) -> Result<Value> {
        let mut q = self
            .0
            .prepare("SELECT peer FROM server_mail_grants WHERE bot=? ORDER BY peer")?;
        let keys = q
            .query_map([bot.to_string()], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"bot":bot,"serverKeys":keys}))
    }

    pub(crate) fn mail_request(
        &mut self,
        peer: &str,
        environment: &str,
        request: &Request,
    ) -> std::result::Result<Value, Fault> {
        self.receive_mail(peer, environment, request, false)
    }

    /// The decision to accept a reply is part of the original delivery.
    /// A retry can never turn a plain message into a question.
    pub(crate) fn receive_mail(
        &mut self,
        peer: &str,
        environment: &str,
        request: &Request,
        question: bool,
    ) -> std::result::Result<Value, Fault> {
        let address = request.address();
        let bot = address.bot.to_string();
        let conversation = address.conversation.to_string();
        let message = address.message_id.to_string();
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        let granted: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM server_mail_grants m JOIN server_allowances a USING(bot,peer)
             WHERE m.peer=? AND m.bot=?)",
            params![peer,bot],|r|r.get(0),
        ).map_err(|_|FAILED)?;
        if !granted {
            return Err(shares::DENIED);
        }
        let through: i64 = tx
            .query_row(
                "SELECT through FROM server_mail_ack WHERE peer=? AND bot=? AND conversation=?",
                params![peer, bot, conversation],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| FAILED)?
            .unwrap_or(0);
        let (subject, body) = match request {
            Request::Send { subject, body, .. } => (Some(subject), Some(body)),
            Request::Status { .. } => (None, None),
        };
        let existing = tx
            .query_row(
                "SELECT sequence,bot=?3 AND conversation=?4,?5 IS NULL OR (subject=?5 AND body=?6
                 AND EXISTS(SELECT 1 FROM server_mail_questions WHERE peer=?1 AND message=?2)=?7)
             FROM server_mail WHERE peer=?1 AND message=?2",
                params![peer, message, bot, conversation, subject, body, question],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| FAILED)?;
        let sequence = if let Some((sequence, same_target, same_contents)) = existing {
            if !same_target {
                return Err(shares::DENIED);
            }
            if !same_contents {
                return Err((
                    "request_conflict",
                    "Message ID already belongs to different contents",
                ));
            }
            sequence
        } else {
            let Request::Send { subject, body, .. } = request else {
                return Err(shares::DENIED);
            };
            let unread:i64=tx.query_row(
                "SELECT COUNT(*) FROM server_mail m LEFT JOIN server_mail_ack a USING(peer,bot,conversation)
                 WHERE m.peer=? AND m.bot=? AND m.sequence>COALESCE(a.through,0)",
                params![peer,bot],|r|r.get(0),
            ).map_err(|_|FAILED)?;
            if unread >= 128 {
                return Err(("inbox_full", "Too many unacknowledged messages"));
            }
            let sequence:i64=tx.query_row(
                "SELECT COALESCE(MAX(sequence),0)+1 FROM server_mail WHERE peer=? AND bot=? AND conversation=?",
                params![peer,bot,conversation],|r|r.get(0),
            ).map_err(|_|FAILED)?;
            tx.execute(
                "INSERT INTO server_mail(peer,bot,conversation,message,sequence,environment,subject,body,created)
                 VALUES(?,?,?,?,?,?,?,?,?)",
                params![peer,bot,conversation,message,sequence,environment,subject,body,now().map_err(|_|FAILED)?],
            ).map_err(|_|FAILED)?;
            if question {
                tx.execute(
                    "INSERT INTO server_mail_questions(peer,message) VALUES(?,?)",
                    params![peer, message],
                )
                .map_err(|_| FAILED)?;
            }
            sequence
        };
        tx.commit().map_err(|_| FAILED)?;
        Ok(receipt_value(address, sequence, through))
    }

    pub(crate) fn mail_inbox(
        &self,
        bot: Uuid,
        peer: Option<&str>,
        conversation: Option<Uuid>,
        unacknowledged: bool,
        before: Option<i64>,
        limit: u16,
    ) -> Result<Value> {
        let mut q=self.0.prepare("SELECT m.rowid,m.peer,m.environment,m.conversation,m.message,m.sequence,m.subject,m.body,m.created,COALESCE(a.through,0),
            CASE WHEN q.message IS NULL THEN NULL WHEN q.reply IS NULL THEN 'pending' WHEN q.acknowledged=1 THEN 'acknowledged' ELSE 'ready' END
            FROM server_mail m LEFT JOIN server_mail_ack a USING(peer,bot,conversation)
            LEFT JOIN server_mail_questions q ON q.peer=m.peer AND q.message=m.message
            WHERE m.bot=?1 AND (?2 IS NULL OR m.peer=?2) AND (?3 IS NULL OR m.conversation=?3)
            AND (NOT ?4 OR m.sequence>COALESCE(a.through,0)) AND (?5 IS NULL OR m.rowid<?5) ORDER BY m.rowid DESC LIMIT ?6")?;
        let rows=q.query_map(params![bot.to_string(),peer,conversation.map(|c|c.to_string()),unacknowledged,before,limit],|r|{
            let sequence=r.get::<_,i64>(5)?;
            let through=r.get::<_,i64>(9)?;
            let mut row=json!({"cursor":r.get::<_,i64>(0)?,"serverKey":r.get::<_,String>(1)?,"environment":r.get::<_,String>(2)?,
                "bot":bot,"conversationId":r.get::<_,String>(3)?,"messageId":r.get::<_,String>(4)?,"sequence":sequence,
                "subject":r.get::<_,String>(6)?,"body":r.get::<_,String>(7)?,"createdAtUnix":r.get::<_,i64>(8)?,
                "acknowledgedThrough":through,"status":if sequence<=through {"acknowledged"} else {"delivered"}});
            if let Some(status)=r.get::<_,Option<String>>(10)? {
                row["replyStatus"]=status.into();
            }
            Ok(row)
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Value::Array(rows))
    }

    pub(crate) fn mail_ack(
        &mut self,
        bot: Uuid,
        peer: &str,
        conversation: Uuid,
        through: i64,
    ) -> Result<Value> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let bot = bot.to_string();
        let thread = conversation.to_string();
        let latest: Option<i64> = tx.query_row(
            "SELECT MAX(sequence) FROM server_mail WHERE peer=? AND bot=? AND conversation=?",
            params![peer, bot, thread],
            |r| r.get(0),
        )?;
        ensure!(
            latest.is_some_and(|n| through >= 0 && through <= n),
            "Unknown conversation or acknowledgment beyond delivered sequence"
        );
        let acknowledged: i64 = tx.query_row(
            "INSERT INTO server_mail_ack(peer,bot,conversation,through) VALUES(?,?,?,?)
             ON CONFLICT(peer,bot,conversation) DO UPDATE SET through=MAX(through,excluded.through)
             RETURNING through",
            params![peer, bot, thread, through],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(
            json!({"bot":bot,"serverKey":peer,"conversationId":conversation,"acknowledgedThrough":acknowledged}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer_mail::Address;

    #[test]
    fn unread_limit_allows_receipts_then_frees_space_after_owner_ack() -> Result<()> {
        let mut devices = Devices::open(None)?;
        let bot = Uuid::new_v4();
        let conversation = Uuid::new_v4();
        devices.set_allowance(bot, "peer", Some("sender"))?;
        devices.set_mail_grant(bot, "peer", true)?;
        let make = |id| Request::Send {
            address: Address {
                bot,
                conversation,
                message_id: id,
            },
            subject: "Hello".into(),
            body: "Text".into(),
        };
        let first = Uuid::new_v4();
        devices
            .mail_request("peer", "origin", &make(first))
            .unwrap();
        for _ in 1..128 {
            devices
                .mail_request("peer", "origin", &make(Uuid::new_v4()))
                .unwrap();
        }
        assert_eq!(
            devices
                .mail_request("peer", "origin", &make(first))
                .unwrap()["sequence"],
            1
        );
        let next = make(Uuid::new_v4());
        assert_eq!(
            devices.mail_request("peer", "origin", &next).unwrap_err().0,
            "inbox_full"
        );
        devices.mail_ack(bot, "peer", conversation, 1)?;
        assert_eq!(
            devices.mail_request("peer", "origin", &next).unwrap()["sequence"],
            129
        );
        Ok(())
    }
}
