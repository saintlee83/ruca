//! One owner-selected local webhook sends only a normalized call to an existing saved trigger.
use super::*;
use crate::chat::events::Trigger;
use ring::digest::{SHA256, digest};
use rusqlite::Transaction;
use serde_json::{Value, json};
pub mod inspection;
mod key;
pub(super) mod minutes;
mod receive;
mod remove;
mod sharing;
pub use key::LocalSigningKey;
pub use receive::{Admission, valid_operation};
pub use sharing::{SharedAction, WebhookRegistration};

pub(super) fn schema(db: &Transaction<'_>) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS user_webhooks(id TEXT PRIMARY KEY, trigger_id TEXT NOT NULL UNIQUE, key_id TEXT NOT NULL, generation INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS user_webhook_keys(key_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL UNIQUE, hook TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS user_webhook_calls(call_id TEXT PRIMARY KEY,hook TEXT NOT NULL,event_key TEXT NOT NULL,body_hash TEXT NOT NULL,received INTEGER NOT NULL,state TEXT NOT NULL,chat TEXT NOT NULL,duplicates INTEGER NOT NULL DEFAULT 0,UNIQUE(hook,event_key));
        CREATE INDEX IF NOT EXISTS webhook_calls_by_time ON user_webhook_calls(hook,received DESC);
        CREATE INDEX IF NOT EXISTS webhook_calls_received ON user_webhook_calls(received);
        CREATE VIEW IF NOT EXISTS user_webhook_history AS
            SELECT c.rowid AS serial,c.call_id,c.hook,c.received,c.chat,c.duplicates,
                CASE WHEN c.state IN ('cancelled','folded') THEN c.state
                     WHEN t.state='completed' THEN 'completed' WHEN t.state='running' THEN 'started'
                     WHEN t.state='canceled' OR w.error='event trigger disabled before dispatch' THEN 'cancelled'
                     WHEN t.state IN ('failed','interrupted') OR w.error IS NOT NULL THEN 'failed'
                     ELSE c.state END AS state
            FROM user_webhook_calls c LEFT JOIN bot_work w ON w.chat=c.chat
            LEFT JOIN turns t ON t.number=(SELECT MIN(number) FROM turns WHERE chat=c.chat);").map_err(db_err)
}

fn public_id(prefix: &str, n: usize) -> String {
    let bytes = Uuid::new_v4().simple().to_string();
    format!("{prefix}{}{}", &bytes[..12], &bytes[20..20 + n - 12])
}
fn missing() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "Unknown local user webhook")
}
fn fingerprint(bytes: &[u8]) -> String {
    hex::encode(digest(&SHA256, bytes).as_ref())
}
fn transaction(db: &Connection) -> io::Result<Transaction<'_>> {
    Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)
}

impl Chats {
    pub fn register_webhook(&self, trigger: Uuid, key: Uuid) -> io::Result<Value> {
        let key_hash = fingerprint(self.store.webhook_secret(key)?.as_ref());
        let tx = transaction(&self.db)?;
        let trigger_id = trigger.to_string();
        let binding = self
            .event_trigger(trigger)?
            .ok_or_else(|| invalid("Choose a saved webhook.call trigger"))?;
        if binding.source != "webhook" || binding.event != "call" {
            return Err(invalid("Choose a saved webhook.call trigger"));
        }
        let key_id = key.to_string();
        let prior:Option<(String,String,String)>=tx.query_row("SELECT h.id,h.key_id,k.fingerprint FROM user_webhooks h JOIN user_webhook_keys k ON k.key_id=h.key_id WHERE h.trigger_id=?",[&trigger_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_err)?;
        let hook = if let Some((hook, old, known)) = prior {
            if old != key_id || known != key_hash {
                return Err(invalid(
                    "Trigger already has a webhook; rotate its approved key",
                ));
            }
            hook
        } else {
            let hook = public_id("wh_", 16);
            claim_key(&tx, &hook, &key_id, &key_hash)?;
            tx.execute(
                "INSERT INTO user_webhooks VALUES(?,?,?,1)",
                params![hook, trigger_id, key_id],
            )
            .map_err(db_err)?;
            hook
        };
        let result = self.webhook_card(&hook)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }

    pub fn webhook_card(&self, hook: &str) -> io::Result<Value> {
        self.db.query_row(
            "SELECT h.id,t.bot,t.id,t.name,t.enabled,h.generation,
                (SELECT received FROM user_webhook_history WHERE hook=h.id ORDER BY received DESC,serial DESC LIMIT 1),
                (SELECT state FROM user_webhook_history WHERE hook=h.id ORDER BY received DESC,serial DESC LIMIT 1),
                (SELECT COUNT(*) FROM bot_event_queue q WHERE q.trigger_id=t.id AND EXISTS
                    (SELECT 1 FROM user_webhook_calls c WHERE c.hook=h.id AND c.chat=q.chat)),
                (SELECT event_key NOT LIKE 'sample/%' FROM user_webhook_calls WHERE hook=h.id ORDER BY received DESC,rowid DESC LIMIT 1)
             FROM user_webhooks h JOIN bot_event_triggers t ON t.id=h.trigger_id WHERE h.id=?",
            [hook],
            |r| {
                let id: String = r.get(0)?;
                let last: Option<u64> = r.get(6)?;
                let state: Option<String> = r.get(7)?;
                let signed: Option<bool> = r.get(9)?;
                let path = format!("/webhooks/{id}");
                Ok(json!({
                    "hookId":id, "botId":r.get::<_,String>(1)?, "automationId":r.get::<_,String>(2)?,
                    "automationName":r.get::<_,String>(3)?, "state":if r.get::<_,bool>(4)? {"live"} else {"paused"},
                    "deletesAutomation":true, "adapter":"standard", "url":path, "path":path, "host":"online", "filters":{},
                    "resultsTo":"chat", "pendingCalls":r.get::<_,u64>(8)?, "previousKeyExpiresAt":null,
                    "keyGeneration":r.get::<_,u64>(5)?,
                    "lastCall":last.map(|at| json!({"at":at,"state":state,"signatureValid":signed}))
                }))
            },
        ).optional().map_err(db_err)?.ok_or_else(missing)
    }
    pub fn webhook_list(&self, bot: Uuid) -> io::Result<Value> {
        let mut q=self.db.prepare("SELECT h.id FROM user_webhooks h JOIN bot_event_triggers t ON t.id=h.trigger_id WHERE t.bot=? ORDER BY h.id").map_err(db_err)?;
        let mut hooks = Vec::new();
        for id in q
            .query_map([bot.to_string()], |r| r.get::<_, String>(0))
            .map_err(db_err)?
        {
            hooks.push(self.webhook_card(&id.map_err(db_err)?)?);
        }
        Ok(json!({"hooks":hooks}))
    }
    pub fn webhook_calls(&self, hook: &str, limit: u16) -> io::Result<Value> {
        if !(1..=100).contains(&limit) {
            return Err(invalid("Choose a limit between 1 and 100"));
        }
        self.webhook_card(hook)?;
        minutes::calls(&self.db, hook, limit)
    }
    pub fn pause_webhook(&self, hook: &str, paused: bool) -> io::Result<Value> {
        let tx = transaction(&self.db)?;
        self.apply_webhook_pause(&tx, hook, paused)?;
        let result = self.webhook_card(hook)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
    fn apply_webhook_pause(
        &self,
        tx: &Transaction<'_>,
        hook: &str,
        paused: bool,
    ) -> io::Result<()> {
        let id: String = tx
            .query_row(
                "SELECT trigger_id FROM user_webhooks WHERE id=?",
                [hook],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(missing)?;
        if paused {
            tx.execute(
                "UPDATE user_webhook_calls SET state='cancelled' WHERE hook=?1 AND chat IN
                (SELECT chat FROM bot_event_queue WHERE trigger_id=?2)",
                params![hook, id],
            )
            .map_err(db_err)?;
        }
        self.set_event_enabled(&id, !paused)
    }
    pub fn rotate_webhook(&self, hook: &str, key: Uuid, expect: u64) -> io::Result<Value> {
        let key_hash = fingerprint(self.store.webhook_secret(key)?.as_ref());
        let tx = transaction(&self.db)?;
        let (previous, generation): (String, u64) = tx
            .query_row(
                "SELECT key_id,generation FROM user_webhooks WHERE id=?",
                [hook],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(missing)?;
        let id = key.to_string();
        if generation == expect && previous != id {
            claim_key(&tx, hook, &id, &key_hash)?;
            tx.execute(
                "UPDATE user_webhooks SET key_id=?,generation=generation+1 WHERE id=?",
                params![id, hook],
            )
            .map_err(db_err)?;
        } else if !(previous == id
            && expect.checked_add(1) == Some(generation)
            && tx
                .query_row(
                    "SELECT fingerprint FROM user_webhook_keys WHERE key_id=?",
                    [&id],
                    |r| r.get::<_, String>(0),
                )
                .map_err(db_err)?
                == key_hash)
        {
            return Err(invalid(
                "Check the current key generation and choose a fresh key",
            ));
        }
        let result = self.webhook_card(hook)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
fn claim_key(tx: &Transaction<'_>, hook: &str, id: &str, hash: &str) -> io::Result<()> {
    let changed=tx.execute("INSERT INTO user_webhook_keys(key_id,fingerprint,hook) VALUES(?,?,?) ON CONFLICT DO NOTHING",params![id,hash,hook]).map_err(db_err)?;
    if changed != 1 {
        return Err(invalid("Each webhook generation needs an unused key"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ring::hmac;
    #[test]
    fn migrate_admit_once_enforce_budget_and_roll_back_history_and_queue_together() -> io::Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("profile");
        let store = Store::at(&profile)?;
        let chats = store.chats()?;
        let bot = chats.register_bot(
            tmp.path(),
            Provider::Claude,
            bots::Role {
                name: "local".into(),
                purpose: "isolated".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        chats.save_prompt(bot, "saved", "owner approved")?;
        let trig = chats.register_event_trigger(bot, "saved", "webhook.call", None, true)?;
        chats.db.execute_batch("DROP TABLE webhook_minutes; DROP VIEW user_webhook_history; DROP TABLE user_webhook_calls; DROP TABLE user_webhook_keys; DROP TABLE user_webhooks; PRAGMA user_version=4;").map_err(db_err)?;
        drop(chats);
        let chats = store.chats()?;
        assert_eq!(
            chats
                .db
                .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .map_err(db_err)?,
            CHAT_SCHEMA_VERSION
        );
        let key: Uuid = serde_json::from_value(store.generate_webhook_key()?["keyId"].clone())?;
        let hook = chats.register_webhook(trig, key)?["hookId"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(chats.register_webhook(trig, key)?["hookId"], hook);
        let raw = store.webhook_secret(key)?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, raw.as_ref());
        let body = b"{\"description\":\"ignored signed sender input\"}";
        let ts = (now() / 1000).to_string();
        let admit = |id: &str| {
            let mut input = format!("{id}.{ts}.").into_bytes();
            input.extend_from_slice(body);
            let sig = format!("v1,{}", STANDARD.encode(hmac::sign(&key, &input).as_ref()));
            chats.receive_webhook(&hook, id, &ts, &sig, body)
        };
        chats.db.execute_batch("CREATE TEMP TRIGGER fail_receipt BEFORE INSERT ON user_webhook_calls BEGIN SELECT RAISE(ABORT,'fault'); END;").map_err(db_err)?;
        assert!(admit("first").is_err());
        for table in [
            "bot_events",
            "bot_event_queue",
            "bot_work",
            "user_webhook_calls",
        ] {
            assert_eq!(
                chats
                    .db
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                        .get::<_, u64>(0))
                    .map_err(db_err)?,
                0
            );
        }
        chats
            .db
            .execute_batch("DROP TRIGGER fail_receipt")
            .map_err(db_err)?;
        assert!(matches!(admit("first")?,Admission::Accepted{state,..} if state=="queued"));
        assert!(matches!(admit("first")?,Admission::Accepted{state,..} if state=="duplicate"));
        assert!(matches!(
            chats.unsigned_webhook(&hook)?,
            Admission::InvalidSignature
        ));
        assert!(matches!(
            chats.unsigned_webhook("unknown")?,
            Admission::InvalidSignature
        ));
        let shared =
            chats.shared_webhook(&chats.webhook_registration(&hook)?, SharedAction::Calls)?;
        let rows = shared["calls"].as_array().unwrap();
        for kind in ["refused", "duplicate"] {
            let row = rows.iter().find(|row| row["kind"] == kind).unwrap();
            assert_eq!(row["count"], 1);
            assert_eq!(row["minute"].as_u64().unwrap() % 60_000, 0);
            assert_eq!(row.as_object().unwrap().len(), 3);
        }
        // Seed only this synthetic hook's admission history to test the rolling-hour cap cheaply.
        chats
            .db
            .execute(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<199)
            INSERT INTO user_webhook_calls(call_id,hook,event_key,body_hash,received,state,chat)
            SELECT 'fixture-call-'||x,?1,'fixture-event-'||x,'hash',?2,'queued','fixture' FROM n",
                params![hook, now()],
            )
            .map_err(db_err)?;
        assert!(matches!(admit("next")?, Admission::OverBudget));
        assert_eq!(
            chats
                .shared_webhook(
                    &chats.webhook_registration(&hook)?,
                    SharedAction::Sample("sample-at-limit".into())
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(matches!(admit("first")?,Admission::Accepted{state,..} if state=="duplicate"));
        let number = |kind: &str| -> io::Result<u64> {
            chats
                .db
                .query_row(
                    "SELECT COALESCE(SUM(count),0) FROM webhook_minutes WHERE hook=? AND kind=?",
                    params![hook, kind],
                    |r| r.get(0),
                )
                .map_err(db_err)
        };
        assert_eq!(number("duplicate")?, 2);
        assert_eq!(number("over_budget")?, 1);
        assert_eq!(number("refused")?, 1);
        chats.pause_bot(bot, true)?;
        assert!(matches!(admit("bot-paused")?, Admission::Paused));
        let phantom: u64 = chats
            .db
            .query_row(
                "SELECT count(*) FROM webhook_minutes WHERE hook='unknown'",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        assert_eq!(phantom, 0);
        let next = (now() / 60_000 + 1) * 60_000;
        for i in 0..103 {
            minutes::count(&chats.db, &hook, "refused", next + i * 60_000)?;
        }
        let recent = chats.webhook_calls(&hook, 100)?;
        let recent = recent["calls"].as_array().unwrap();
        assert_eq!(recent.len(), 100);
        assert_eq!(recent[0]["minute"], next + 102 * 60_000);
        assert_eq!(recent[99]["minute"], next + 3 * 60_000);
        let kept: u64 = chats
            .db
            .query_row(
                "SELECT count(*) FROM webhook_minutes WHERE hook=?",
                [&hook],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        assert_eq!(kept, 100);
        assert_eq!(
            chats.webhook_calls(&hook, 3)?["calls"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        chats
            .db
            .execute_batch("DROP TABLE webhook_minutes; PRAGMA user_version=6;")
            .map_err(db_err)?;
        drop(chats);
        let restored = store.chats()?;
        let old_count: u64 = restored
            .db
            .query_row("SELECT count(*) FROM webhook_minutes", [], |r| r.get(0))
            .map_err(db_err)?;
        assert_eq!(old_count, 0);
        let prior: u64 = restored
            .db
            .query_row(
                "SELECT SUM(duplicates) FROM user_webhook_calls WHERE hook=?",
                [&hook],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        assert_eq!(prior, 2);
        Ok(())
    }
}
