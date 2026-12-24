use super::*;

impl Chats {
    pub fn delete_webhook(
        &self,
        hook: &str,
        approved: Option<&WebhookRegistration>,
    ) -> io::Result<Value> {
        let tx = transaction(&self.db)?;
        let current = match self.webhook_registration(hook) {
            Ok(live) => live,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let retired:bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM user_webhook_keys WHERE hook=?1) AND NOT EXISTS(SELECT 1 FROM user_webhooks WHERE id=?1)",
                    [hook], |r| r.get(0),
                ).map_err(db_err)?;
                if !retired || approved.is_some_and(|g| g.hook != hook) {
                    return Err(e);
                }
                return Ok(json!({"removed":true,"pending":false}));
            }
            Err(e) => return Err(e),
        };
        if approved.is_some_and(|g| g != &current) {
            return Err(missing());
        }
        let trigger = current.automation.to_string();
        self.drop_webhook(&tx, hook, &trigger)?;
        // Retired key fingerprints prevent reusing an old sender's secret on another hook.
        tx.commit().map_err(db_err)?;
        Ok(json!({"removed":true,"pending":false}))
    }

    /// Caller holds the transaction. The trigger goes with its webhook.
    pub(in crate::chat) fn drop_webhook(
        &self,
        tx: &Transaction<'_>,
        hook: &str,
        trigger: &str,
    ) -> io::Result<()> {
        self.set_event_enabled(trigger, false)?;
        tx.execute("DELETE FROM webhook_bodies WHERE epoch IN (SELECT epoch FROM webhook_retention WHERE hook=?1) OR call IN (SELECT call_id FROM user_webhook_calls WHERE hook=?1)",[hook]).map_err(db_err)?;
        for sql in [
            "DELETE FROM webhook_retention WHERE hook=?",
            "DELETE FROM webhook_minutes WHERE hook=?",
            "DELETE FROM user_webhook_calls WHERE hook=?",
            "DELETE FROM user_webhooks WHERE id=?",
        ] {
            tx.execute(sql, [hook]).map_err(db_err)?;
        }
        tx.execute("DELETE FROM bot_events WHERE trigger_id=?", [trigger])
            .map_err(db_err)?;
        tx.execute("DELETE FROM bot_event_triggers WHERE id=?", [trigger])
            .map_err(db_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_rolls_back_as_one_transaction_and_keeps_other_bot_work() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::at(&tmp.path().join("profile"))?;
        let chats = store.chats()?;
        let bot = chats.register_bot(
            tmp.path(),
            Provider::Claude,
            bots::Role {
                name: "local".into(),
                purpose: "test".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        chats.save_prompt(bot, "task", "saved template")?;
        let make = || -> io::Result<_> {
            let trigger = chats.register_event_trigger(bot, "task", "webhook.call", None, true)?;
            let key: Uuid = serde_json::from_value(store.generate_webhook_key()?["keyId"].clone())?;
            let id = chats.register_webhook(trigger, key)?["hookId"]
                .as_str()
                .unwrap()
                .to_owned();
            let registration = chats.webhook_registration(&id)?;
            let call =
                chats.shared_webhook(&registration, SharedAction::Sample("once".into()))?["callId"]
                    .as_str()
                    .unwrap()
                    .to_owned();
            Ok((id, registration, call, key))
        };
        let (hook, approved, call, key) = make()?;
        let (other, other_approval, _, _) = make()?;
        assert!(chats.delete_webhook(&hook, Some(&other_approval)).is_err());
        chats.unsigned_webhook(&hook)?;
        chats.db.execute_batch("CREATE TEMP TRIGGER fail_remove BEFORE DELETE ON bot_event_triggers BEGIN SELECT RAISE(ABORT,'test'); END;").map_err(db_err)?;
        assert!(chats.delete_webhook(&hook, Some(&approved)).is_err());
        assert_eq!(chats.webhook_card(&hook)?["pendingCalls"], 1);
        assert!(
            chats.webhook_calls(&hook, 100)?["calls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["callId"] == call)
        );
        chats
            .db
            .execute_batch("DROP TRIGGER fail_remove")
            .map_err(db_err)?;
        let removed = json!({"removed":true,"pending":false});
        assert_eq!(chats.delete_webhook(&hook, Some(&approved))?, removed);
        assert_eq!(chats.delete_webhook(&hook, None)?, removed);
        assert_eq!(chats.webhook_card(&other)?["pendingCalls"], 1);
        assert!(chats.event_trigger(approved.automation)?.is_none());
        assert!(chats.webhook_card(&hook).is_err());
        let next = chats.register_event_trigger(bot, "task", "webhook.call", None, true)?;
        assert!(chats.register_webhook(next, key).is_err());
        assert!(chats.delete_webhook("unknown", None).is_err());
        Ok(())
    }
}
