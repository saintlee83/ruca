//! Verification and local staging of signed platform installers.
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(test, windows))]
pub mod msi;
pub mod runtime;
#[cfg(test)]
mod tests;
use anyhow::{Context, Error, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    blocking::{Client, ClientBuilder, Response},
    redirect::Policy,
};
use ring::{
    digest,
    signature::{self, Ed25519KeyPair},
};
pub use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tempfile::{NamedTempFile, TempPath};
use url::Url;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    payload: String,
    signature: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub version: Version,
    pub artifacts: BTreeMap<String, Artifact>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub file: String,
    pub sha256: String,
    pub size: u64,
}

const MAX_RELEASE: u64 = 2 * 1024 * 1024 * 1024;
const MAX_MANIFEST: u64 = 128 * 1024;
/// The longest wait for a server that sends nothing, and for a whole manifest.
const PATIENCE: Duration = Duration::from_secs(60);
/// The newest release on GitHub is two redirects away.
const REDIRECTS: usize = 5;
const CANCELLED: &str = "The download was cancelled. Nothing was saved";
const EXISTS: &str = "Choose a directory without an existing installer of this name";
const UNNAMED: &str = "The installer arrived, but could not get its name in this directory";

pub fn target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn valid_name(s: &str) -> bool {
    s.len() <= 150
        && ["ruca-", "ruca_", "orca-rust-", "orca-rust_"]
            .iter()
            .any(|prefix| s.starts_with(prefix))
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && [
            ".pkg",
            ".dmg",
            ".zip",
            ".deb",
            ".rpm",
            ".AppImage",
            ".msi",
            ".exe",
        ]
        .iter()
        .any(|e| s.ends_with(e))
}

fn bounded(r: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    r.take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "File exceeds size limit");
    Ok(data)
}

enum Source {
    Local(PathBuf),
    Https(Url),
}
impl Source {
    fn parse(input: &str) -> Result<Self> {
        if !input.contains("://") {
            return Ok(Self::Local(PathBuf::from(input)));
        }
        let u = Url::parse(input)?;
        ensure!(
            u.scheme() == "https"
                && u.host().is_some()
                && u.username().is_empty()
                && u.password().is_none()
                && u.query().is_none()
                && u.fragment().is_none(),
            "Expected a local file or HTTPS release manifest"
        );
        Ok(Self::Https(u))
    }
    fn reader(&self, artifact: Option<&str>) -> Result<Box<dyn Read>> {
        match self {
            Self::Local(path) => {
                let path = artifact.map_or_else(|| path.clone(), |s| path.with_file_name(s));
                ensure!(
                    fs::metadata(&path)?.is_file(),
                    "Expected regular release file"
                );
                Ok(Box::new(File::open(path)?))
            }
            Self::Https(url) => {
                let (url, whole) = match artifact {
                    None => (url.clone(), Some(PATIENCE)),
                    Some(s) => (url.join(s)?, None),
                };
                Ok(Box::new(get(client(PATIENCE), url, whole)?))
            }
        }
    }
}

fn client(patience: Duration) -> ClientBuilder {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        // A blocking client counts this for each wait, first for the answer and then for every read.
        .timeout(patience)
        .https_only(true)
        .redirect(Policy::limited(REDIRECTS))
        .referer(false)
        .user_agent("ruca-updater")
}

/// Asks for `url`, whose whole answer has to come within `whole`, if that is given.
fn get(client: ClientBuilder, url: Url, whole: Option<Duration>) -> Result<Body> {
    let mut request = client.build()?.get(url);
    if let Some(whole) = whole {
        request = request.timeout(whole);
    }
    let response = request.send().map_err(|e| {
        // An address a redirect leads to can carry a key, so it is not shown.
        if e.is_redirect() {
            anyhow!("The release server redirects too often, or to an address without HTTPS")
        } else {
            Error::from(e.without_url()).context("Could not reach the release server")
        }
    })?;
    ensure!(
        response.status().is_success(),
        "Release server returned HTTP {}",
        response.status().as_u16()
    );
    Ok(Body(response))
}

/// What a server sends, and in plain words why nothing more comes.
struct Body(Response);
impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).map_err(|e| {
            let late = e
                .get_ref()
                .and_then(|e| e.downcast_ref::<reqwest::Error>())
                .is_some_and(reqwest::Error::is_timeout);
            io::Error::other(if late {
                "The release server stopped sending"
            } else {
                "The connection to the release server broke off"
            })
        })
    }
}

/// Where a released build looks for newer ones, and the public key that must have signed them.
/// Both are given when it is built (docs/releasing.md). A build without them asks nobody.
const BUILT_IN: Option<(&str, &str)> = built_in(
    option_env!("RUCA_BUILD_UPDATE_FEED"),
    option_env!("RUCA_BUILD_UPDATE_KEY"),
);

/// What is wrong here stops the build, not the updates of everyone who installed it.
const fn built_in(
    feed: Option<&'static str>,
    key: Option<&'static str>,
) -> Option<(&'static str, &'static str)> {
    let feed = if let Some(feed) = feed { feed } else { "" };
    let key = if let Some(key) = key { key } else { "" };
    assert!(
        feed.is_empty() == key.is_empty(),
        "Set RUCA_BUILD_UPDATE_FEED and RUCA_BUILD_UPDATE_KEY, or neither"
    );
    if feed.is_empty() {
        return None;
    }
    assert!(
        matches!(
            feed.as_bytes(),
            [b'h', b't', b't', b'p', b's', b':', b'/', b'/', _, ..]
        ),
        "RUCA_BUILD_UPDATE_FEED must be an https:// address"
    );
    let mut at = 0;
    while at < feed.len() {
        assert!(
            !matches!(feed.as_bytes()[at], b'?' | b'#'),
            "RUCA_BUILD_UPDATE_FEED must end with the file, without ? or #"
        );
        at += 1;
    }
    assert!(
        key.len() == 44,
        "RUCA_BUILD_UPDATE_KEY must be the public key itself, in base64"
    );
    Some((feed, key))
}

/// Who may tell this app about a newer one.
pub struct Publisher {
    feed: OsString,
    key: Key,
}
enum Key {
    BuiltIn(&'static str),
    File(PathBuf),
}
impl Publisher {
    /// The source of the build, or else the one an administrator set in variables.
    pub fn configured() -> Option<Self> {
        Self::choose(BUILT_IN, |name| std::env::var_os(name))
    }
    /// Only a release source and key fixed by the builder can authorize
    /// a background download or an installation from the desktop.
    pub fn built_in() -> Option<Self> {
        Self::choose(BUILT_IN, |_| None)
    }

    /// A build with a source of its own reads no variable: one from a project, a login script or
    /// another program must not decide whose installer is offered as verified.
    fn choose(
        built_in: Option<(&str, &'static str)>,
        variable: impl Fn(&str) -> Option<OsString>,
    ) -> Option<Self> {
        if let Some((feed, key)) = built_in {
            return Some(Self {
                feed: feed.into(),
                key: Key::BuiltIn(key),
            });
        }
        let either = |new, old| variable(new).or_else(|| variable(old));
        Some(Self {
            feed: either("RUCA_UPDATE_FEED", "ORCA_UPDATE_FEED")?,
            key: Key::File(either("RUCA_UPDATE_PUBLIC_KEY", "ORCA_UPDATE_PUBLIC_KEY")?.into()),
        })
    }
    pub fn check(&self) -> Result<Update> {
        let feed = self.feed.to_str().context("Invalid feed location")?;
        match &self.key {
            Key::BuiltIn(key) => Update::verified(Source::parse(feed)?, key, false, &target()),
            Key::File(file) => Update::check(feed, file),
        }
    }
}

/// A download that another thread may end. What has arrived goes with it.
#[derive(Default)]
pub struct Download {
    /// Whether the installer was saved. Decided once: by `cancel`, or by the download at its end.
    saved: OnceLock<bool>,
    file: Mutex<Option<TempPath>>,
}
impl Download {
    /// Ends the download, without waiting for anything. False when it is too late: the installer
    /// is saved.
    pub fn cancel(&self) -> bool {
        self.saved.set(false).is_ok()
    }
    /// Removes what has arrived of a download that was cancelled or failed. This can wait for the
    /// disk.
    pub fn remove(&self) {
        drop(self.file.lock().unwrap().take());
    }
    fn start(&self, directory: &Path) -> Result<File> {
        let mut file = self.file.lock().unwrap();
        ensure!(self.saved.get().is_none(), CANCELLED);
        let (open, path) = tempfile::Builder::new()
            .prefix(".ruca-download-")
            .tempfile_in(directory)?
            .into_parts();
        *file = Some(path);
        Ok(open)
    }
    fn finish(&self, to: &Path) -> Result<()> {
        ensure!(self.saved.set(true).is_ok(), CANCELLED);
        let file = self.file.lock().unwrap().take();
        file.context(CANCELLED)?.persist_noclobber(to).map_err(|e| {
            let exists = e.error.kind() == io::ErrorKind::AlreadyExists;
            // exFAT on macOS, for one, cannot rename without the risk of replacing a file.
            Error::from(e.error).context(if exists { EXISTS } else { UNNAMED })
        })
    }
}
/// Writes for as long as the download goes on.
struct Arriving<'a>(File, &'a Download);
impl Write for Arriving<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.1.saved.get().is_some() {
            return Err(io::Error::other(CANCELLED));
        }
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub struct Update {
    source: Source,
    version: Version,
    artifact: Artifact,
    available: bool,
    publisher: String,
    // The installed Linux helper authenticates the release independently.
    #[cfg(target_os = "linux")]
    signed_manifest: Vec<u8>,
}

impl Update {
    /// Only an update verified with this binary's own publisher key may
    /// proceed from a download to installation inside the application.
    pub fn signed_by_builder(&self) -> bool {
        BUILT_IN.is_some_and(|(_, key)| {
            STANDARD.decode(key).is_ok_and(|public| {
                self.publisher == hex::encode(digest::digest(&digest::SHA256, &public))
            })
        })
    }

    pub fn available(&self) -> bool {
        self.available
    }
    pub fn version(&self) -> &Version {
        &self.version
    }
    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }
    pub fn check(feed: &str, key: &Path) -> Result<Self> {
        Self::verified(Source::parse(feed)?, &read_key(key)?, false, &target())
    }
    pub fn check_runtime(feed: &str, key: &Path) -> Result<Self> {
        Self::verified(Source::parse(feed)?, &read_key(key)?, true, &target())
    }
    fn verified(source: Source, key: &str, runtime: bool, platform: &str) -> Result<Self> {
        let manifest = bounded(source.reader(None)?, MAX_MANIFEST)?;
        Self::from_manifest(source, key, runtime, platform, manifest)
    }

    fn from_manifest(
        source: Source,
        key: &str,
        runtime: bool,
        platform: &str,
        manifest: Vec<u8>,
    ) -> Result<Self> {
        let public = STANDARD.decode(key.trim())?;
        let signed: Signed = serde_json::from_slice(&manifest)?;
        let payload = STANDARD.decode(signed.payload)?;
        signature::UnparsedPublicKey::new(&signature::ED25519, &public)
            .verify(&payload, &STANDARD.decode(signed.signature)?)
            .map_err(|_| anyhow!("Publisher signature verification failed"))?;
        let mut release: Release = serde_json::from_slice(&payload)?;
        let artifact = release
            .artifacts
            .remove(platform)
            .context("No installer for this operating system and architecture")?;
        ensure!(
            (if runtime {
                artifact.file == runtime::platform_filename(&release.version, platform)?
            } else {
                valid_name(&artifact.file)
            }) && artifact.sha256.len() == 64
                && artifact.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                && (1..=MAX_RELEASE).contains(&artifact.size),
            "Invalid signed artifact description"
        );
        let available = release.version > Version::parse(env!("CARGO_PKG_VERSION"))?;
        Ok(Self {
            #[cfg(target_os = "linux")]
            signed_manifest: manifest,
            publisher: hex::encode(digest::digest(&digest::SHA256, &public)),
            source,
            version: release.version,
            artifact,
            available,
        })
    }
    pub fn download(&self, directory: &Path, download: &Download) -> Result<PathBuf> {
        ensure!(self.available, "This installation is already current");
        self.download_verified(directory, download)
    }
    fn download_verified(&self, directory: &Path, download: &Download) -> Result<PathBuf> {
        let path = directory.join(&self.artifact.file);
        // Known before a long download, not only at its end.
        ensure!(fs::symlink_metadata(&path).is_err(), EXISTS);
        let body = self.source.reader(Some(&self.artifact.file))?;
        self.store(body, &path, download)?;
        Ok(path)
    }
    fn copy_verified(&self, body: impl Read, out: &mut impl Write) -> Result<()> {
        let (size, hash) = copy_hash(&mut body.take(self.artifact.size + 1), out)?;
        ensure!(
            size == self.artifact.size && hash.eq_ignore_ascii_case(&self.artifact.sha256),
            "Installer checksum or size mismatch"
        );
        Ok(())
    }

    /// Give a local extractor the verified bytes on an anonymous file descriptor.
    /// The extractor never reopens the user-visible staging path.
    #[cfg(target_os = "macos")]
    pub fn verified_snapshot(&self, source: &Path) -> Result<File> {
        use std::{io::Seek, os::unix::fs::MetadataExt};
        let file = File::open(source)?;
        ensure!(file.metadata()?.is_file(), "Expected a regular installer");
        let mut snapshot = tempfile::tempfile()?;
        ensure!(
            snapshot.metadata()?.nlink() == 0,
            "Cannot obtain an anonymous installer copy"
        );
        self.copy_verified(file, &mut snapshot)?;
        snapshot.rewind()?;
        Ok(snapshot)
    }

    /// Gives what `body` holds the name `path` once it is what the publisher signed. Until then it
    /// has a hidden name beside it, and nothing of it stays if it is not.
    fn store(&self, body: impl Read, path: &Path, download: &Download) -> Result<()> {
        let directory = path.parent().context("Expected a folder")?;
        let saved = download.start(directory).and_then(|file| {
            let mut out = Arriving(file, download);
            self.copy_verified(body, &mut out)?;
            out.0.sync_all()?;
            download.finish(path)
        });
        if saved.is_err() {
            download.remove();
        }
        saved
    }
}
fn read_key(file: &Path) -> Result<String> {
    Ok(String::from_utf8(bounded(File::open(file)?, 1024)?)?)
}
fn copy_hash(input: &mut impl Read, out: &mut impl Write) -> Result<(u64, String)> {
    let mut h = digest::Context::new(&digest::SHA256);
    let mut bytes = [0; 64 * 1024];
    let mut total = 0;
    loop {
        let n = input.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        h.update(&bytes[..n]);
        out.write_all(&bytes[..n])?;
        total += n as u64;
    }
    Ok((total, hex::encode(h.finish())))
}

pub fn describe(path: &Path) -> Result<Artifact> {
    let file = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| {
            valid_name(s)
                || (s.len() <= 170
                    && s.starts_with("ruca-backend-")
                    && (s.ends_with(".tar.gz") || s.ends_with(".zip"))
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)))
        })
        .context("Expected a ruca installer filename")?
        .to_owned();
    let f = File::open(path)?;
    ensure!(f.metadata()?.is_file(), "Expected a regular installer file");
    let (size, sha256) = copy_hash(&mut f.take(MAX_RELEASE + 1), &mut io::sink())?;
    ensure!(
        (1..=MAX_RELEASE).contains(&size),
        "Unsupported installer size"
    );
    Ok(Artifact { file, sha256, size })
}

pub fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    Ok(())
}

pub fn sign(release: &Release, key: &Ed25519KeyPair) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(release)?;
    let signed = Signed {
        signature: STANDARD.encode(key.sign(&payload)),
        payload: STANDARD.encode(payload),
    };
    Ok(serde_json::to_vec(&signed)?)
}
