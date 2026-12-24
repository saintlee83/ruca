//! Only the owner's native Claude installation qualifies. Never search PATH,
//! accept a peer path, or pass peer-provided options to an executable.
use super::{Installation, Version, process, version};
use serde_json::Value;
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

pub(in crate::agent_updates) struct Environment {
    pub(super) home: PathBuf,
    pub(super) managed: PathBuf,
    #[cfg(test)]
    pub(super) fixture: bool,
}

fn disabled(value: &str) -> bool {
    !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
}

const DISABLE: [&str; 3] = [
    "DISABLE_AUTOUPDATER",
    "DISABLE_UPDATES",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
];

fn absent(path: &Path) -> bool {
    matches!(path.symlink_metadata(),Err(e) if e.kind()==io::ErrorKind::NotFound)
}

fn permitted(path: &Path, channel: &str) -> bool {
    if absent(path) {
        return true;
    }
    let read = || -> io::Result<Value> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > 256 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut buf = Vec::new();
        fs::File::open(path)?
            .take(256 * 1024 + 1)
            .read_to_end(&mut buf)?;
        if buf.len() > 256 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(serde_json::from_slice(
            buf.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&buf),
        )?)
    };
    let Ok(Value::Object(settings)) = read() else {
        return false;
    };
    if settings.contains_key("minimumVersion")
        || settings.get("autoUpdates").is_some_and(|v| v != true)
        || settings
            .get("autoUpdatesChannel")
            .is_some_and(|v| v != channel)
    {
        return false;
    }
    match settings.get("env") {
        None => true,
        Some(Value::Object(values)) => !DISABLE.iter().any(|key| {
            values
                .get(*key)
                .is_some_and(|v| v.as_str().is_none_or(disabled))
        }),
        _ => false,
    }
}

impl Environment {
    pub(super) fn local() -> Option<Self> {
        if !cfg!(any(target_os = "macos", target_os = "linux")) {
            return None;
        }
        let home = PathBuf::from(env::var_os("HOME")?);
        if !home.is_absolute() {
            return None;
        }
        let managed = if cfg!(target_os = "macos") {
            PathBuf::from("/Library/Application Support/ClaudeCode")
        } else {
            PathBuf::from("/etc/claude-code")
        };
        Some(Self {
            home,
            managed,
            #[cfg(test)]
            fixture: false,
        })
    }
    fn allowed(&self, channel: &str) -> bool {
        #[cfg(test)]
        let real = !self.fixture;
        #[cfg(not(test))]
        let real = true;
        if real
            && (env::var_os("HOME").as_deref() != Some(self.home.as_os_str())
                || env::var_os("CLAUDE_CONFIG_DIR").is_some()
                || DISABLE
                    .iter()
                    .any(|name| env::var_os(name).is_some_and(|v| v.to_str().is_none_or(disabled))))
        {
            return false;
        }
        absent(&self.managed.join("managed-settings.json"))
            && absent(&self.managed.join("managed-settings.d"))
            && [
                ".claude/settings.json",
                ".claude/settings.local.json",
                ".claude.json",
                ".claude/.claude.json",
            ]
            .iter()
            .all(|relative| permitted(&self.home.join(relative), channel))
    }

    /// Re-resolve the stable launcher so an update may replace one version
    /// with another in the same trusted directory, and nowhere else.
    pub(super) fn native(
        &self,
        install: &Installation,
        channel: &str,
    ) -> Option<(PathBuf, Version)> {
        if !self.allowed(channel) {
            return None;
        }
        let launcher = self.home.join(".local/bin/claude");
        let versions = self.home.join(".local/share/claude/versions");
        if install.supplied != launcher
            || launcher.parent()?.canonicalize().ok()? != launcher.parent()?
            || versions.canonicalize().ok()? != versions
            || same_file::Handle::from_path(&versions).ok()? != install.parent
        {
            return None;
        }
        let path = launcher.canonicalize().ok()?;
        if path.parent()? != versions {
            return None;
        }
        let release = version(path.file_name()?.to_str()?)?;
        let link = fs::read_link(&launcher).ok()?;
        if link != path && link != Path::new("../share/claude/versions").join(release.to_string()) {
            return None;
        }
        ruca_sessions::approved_installation(&path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = path.symlink_metadata().ok()?;
            if !meta.is_file()
                || meta.uid() != rustix::process::geteuid().as_raw()
                || meta.mode() & 0o100 == 0
                || meta.mode() & 0o6022 != 0
            {
                return None;
            }
        }
        let mut magic = [0; 4];
        fs::File::open(&path).ok()?.read_exact(&mut magic).ok()?;
        let native = if cfg!(target_os = "linux") {
            magic == *b"\x7fELF"
        } else {
            matches!(
                magic,
                [0xcf, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe] | [0xca, 0xfe, 0xba, 0xbf]
            )
        };
        #[cfg(test)]
        let native = native || (self.fixture && magic == *b"#!/b");
        native.then_some((path, release))
    }
    pub(super) async fn probe(&self, path: &Path, expected: &Version) -> bool {
        let output =
            process::invoke_at("claude", path, &["--version"], true, Some(&self.home)).await;
        // Do not accept a matching release number in a warning, a banner
        // or an otherwise contradictory version response.
        output.is_ok_and(|text| {
            let value = text.strip_suffix(" (Claude Code)").unwrap_or(&text);
            version(value).as_ref() == Some(expected)
        })
    }
}

/// A running or unclassifiable local terminal can be hosting Claude. When
/// its identity is unknown, defer instead of trying to inspect other apps.
pub(super) fn idle(profile: &Path) -> bool {
    let root = profile.join("sessions");
    if absent(&root) {
        return true;
    }
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let Ok(sessions) = ruca_sessions::Store::at(profile).and_then(|s| s.placed()) else {
        return false;
    };
    if sessions.iter().any(|s| {
        matches!(
            s.state,
            ruca_sessions::State::Starting | ruca_sessions::State::Running
        )
    }) {
        return false;
    }
    let path = root.join("chats.sqlite3");
    if absent(&path) {
        return true;
    }
    use rusqlite::{Connection, OpenFlags};
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .and_then(|db| {
        db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM turns t JOIN chats c ON c.id=t.chat
             WHERE t.state IN ('queued','running') AND c.provider='claude')",
            [],
            |row| row.get(0),
        )
    })
    .unwrap_or(false)
}
