use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::hmac;

pub enum Admission {
    Accepted { call: String, state: String },
    InvalidSignature,
    InvalidPayload,
    DuplicateConflict,
    Paused,
    OverBudget,
}

struct CallInput<'a> {
    hook: &'a str,
    event_key: String,
    body: &'a [u8],
    signing_key: Option<&'a [u8]>,
}
pub fn valid_operation(id: &str) -> bool {
    !id.trim().is_empty() && id.encode_utf16().count() <= 128 && !id.chars().any(char::is_control)
}

fn finish(tx: Transaction<'_>, hook: &str, admission: Admission) -> io::Result<Admission> {
    let kind = match &admission {
        Admission::OverBudget => Some("over_budget"),
        Admission::Accepted { state, .. } if state == "duplicate" => Some("duplicate"),
        Admission::Accepted { .. } => None,
        _ => Some("refused"),
    };
    if let Some(kind) = kind {
        minutes::count(&tx, hook, kind, now())?;
    }
    tx.commit().map_err(db_err)?;
    Ok(admission)
}

impl Chats {
    fn refused(&self, hook: &str, reason: Admission) -> io::Result<Admission> {
        minutes::count(&self.db, hook, "refused", now())?;
        Ok(reason)
    }
    pub fn unsigned_webhook(&self, hook: &str) -> io::Result<Admission> {
        self.refused(hook, Admission::InvalidSignature)
    }

    pub fn receive_webhook(
        &self,
        hook: &str,
        id: &str,
        timestamp: &str,
        signatures: &str,
        body: &[u8],
    ) -> io::Result<Admission> {
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || body.len() > 65536
        {
            return self.refused(hook, Admission::InvalidPayload);
        }
        let Some(seconds) = timestamp
            .parse::<u64>()
            .ok()
            .filter(|s| s.to_string() == timestamp)
        else {
            return self.unsigned_webhook(hook);
        };
        if (now() / 1000).abs_diff(seconds) > 300 {
            return self.unsigned_webhook(hook);
        }
        let Some((key_id,hash,generation))=self.db.query_row("SELECT h.key_id,k.fingerprint,h.generation FROM user_webhooks h JOIN user_webhook_keys k ON k.key_id=h.key_id WHERE h.id=?",[hook],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,u64>(2)?))).optional().map_err(db_err)? else {return self.unsigned_webhook(hook);};
        let secret = self.store.webhook_secret(
            key_id
                .parse()
                .map_err(|_| invalid("Invalid stored key ID"))?,
        )?;
        if fingerprint(secret.as_ref()) != hash {
            return Err(invalid("Registered webhook key file changed"));
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_ref());
        let mut signed = format!("{id}.{timestamp}.").into_bytes();
        signed.extend_from_slice(body);
        if !signatures
            .split_ascii_whitespace()
            .take(8)
            .filter_map(|s| s.strip_prefix("v1,"))
            .any(|s| {
                let mut tag = [0u8; 32];
                STANDARD.decode_slice(s, &mut tag) == Ok(32)
                    && hmac::verify(&key, &signed, &tag).is_ok()
            })
        {
            return self.unsigned_webhook(hook);
        }
        // The signed JSON is deliberately opaque: no sender text, including its message ID, gets into the saved task.
        if !serde_json::from_slice::<Value>(body).is_ok_and(|v| v.is_object()) {
            return self.refused(hook, Admission::InvalidPayload);
        }
        let event_key = format!("{hook}/{}", fingerprint(id.as_bytes()));
        let body_hash = fingerprint(body);
        let tx = transaction(&self.db)?;
        let Some(binding)=tx.query_row("SELECT t.id,t.bot,t.name,t.prompt,t.source,t.event,t.subject,t.enabled,t.created FROM bot_event_triggers t JOIN user_webhooks h ON h.trigger_id=t.id WHERE h.id=? AND h.key_id=? AND h.generation=?",params![hook,key_id,generation],Trigger::row).optional().map_err(db_err)? else {return finish(tx,hook,Admission::InvalidSignature);};
        if !binding.enabled
            || self
                .bot(binding.bot.parse().map_err(io::Error::other)?)?
                .paused
        {
            return finish(tx, hook, Admission::Paused);
        }
        if binding.source != "webhook" || binding.event != "call" {
            return Err(invalid("Webhook trigger binding changed"));
        }
        let prior = tx
            .query_row(
                "SELECT call_id,body_hash FROM user_webhook_calls WHERE hook=? AND event_key=?",
                params![hook, event_key],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((call, old)) = prior {
            if old != body_hash {
                return finish(tx, hook, Admission::DuplicateConflict);
            }
            tx.execute(
                "UPDATE user_webhook_calls SET duplicates=duplicates+1 WHERE call_id=?",
                [&call],
            )
            .map_err(db_err)?;
            return finish(
                tx,
                hook,
                Admission::Accepted {
                    call,
                    state: "duplicate".into(),
                },
            );
        }
        let result = self.new_call(
            &tx,
            &binding,
            CallInput {
                hook,
                event_key,
                body,
                signing_key: Some(secret.as_ref()),
            },
        )?;
        finish(tx, hook, result)
    }

    pub(super) fn sample_webhook(
        &self,
        tx: &Transaction<'_>,
        grant: &WebhookRegistration,
        operation: &str,
    ) -> io::Result<Value> {
        if !valid_operation(operation) {
            return Err(invalid(
                "Choose a nonempty single-line sample operation ID of up to 128 characters",
            ));
        }
        let event_key = format!(
            "sample/{}/{}",
            grant.hook,
            fingerprint(operation.as_bytes())
        );
        let prior: Option<String> = tx
            .query_row(
                "SELECT call_id FROM user_webhook_calls WHERE hook=? AND event_key=?",
                params![grant.hook, event_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(call) = prior {
            return Ok(json!({"callId":call}));
        }
        let binding = self.event_trigger(grant.automation)?.ok_or_else(missing)?;
        if !binding.enabled {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Resume the webhook before starting a sample",
            ));
        }
        match self.new_call(
            tx,
            &binding,
            CallInput {
                hook: &grant.hook,
                event_key,
                body: br#"{"sample":true}"#,
                signing_key: None,
            },
        )? {
            Admission::Accepted { call, .. } => Ok(json!({"callId":call})),
            Admission::OverBudget => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Webhook hourly run limit reached",
            )),
            _ => Err(invalid("The sample could not be admitted")),
        }
    }
    fn new_call(
        &self,
        tx: &Transaction<'_>,
        binding: &Trigger,
        input: CallInput<'_>,
    ) -> io::Result<Admission> {
        let received = now();
        let (own,total):(u64,u64)=tx.query_row("SELECT COUNT(CASE WHEN hook=?1 THEN 1 END),COUNT(*) FROM user_webhook_calls WHERE received>?2",params![input.hook,received.saturating_sub(3_600_000)],|r|Ok((r.get(0)?,r.get(1)?))).map_err(db_err)?;
        if own >= 200 || total >= 300 {
            return Ok(Admission::OverBudget);
        }
        let receipt = self.queue_event(
            tx,
            binding,
            &input.event_key,
            binding.subject.as_deref(),
            None,
            None,
        )?;
        if receipt.status == "duplicate" {
            return Ok(Admission::DuplicateConflict);
        }
        let call = public_id("call_", 20);
        tx.execute("INSERT INTO user_webhook_calls(call_id,hook,event_key,body_hash,received,state,chat) VALUES(?,?,?,?,?,?,?)",params![call,input.hook,input.event_key,fingerprint(input.body),received,receipt.status,receipt.chat]).map_err(db_err)?;
        self.retain_accepted_call(
            tx,
            input.hook,
            &call,
            received,
            input.body,
            input.signing_key,
        )?;
        Ok(Admission::Accepted {
            call,
            state: receipt.status.into(),
        })
    }
}
