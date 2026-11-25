use super::*;

/// The immutable hook, saved automation and bot selected by the runtime owner.
#[derive(Eq, PartialEq)]
pub struct WebhookRegistration {
    pub hook: String,
    pub bot: Uuid,
    pub(super) automation: Uuid,
}

pub enum SharedAction {
    Card,
    Calls,
    Pause(bool),
    Sample(String),
    Call {
        epoch: String,
        call: String,
    },
    Check {
        epoch: String,
        filters: inspection::Check,
    },
}

impl Chats {
    pub fn webhook_registration(&self, hook: &str) -> io::Result<WebhookRegistration> {
        let (bot, automation): (String, String) = self.db.query_row(
            "SELECT t.bot,t.id FROM user_webhooks h JOIN bot_event_triggers t ON t.id=h.trigger_id
             WHERE h.id=? AND t.source='webhook' AND t.event='call'",
            [hook], |row| Ok((row.get(0)?, row.get(1)?))
        ).optional().map_err(db_err)?.ok_or_else(missing)?;
        Ok(WebhookRegistration {
            hook: hook.to_owned(),
            bot: bot.parse().map_err(|_| missing())?,
            automation: automation.parse().map_err(|_| missing())?,
        })
    }

    pub fn shared_webhook(
        &self,
        grant: &WebhookRegistration,
        action: SharedAction,
    ) -> io::Result<Value> {
        let mode = match action {
            SharedAction::Pause(_) | SharedAction::Sample(_) => TransactionBehavior::Immediate,
            _ => TransactionBehavior::Deferred,
        };
        let tx = Transaction::new_unchecked(&self.db, mode).map_err(db_err)?;
        if self.webhook_registration(&grant.hook)? != *grant {
            return Err(missing());
        }
        let result = match action {
            SharedAction::Card => {
                let mut card = self.webhook_card(&grant.hook)?;
                card.as_object_mut().unwrap().retain(|field, _| {
                    matches!(
                        field.as_str(),
                        "hookId"
                            | "botId"
                            | "automationId"
                            | "automationName"
                            | "state"
                            | "url"
                            | "adapter"
                            | "lastCall"
                            | "host"
                            | "resultsTo"
                            | "filters"
                            | "deletesAutomation"
                            | "pendingCalls"
                            | "keyGeneration"
                            | "previousKeyExpiresAt"
                    )
                });
                card
            }
            SharedAction::Calls => {
                // Project only the upstream row fields: the local chat ID is a separate grant.
                let mut result = self.webhook_calls(&grant.hook, 100)?;
                for row in result["calls"].as_array_mut().unwrap() {
                    row.as_object_mut().unwrap().retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "kind"
                                | "callId"
                                | "receivedAt"
                                | "state"
                                | "sample"
                                | "minute"
                                | "count"
                        )
                    });
                }
                result
            }
            SharedAction::Call { epoch, call } => {
                self.verify_webhook_epoch(&grant.hook, &epoch)?;
                self.inspect_call(&grant.hook, &epoch, &call)?
            }
            SharedAction::Check { epoch, filters } => {
                self.verify_webhook_epoch(&grant.hook, &epoch)?;
                self.check_calls(&grant.hook, &epoch, &filters)?
            }
            SharedAction::Sample(operation) => self.sample_webhook(&tx, grant, &operation)?,
            SharedAction::Pause(paused) => {
                self.apply_webhook_pause(&tx, &grant.hook, paused)?;
                json!({"paused":paused,"pending":false})
            }
        };
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
