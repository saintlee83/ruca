//! Keys live separately from queue/history backups. Management commands return only the private filename.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
};
use zeroize::Zeroizing;

impl Store {
    fn webhook_keys(&self, name: &str) -> io::Result<PathBuf> {
        let dir = self.root.join(name);
        crate::private::directory(&dir)?;
        Ok(dir)
    }
    pub fn generate_webhook_key(&self) -> io::Result<Value> {
        let id = Uuid::new_v4();
        let path = self.webhook_keys("webhook-keys")?.join(format!("{id}.key"));
        Self::write_owner_key(&path, "whsec_")?;
        Ok(json!({"keyId":id,"secretFile":path}))
    }
    pub(super) fn body_key(&self, create: bool) -> io::Result<Zeroizing<[u8; 32]>> {
        let path = self
            .webhook_keys("webhook-inspection")?
            .join("encryption.key");
        match Self::read_owner_key(&path, "local_") {
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                Self::write_owner_key(&path, "local_")?;
                Self::read_owner_key(&path, "local_")
            }
            result => result,
        }
    }
    fn write_owner_key(path: &Path, prefix: &str) -> io::Result<()> {
        let dir = path.parent().unwrap();
        let mut bytes = Zeroizing::new([0u8; 32]);
        SystemRandom::new()
            .fill(bytes.as_mut())
            .map_err(|_| io::Error::other("Secure randomness unavailable"))?;
        let text = Zeroizing::new(STANDARD.encode(bytes.as_ref()));
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(temp, "{prefix}{}", text.as_str())?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(path)?;
        #[cfg(unix)]
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
    pub(super) fn webhook_secret(&self, id: Uuid) -> io::Result<Zeroizing<[u8; 32]>> {
        let path = self.webhook_keys("webhook-keys")?.join(format!("{id}.key"));
        Self::read_owner_key(&path, "whsec_")
    }
    fn read_owner_key(path: &Path, prefix: &str) -> io::Result<Zeroizing<[u8; 32]>> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let file = options.open(path)?;
        let m = file.metadata()?;
        if !m.is_file() || m.len() > 128 {
            return Err(invalid("Invalid webhook key file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if m.uid() != unsafe { libc::geteuid() } || m.nlink() != 1 || m.mode() & 0o077 != 0 {
                return Err(invalid("Webhook key file must be owner-only"));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err(invalid("Invalid webhook key file"));
            }
        }
        let mut text = Zeroizing::new(String::new());
        file.take(129).read_to_string(&mut text)?;
        let encoded = text
            .strip_suffix('\n')
            .unwrap_or(&text)
            .strip_prefix(prefix)
            .ok_or_else(|| invalid("Invalid Standard Webhooks key"))?;
        let raw = Zeroizing::new(
            STANDARD
                .decode(encoded)
                .map_err(|_| invalid("Invalid Standard Webhooks key"))?,
        );
        let mut key = Zeroizing::new([0u8; 32]);
        if raw.len() != key.len() {
            return Err(invalid("Expected a 256-bit webhook key"));
        }
        key.copy_from_slice(&raw);
        Ok(key)
    }
}

/// A local desktop review. Neither a serialized grant nor a key value.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalSigningKey {
    pub hook: String,
    pub name: String,
    pub bot: String,
    pub generation: u64,
    owner: String,
    trigger: String,
    id: String,
}

impl Chats {
    /// Read only names and generations. Merely opening this list reads no secret.
    pub fn local_webhook_keys(&self) -> io::Result<Vec<LocalSigningKey>> {
        let mut query = self
            .db
            .prepare(
                "SELECT h.id,t.name,json_extract(b.role,'$.name'),h.generation,b.id,t.id,h.key_id
             FROM user_webhooks h JOIN bot_event_triggers t ON t.id=h.trigger_id
             JOIN bots b ON b.id=t.bot WHERE t.source='webhook' AND t.event='call'
             ORDER BY 3,t.name,h.id",
            )
            .map_err(db_err)?;
        query
            .query_map([], |row| {
                Ok(LocalSigningKey {
                    hook: row.get(0)?,
                    name: row.get(1)?,
                    bot: row.get(2)?,
                    generation: row.get(3)?,
                    owner: row.get(4)?,
                    trigger: row.get(5)?,
                    id: row.get(6)?,
                })
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)
    }

    /// The local owner's explicit copy only. No command or shared API calls
    /// this. Retired and changed keys are never substituted for the review.
    pub fn copy_local_webhook_key(
        &self,
        reviewed: &LocalSigningKey,
        copy: impl FnOnce(Zeroizing<String>) -> io::Result<()>,
    ) -> io::Result<()> {
        let changed = || invalid("This webhook changed. Check its current key before copying.");
        let id = reviewed.id.parse().map_err(|_| changed())?;
        let raw = self.store.webhook_secret(id)?;
        let tx = transaction(&self.db)?;
        if !self.local_webhook_keys()?.contains(reviewed) {
            return Err(changed());
        }
        let matches: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM user_webhook_keys WHERE key_id=? AND hook=? AND fingerprint=?)",
            params![reviewed.id,reviewed.hook,fingerprint(raw.as_ref())], |r|r.get(0)
        ).map_err(db_err)?;
        if !matches {
            return Err(changed());
        }
        tx.commit().map_err(db_err)?;
        let mut text = Zeroizing::new(String::with_capacity(64));
        text.push_str("whsec_");
        STANDARD.encode_string(raw.as_ref(), &mut text);
        drop(raw);
        copy(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copying_requires_the_same_hook_owner_and_generation() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::at(&tmp.path().join("profile"))?;
        let chats = store.chats()?;
        let bot = chats.register_bot(
            tmp.path(),
            Provider::Claude,
            bots::Role {
                name: "Local".into(),
                purpose: "Test".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        chats.save_prompt(bot, "test", "test")?;
        let trigger = chats.register_event_trigger(bot, "test", "webhook.call", None, false)?;
        let new = || -> io::Result<Uuid> {
            Ok(serde_json::from_value(
                store.generate_webhook_key()?["keyId"].clone(),
            )?)
        };
        let first = new()?;
        chats.register_webhook(trigger, first)?;
        let shown = chats.local_webhook_keys()?.pop().unwrap();
        assert_eq!(shown.bot, "Local");
        let valid = |text: Zeroizing<String>| {
            assert!(text.starts_with("whsec_") && text.len() == 50);
            Ok(())
        };
        chats.copy_local_webhook_key(&shown, valid)?;
        chats.rotate_webhook(&shown.hook, new()?, shown.generation)?;
        assert!(
            chats
                .copy_local_webhook_key(&shown, |_| panic!("retired key"))
                .is_err()
        );
        let next = chats.local_webhook_keys()?.pop().unwrap();
        chats.copy_local_webhook_key(&next, valid)?;
        chats.rename_bot(bot, "Changed")?;
        assert!(
            chats
                .copy_local_webhook_key(&next, |_| panic!("changed owner"))
                .is_err()
        );
        let current = chats.local_webhook_keys()?.pop().unwrap();
        chats.delete_webhook(&current.hook, None)?;
        assert!(
            chats
                .copy_local_webhook_key(&current, |_| panic!("deleted hook"))
                .is_err()
        );
        Ok(())
    }
}
