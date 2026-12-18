//! Bind selected launch homes to their local registration and directory
//! identity. A client only needs a label and a host-issued handle.
use super::*;
use crate::control;
use std::fs::File;

pub struct Selection {
    row: i64,
    provider: Provider,
    name: String,
    directory: File,
}
fn identity(home: &Path) -> io::Result<Vec<u8>> {
    Ok(control::file_id(&control::open_directory(home)?)?.to_vec())
}
pub(super) fn check_home(db: &Connection, chat: Uuid, home: &Path) -> io::Result<()> {
    if db
        .table_exists(None, "paired_agent_homes")
        .map_err(db_err)?
    {
        let expected: Option<Vec<u8>> = db
            .query_row(
                "SELECT identity FROM paired_agent_homes WHERE chat=?",
                [chat.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(key) = expected
            && key != identity(home)?
        {
            return Err(revoked());
        }
    }
    Ok(())
}

impl Selection {
    pub fn provider(&self) -> Provider {
        self.provider
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub(crate) fn binding(&self) -> io::Result<Vec<u8>> {
        serde_json::to_vec(&(
            self.row,
            self.provider,
            control::file_id(&self.directory)?.to_vec(),
        ))
        .map_err(io::Error::other)
    }
    pub fn active(&self, chats: &Chats) -> io::Result<()> {
        let home:Vec<u8>=chats.db.query_row(
            "SELECT home FROM provider_accounts WHERE id=? AND provider=? AND name=? AND active=1",
            params![self.row,self.provider.name(),self.name],|r|r.get(0)
        ).optional().map_err(db_err)?.ok_or_else(revoked)?;
        let path = decode_home(&home)?;
        if private_home(&path)? != path
            || control::file_id(&self.directory)?.as_slice() != identity(&path)?
        {
            return Err(revoked());
        }
        Ok(())
    }
    pub fn bound(&self, chats: &Chats, id: Uuid) -> io::Result<bool> {
        self.active(chats)?;
        chats
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_provider_accounts WHERE chat=? AND account=?)",
                params![id.to_string(), self.row],
                |r| r.get(0),
            )
            .map_err(db_err)
    }
    pub(in crate::chat) fn assign(&self, chats: &Chats, id: Uuid) -> io::Result<()> {
        self.active(chats)?;
        chats
            .db
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS paired_agent_homes(
            chat TEXT PRIMARY KEY,identity BLOB NOT NULL)",
            )
            .map_err(db_err)?;
        chats
            .db
            .execute(
                "INSERT INTO chat_provider_accounts(chat,account) VALUES(?,?)",
                params![id.to_string(), self.row],
            )
            .map_err(db_err)?;
        chats
            .db
            .execute(
                "INSERT INTO paired_agent_homes(chat,identity) VALUES(?,?)",
                params![id.to_string(), control::file_id(&self.directory)?.to_vec()],
            )
            .map_err(db_err)?;
        Ok(())
    }
    pub fn rename(&self, chats: &Chats, label: &str) -> io::Result<()> {
        check_name(label)?;
        let tx = Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.active(chats)?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM provider_accounts WHERE id!=? AND active AND provider=? AND name=?)",
            params![self.row,self.provider.name(),label],|r|r.get::<_,bool>(0)).map_err(db_err)?{
            return Err(invalid("An active account already uses this name"));
        }
        tx.execute(
            "UPDATE provider_accounts SET name=? WHERE id=? AND active=1",
            params![label, self.row],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
    pub fn revoke(&self, chats: &Chats) -> io::Result<()> {
        let tx = Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.active(chats)?;
        tx.execute(
            "UPDATE provider_accounts SET active=0 WHERE id=? AND active=1",
            [self.row],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
}

impl Chats {
    pub fn select_agent_account(&self, provider: Provider, name: &str) -> io::Result<Selection> {
        variable(provider)?;
        let (row, home): (i64, Vec<u8>) = self
            .db
            .query_row(
                "SELECT id,home FROM provider_accounts WHERE active=1 AND provider=? AND name=?",
                params![provider.name(), name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(revoked)?;
        let path = decode_home(&home)?;
        let pin = Selection {
            row,
            provider,
            name: name.to_owned(),
            directory: control::open_directory(&path)?,
        };
        pin.active(self)?;
        Ok(pin)
    }
}
