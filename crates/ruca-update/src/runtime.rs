//! Side-by-side installation of the native backend bundle. A single state file selects a complete version.
mod archive;
pub mod guest;
pub mod paired;
use crate::{Download, Update, bounded, copy_hash};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, tempdir_in};
use uuid::Uuid;

const TOOLS: [&str; 10] = [
    "ruca",
    "ruca-host",
    "ruca-remote",
    "ruca-session",
    "ruca-update",
    "ruca-connector-wake",
    "ruca-push-gateway",
    "ruca-relay-edge",
    "ruca-relay-ingress",
    "ruca-relay-fence-broker",
];
fn expected_names(windows: bool) -> BTreeSet<String> {
    TOOLS
        .iter()
        .map(|n| format!("{n}{}", if windows { ".exe" } else { "" }))
        .chain(std::iter::once("LICENSE".to_owned()))
        .collect()
}
fn package_base(version: &Version) -> Result<String> {
    platform_base(version, &crate::target())
}
fn platform_base(version: &Version, platform: &str) -> Result<String> {
    let suffix = match platform {
        "linux-aarch64" => "linux-arm64",
        "linux-x86_64" => "linux-x64",
        "macos-aarch64" => "macos-arm64",
        "macos-x86_64" => "macos-x64",
        "windows-x86_64" => "windows-x64",
        _ => bail!("Unsupported backend platform"),
    };
    Ok(format!("ruca-backend-{version}-{suffix}"))
}
pub(super) fn platform_filename(version: &Version, platform: &str) -> Result<String> {
    let base = platform_base(version, platform)?;
    let suffix = if platform == "windows-x86_64" {
        ".zip"
    } else {
        ".tar.gz"
    };
    Ok(format!("{base}{suffix}"))
}
pub(super) fn filename(version: &Version) -> Result<String> {
    platform_filename(version, &crate::target())
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct FileInfo {
    size: u64,
    sha256: String,
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ReleaseId {
    version: Version,
    archive_sha256: String,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Slot {
    id: Uuid,
    release: ReleaseId,
    files: BTreeMap<String, FileInfo>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    publisher: String,
    active: Slot,
    previous: Option<Slot>,
    highest: ReleaseId,
}

pub struct Runtime {
    root: PathBuf,
    _lock: File,
}
fn regular(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_file(), "Expected a regular managed file");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(m.file_attributes() & 0x400 == 0, "Unexpected reparse point");
    }
    Ok(())
}
fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl Runtime {
    pub fn open(root: &Path, create: bool) -> Result<Self> {
        Self::open_locked(root, create, true)
    }
    /// A paired request must not outlive a busy owner's runtime command.
    pub fn try_open(root: &Path) -> Result<Self> {
        Self::open_locked(root, false, false)
    }
    fn open_locked(root: &Path, create: bool, wait: bool) -> Result<Self> {
        let root = std::path::absolute(root)?;
        if !create {
            ensure!(root.is_dir(), "Unknown managed runtime root");
        }
        let root = ruca_sessions::owner_directory(&root)?;
        let lock = root.join("runtime.lock");
        let lock = match File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                regular(&lock)?;
                File::options().read(true).write(true).open(&lock)?
            }
            Err(e) => return Err(e.into()),
        };
        if wait {
            lock.lock()?;
        } else {
            lock.try_lock().map_err(io::Error::from)?;
        }
        Ok(Self { root, _lock: lock })
    }
    fn state(&self) -> Result<Option<State>> {
        let p = self.root.join("runtime.json");
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => {
                other?;
            }
        }
        regular(&p)?;
        Ok(Some(serde_json::from_slice(&bounded(
            File::open(p)?,
            32 * 1024,
        )?)?))
    }
    fn required(&self) -> Result<State> {
        self.state()?
            .context("No managed runtime has been installed")
    }
    fn save(&self, state: &State) -> Result<()> {
        let mut tmp = NamedTempFile::new_in(&self.root)?;
        tmp.write_all(&serde_json::to_vec(state)?)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.root.join("runtime.json"))?;
        sync_dir(&self.root)
    }
    fn directory(&self, slot: &Slot) -> PathBuf {
        self.root.join("versions").join(slot.id.to_string())
    }
    fn verify(&self, slot: &Slot) -> Result<()> {
        let versions = self.root.join("versions");
        for p in [&versions, &self.directory(slot)] {
            let metadata = fs::symlink_metadata(p)?;
            ensure!(metadata.is_dir(), "Missing or replaced managed directory");
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    metadata.file_attributes() & 0x400 == 0,
                    "Unexpected directory reparse point"
                );
            }
        }
        let dir = self.directory(slot);
        let expected = expected_names(cfg!(windows));
        ensure!(
            slot.files.keys().eq(expected.iter()),
            "Incomplete managed file receipt"
        );
        let mut remaining = expected;
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("Unexpected managed filename"))?;
            ensure!(
                remaining.remove(&name),
                "Unexpected file in managed runtime"
            );
            let p = item.path();
            regular(&p)?;
            let file = File::open(p)?;
            let f = &slot.files[&name];
            ensure!(
                f.size > 0 && f.size <= 256 * 1024 * 1024 && file.metadata()?.len() == f.size,
                "Managed file size mismatch: {name}"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                ensure!(
                    file.metadata()?.permissions().mode() & 0o7777
                        == if name == "LICENSE" { 0o600 } else { 0o700 },
                    "Managed file mode changed: {name}"
                );
            }
            let (size, digest) = copy_hash(&mut file.take(f.size + 1), &mut io::sink())?;
            ensure!(
                size == f.size && digest == f.sha256,
                "Managed file hash mismatch: {name}"
            );
        }
        ensure!(remaining.is_empty(), "Missing managed file");
        Ok(())
    }
    fn view(&self, state: &State, healthy: bool) -> Value {
        json!({"active":state.active.release.version,"activeDirectory":self.directory(&state.active),"archiveSha256":state.active.release.archive_sha256,
           "previous":state.previous.as_ref().map(|s|&s.release.version),"highest":state.highest.version,"publisherSha256":state.publisher,"healthy":healthy})
    }
    pub fn status(&self) -> Result<Value> {
        let state = self.required()?;
        let healthy = self.verify(&state.active).is_ok();
        Ok(self.view(&state, healthy))
    }
    pub fn tool(&self, name: &str) -> Result<PathBuf> {
        ensure!(TOOLS.contains(&name), "Unknown managed backend executable");
        let state = self.required()?;
        self.verify(&state.active)?;
        Ok(self
            .directory(&state.active)
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
    }
    fn release(update: &Update) -> Result<ReleaseId> {
        ensure!(
            update.artifact.file == filename(&update.version)?,
            "Expected a signed native ruca backend package"
        );
        Ok(ReleaseId {
            version: update.version.clone(),
            archive_sha256: update.artifact.sha256.to_ascii_lowercase(),
        })
    }
    fn stage(&self, update: &Update, release: ReleaseId) -> Result<Slot> {
        let download = tempdir_in(&self.root)?;
        let archive = update.download_verified(download.path(), &Download::default())?;
        let versions = ruca_sessions::owner_directory(&self.root.join("versions"))?;
        let stage = tempdir_in(&versions)?;
        let files = archive::extract(
            &archive,
            stage.path(),
            &package_base(&release.version)?,
            cfg!(windows),
        )?;
        sync_dir(stage.path())?;
        let slot = Slot {
            id: Uuid::new_v4(),
            release,
            files,
        };
        fs::rename(stage.path(), self.directory(&slot))?;
        sync_dir(&versions)?;
        self.verify(&slot)?;
        Ok(slot)
    }
    pub fn install(&self, update: &Update) -> Result<Value> {
        let release = Self::release(update)?;
        if let Some(state) = self.state()? {
            ensure!(
                state.publisher == update.publisher && state.active.release == release,
                "A managed runtime is already installed; use runtime update"
            );
            self.verify(&state.active)?;
            return Ok(self.view(&state, true));
        }
        let slot = self.stage(update, release.clone())?;
        let state = State {
            publisher: update.publisher.clone(),
            active: slot,
            previous: None,
            highest: release,
        };
        self.save(&state)?;
        Ok(self.view(&state, true))
    }
    pub fn update(&self, update: &Update) -> Result<Value> {
        let release = Self::release(update)?;
        let mut state = self.required()?;
        ensure!(
            state.publisher == update.publisher,
            "Different managed runtime publisher"
        );
        self.verify(&state.active)
            .context("Active runtime is damaged; use recover or rollback")?;
        if state.active.release == release {
            return Ok(self.view(&state, true));
        }
        ensure!(
            release
                .version
                .cmp_precedence(&state.active.release.version)
                == Ordering::Greater
                && (release.version.cmp_precedence(&state.highest.version) == Ordering::Greater
                    || release == state.highest),
            "Update must advance to a newer signed release"
        );
        let next = self.stage(update, release.clone())?;
        state.previous = Some(std::mem::replace(&mut state.active, next));
        state.highest = release;
        self.save(&state)?;
        Ok(self.view(&state, true))
    }
    pub fn rollback(&self) -> Result<Value> {
        let mut state = self.required()?;
        let Some(prior) = state.previous.take() else {
            ensure!(
                state.active.release != state.highest,
                "No previous runtime is available"
            );
            self.verify(&state.active)?;
            return Ok(self.view(&state, true));
        };
        self.verify(&prior)
            .context("Previous runtime failed verification")?;
        state.active = prior;
        self.save(&state)?;
        Ok(self.view(&state, true))
    }
    pub fn recover(&self, update: &Update) -> Result<Value> {
        let release = Self::release(update)?;
        let mut state = self.required()?;
        ensure!(
            state.publisher == update.publisher && state.active.release == release,
            "Recovery requires the exact selected release and publisher"
        );
        if self.verify(&state.active).is_err() {
            state.active = self.stage(update, release)?;
            self.save(&state)?;
        }
        Ok(self.view(&state, true))
    }
}
