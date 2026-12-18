//! A stage belongs to its authenticated socket. Dropping the socket closes the private file.
use super::{Scope, nested, parts};
use crate::files::read_baseline::Pin;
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
use ring::digest::{Context, SHA256};
use ruca_transport::catalog::{UPLOAD_CHUNK_BYTES, UPLOAD_MAX_BYTES};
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
    editable: bool,
    original: Option<Pin>,
    size: u64,
    received: u64,
    hash: Context,
    touched: Instant,
    _slot: OwnedSemaphorePermit,
}

#[derive(Default)]
pub(crate) struct Session(Option<Upload>);

fn scope<'a>(host: &'a Host, share: &'a Share, edit: bool) -> Result<Scope<'a>, Fault> {
    create::check_root(share)?;
    if edit {
        host.edit_permissions.current(&host.store, share, false)?;
    }
    Ok(Scope {
        share,
        nested: nested(share, &host.store)?,
        protected: if edit {
            &host.edit_permissions.protected
        } else {
            &host.upload_protected
        },
    })
}

fn decode_chunk(encoded: &str) -> Result<Vec<u8>, Fault> {
    let bytes = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .map_err(|_| INVALID)?;
    if bytes.len() > UPLOAD_CHUNK_BYTES {
        return Err(INVALID);
    }
    Ok(bytes)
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

    // Reuse the staged grant, parent pin, publication and receipt checks.
    // A failed one-shot operation must release its own stage without touching
    // one which already existed on the caller's connection.
    fn inline(&self, host: &Host, params: &Value) -> Result<Value, Fault> {
        if host.uploads.is_empty() {
            return Err(DENIED);
        }
        if self.0.is_some() {
            return Err(BUSY);
        }
        let fields = params.as_object().ok_or(INVALID)?;
        if fields.keys().any(|k| {
            !matches!(
                k.as_str(),
                "worktree"
                    | "relativePath"
                    | "expectedExecutionHostId"
                    | "contentBase64"
                    | "expectedSha256"
                    | "createOnly"
            )
        }) || params.get("createOnly").is_some_and(|v| v != true)
        {
            return Err(INVALID);
        }
        let encoded = params["contentBase64"]
            .as_str()
            .filter(|s| s.len() <= UPLOAD_CHUNK_BYTES.div_ceil(3) * 4)
            .ok_or(INVALID)?;
        let bytes = decode_chunk(encoded)?;
        let mut begin = json!({"worktree":params["worktree"],"relativePath":params["relativePath"],"totalBytes":bytes.len(),"createOnly":true});
        if let Some(v) = params.get("expectedExecutionHostId") {
            begin["expectedExecutionHostId"] = v.clone();
        }
        let mut session = Session::default();
        let id = session.request(host, "files.saveBegin", &begin)?["saveId"].clone();
        if !bytes.is_empty() {
            session.append(0, &bytes)?;
        }
        let mut commit = json!({"saveId":id});
        if let Some(v) = params.get("expectedSha256") {
            commit["expectedSha256"] = v.clone();
        }
        session.request(host, "files.saveCommit", &commit)
    }
    fn append(&mut self, offset: u64, bytes: &[u8]) -> Result<Value, Fault> {
        let stage = self.0.as_mut().ok_or(UNKNOWN)?;
        if offset != stage.received {
            return Err(OFFSET);
        }
        if bytes.is_empty()
            || bytes.len() > UPLOAD_CHUNK_BYTES
            || stage.received + bytes.len() as u64 > stage.size
        {
            return Err(INVALID);
        }
        // Discard any partially written anonymous file after an I/O failure.
        if stage.file.write_all(bytes).is_err() {
            self.0 = None;
            return Err(UNREADABLE);
        }
        stage.received += bytes.len() as u64;
        stage.hash.update(bytes);
        stage.touched = Instant::now();
        Ok(json!({"ok":true,"bytesReceived":stage.received}))
    }

    pub fn request(&mut self, host: &Host, method: &str, params: &Value) -> Result<Value, Fault> {
        self.expire();
        if method == "files.writeBase64" {
            return self.inline(host, params);
        }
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
                || params.get("resolveSymlinks").is_some_and(|v| v != false)
                || params.get("createOnly").is_some_and(|v| !v.is_boolean())
            {
                return Err(INVALID);
            }
            let size = params["totalBytes"]
                .as_u64()
                .filter(|n| *n <= UPLOAD_MAX_BYTES)
                .ok_or(INVALID)?;
            let selector = params["worktree"].as_str().ok_or(INVALID)?;
            let upload = host.uploads.0.iter().find(|s| s.matches(selector));
            let edit = host.edits.0.iter().find(|s| s.matches(selector));
            let path = params["relativePath"].as_str().ok_or(INVALID)?;
            let names = parts(path)?;
            let (name, parents) = names.split_last().ok_or(INVALID)?;
            let edit = edit.filter(|s| {
                params["createOnly"] != true
                    && !crate::files::binary_extension(name)
                    && host.edit_permissions.current(&host.store, s, false).is_ok()
            });
            let share = edit.or(upload).ok_or(DENIED)?;
            if edit.is_none() && names.iter().any(|part| part.starts_with('.')) {
                return Err(DENIED);
            }
            let parent = scope(host, share, edit.is_some())?
                .directory(parents)?
                .ok_or(UNREADABLE)?;
            let original = match parent.symlink_metadata(name) {
                Ok(_) if edit.is_some() => {
                    let file = crate::files::single_regular(&parent, name, false)?;
                    Some(crate::files::read_baseline::hold(&parent, name, &file)?)
                }
                Ok(_) => return Err(create::creation_fault(io::ErrorKind::AlreadyExists.into())),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(_) => return Err(UNREADABLE),
            };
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
                original,
                editable: edit.is_some(),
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
                self.append(offset, &decode_chunk(encoded)?)
            }
            "files.saveCommit" => {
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
                if let Some(pre) = params.get("diskPrecondition") {
                    if !stage.editable {
                        return Err(INVALID);
                    }
                    // Once a complete conditional commit starts, every outcome releases its slot and pin.
                    let mut stage = self.0.take().ok_or(UNKNOWN)?;
                    let share = host
                        .edits
                        .0
                        .iter()
                        .find(|s| s.id == stage.share_id)
                        .ok_or(DENIED)?;
                    let names = parts(&stage.path)?;
                    let (name, parents) = names.split_last().ok_or(INVALID)?;
                    let recheck = || scope(host, share, true)?.validate_dir(parents, &stage.parent);
                    recheck()?;
                    stage.file.rewind().map_err(|_| UNREADABLE)?;
                    let hash = stage.hash.clone().finish();
                    let input = crate::files::edit::staged::Input {
                        file: &stage.file,
                        size: stage.size,
                        hash: hash.as_ref(),
                    };
                    return crate::files::edit::staged::commit(
                        &stage.parent,
                        name,
                        input,
                        stage.original.as_ref(),
                        pre,
                        recheck,
                        || host.edit_permissions.current(&host.store, share, true),
                    );
                }
                if stage.original.is_some() {
                    return Err(create::creation_fault(io::ErrorKind::AlreadyExists.into()));
                }
                let share = host
                    .uploads
                    .0
                    .iter()
                    .find(|s| s.id == stage.share_id)
                    .ok_or(DENIED)?;
                let names = parts(&stage.path)?;
                if names.iter().any(|part| part.starts_with('.')) {
                    return Err(DENIED);
                }
                let (leaf, parents) = names.split_last().ok_or(INVALID)?;
                let recheck = || scope(host, share, false)?.validate_dir(parents, &stage.parent);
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
            editable: false,
            original: None,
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
