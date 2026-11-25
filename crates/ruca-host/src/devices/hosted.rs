use super::{Devices, now};
use crate::hosted_account::Session;
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS account_logins (name TEXT PRIMARY KEY, flow TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS hosted_accounts (
    name TEXT PRIMARY KEY, issuer TEXT NOT NULL, client TEXT NOT NULL, subject TEXT NOT NULL,
    expires INTEGER NOT NULL, organizations TEXT NOT NULL, selected TEXT, active INTEGER NOT NULL DEFAULT 0);
CREATE UNIQUE INDEX IF NOT EXISTS one_active_account ON hosted_accounts(active) WHERE active=1;";

impl Devices {
    pub(crate) fn start_login(&self, name: &str, flow: &str) -> Result<()> {
        self.0.execute("INSERT INTO account_logins VALUES(?,?) ON CONFLICT(name) DO UPDATE SET flow=excluded.flow",params![name,flow])?;
        Ok(())
    }
    pub(crate) fn current_login(&self, name: &str, flow: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM account_logins WHERE name=? AND flow=?)",
            params![name, flow],
            |r| r.get(0),
        )?)
    }
    pub(crate) fn cancel_login(&self, name: &str, flow: Option<&str>) -> Result<()> {
        self.0.execute(
            "DELETE FROM account_logins WHERE name=? AND (?2 IS NULL OR flow=?2)",
            params![name, flow],
        )?;
        Ok(())
    }
    pub(crate) fn finish_login(&mut self, name: &str, flow: &str, session: &Session) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            tx.execute(
                "DELETE FROM account_logins WHERE name=? AND flow=?",
                params![name, flow]
            )? == 1,
            "Sign-in was canceled or replaced"
        );
        let existing = tx
            .query_row(
                "SELECT issuer,client,subject,selected FROM hosted_accounts WHERE name=?",
                [name],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let selected = if let Some((issuer, client, subject, selected)) = existing {
            ensure!(
                issuer == session.issuer && client == session.client && subject == session.subject,
                "This name belongs to another identity; choose a new account name or log out first"
            );
            selected.filter(|id| session.organizations.values().any(|v| v == id))
        } else {
            None
        };
        ensure!(session.expires > now()?, "Sign-in expired");
        tx.execute("INSERT INTO hosted_accounts(name,issuer,client,subject,expires,organizations,selected,active)
          VALUES(?1,?2,?3,?4,?5,?6,?7,NOT EXISTS(SELECT 1 FROM hosted_accounts WHERE active=1))
          ON CONFLICT(name) DO UPDATE SET expires=excluded.expires,organizations=excluded.organizations,selected=excluded.selected",
          params![name,session.issuer,session.client,session.subject,session.expires,serde_json::to_string(&session.organizations)?,selected])?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn account_status(&self) -> Result<Value> {
        let time = now()?;
        let mut q=self.0.prepare("SELECT name,issuer,client,subject,expires,organizations,selected,active FROM hosted_accounts ORDER BY name")?;
        let mut accounts = vec![];
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let expires: i64 = row.get(4)?;
            let valid = expires > time;
            let orgs: Value = serde_json::from_str(&row.get::<_, String>(5)?)?;
            accounts.push(json!({"name":row.get::<_,String>(0)?,"issuer":row.get::<_,String>(1)?,"clientId":row.get::<_,String>(2)?,"subject":row.get::<_,String>(3)?,
                "expiresAtUnix":expires,"signedIn":valid,"selected":row.get::<_,bool>(7)?,
                "organizations":if valid {orgs} else {json!({})},"selectedOrg":row.get::<_,Option<String>>(6)?.filter(|_|valid)}));
        }
        Ok(json!({"accounts":accounts}))
    }
    pub(crate) fn select_account(&mut self, name: &str) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("UPDATE hosted_accounts SET active=0 WHERE active=1", [])?;
        ensure!(
            tx.execute(
                "UPDATE hosted_accounts SET active=1 WHERE name=? AND expires>?",
                params![name, now()?]
            )? == 1,
            "Unknown or expired account"
        );
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn select_org(&mut self, name: &str, id: &str) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let orgs: String = tx
            .query_row(
                "SELECT organizations FROM hosted_accounts WHERE name=? AND expires>?",
                params![name, now()?],
                |r| r.get(0),
            )
            .optional()?
            .context("Unknown or expired account")?;
        let orgs: std::collections::BTreeMap<String, String> = serde_json::from_str(&orgs)?;
        ensure!(
            orgs.values().any(|v| v == id),
            "Organization is not in this account's verified membership"
        );
        tx.execute(
            "UPDATE hosted_accounts SET selected=? WHERE name=?",
            params![id, name],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn account_logout(&mut self, name: &str) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM account_logins WHERE name=?", [name])?;
        tx.execute("DELETE FROM hosted_accounts WHERE name=?", [name])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod hosted_accounts {
    use super::*;
    #[test]
    fn expired_membership_and_superseded_login_do_not_grant_access() -> Result<()> {
        let mut db = Devices::open(None)?;
        let mut s = Session {
            issuer: "https://id.example".into(),
            client: "client".into(),
            subject: "one".into(),
            expires: now()? + 100,
            organizations: [("Org".into(), "one".into())].into(),
        };
        db.start_login("work", "old")?;
        db.start_login("work", "new")?;
        assert!(db.finish_login("work", "old", &s).is_err());
        db.finish_login("work", "new", &s)?;
        db.select_org("work", "one")?;
        s.organizations.clear();
        db.start_login("work", "updated")?;
        db.finish_login("work", "updated", &s)?;
        assert!(db.account_status()?["accounts"][0]["selectedOrg"].is_null());
        db.0.execute("UPDATE hosted_accounts SET expires=?", [now()? - 1])?;
        assert!(db.select_account("work").is_err());
        assert!(db.select_org("work", "one").is_err());
        assert_eq!(db.account_status()?["accounts"][0]["signedIn"], false);
        db.start_login("work", "cancel")?;
        db.account_logout("work")?;
        assert!(db.finish_login("work", "cancel", &s).is_err());
        assert_eq!(db.account_status()?, json!({"accounts":[]}));
        Ok(())
    }
}
