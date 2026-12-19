//! A paired profile grant covers the selected role, never private prompts,
//! provider account data or other bots in the same working directory.
use super::*;
use ring::digest::{SHA256, digest};
use rusqlite::Transaction;

impl Role {
    pub fn revision(&self) -> io::Result<String> {
        Ok(hex::encode(digest(&SHA256, &serde_json::to_vec(self)?)))
    }
}
impl Chats {
    pub fn register_bot_once(
        &self,
        slot: Uuid,
        cwd: &Path,
        registration: &str,
        provider: Provider,
        mut role: Role,
    ) -> io::Result<Uuid> {
        if slot.is_nil() || registration.is_empty() {
            return Err(invalid("Choose an approved bot slot"));
        }
        role.validate()?;
        let root = cwd.canonicalize()?;
        let identity = crate::control::file_id(&crate::control::open_directory(&root)?)?;
        let hash = digest(
            &SHA256,
            &serde_json::to_vec(&(
                provider,
                &role,
                registration,
                root.as_os_str(),
                identity.as_slice(),
            ))?,
        );
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS paired_bot_creations(
            slot TEXT PRIMARY KEY, fingerprint BLOB NOT NULL, bot TEXT NOT NULL UNIQUE)",
        )
        .map_err(db_err)?;
        let existing: Option<(Vec<u8>, String)> = tx
            .query_row(
                "SELECT fingerprint,bot FROM paired_bot_creations WHERE slot=?",
                [slot.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((saved, id)) = existing {
            if saved != hash.as_ref() {
                return Err(invalid("The original bot registration request differs"));
            }
            let id = id.parse().map_err(io::Error::other)?;
            let bot = self.bot(id)?;
            if bot.provider != provider || bot.cwd != root {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(id);
        }
        let bot = self.register_bot(&root, provider, role)?;
        tx.execute(
            "INSERT INTO paired_bot_creations(slot,fingerprint,bot) VALUES(?,?,?)",
            params![slot.to_string(), hash.as_ref(), bot.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(bot)
    }
    pub fn update_bot_role(&self, id: Uuid, revision: &str, mut role: Role) -> io::Result<Bot> {
        role.validate()?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let current = self.bot(id)?;
        if current.role.revision()? != revision {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Review the current bot profile",
            ));
        }
        tx.execute(
            "UPDATE bots SET role=? WHERE id=?",
            params![serde_json::to_string(&role)?, id.to_string()],
        )
        .map_err(db_err)?;
        let result = self.bot(id)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
