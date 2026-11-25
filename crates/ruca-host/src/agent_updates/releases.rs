use super::providers::Source;
use semver::Version;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub(super) struct Releases {
    client: reqwest::Client,
    entries: std::sync::Mutex<HashMap<Source, std::sync::Arc<Mutex<Cached>>>>,
}
#[derive(Default)]
struct Cached {
    version: Option<Version>,
    checked: Option<Instant>,
}
impl Releases {
    pub(super) fn new() -> anyhow::Result<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Ok(Self {
            client: reqwest::Client::builder()
                .https_only(true)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .user_agent("ruca-agent-cli-update")
                .build()?,
            entries: Default::default(),
        })
    }
    pub(super) async fn latest(&self, source: Source) -> Option<Version> {
        let entry = self
            .entries
            .lock()
            .unwrap()
            .entry(source)
            .or_default()
            .clone();
        let mut cached = entry.lock().await;
        if cached
            .checked
            .is_none_or(|i| i.elapsed() >= Duration::from_secs(3600))
        {
            if let Some(version) = self.fetch(source).await {
                cached.version = Some(version)
            }
            cached.checked = Some(Instant::now());
        }
        cached.version.clone()
    }
    #[cfg(all(test, unix))]
    pub(super) fn seed(&self, source: Source, version: Version) {
        self.entries.lock().unwrap().insert(
            source,
            std::sync::Arc::new(Mutex::new(Cached {
                version: Some(version),
                checked: Some(Instant::now()),
            })),
        );
    }
    async fn fetch(&self, source: Source) -> Option<Version> {
        let mut response = self.client.get(source.url()).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > 2 * 1024 * 1024 - bytes.len() {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        source.decode(&bytes)
    }
}

pub(super) fn claude_channel() -> &'static str {
    use std::{
        env,
        fs::File,
        io::Read,
        path::{Path, PathBuf},
    };
    fn setting(path: &Path) -> Option<&'static str> {
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 256 * 1024 {
            return None;
        }
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(256 * 1024 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 256 * 1024 {
            return None;
        }
        match serde_json::from_slice::<serde_json::Value>(&bytes).ok()?["autoUpdatesChannel"]
            .as_str()?
        {
            "stable" => Some("stable"),
            "latest" => Some("latest"),
            _ => None,
        }
    }
    #[cfg(windows)]
    let managed = env::var_os("PROGRAMFILES")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("ClaudeCode"));
    #[cfg(target_os = "macos")]
    let managed = Some(PathBuf::from("/Library/Application Support/ClaudeCode"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let managed = Some(PathBuf::from("/etc/claude-code"));
    let user = env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|h| PathBuf::from(h).join(".claude"))
        });
    managed
        .and_then(|p| setting(&p.join("managed-settings.json")))
        .or_else(|| {
            user.filter(|p| p.is_absolute())
                .and_then(|p| setting(&p.join("settings.json")))
        })
        .unwrap_or("latest")
}
