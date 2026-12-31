//! A review is valid only in the current window, during the lifetime of
//! the requesting connection, for the original registration and checkout.
//! Neither the acknowledgment nor the final decision contains the address.
use super::{REQUESTS, read, write};
use crate::{Uuid, control, owner_directory};
use ruca_workspace::{Project, Store, canonical_path, redact};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use url::Url;

pub const TTL: Duration = Duration::from_secs(60);
pub const SUBMITTED: &str = "Submitted for local browser review.";
const PRIVATE: &str = "The browser request is no longer available.";
pub const BAD_ADDRESS: &str = "Use an HTTPS web address without credentials or hidden characters.";

fn invalid() -> io::Error {
    io::Error::other(PRIVATE)
}

/// Check this at both ends of the local IPC. No guessing schemes, searching
/// for words, following redirects or probing a site before the decision.
pub fn address(raw: &str) -> Result<Url, &'static str> {
    if raw.len() > 4096
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(BAD_ADDRESS);
    }
    let (scheme, rest) = raw.split_once("://").ok_or(BAD_ADDRESS)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains(['@', '%'])
    {
        return Err(BAD_ADDRESS);
    }
    let url = Url::parse(raw).map_err(|_| BAD_ADDRESS)?;
    let host = url.host_str().ok_or(BAD_ADDRESS)?;
    // WebView2 maps the private workspace scheme to this HTTPS origin.
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || host.trim_end_matches('.') == "ruca-file.workspace"
        || url.as_str().len() > 4096
        || redact::shown(raw) != raw
    {
        return Err(BAD_ADDRESS);
    }
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map_err(|_| BAD_ADDRESS)?;
    if decoded.chars().any(char::is_control) || redact::shown(&decoded) != decoded {
        return Err(BAD_ADDRESS);
    }
    Ok(url)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Opened,
    Declined,
    Invalidated,
    Expired,
    Failed,
}

/// This object is kept by the socket, never by a detached blocking job.
/// Closing the socket releases the lock even during a slow IPC call.
pub struct Permit {
    file: tempfile::NamedTempFile,
    token: Uuid,
    until: Instant,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Proposal {
    pub request_id: Uuid,
    pub worktree: PathBuf,
    pub requested_path: PathBuf,
    pub project: Project,
    pub url: Option<String>,
    registration: String,
    identity: Vec<u8>,
    issued: SystemTime,
    token: Uuid,
}

// Command derives Debug. Do not expose the proposed URL, workspace or token.
impl fmt::Debug for Proposal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Proposal { private }")
    }
}

impl Permit {
    /// The caller holds the original host grant while capturing these values.
    pub fn issue(
        store: &Store,
        project: &Project,
        worktree: &Path,
        directory: &File,
        request_id: Uuid,
        url: Option<String>,
    ) -> io::Result<(Self, Proposal)> {
        if !super::running(store.profile_dir())? {
            return Err(invalid());
        }
        let registration = store
            .repo_settings_registration(project)?
            .ok_or_else(invalid)?;
        let identity = control::file_id(directory)?.to_vec();
        let requests = owner_directory(&store.profile_dir().join(REQUESTS))?;
        let token = Uuid::new_v4();
        let file = tempfile::Builder::new()
            .prefix(&token.to_string())
            .suffix(".browser")
            .rand_bytes(0)
            .tempfile_in(requests)?;
        file.as_file().try_lock().map_err(|_| invalid())?;
        let proposal = Proposal {
            project: project.clone(),
            worktree: canonical_path(worktree)?,
            requested_path: worktree.to_owned(),
            request_id,
            url,
            registration,
            identity,
            token,
            issued: SystemTime::now(),
        };
        proposal.target()?;
        Ok((
            Self {
                file,
                token,
                until: Instant::now() + TTL,
            },
            proposal,
        ))
    }

    pub fn receiver(&self) -> Receiver {
        Receiver {
            lock: self.file.path().to_owned(),
            result: self
                .file
                .path()
                .with_file_name(format!("{}.reply", self.token)),
            until: self.until,
        }
    }
}

/// Carries no lock. A worker can wait for the final reply without prolonging
/// the permit or needing the address.
pub struct Receiver {
    lock: PathBuf,
    result: PathBuf,
    until: Instant,
}

impl Receiver {
    pub fn wait(self) -> io::Result<Decision> {
        loop {
            match read(&self.result) {
                Ok(bytes) => {
                    let _ = fs::remove_file(&self.result);
                    return serde_json::from_slice(&bytes).map_err(io::Error::from);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            if Instant::now() >= self.until {
                return Ok(Decision::Expired);
            }
            if !live(&self.lock) {
                return Ok(Decision::Invalidated);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn live(lock: &Path) -> bool {
    fs::symlink_metadata(lock).is_ok_and(|m| m.is_file())
        && File::open(lock)
            .is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
}

impl Proposal {
    pub fn target(&self) -> io::Result<Option<Url>> {
        if self.request_id.get_version_num() != 4
            || self.request_id.get_variant() != uuid::Variant::RFC4122
        {
            return Err(invalid());
        }
        self.url
            .as_deref()
            .map(address)
            .transpose()
            .map_err(|_| invalid())
    }

    pub fn remaining(&self, window_started: SystemTime) -> Option<Duration> {
        if self.issued < window_started {
            return None;
        }
        TTL.checked_sub(self.issued.elapsed().ok()?)
            .filter(|left| !left.is_zero())
    }

    pub fn connected(&self, requests: &Path) -> bool {
        live(&requests.join(format!("{}.browser", self.token)))
    }

    pub fn matches_directory(&self, directory: &File) -> bool {
        control::file_id(directory).is_ok_and(|id| id.as_slice() == self.identity)
    }

    /// An external rename need not take the catalog lock. Confirm that
    /// the directory at this path still matches the host's pinned handle.
    pub fn current_checkout(&self) -> bool {
        canonical_path(&self.requested_path).is_ok_and(|path| path == self.worktree)
            && control::open_directory(&self.worktree).is_ok_and(|dir| self.matches_directory(&dir))
    }

    /// Validate before review and again after the user chooses Open. Hold
    /// the catalog registration until the window has installed the new tab.
    pub fn verify(&self, store: &Store) -> io::Result<File> {
        self.target()?;
        if !self.worktree.is_absolute()
            || !self.requested_path.is_absolute()
            || !self.project.path.is_absolute()
            || self.remaining(SystemTime::UNIX_EPOCH).is_none()
            || !self.connected(&store.profile_dir().join(REQUESTS))
        {
            return Err(invalid());
        }
        let registered = store.get(&self.project.path)?;
        if registered.path != self.project.path || registered.kind != self.project.kind {
            return Err(invalid());
        }
        let guard = store
            .hold_repo_settings_grant(&registered, &self.registration)?
            .ok_or_else(invalid)?;
        let active = store.workspaces(&registered, false)?;
        if !active.iter().any(|w| w.path == self.worktree) || !self.current_checkout() {
            return Err(invalid());
        }
        Ok(guard)
    }

    /// The token is local and random. It cannot be chosen by the remote peer.
    pub fn finish(&self, requests: &Path, decision: Decision) -> io::Result<()> {
        if !self.connected(requests) {
            return Err(invalid());
        }
        let result = requests.join(format!("{}.reply", self.token));
        write(requests, &result, &serde_json::to_vec(&decision)?)
    }
}

#[cfg(test)]
mod tests;
