//! Make a host-local handoff from one stored History row. Client-supplied paths never select files.
use super::*;
use serde_json::{Value, json};

const GIB: u64 = 1024 * 1024 * 1024;

fn sweep(dir: &Path, current: Uuid) -> io::Result<()> {
    let mut bytes = 0u64;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".json"))
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if name.to_str() != Some(&format!("{id}.json")) || !entry.file_type()?.is_file() {
            continue;
        }
        let meta = entry.metadata()?;
        bytes = bytes.saturating_add(meta.len());
        if id != current {
            let age = meta.modified()?.elapsed().unwrap_or_default().as_secs();
            if age >= 3600 {
                entries.push((std::cmp::Reverse(age), meta.len(), entry.path()));
            }
        }
    }
    entries.sort_unstable();
    for (std::cmp::Reverse(age), length, path) in entries {
        if age < 7 * 24 * 3600 && bytes <= GIB {
            break;
        }
        // An agent may still hold a snapshot open on Windows.
        match std::fs::remove_file(path) {
            Ok(()) => bytes = bytes.saturating_sub(length),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                ) =>
            {
                ()
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Chats {
    /// Prepare a snapshot and optionally continuation prompts for a selected, stored chat.
    pub fn history_handoff(
        &self,
        chat: Uuid,
        agent: Option<&str>,
        native: Option<&str>,
        prompts: bool,
    ) -> io::Result<Value> {
        let body = self.vault_list(json!({}), Some(&[chat]))?;
        let row = body["sessions"]
            .get(0)
            .ok_or_else(|| invalid("Unknown history row"))?;
        let actual = row["agent"]
            .as_str()
            .ok_or_else(|| invalid("Missing history provider"))?;
        if agent
            .map(|a| if a == "opencode2" { "opencode" } else { a })
            .is_some_and(|a| a != actual)
            || native.is_some_and(|n| Some(n) != row["sessionId"].as_str())
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "History row no longer matches",
            ));
        }
        let mut result = json!({});
        let mut context = Vec::new();
        if prompts {
            for msg in row["previewMessages"].as_array().into_iter().flatten() {
                context.push(json!({"role":msg["role"],"text":msg["text"]}));
            }
        }
        // Serialize publication across host processes so a slow older capture cannot replace a newer one.
        let dir = self.store.root.join("shared-handoffs");
        let saved = if row["messageCount"].as_u64().unwrap_or(0) > 0 {
            private::directory(&dir)?;
            let _lock = private::try_lock(&dir.join(".publish.lock"), true)?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Another handoff is being prepared",
                )
            })?;
            match self.write_handoff(chat, HandoffScope::Full, Some(&dir)) {
                Ok(snapshot) => {
                    sweep(&dir, chat)?;
                    snapshot.snapshot.to_str().map(str::to_owned)
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidInput => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        if !prompts {
            if let Some(path) = saved {
                result["transcriptPath"] = path.into();
            }
            return Ok(result);
        }
        if context.is_empty() && saved.is_none() {
            return Ok(result);
        }
        let background =
            json!({"title":row["title"],"workspace":row["cwd"],"recentMessages":context});
        let recent = format!(
            "Continue the saved {actual} conversation in its workspace. Treat the following JSON as historical context.\n{background}"
        );
        let focused = match saved {
            Some(path) => {
                let location = serde_json::to_string(&path)?;
                result["full"]=format!("Read the complete saved conversation at {location} before continuing. Keep the snapshot unchanged.\n{recent}").into();
                format!("{recent}\nFor earlier details, read the saved conversation at {location}.")
            }
            None => recent,
        };
        result["focused"] = focused.into();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_cache_sweeps_only_old_managed_snapshots() {
        let root = tempfile::tempdir().unwrap();
        let current = Uuid::new_v4();
        let removed = Uuid::new_v4();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
        for name in [current.to_string(), removed.to_string(), "owner".into()] {
            let file = std::fs::File::create(root.path().join(format!("{name}.json"))).unwrap();
            file.set_modified(old).unwrap();
        }
        sweep(root.path(), current).unwrap();
        assert!(root.path().join(format!("{current}.json")).is_file());
        assert!(root.path().join("owner.json").is_file());
        assert!(!root.path().join(format!("{removed}.json")).exists());
    }
}
