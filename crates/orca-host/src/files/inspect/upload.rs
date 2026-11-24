//! A stage belongs to its authenticated socket. Dropping the socket closes the private file.
use super::{Scope, nested, parts};
use crate::{
    Host,
    files::{DENIED, Fault, INVALID, UNREADABLE, create},
    shares::Share,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use cap_std::fs::Dir;
use orca_transport::catalog::{UPLOAD_CHUNK_BYTES, UPLOAD_MAX_BYTES};
use ring::digest::{Context, SHA256};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Seek, Write},
    time::{Duration, Instant},
};
use tokio::sync::OwnedSemaphorePermit;
use uuid::Uuid;

const UNKNOWN: Fault = (
    "unknown_save",
    "This connection has no active upload with that ID",
);
const BUSY: Fault = (
    "upload_busy",
    "The upload limit was reached. Finish or abort a current upload",
);
const OFFSET: Fault = (
    "upload_offset",
    "Send the next chunk at the accepted byte count",
);
const INCOMPLETE: Fault = (
    "upload_incomplete",
    "The accepted byte count differs from totalBytes",
);
const HASH: Fault = (
    "upload_hash_mismatch",
    "The supplied SHA-256 differs from the uploaded bytes",
);

struct Upload {
    id: Uuid,
    share_id: String,
    path: String,
    parent: Dir,
    file: File,
    size: u64,
    received: u64,
    hash: Context,
    touched: Instant,
    _slot: OwnedSemaphorePermit,
}

#[derive(Default)]
pub(crate) struct Session(Option<Upload>);

fn scope<'a>(host: &'a Host, share: &'a Share) -> Result<Scope<'a>, Fault> {
    create::check_root(share)?;
    Ok(Scope {
        share,
        nested: nested(share, &host.store)?,
        protected: &host.upload_protected,
    })
}

impl Session {
    pub fn expire(&mut self) {
        if self
            .0
            .as_ref()
            .is_some_and(|u| u.touched.elapsed() >= Duration::from_secs(60))
        {
            self.0 = None;
        }
    }

    pub fn request(&mut self, host: &Host, method: &str, params: &Value) -> Result<Value, Fault> {
        self.expire();
        if method == "files.saveBegin" {
            if self.0.is_some() {
                return Err(BUSY);
            }
            if params
                .get("expectedExecutionHostId")
                .is_some_and(|v| v != "local")
                || params.get("expectedSshTargetId").is_some()
                || params.get("expectedSshConnectionGeneration").is_some()
                || params.get("followSymlinks").is_some_and(|v| v != false)
            {
                return Err(INVALID);
            }
            let size = params["totalBytes"]
                .as_u64()
                .filter(|n| *n <= UPLOAD_MAX_BYTES)
                .ok_or(INVALID)?;
            let selector = params["worktree"].as_str().ok_or(INVALID)?;
            let share = host
                .uploads
                .0
                .iter()
                .find(|s| s.matches(selector))
                .ok_or(DENIED)?;
            let path = params["relativePath"].as_str().ok_or(INVALID)?;
            let names = parts(path)?;
            // A new upload must not introduce hidden configuration or credentials.
            if names.iter().any(|part| part.starts_with('.')) {
                return Err(DENIED);
            }
            let (name, parents) = names.split_last().ok_or(INVALID)?;
            let parent = scope(host, share)?.directory(parents)?.ok_or(UNREADABLE)?;
            match parent.symlink_metadata(name) {
                Ok(_) => return Err(create::creation_fault(io::ErrorKind::AlreadyExists.into())),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(_) => return Err(UNREADABLE),
            }
            let slot = host
                .upload_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| BUSY)?;
            let id = Uuid::new_v4();
            self.0 = Some(Upload {
                id,
                share_id: share.id.clone(),
                path: path.into(),
                parent,
                file: tempfile::tempfile().map_err(|_| UNREADABLE)?,
                size,
                received: 0,
                hash: Context::new(&SHA256),
                touched: Instant::now(),
                _slot: slot,
            });
            return Ok(json!({"saveId":id}));
        }
        let id: Uuid = params["saveId"]
            .as_str()
            .ok_or(INVALID)?
            .parse()
            .map_err(|_| INVALID)?;
        let stage = self.0.as_mut().filter(|u| u.id == id).ok_or(UNKNOWN)?;
        match method {
            "files.saveAbort" => {
                self.0 = None;
                Ok(json!({"ok":true}))
            }
            "files.saveChunk" => {
                let offset = params["offset"].as_u64().ok_or(INVALID)?;
                if offset != stage.received {
                    return Err(OFFSET);
                }
                let encoded = params["contentBase64"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= UPLOAD_CHUNK_BYTES.div_ceil(3) * 4)
                    .ok_or(INVALID)?;
                let bytes = STANDARD
                    .decode(encoded)
                    .or_else(|_| STANDARD_NO_PAD.decode(encoded))
                    .map_err(|_| INVALID)?;
                if bytes.len() > UPLOAD_CHUNK_BYTES
                    || stage.received + bytes.len() as u64 > stage.size
                {
                    return Err(INVALID);
                }
                // A short write may leave bytes in the anonymous file. Discard the stage on error.
                if stage.file.write_all(&bytes).is_err() {
                    self.0 = None;
                    return Err(UNREADABLE);
                }
                stage.received += bytes.len() as u64;
                stage.hash.update(&bytes);
                stage.touched = Instant::now();
                Ok(json!({"ok":true, "bytesReceived":stage.received}))
            }
            "files.saveCommit" => {
                if params.get("diskPrecondition").is_some() {
                    return Err(INVALID);
                }
                if stage.received != stage.size {
                    return Err(INCOMPLETE);
                }
                let digest: String = stage
                    .hash
                    .clone()
                    .finish()
                    .as_ref()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if let Some(expected) = params.get("expectedSha256") {
                    if expected.as_str().is_none_or(|s| {
                        s.len() != 64
                            || !s
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    }) {
                        return Err(INVALID);
                    }
                    if expected != &digest {
                        return Err(HASH);
                    }
                }
                let share = host
                    .uploads
                    .0
                    .iter()
                    .find(|s| s.id == stage.share_id)
                    .ok_or(DENIED)?;
                let names = parts(&stage.path)?;
                let (leaf, parents) = names.split_last().ok_or(INVALID)?;
                let recheck = || scope(host, share)?.validate_dir(parents, &stage.parent);
                recheck()?;
                stage.file.rewind().map_err(|_| UNREADABLE)?;
                create::publish(
                    &stage.parent,
                    leaf,
                    |mut to| {
                        let n = io::copy(&mut stage.file, &mut to)?;
                        if n != stage.size {
                            return Err(io::Error::other("Incomplete upload stage"));
                        }
                        Ok(())
                    },
                    recheck,
                )?;
                // The exclusive link succeeded. An external actor may then move the
                // parent or revoke the grant. Never undo a completed publication by name.
                let still_granted = recheck().is_ok();
                let size = stage.size;
                self.0 = None;
                if !still_granted {
                    return Err((
                        "upload_location_changed",
                        "File was published. Its original parent can no longer be verified. Inspect that directory before retrying.",
                    ));
                }
                Ok(json!({"ok":true, "bytesWritten":size, "sha256":digest}))
            }
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Semaphore;

    #[test]
    fn idle_stage_releases_its_host_slot() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let slots = Arc::new(Semaphore::new(1));
        let mut session = Session(Some(Upload {
            id: Uuid::new_v4(),
            share_id: "work".into(),
            path: "dest".into(),
            parent: Dir::open_ambient_dir(root.path(), cap_std::ambient_authority())?,
            file: tempfile::tempfile()?,
            size: 1,
            received: 0,
            hash: Context::new(&SHA256),
            touched: Instant::now() - Duration::from_secs(61),
            _slot: slots.clone().try_acquire_owned()?,
        }));
        assert_eq!(slots.available_permits(), 0);
        session.expire();
        assert!(session.0.is_none());
        assert_eq!(slots.available_permits(), 1);
        assert!(!root.path().join("dest").exists());
        Ok(())
    }
}
