use crate::invalid;
use cap_std::{ambient_authority, fs::Dir};
use serde_json::Value;
use std::{
    io::{self, Read},
    path::{Component, Path},
};

pub struct PluginFolder(Dir);
impl PluginFolder {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self(Dir::open_ambient_dir(path, ambient_authority())?))
    }
    pub fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        if path.is_empty()
            || path.len() > 1024
            || path.contains(['\\', ':'])
            || Path::new(path)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(invalid("Invalid plugin artifact path"));
        }
        // The capability root also confines symlink targets while opening the file.
        let mut opts = cap_std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        cap_std::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NONBLOCK);
        let file = self.0.open_with(path, &opts)?;
        if !file.metadata()?.is_file() {
            return Err(invalid("Expected a regular plugin file"));
        }
        let mut bytes = Vec::new();
        file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 1024 * 1024 {
            return Err(invalid("Plugin artifact exceeds 1 MiB"));
        }
        Ok(bytes)
    }
    pub fn json(&self, path: &str) -> io::Result<Value> {
        Ok(serde_json::from_slice(&self.read(path)?)?)
    }
}
pub fn plugin_key(manifest: &Value) -> io::Result<String> {
    Ok(match manifest.get("publisher") {
        None => id(&manifest["id"])?.to_owned(),
        Some(publisher) => format!("{}.{}", id(publisher)?, id(&manifest["id"])?),
    })
}

pub(crate) fn id(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !s.starts_with('-')
                && !s.ends_with('-')
        })
        .ok_or_else(|| invalid("Invalid plugin identifier"))
}
