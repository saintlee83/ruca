//! Verification and local staging of signed platform installers.
pub mod runtime;
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{blocking::Client, redirect::Policy};
use ring::{
    digest,
    signature::{self, Ed25519KeyPair},
};
pub use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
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
        && [".pkg", ".exe", ".msi", ".deb", ".zip"]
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
                let url = match artifact {
                    None => url.clone(),
                    Some(s) => url.join(s)?,
                };
                let _ = rustls::crypto::ring::default_provider().install_default();
                let c = Client::builder()
                    .timeout(Duration::from_secs(180))
                    .redirect(Policy::none())
                    .user_agent("ruca-updater")
                    .build()?;
                let response = c.get(url).send()?;
                ensure!(
                    response.status().is_success(),
                    "Release server returned HTTP {}",
                    response.status().as_u16()
                );
                Ok(Box::new(response))
            }
        }
    }
}

pub struct Update {
    source: Source,
    version: Version,
    artifact: Artifact,
    available: bool,
    publisher: String,
}

impl Update {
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
        Self::verified(Source::parse(feed)?, key, false, &target())
    }
    pub fn check_runtime(feed: &str, key: &Path) -> Result<Self> {
        Self::verified(Source::parse(feed)?, key, true, &target())
    }
    fn verified(source: Source, key: &Path, runtime: bool, platform: &str) -> Result<Self> {
        let raw = bounded(File::open(key)?, 1024)?;
        let public = STANDARD.decode(std::str::from_utf8(&raw)?.trim())?;
        let signed: Signed = serde_json::from_slice(&bounded(source.reader(None)?, MAX_MANIFEST)?)?;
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
            publisher: hex::encode(digest::digest(&digest::SHA256, &public)),
            source,
            version: release.version,
            artifact,
            available,
        })
    }
    pub fn download(&self, directory: &Path) -> Result<PathBuf> {
        ensure!(self.available, "This installation is already current");
        self.download_verified(directory)
    }
    fn download_verified(&self, directory: &Path) -> Result<PathBuf> {
        let mut tmp = NamedTempFile::new_in(directory)?;
        let mut body = self
            .source
            .reader(Some(&self.artifact.file))?
            .take(self.artifact.size + 1);
        let (size, hash) = copy_hash(&mut body, &mut tmp)?;
        ensure!(
            size == self.artifact.size && hash.eq_ignore_ascii_case(&self.artifact.sha256),
            "Installer checksum or size mismatch"
        );
        tmp.as_file().sync_all()?;
        let path = directory.join(&self.artifact.file);
        tmp.persist_noclobber(&path)
            .context("Choose a directory without an existing installer of this name")?;
        Ok(path)
    }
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
