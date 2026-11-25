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
