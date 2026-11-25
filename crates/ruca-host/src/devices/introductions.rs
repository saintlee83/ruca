use super::{Devices, now};
use crate::{
    introductions::{Decision, Request},
    shares::Fault,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS server_introductions (
    message TEXT PRIMARY KEY, peer TEXT NOT NULL, environment TEXT NOT NULL,
    request TEXT NOT NULL, bot TEXT NOT NULL, root_session TEXT NOT NULL,
    subject TEXT NOT NULL, body TEXT NOT NULL, created INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','once','always','deny','allowed')),
    UNIQUE(peer,request));
CREATE INDEX IF NOT EXISTS server_introductions_pending ON server_introductions(peer,status);
CREATE TABLE IF NOT EXISTS server_allowances (bot TEXT NOT NULL, peer TEXT NOT NULL, environment TEXT, PRIMARY KEY(bot,peer));
CREATE TABLE IF NOT EXISTS server_introduction_roots (bot TEXT NOT NULL, peer TEXT NOT NULL, root TEXT NOT NULL, PRIMARY KEY(bot,peer,root));
CREATE TABLE IF NOT EXISTS server_former_allowances (bot TEXT NOT NULL, peer TEXT NOT NULL, PRIMARY KEY(bot,peer));
CREATE TRIGGER IF NOT EXISTS remember_removed_allowance BEFORE DELETE ON server_allowances BEGIN
    INSERT OR IGNORE INTO server_former_allowances(bot,peer) VALUES(OLD.bot,OLD.peer);
END;
";

fn unavailable<T>(_: T) -> Fault {
    ("introduction_failed", "Could not record this introduction")
}

fn receipt(message: &str, request: &str, status: &str) -> Value {
    json!({"messageId":message,"requestId":request,"status":status})
}

impl Devices {
    pub(crate) fn introduce_chat(&mut self, bot: Uuid, peer: &str, root: Uuid) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (bot, root) = (bot.to_string(), root.to_string());
        let count: usize = tx.query_row(
            "SELECT count(*) FROM server_introduction_roots WHERE bot=? AND peer=? AND root<>?",
            params![bot, peer, root],
            |r| r.get(0),
        )?;
        ensure!(
            count < 4096,
            "Too many introduced chats for the selected bot and peer"
        );
        tx.execute(
            "INSERT OR IGNORE INTO server_introduction_roots(bot,peer,root) VALUES(?,?,?)",
            params![bot, peer, root],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn record_introduction(
        &mut self,
        peer: &str,
        environment: &str,
        req: &Request,
        require_introduction: bool,
    ) -> std::result::Result<Value, Fault> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(unavailable)?;
        let request = req.request_id.to_string();
        let bot = req.bot.to_string();
        let root = req.root_session.to_string();
        let existing = tx
            .query_row(
                "SELECT message,status,bot=?3 AND root_session=?4 AND subject=?5 AND body=?6
             FROM server_introductions WHERE peer=?1 AND request=?2",
                params![peer, request, bot, root, req.subject, req.body],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(unavailable)?;
        if let Some((message, status, same)) = existing {
            return if same {
                Ok(receipt(&message, &request, &status))
            } else {
                Err((
                    "request_conflict",
                    "Request ID already belongs to different contents",
                ))
            };
        }
        let allowed: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM server_allowances WHERE bot=? AND peer=?)",
                params![bot, peer],
                |r| r.get(0),
            )
            .map_err(unavailable)?;
        let status = if allowed {
            "allowed"
        } else {
            if require_introduction {
                let known:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM server_introduction_roots WHERE bot=?1 AND peer=?2 AND root=?3) OR EXISTS(SELECT 1 FROM server_former_allowances WHERE bot=?1 AND peer=?2)",params![bot,peer,root],|r|r.get(0)).map_err(unavailable)?;
                if !known {
                    return Err(crate::shares::DENIED);
                }
            }
            let pending: u32 = tx
                .query_row(
                    "SELECT count(*) FROM server_introductions WHERE peer=? AND status='pending'",
                    [peer],
                    |r| r.get(0),
                )
                .map_err(unavailable)?;
            if pending >= 128 {
                return Err(("inbox_full", "Too many requests awaiting a decision"));
            }
            "pending"
        };
        let message = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO server_introductions(message,peer,environment,request,bot,root_session,subject,body,created,status) VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![message,peer,environment,request,bot,root,req.subject,req.body,now().map_err(unavailable)?,status]).map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        Ok(receipt(&message, &request, status))
    }

    pub(crate) fn introductions(
        &self,
        bot: Option<Uuid>,
        before: Option<i64>,
        limit: u16,
    ) -> Result<Value> {
        let mut query = self.0.prepare("SELECT rowid,message,peer,environment,request,bot,root_session,subject,body,created,status FROM server_introductions
            WHERE (?1 IS NULL OR bot=?1) AND (?2 IS NULL OR rowid<?2) ORDER BY rowid DESC LIMIT ?3")?;
        let rows = query.query_map(params![bot.map(|b| b.to_string()),before,limit], |r| Ok(json!({
            "cursor":r.get::<_,i64>(0)?, "messageId":r.get::<_,String>(1)?, "serverKey":r.get::<_,String>(2)?,
            "environment":r.get::<_,String>(3)?, "requestId":r.get::<_,String>(4)?, "bot":r.get::<_,String>(5)?,
            "rootSession":r.get::<_,String>(6)?, "subject":r.get::<_,String>(7)?, "body":r.get::<_,String>(8)?,
            "createdAtUnix":r.get::<_,i64>(9)?, "status":r.get::<_,String>(10)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Value::Array(rows))
    }

    pub(crate) fn decide_introduction(
        &mut self,
        message_id: Uuid,
        decision: Decision,
    ) -> Result<Value> {
        self.decide_scoped(message_id, decision, None)
    }

    pub(crate) fn decide_scoped(
        &mut self,
        message_id: Uuid,
        decision: Decision,
        bots: Option<&[Uuid]>,
    ) -> Result<Value> {
        let message = message_id.to_string();
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String, String, String)> = tx
            .query_row(
                "SELECT request,bot,peer,status FROM server_introductions WHERE message=?",
                [&message],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some(ids) = bots {
            let allowed = row.as_ref().is_some_and(|(_, bot, _, state)| {
                state == "pending" && bot.parse::<Uuid>().is_ok_and(|id| ids.contains(&id))
            });
            if !allowed {
                return Ok(json!({"decided":false}));
            }
        }
        let (request, _, _, state) = row.context("Unknown introduction message")?;
        let status = decision.label();
        if state != status {
            ensure!(
                state == "pending",
                "This introduction already has a final decision"
            );
            if matches!(decision, Decision::Always) {
                tx.execute(
                    "INSERT INTO server_allowances(bot,peer,environment) SELECT bot,peer,environment FROM server_introductions WHERE message=? ON CONFLICT(bot,peer) DO UPDATE SET environment=excluded.environment",
                    [&message],
                )?;
            }
            tx.execute(
                "UPDATE server_introductions SET status=? WHERE message=?",
                params![status, message],
            )?;
        }
        tx.commit()?;
        Ok(if bots.is_some() {
            json!({"decided":true})
        } else {
            receipt(&message, &request, status)
        })
    }

    pub(crate) fn pending_cards(
        &self,
        bots: &std::collections::BTreeMap<Uuid, String>,
        environments: &std::collections::BTreeMap<String, ruca_workspace::Environment>,
    ) -> Result<Value> {
        let ids = serde_json::to_string(&bots.keys().collect::<Vec<_>>())?;
        let mut q = self.0.prepare(
            "SELECT message,peer,environment,bot,root_session,subject,body,
                strftime('%Y-%m-%dT%H:%M:%SZ',created,'unixepoch') FROM server_introductions
                WHERE status='pending' AND bot IN (SELECT value FROM json_each(?))
                ORDER BY created,message",
        )?;
        let mut rows = q.query([ids])?;
        let mut cards = Vec::new();
        let mut size = 0;
        while let Some(row) = rows.next()? {
            let peer: String = row.get(1)?;
            let environment: String = row.get(2)?;
            let bot: String = row.get(3)?;
            let server = environments
                .get(&environment)
                .filter(|stored| stored.host_key == peer)
                .map(|_| environment.as_str());
            let card = json!({
                "messageId":row.get::<_,String>(0)?, "environmentId":environment, "serverName":server,
                "botId":bot,"botName":bots.get(&bot.parse::<Uuid>()?), "botChatSessionId":null,
                "rootSession":format!("orca_session_id:{}",row.get::<_,String>(4)?),
                "from":{"label":environment, "sender":null},"subject":row.get::<_,String>(5)?,
                "body":row.get::<_,String>(6)?, "createdAt":row.get::<_,String>(7)?
            });
            size += serde_json::to_vec(&card)?.len() + 1;
            ensure!(
                size <= 4 * 1024 * 1024,
                "Pending cards exceed the response limit"
            );
            cards.push(card);
        }
        Ok(json!({"cards":cards}))
    }

    pub(crate) fn allowances(&self, bot: Uuid) -> Result<Value> {
        let mut q = self
            .0
            .prepare("SELECT peer FROM server_allowances WHERE bot=? ORDER BY peer")?;
        let keys = q
            .query_map([bot.to_string()], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"bot":bot,"serverKeys":keys}))
    }

    pub(crate) fn allowed_servers(
        &self,
        bot: Uuid,
        environments: &std::collections::BTreeMap<String, ruca_workspace::Environment>,
    ) -> Result<Value> {
        let mut query = self.0.prepare("SELECT peer,coalesce(environment,(SELECT i.environment FROM server_introductions i WHERE i.bot=a.bot AND i.peer=a.peer ORDER BY i.rowid DESC LIMIT 1)) FROM server_allowances a WHERE bot=? ORDER BY peer LIMIT 10001")?;
        let mut rows = query.query([bot.to_string()])?;
        let mut servers = Vec::new();
        while let Some(row) = rows.next()? {
            ensure!(servers.len() < 10000, "Too many allowed servers");
            let peer: String = row.get(0)?;
            let saved: Option<String> = row.get(1)?;
            let current = saved
                .as_ref()
                .filter(|name| environments.get(*name).is_some_and(|e| e.host_key == peer))
                .or_else(|| {
                    environments
                        .iter()
                        .find(|(_, e)| e.host_key == peer)
                        .map(|(name, _)| name)
                });
            servers.push(json!({"serverKey":peer,"environmentId":current.or(saved.as_ref()), "serverName":current}));
        }
        Ok(json!({"servers":servers}))
    }

    pub(crate) fn set_allowance(
        &self,
        bot: Uuid,
        peer: &str,
        environment: Option<&str>,
    ) -> Result<Value> {
        let id = bot.to_string();
        if let Some(name) = environment {
            self.0.execute("INSERT INTO server_allowances(bot,peer,environment) VALUES(?,?,?) ON CONFLICT(bot,peer) DO UPDATE SET environment=excluded.environment", params![id, peer, name])?;
        } else {
            self.0.execute(
                "DELETE FROM server_allowances WHERE bot=? AND peer=?",
                params![id, peer],
            )?;
        }
        Ok(json!({"bot":bot,"serverKey":peer,"allowed":environment.is_some()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_allowances_keep_their_key_across_database_upgrade() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("identity.db");
        let bot = Uuid::new_v4();
        // Use the usual owner-only database creation before restoring the original two-column table.
        let devices = Devices::open(Some(&path))?;
        devices.0.execute_batch("DROP TABLE server_allowances; CREATE TABLE server_allowances(bot TEXT NOT NULL,peer TEXT NOT NULL,PRIMARY KEY(bot,peer));")?;
        devices.0.execute(
            "INSERT INTO server_allowances VALUES(?,?)",
            params![bot.to_string(), "known-key"],
        )?;
        drop(devices);
        let migrated = Devices::open(Some(&path))?;
        assert_eq!(
            migrated.allowances(bot)?["serverKeys"],
            json!(["known-key"])
        );
        assert_eq!(
            migrated.allowed_servers(bot, &Default::default())?["servers"],
            json!([{"serverKey":"known-key","serverName":null,"environmentId":null}])
        );
        migrated.set_allowance(bot, "known-key", Some("saved"))?;
        assert_eq!(
            migrated.allowed_servers(bot, &Default::default())?["servers"][0]["environmentId"],
            "saved"
        );
        Ok(())
    }
    #[test]
    fn full_pending_inbox_allows_retries_and_reopens_after_a_decision() -> Result<()> {
        let mut devices = Devices::open(None)?;
        let mut request = Request {
            request_id: Uuid::new_v4(),
            bot: Uuid::new_v4(),
            root_session: Uuid::new_v4(),
            subject: "Review".into(),
            body: String::new(),
        };
        let first = devices
            .record_introduction("a", "origin", &request, false)
            .unwrap();
        let first_request = request.request_id;
        for _ in 1..128 {
            request.request_id = Uuid::new_v4();
            devices
                .record_introduction("a", "origin", &request, false)
                .unwrap();
        }
        request.request_id = Uuid::new_v4();
        assert_eq!(
            devices
                .record_introduction("a", "origin", &request, false)
                .unwrap_err()
                .0,
            "inbox_full"
        );
        devices
            .record_introduction("b", "other", &request, false)
            .unwrap();
        request.request_id = first_request;
        assert_eq!(
            devices
                .record_introduction("a", "renamed", &request, false)
                .unwrap(),
            first
        );
        devices.decide_introduction(
            first["messageId"].as_str().unwrap().parse()?,
            Decision::Deny,
        )?;
        request.request_id = Uuid::new_v4();
        assert_eq!(
            devices
                .record_introduction("a", "origin", &request, false)
                .unwrap()["status"],
            "pending"
        );
        Ok(())
    }
}
