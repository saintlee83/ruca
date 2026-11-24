//! Desktop account declarations are self-reported display metadata on one host identity.
use super::Devices;
use crate::shares::{Fault, INVALID};
use anyhow::Result;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Account {
    id: String,
    name: String,
    computer: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Declaration {
    account: Option<Account>,
    client_instance_id: Option<String>,
}

fn bounded(s: &str, max: usize) -> bool {
    s.encode_utf16().count() <= max && !s.chars().any(char::is_control)
}

impl Devices {
    pub fn desktop_accounts(&self) -> Result<Value> {
        let mut statement = self.0.prepare(
            "SELECT installation, account, name, computer, declared_at
             FROM desktop_account_claims ORDER BY installation",
        )?;
        let rows = statement
            .query_map([], |row| {
                let installation: String = row.get(0)?;
                let mut account = json!({
                    "id": row.get::<_, String>(1)?,
                    "name": row.get::<_, String>(2)?,
                });
                if let Some(computer) = row.get::<_, Option<String>>(3)? {
                    account["computer"] = computer.into();
                }
                Ok(json!({
                    "clientInstanceId": (!installation.is_empty()).then_some(installation),
                    "account": account,
                    "declaredAt": row.get::<_, i64>(4)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!(rows))
    }

    pub fn declare_account(
        &mut self,
        params: Value,
        previous: &mut Option<String>,
        presence: Option<&str>,
        desktop: bool,
    ) -> Result<Value, Fault> {
        if params.get("account").is_none()
            || params.get("clientInstanceId").is_some_and(Value::is_null)
            || params["account"]
                .get("computer")
                .is_some_and(Value::is_null)
        {
            return Err(INVALID);
        }
        let claim: Declaration = serde_json::from_value(params).map_err(|_| INVALID)?;
        if claim
            .client_instance_id
            .as_ref()
            .is_some_and(|s| s.is_empty() || !bounded(s, 128))
            || claim.account.as_ref().is_some_and(|a| {
                a.id.is_empty()
                    || !bounded(&a.id, 128)
                    || !bounded(&a.name, 80)
                    || a.computer.as_ref().is_some_and(|s| !bounded(s, 64))
            })
        {
            return Err(INVALID);
        }
        // Phones have no desktop row. Their authenticated self declaration is acknowledged.
        if !desktop {
            return Ok(json!({}));
        }
        let key = claim
            .client_instance_id
            .as_deref()
            .or(previous.as_deref())
            .or(presence)
            .unwrap_or("");
        let unavailable = (
            "account_declaration_unavailable",
            "Could not record the desktop declaration",
        );
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| unavailable)?;
        if let Some(a) = claim.account {
            tx.execute("INSERT INTO desktop_account_claims(installation,account,name,computer,declared_at) VALUES(?1,?2,?3,?4,CAST(unixepoch('subsec')*1000 AS INTEGER))
                ON CONFLICT(installation) DO UPDATE SET account=excluded.account,name=excluded.name,computer=excluded.computer,declared_at=excluded.declared_at
                WHERE account!=excluded.account OR name!=excluded.name OR computer IS NOT excluded.computer",
                params![key,a.id,a.name,a.computer]).map_err(|_|unavailable)?;
            // A single paired credential can represent many installations. Keep recent declarations bounded.
            tx.execute("DELETE FROM desktop_account_claims WHERE installation IN (SELECT installation FROM desktop_account_claims
                ORDER BY (installation=?1) DESC,declared_at DESC,installation LIMIT -1 OFFSET 1024)",[key]).map_err(|_|unavailable)?;
        } else {
            tx.execute(
                "DELETE FROM desktop_account_claims WHERE installation=?",
                [key],
            )
            .map_err(|_| unavailable)?;
        }
        tx.commit().map_err(|_| unavailable)?;
        if claim.client_instance_id.is_some() {
            *previous = claim.client_instance_id;
        }
        Ok(json!({}))
    }
}
