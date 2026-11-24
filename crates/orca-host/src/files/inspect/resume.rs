//! Resumable create-only imports. Temporary names are protocol identifiers, never filesystem paths.
use super::{Scope, nested, parts};
use crate::{
    files::{DENIED, EditPermissions, Fault, INVALID, UNREADABLE, create, dir_id},
    shares::{Share, Shares},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use cap_fs_ext::MetadataExt;
use cap_std::fs::Dir;
use orca_transport::catalog::{UPLOAD_CHUNK_BYTES, UPLOAD_MAX_BYTES};
use orca_workspace::Store;
use ring::digest::{Context, SHA256};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

const BUSY: Fault = (
    "upload_busy",
    "Another upload is active or the temporary upload limit was reached",
);
const UNKNOWN: Fault = ("unknown_upload", "No matching temporary upload");
const OFFSET: Fault = (
    "upload_offset",
    "Verify the accepted prefix before resuming",
);
const DIGEST: Fault = (
    "upload_hash_mismatch",
    "Uploaded bytes do not match the expected SHA-256",
);
const TTL: Duration = Duration::from_secs(600);
#[derive(Clone, PartialEq)]
enum Owner {
    Socket(Uuid),
    Resume([u8; 32]),
}
struct Stage {
    owner: Owner,
    parent: Dir,
    file: Option<File>,
    identity: Option<same_file::Handle>,
    received: u64,
    hash: Context,
    total: Option<u64>,
    expected: Option<String>,
    last: Instant,
}
pub(crate) struct Service {
    roots: Shares,
    permissions: EditPermissions,
    stages: Mutex<HashMap<(String, String), Stage>>,
}
pub(crate) fn is_method(m: &str) -> bool {
    matches!(
        m,
        "files.writeBase64Chunk" | "files.commitUpload" | "ruca.files.uploadProgress"
    )
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|n| format!("{n:02x}")).collect()
}
fn hash(v: &str) -> bool {
    v.len() == 64
        && v.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn destination(temp: &str) -> Result<String, Fault> {
    if temp.len() > 4096 {
        return Err(INVALID);
    }
    let (dir, leaf) = temp
        .rsplit_once('/')
        .map_or(("", temp), |(dir, name)| (&temp[..dir.len() + 1], name));
    let (name, nonce) = leaf
        .strip_prefix('.')
        .and_then(|s| s.rsplit_once(".orca-upload-"))
        .ok_or(INVALID)?;
    if name.is_empty()
        || nonce.is_empty()
        || nonce.len() > 96
        || !nonce
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err(INVALID);
    }
    let path = format!("{dir}{name}");
    if parts(&path)?.iter().any(|c| c.starts_with('.')) {
        return Err(DENIED);
    }
    Ok(path)
}
impl Service {
    pub fn open(store: &Store, roots: Shares, creds: &[Option<&Path>]) -> anyhow::Result<Self> {
        let permissions = EditPermissions::open(store, &roots, &roots, creds)?;
        Ok(Self {
            roots,
            permissions,
            stages: Mutex::new(HashMap::new()),
        })
    }
    pub fn enabled(&self) -> bool {
        !self.roots.is_empty()
    }
    fn scope<'a>(&'a self, store: &Store, share: &'a Share) -> Result<Scope<'a>, Fault> {
        create::check_root(share)?;
        self.permissions.current(store, share, true)?;
        Ok(Scope {
            share,
            nested: nested(share, store)?,
            protected: &self.permissions.protected,
        })
    }
    pub fn expire(&self) {
        if let Ok(mut stages) = self.stages.try_lock() {
            stages.retain(|_, s| s.last.elapsed() < TTL);
        }
    }
    pub fn disconnect(&self, id: Uuid) {
        if let Ok(mut stages) = self.stages.lock() {
            stages.retain(|_, s| s.owner != Owner::Socket(id) && s.last.elapsed() < TTL)
        }
    }
    pub fn request(
        &self,
        store: &Store,
        socket: Uuid,
        method: &str,
        p: &Value,
    ) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        if p.get("expectedExecutionHostId")
            .is_some_and(|v| v != "local")
            || p.get("expectedSshTargetId").is_some()
            || p.get("expectedSshConnectionGeneration").is_some()
        {
            return Err(INVALID);
        }
        let allowed = |k: &str| match k {
            "worktree"
            | "expectedExecutionHostId"
            | "expectedSshTargetId"
            | "expectedSshConnectionGeneration"
            | "resumeProof"
            | "sha256"
            | "totalBytes" => true,
            "relativePath" => method != "files.commitUpload",
            "contentBase64" | "append" | "offset" => method == "files.writeBase64Chunk",
            "tempRelativePath" | "finalRelativePath" => method == "files.commitUpload",
            _ => false,
        };
        if !p.as_object().is_some_and(|o| o.keys().all(|k| allowed(k))) {
            return Err(INVALID);
        }
        let str_field = |key: &str| p[key].as_str().ok_or(INVALID);
        let share = self
            .roots
            .0
            .iter()
            .find(|s| p["worktree"].as_str().is_some_and(|id| s.matches(id)))
            .ok_or(DENIED)?;
        let write = method == "files.writeBase64Chunk";
        let status = method == "ruca.files.uploadProgress";
        let temp = str_field(if write || status {
            "relativePath"
        } else {
            "tempRelativePath"
        })?;
        let dest = destination(temp)?;
        if !write && !status && str_field("finalRelativePath")? != dest {
            return Err(INVALID);
        }
        let names = parts(&dest)?;
        let (name, parents) = names.split_last().ok_or(INVALID)?;
        let parent = self
            .scope(store, share)?
            .directory(parents)?
            .ok_or(UNREADABLE)?;
        let key = (share.id.clone(), temp.to_owned());
        let owner = match p.get("resumeProof") {
            None => Owner::Socket(socket),
            Some(v) => {
                let key = v.as_str().filter(|s| hash(s)).ok_or(INVALID)?;
                Owner::Resume(
                    ring::digest::digest(&SHA256, key.as_bytes())
                        .as_ref()
                        .try_into()
                        .unwrap(),
                )
            }
        };
        let offset = p
            .get("offset")
            .map(|v| v.as_u64().ok_or(INVALID))
            .transpose()?;
        let total = p
            .get("totalBytes")
            .map(|v| v.as_u64().filter(|n| *n <= UPLOAD_MAX_BYTES).ok_or(INVALID))
            .transpose()?;
        let expected = p
            .get("sha256")
            .map(|v| v.as_str().filter(|s| hash(s)).ok_or(INVALID))
            .transpose()?;
        let scoped = matches!(owner, Owner::Resume(_));
        if scoped && (total.is_none() || expected.is_none() || (write && offset.is_none()))
            || !scoped && (total.is_some() || expected.is_some() || offset.is_some() || status)
        {
            return Err(INVALID);
        }
        let mut all = self.stages.try_lock().map_err(|_| BUSY)?;
        all.retain(|_, s| s.last.elapsed() < TTL);
        let chunk = if write {
            let b = str_field("contentBase64")?;
            if b.len() > UPLOAD_CHUNK_BYTES.div_ceil(3) * 4 {
                return Err(INVALID);
            }
            Some(
                STANDARD
                    .decode(b)
                    .or_else(|_| STANDARD_NO_PAD.decode(b))
                    .map_err(|_| INVALID)?,
            )
        } else {
            None
        };
        let append = p
            .get("append")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        if chunk
            .as_ref()
            .is_some_and(|b| b.len() as u64 > total.unwrap_or(UPLOAD_MAX_BYTES))
        {
            return Err(INVALID);
        }
        if !all.contains_key(&key) {
            if status {
                return Ok(
                    json!({"state":"absent","bytesReceived":0,"sha256":hex(ring::digest::digest(&SHA256,b"").as_ref())}),
                );
            }
            if !write || append || offset.is_some_and(|n| n != 0) {
                return Err(UNKNOWN);
            }
            if all.len() >= 128 || all.values().filter(|s| s.file.is_some()).count() >= 8 {
                return Err(BUSY);
            }
            match parent.symlink_metadata(name) {
                Ok(_) => {
                    return Err(create::creation_fault(
                        std::io::ErrorKind::AlreadyExists.into(),
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err(UNREADABLE),
            }
            all.insert(
                key.clone(),
                Stage {
                    owner: owner.clone(),
                    parent: parent.try_clone().map_err(|_| UNREADABLE)?,
                    file: Some(tempfile::tempfile().map_err(|_| UNREADABLE)?),
                    identity: None,
                    received: 0,
                    hash: Context::new(&SHA256),
                    total,
                    expected: expected.map(str::to_owned),
                    last: Instant::now(),
                },
            );
        }
        let s = all.get_mut(&key).ok_or(UNKNOWN)?;
        if s.owner != owner || s.total != total || s.expected.as_deref() != expected {
            return Err(DENIED);
        }
        if dir_id(&s.parent)? != dir_id(&parent)? {
            return Err(DENIED);
        }
        s.last = Instant::now();
        let check = || self.scope(store, share)?.validate_dir(parents, &s.parent);
        check()?;
        if let Some(id) = &s.identity {
            if write {
                return Err(OFFSET);
            }
            let mut file = super::single_file(&parent, name)?;
            let h = crate::files::read_baseline::pin(&parent, name, &file)?;
            if &h != id {
                return Err(DENIED);
            }
            copy_checked(
                &mut file,
                std::io::sink(),
                s.received,
                s.hash.clone().finish().as_ref(),
            )
            .map_err(|_| DIGEST)?;
            if crate::files::read_baseline::pin(&parent, name, &file)? != h {
                return Err(DENIED);
            }
            check()?;
            return Ok(if status {
                json!({"state":"committed","bytesReceived":s.received,"sha256":hex(s.hash.clone().finish().as_ref())})
            } else {
                json!({"ok":true})
            });
        }
        // Publication can succeed immediately before revocation or a local directory replacement.
        // Keep that outcome closed even when the final name could not be pinned for later receipts.
        if s.file.is_none() {
            return Err(DENIED);
        }
        if status {
            return Ok(
                json!({"state":"receiving","bytesReceived":s.received,"sha256":hex(s.hash.clone().finish().as_ref())}),
            );
        }
        let file = s.file.as_mut().ok_or(UNKNOWN)?;
        if let Some(chunk) = chunk {
            if offset.is_some_and(|n| n != s.received) || (!append && s.received > 0) {
                return Err(OFFSET);
            }
            let next = s.received + chunk.len() as u64;
            if next > total.unwrap_or(UPLOAD_MAX_BYTES) {
                return Err(INVALID);
            }
            file.seek(std::io::SeekFrom::Start(s.received))
                .map_err(|_| UNREADABLE)?;
            if file.write_all(&chunk).is_err() {
                if file.set_len(s.received).is_err() {
                    all.remove(&key);
                }
                return Err(UNREADABLE);
            }
            s.hash.update(&chunk);
            s.received = next;
            return Ok(json!({"ok":true}));
        }
        let digest = s.hash.clone().finish();
        if total.is_some_and(|n| n != s.received)
            || expected.is_some_and(|v| v != hex(digest.as_ref()))
        {
            return Err(DIGEST);
        }
        file.rewind().map_err(|_| UNREADABLE)?;
        // Leave the exclusive Windows publication handle with its short-lived staging owner.
        // A clone held past publication can keep the temporary link alive and block normal opens.
        let mut published = None;
        create::publish(
            &parent,
            name,
            |to| {
                copy_checked(&mut *file, to, s.received, digest.as_ref())?;
                let meta = cap_std::fs::File::from_std(to.try_clone()?).metadata()?;
                published = Some((meta.dev(), meta.ino(), meta.created().ok()));
                Ok(())
            },
            check,
        )?;
        s.file = None;
        check()?;
        let file = super::single_file(&parent, name)?;
        let meta = file.metadata().map_err(|_| UNREADABLE)?;
        if published != Some((meta.dev(), meta.ino(), meta.created().ok())) {
            return Err(DENIED);
        }
        s.identity = Some(crate::files::read_baseline::pin(&parent, name, &file)?);
        Ok(json!({"ok":true}))
    }
}
fn copy_checked(
    mut input: impl Read,
    mut output: impl Write,
    size: u64,
    expected: &[u8],
) -> std::io::Result<()> {
    let mut verify = Context::new(&SHA256);
    let mut remaining = size;
    let mut buf = [0u8; 32768];
    while remaining > 0 {
        let len = remaining.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..len])?;
        verify.update(&buf[..len]);
        output.write_all(&buf[..len])?;
        remaining -= len as u64;
    }
    if input.read(&mut buf[..1])? != 0 || verify.finish().as_ref() != expected {
        return Err(std::io::Error::other("Upload integrity check failed"));
    }
    Ok(())
}
pub(crate) struct Connection<'a> {
    service: &'a Service,
    pub id: Uuid,
}
impl<'a> Connection<'a> {
    pub fn new(service: &'a Service) -> Self {
        Self {
            service,
            id: Uuid::new_v4(),
        }
    }
}
impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.service.disconnect(self.id)
    }
}
