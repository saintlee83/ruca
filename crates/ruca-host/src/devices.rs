use anyhow::{Context, Result, bail, ensure};
use libsodium_rs::{crypto_hash::sha256, random};
use ruca_transport::paired::KeyPair;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

mod accounts;
mod hosted;
mod introductions;
mod mail;
mod mail_replies;

pub struct Devices(Connection);

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

pub fn random_token() -> String {
    let mut bytes = [0; 24];
    random::fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Devices {
    pub fn open(path: Option<&Path>) -> Result<Self> {
        Self::open_with_key(path, None)
    }

    /// Open the enrolled identity without creating or modifying an unrelated database.
    pub fn open_with_key(path: Option<&Path>, expected: Option<&str>) -> Result<Self> {
        let conn = if let Some(path) = path {
            if expected.is_none() && !path.try_exists()? {
                let dir = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                match NamedTempFile::new_in(dir)?.persist_noclobber(path) {
                    Ok(_) => (),
                    Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(e.into()),
                }
            }
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let path = ruca_workspace::canonical_path(parent)?
                .join(path.file_name().context("Expected an identity file")?);
            let metadata = fs::symlink_metadata(&path)?;
            ensure!(metadata.is_file(), "Expected a regular identity file");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                ensure!(
                    metadata.permissions().mode() & 0o077 == 0,
                    "The identity file must be private (chmod 600)"
                );
            }
            Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?
        } else {
            Connection::open_in_memory()?
        };
        let mut devices = Self(conn);
        if let Some(expected) = expected {
            use base64::{Engine, engine::general_purpose::STANDARD};
            ensure!(
                STANDARD.encode(devices.identity()?.1.public_key.as_bytes()) == expected,
                "Guest identity does not match the registered host"
            );
        }
        let tx = devices
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS identity (id INTEGER PRIMARY KEY CHECK(id=1), seed BLOB NOT NULL CHECK(length(seed)=32), runtime TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS devices (id TEXT PRIMARY KEY, credential BLOB UNIQUE NOT NULL, proposal BLOB UNIQUE, ticket INTEGER NOT NULL, first_seen INTEGER);")?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS desktop_account_claims(installation TEXT PRIMARY KEY,account TEXT NOT NULL,name TEXT NOT NULL,computer TEXT,declared_at INTEGER NOT NULL)")?;
        tx.execute_batch(introductions::SCHEMA)?;
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('server_allowances') WHERE name='environment')", [], |r| r.get::<_,bool>(0))? {
            tx.execute("ALTER TABLE server_allowances ADD COLUMN environment TEXT", [])?;
        }
        tx.execute_batch(mail::SCHEMA)?;
        tx.execute_batch(mail_replies::SCHEMA)?;
        tx.execute_batch(hosted::SCHEMA)?;
        let mut seed = [0; 32];
        random::fill_bytes(&mut seed);
        tx.execute(
            "INSERT OR IGNORE INTO identity VALUES(1,?1,?2)",
            params![&seed[..], Uuid::new_v4().to_string()],
        )?;
        tx.commit()?;
        Ok(devices)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn existing_public_key(path: &Path) -> Result<[u8; 32]> {
        let db = Self(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?);
        Ok(*db.identity()?.1.public_key.as_bytes())
    }

    pub fn identity(&self) -> Result<(String, KeyPair)> {
        let (id, seed): (String, Vec<u8>) =
            self.0
                .query_row("SELECT runtime,seed FROM identity WHERE id=1", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        let key = KeyPair::from_seed(&seed)?;
        Ok((id, key))
    }

    pub fn issue(&self) -> Result<(String, String)> {
        let id = Uuid::new_v4().to_string();
        let token = random_token();
        self.0.execute(
            "INSERT INTO devices(id,credential,ticket) VALUES(?1,?2,1)",
            params![id, &sha256::hash(token.as_bytes())[..]],
        )?;
        Ok((id, token))
    }

    pub fn authenticate(&mut self, token: &str) -> Result<Option<String>> {
        let hashed = sha256::hash(token.as_bytes());
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row: Option<(String,bool)> = tx.query_row("SELECT id,proposal IS NOT NULL AND proposal=?1 FROM devices WHERE credential=?1 OR proposal=?1",
            [&hashed[..]], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some((id, promoted)) = &row {
            if *promoted {
                tx.execute(
                    "UPDATE devices SET credential=proposal, proposal=NULL,ticket=0 WHERE id=?1",
                    [id],
                )?;
            } else {
                tx.execute(
                    "UPDATE devices SET first_seen=?1 WHERE id=?2 AND first_seen IS NULL",
                    params![now()?, id],
                )?;
            }
        }
        tx.commit()?;
        Ok(row.map(|(id, _)| id))
    }

    /// Only a finished pairing can receive owner-selected artifact links.
    pub(super) fn paired_phone(&self, id: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1 AND ticket=0)",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn still_authorized(&self, id: &str, token: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1 AND credential=?2)",
            params![id, &sha256::hash(token.as_bytes())[..]],
            |r| r.get(0),
        )?)
    }

    pub fn exchange(&mut self, id: &str, params: &Value) -> Result<Value> {
        let next = params["deviceToken"]
            .as_str()
            .filter(|s| {
                (48..=128).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .context("invalid_params")?;
        ensure!(
            params.as_object().is_some_and(|o| o.len() == 1),
            "invalid_params"
        );
        let hash = sha256::hash(next.as_bytes());
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row: (bool, Option<i64>, Option<Vec<u8>>) = tx
            .query_row(
                "SELECT ticket,first_seen,proposal FROM devices WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .context("device_not_found")?;
        ensure!(row.0, "not_a_ticket");
        if let Some(prior) = row.2 {
            ensure!(prior.as_slice() == hash, "ticket_exchange_pending");
        } else {
            let clock = now()?;
            ensure!(
                row.1
                    .is_some_and(|t| (0..=600).contains(&(clock.saturating_sub(t)))),
                "ticket_window_closed"
            );
            let used: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM devices WHERE credential=?1 OR proposal=?1)",
                [&hash[..]],
                |r| r.get(0),
            )?;
            ensure!(!used, "device_token_in_use");
            tx.execute(
                "UPDATE devices SET proposal=?1 WHERE id=?2",
                params![&hash[..], id],
            )?;
        }
        tx.commit()?;
        Ok(json!({"deviceId":id}))
    }

    pub fn list(&self) -> Result<Value> {
        let mut stmt = self
            .0
            .prepare("SELECT id,ticket FROM devices ORDER BY id")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(json!({"deviceId":r.get::<_,String>(0)?, "ticket":r.get::<_,bool>(1)?}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!(rows))
    }

    pub fn revoke(&self, id: &str) -> Result<()> {
        if self.0.execute("DELETE FROM devices WHERE id=?1", [id])? != 1 {
            bail!("Unknown mobile device");
        }
        Ok(())
    }
}
