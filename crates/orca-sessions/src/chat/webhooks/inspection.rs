//! Opt-in, time-bounded inspection of admitted JSON. A retained envelope never becomes task input.
use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::OptionalExtension;
use zeroize::Zeroizing;

pub(crate) fn schema(tx: &Transaction<'_>) -> io::Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS webhook_retention(hook TEXT PRIMARY KEY,epoch TEXT NOT NULL UNIQUE,seconds INTEGER NOT NULL,bytes INTEGER NOT NULL,key_hash TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS webhook_bodies(call TEXT PRIMARY KEY, epoch TEXT NOT NULL,expires INTEGER NOT NULL,nonce BLOB NOT NULL,body BLOB NOT NULL);
        CREATE INDEX IF NOT EXISTS webhook_bodies_expire ON webhook_bodies(expires);
        CREATE INDEX IF NOT EXISTS webhook_bodies_epoch ON webhook_bodies(epoch);").map_err(db_err)
}

struct Policy {
    epoch: String,
    seconds: u64,
    bytes: usize,
    key_hash: String,
}

fn policy(db: &Connection, hook: &str) -> io::Result<Option<Policy>> {
    db.query_row(
        "SELECT epoch,seconds,bytes,key_hash FROM webhook_retention WHERE hook=?",
        [hook],
        |r| {
            Ok(Policy {
                epoch: r.get(0)?,
                seconds: r.get(1)?,
                bytes: r.get(2)?,
                key_hash: r.get(3)?,
            })
        },
    )
    .optional()
    .map_err(db_err)
}
fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "No retained body for this hook and call",
    )
}

pub fn valid_call(id: &str) -> bool {
    id.strip_prefix("call_")
        .is_some_and(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

impl Chats {
    pub fn webhook_retention_epoch(&self, hook: &str) -> io::Result<String> {
        policy(&self.db, hook)?
            .map(|p| p.epoch)
            .ok_or_else(unavailable)
    }
    pub(super) fn verify_webhook_epoch(&self, hook: &str, epoch: &str) -> io::Result<()> {
        if policy(&self.db, hook)?.is_some_and(|p| p.epoch == epoch) {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Webhook inspection authorization changed",
        ))
    }
    pub fn configure_webhook_retention(
        &self,
        hook: &str,
        limits: Option<(u64, usize)>,
    ) -> io::Result<Value> {
        if limits.is_some_and(|(s, b)| !(1..=86400).contains(&s) || !(1..=4096).contains(&b)) {
            return Err(invalid(
                "Choose 1–86400 seconds and 1–4096 bytes per JSON body",
            ));
        }
        let tx = transaction(&self.db)?;
        self.webhook_registration(hook)?;
        let old = policy(&tx, hook)?;
        let hash = if limits.is_some() {
            let prior = tx
                .query_row("SELECT key_hash FROM webhook_retention LIMIT 1", [], |r| {
                    r.get::<_, String>(0)
                })
                .optional()
                .map_err(db_err)?;
            let current = fingerprint(self.store.body_key(prior.is_none())?.as_ref());
            if prior.as_ref().is_some_and(|known| *known != current) {
                return Err(invalid("The private inspection key changed"));
            }
            Some(current)
        } else {
            None
        };
        if old.as_ref().map(|p| (p.seconds, p.bytes)) != limits {
            if let Some(p) = old {
                tx.execute("DELETE FROM webhook_bodies WHERE epoch=?", [p.epoch])
                    .map_err(db_err)?;
                tx.execute("DELETE FROM webhook_retention WHERE hook=?", [hook])
                    .map_err(db_err)?;
            }
            if let Some((s, b)) = limits {
                tx.execute(
                    "INSERT INTO webhook_retention VALUES(?,?,?,?,?)",
                    params![hook, Uuid::new_v4().to_string(), s, b, hash],
                )
                .map_err(db_err)?;
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(json!({"hookId":hook,"retention":limits.map(|(s,b)| json!({"seconds":s,"maxBytes":b}))}))
    }

    pub fn purge_expired_webhook_bodies(&self) -> io::Result<()> {
        self.db
            .execute("DELETE FROM webhook_bodies WHERE expires<=?", [now()])
            .map_err(db_err)?;
        Ok(())
    }
    fn cipher(&self, expected: &str) -> io::Result<aead::LessSafeKey> {
        let key = self.store.body_key(false)?;
        if fingerprint(key.as_ref()) != expected {
            return Err(invalid("The private inspection key changed"));
        }
        let key = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key.as_ref())
            .map_err(|_| invalid("Invalid webhook inspection key"))?;
        Ok(aead::LessSafeKey::new(key))
    }
    pub(super) fn retain_accepted_call(
        &self,
        tx: &Transaction<'_>,
        hook: &str,
        call: &str,
        at: u64,
        raw: &[u8],
        signing_key: Option<&[u8]>,
    ) -> io::Result<()> {
        let Some(p) = policy(tx, hook)? else {
            return Ok(());
        };
        self.purge_expired_webhook_bodies()?;
        if raw.len() > p.bytes {
            return Ok(());
        }
        let body: Value = serde_json::from_slice(raw)?;
        // Drop the whole envelope when it contains a signing key or credential field.
        // The sender's HTTP headers, delivery identifier and signature are never captured.
        if signing_key.is_some_and(|key| sensitive(&body, key)) {
            return Ok(());
        }
        let mut bytes = serde_json::to_vec(&body)?;
        let expires = at + p.seconds * 1000;
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| io::Error::other("Secure randomness unavailable"))?;
        self.cipher(&p.key_hash)?
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aad(hook, call, &p.epoch, expires),
                &mut bytes,
            )
            .map_err(|_| invalid("Could not seal the webhook body"))?;
        tx.execute(
            "INSERT INTO webhook_bodies VALUES(?,?,?,?,?)",
            params![call, p.epoch, expires, nonce, bytes],
        )
        .map_err(db_err)?;
        tx.execute("DELETE FROM webhook_bodies WHERE rowid IN (SELECT rowid FROM webhook_bodies WHERE epoch=? ORDER BY rowid DESC LIMIT -1 OFFSET 50)",[p.epoch]).map_err(db_err)?;
        tx.execute("DELETE FROM webhook_bodies WHERE rowid IN (SELECT rowid FROM webhook_bodies ORDER BY rowid DESC LIMIT -1 OFFSET 256)",[]).map_err(db_err)?;
        Ok(())
    }

    fn read_body(
        &self,
        hook: &str,
        epoch: &str,
        call: &str,
        at: u64,
    ) -> io::Result<Option<(u64, Value)>> {
        let row=self.db.query_row("SELECT c.received,b.expires,b.nonce,b.body,p.key_hash FROM user_webhook_calls c JOIN webhook_bodies b ON b.call=c.call_id
            JOIN webhook_retention p ON p.epoch=b.epoch AND p.hook=c.hook WHERE c.hook=? AND c.call_id=? AND b.epoch=? AND b.expires>?",params![hook,call,epoch,at],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?,r.get::<_,Vec<u8>>(2)?,r.get::<_,Vec<u8>>(3)?,r.get::<_,String>(4)?))).optional().map_err(db_err)?;
        let Some((received, expires, nonce, raw, key_hash)) = row else {
            return Ok(None);
        };
        let mut bytes = Zeroizing::new(raw);
        let nonce = aead::Nonce::try_assume_unique_for_key(&nonce)
            .map_err(|_| invalid("Invalid inspection nonce"))?;
        let plain = self
            .cipher(&key_hash)?
            .open_in_place(nonce, aad(hook, call, epoch, expires), &mut bytes)
            .map_err(|_| invalid("The retained webhook body could not be authenticated"))?;
        Ok(Some((received, serde_json::from_slice(plain)?)))
    }

    pub(super) fn inspect_call(&self, hook: &str, epoch: &str, call: &str) -> io::Result<Value> {
        if !valid_call(call) {
            return Err(invalid("Invalid webhook call ID"));
        }
        let (at, body) = self
            .read_body(hook, epoch, call, now())?
            .ok_or_else(unavailable)?;
        let envelope = json!({"receivedAt":at,"contentType":"application/json","headers":{},"body":{"kind":"json","value":body},"truncated":false});
        let quoted = serde_json::to_string_pretty(&envelope)?;
        let longest = quoted.split(|c| c != '>').map(str::len).max().unwrap_or(0);
        let length = (longest + 1).max(3);
        Ok(
            json!({"callId":call,"text":format!("{}\n{quoted}\n{}","<".repeat(length),">".repeat(length))}),
        )
    }
    pub(super) fn check_calls(&self, hook: &str, epoch: &str, filter: &Check) -> io::Result<Value> {
        filter.validate()?;
        let mut q=self.db.prepare("SELECT call_id FROM user_webhook_calls WHERE hook=? ORDER BY received DESC,rowid DESC LIMIT 50").map_err(db_err)?;
        let ids = q
            .query_map([hook], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        let (mut matched, mut unmatched, mut unknown) = (0, 0, 0);
        let at = now();
        for id in ids {
            match self.read_body(hook, epoch, &id.map_err(db_err)?, at)? {
                None => unknown += 1,
                Some((_, body)) if filter.matches(&body) => matched += 1,
                Some(_) => unmatched += 1,
            }
        }
        Ok(json!({"matched":matched,"unmatched":unmatched,"unknown":unknown,"ignored":0}))
    }
}

fn aad(hook: &str, call: &str, epoch: &str, expires: u64) -> aead::Aad<String> {
    aead::Aad::from(format!("{hook}/{call}/{epoch}/{expires}"))
}

fn sensitive(body: &Value, key: &[u8]) -> bool {
    let current = STANDARD.encode(key);
    let url = URL_SAFE_NO_PAD.encode(key);
    let hex = hex::encode(key);
    fn blocked(s: &str, current: &str, url: &str, hex: &str) -> bool {
        let decoded = percent_encoding::percent_decode_str(s)
            .decode_utf8_lossy()
            .replace('\\', "");
        let lower = decoded.to_ascii_lowercase();
        lower.contains("whsec_")
            || lower.contains("orcawh_")
            || decoded.contains(current.trim_end_matches('='))
            || decoded.contains(url)
            || lower.contains(hex)
    }
    fn visit(v: &Value, current: &str, url: &str, hex: &str) -> bool {
        match v {
            Value::Object(fields) => fields.iter().any(|(k, v)| {
                let normalized = k.to_ascii_lowercase().replace(['-', '_'], "");
                blocked(k, current, url, hex)
                    || [
                        "password",
                        "token",
                        "apikey",
                        "authorization",
                        "cookie",
                        "credential",
                        "secret",
                        "signature",
                        "privatekey",
                    ]
                    .iter()
                    .any(|word| normalized.contains(word))
                    || visit(v, current, url, hex)
            }),
            Value::Array(items) => items.iter().any(|v| visit(v, current, url, hex)),
            Value::String(s) => blocked(s, current, url, hex),
            _ => false,
        }
    }
    visit(body, &current, &url, &hex)
}

mod filters;
pub use filters::Check;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upgrade_v5_enforces_body_limits_age_key_integrity_and_fresh_grants() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("home");
        let store = Store::at(&profile)?;
        let chats = store.chats()?;
        let bot = chats.register_bot(
            tmp.path(),
            Provider::Claude,
            bots::Role {
                name: "fixture".into(),
                purpose: "fixture".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        chats.save_prompt(bot, "nightly", "owner task")?;
        let trigger = chats.register_event_trigger(bot, "nightly", "webhook.call", None, true)?;
        let signing: Uuid = serde_json::from_value(store.generate_webhook_key()?["keyId"].clone())?;
        let hook = chats.register_webhook(trigger, signing)?["hookId"]
            .as_str()
            .unwrap()
            .to_owned();
        chats
            .db
            .execute_batch(
                "DROP TABLE webhook_minutes; DROP TABLE webhook_bodies; DROP TABLE webhook_retention; PRAGMA user_version=5",
            )
            .map_err(db_err)?;
        drop(chats);
        let chats = store.chats()?;
        assert_eq!(
            chats
                .db
                .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .map_err(db_err)?,
            crate::chat::CHAT_SCHEMA_VERSION
        );
        assert!(chats.webhook_retention_epoch(&hook).is_err());
        let key = store.webhook_secret(signing)?;
        let key64 = STANDARD.encode(key.as_ref());
        for payload in [
            json!({"nested":[{"Authorization":"hidden"}]}),
            json!({"msg":format!("prefix whsec_{key64} suffix")}),
            json!({"msg":key64}),
            json!({"u":"%77hsec_%78"}),
        ] {
            assert!(sensitive(&payload, key.as_ref()))
        }
        assert!(!sensitive(&json!({"kind":"issue.opened"}), key.as_ref()));
        chats.configure_webhook_retention(&hook, Some((30, 64)))?;
        let epoch = chats.webhook_retention_epoch(&hook)?;
        let at = now();
        let put = |id: u32, raw: &[u8]| -> io::Result<String> {
            let call = format!("call_{id:020}");
            let tx = transaction(&chats.db)?;
            tx.execute("INSERT INTO user_webhook_calls(call_id,hook,event_key,body_hash,received,state,chat) VALUES(?1,?2,?1,'test',?3,'queued','unused')",params![call,hook,at]).map_err(db_err)?;
            chats.retain_accepted_call(&tx, &hook, &call, at, raw, Some(key.as_ref()))?;
            tx.commit().map_err(db_err)?;
            Ok(call)
        };
        for i in 0..52 {
            put(i, br#"{"kind":"retained","quote":">>>>>"}"#)?;
        }
        let call = format!("call_{:020}", 51);
        assert!(
            chats
                .read_body(&hook, &epoch, &format!("call_{:020}", 0), at)?
                .is_none()
        );
        assert!(chats.read_body(&hook, &epoch, &call, at + 30000)?.is_none());
        let text = chats.inspect_call(&hook, &epoch, &call)?["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(text.starts_with("<<<<<<\n") && text.ends_with("\n>>>>>>"));
        let too_big = put(52, &[b'x'; 65])?;
        assert!(chats.read_body(&hook, &epoch, &too_big, at)?.is_none());
        let stats = chats.check_calls(&hook, &epoch, &Check::default())?;
        assert_eq!(
            stats,
            json!({"matched":49,"unmatched":0,"unknown":1,"ignored":0})
        );
        let key_path = profile.join("sessions/webhook-inspection/encryption.key");
        let original = std::fs::read(&key_path)?;
        std::fs::write(&key_path, format!("local_{}\n", STANDARD.encode([1; 32])))?;
        assert!(put(53, b"{}").is_err());
        assert!(chats.inspect_call(&hook, &epoch, &call).is_err());
        std::fs::write(&key_path, &original)?;
        assert!(put(53, b"{}").is_ok());
        let before = chats.read_body(&hook, &epoch, &call, at)?.unwrap().1;
        assert_eq!(before["kind"], "retained");
        chats.configure_webhook_retention(&hook, None)?;
        chats.configure_webhook_retention(&hook, Some((30, 64)))?;
        assert!(chats.verify_webhook_epoch(&hook, &epoch).is_err());
        assert!(chats.read_body(&hook, &epoch, &call, at)?.is_none());
        Ok(())
    }
}
