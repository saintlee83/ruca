//! Resumable imports and explicitly granted, SHA-guarded replacements. Temporary names are protocol identifiers, never filesystem paths.
mod folders;
use super::{Scope, nested, parts};
use crate::files::edit::{bytes, staged::Input};
use crate::files::read_baseline::Pin;
use crate::{
    files::{DENIED, EditPermissions, Fault, INVALID, UNREADABLE, create, dir_id},
    shares::{Share, Shares},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use cap_std::fs::Dir;
use ring::digest::{Context, SHA256};
use ruca_transport::catalog::{UPLOAD_CHUNK_BYTES, UPLOAD_MAX_BYTES};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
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
    // Each request must reopen this directory through its current grant.
    parent: same_file::Handle,
    file: Option<File>,
    identity: Option<Pin>,
    original: Option<Pin>,
    committed_as: Option<(String, bool)>,
    received: u64,
    hash: Context,
    total: Option<u64>,
    expected: Option<String>,
    last: Instant,
}
pub(crate) struct Service {
    roots: Shares,
    permissions: EditPermissions,
    create: HashSet<String>,
    replace: HashSet<String>,
    folders: folders::Folders,
    folder_roots: HashSet<String>,
    stages: Mutex<HashMap<(String, String), Stage>>,
}
pub(crate) fn is_method(m: &str) -> bool {
    matches!(
        m,
        "files.writeBase64Chunk"
            | "files.commitUpload"
            | "files.replaceWithUpload"
            | "ruca.files.uploadProgress"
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
fn destination(temp: &str) -> Result<(String, bool), Fault> {
    if temp.len() > 4096 {
        return Err(INVALID);
    }
    let (dir, leaf) = temp
        .rsplit_once('/')
        .map_or(("", temp), |(dir, name)| (&temp[..dir.len() + 1], name));
    let (name, kind_nonce) = leaf
        .strip_prefix('.')
        .and_then(|s| s.rsplit_once(".orca-"))
        .ok_or(INVALID)?;
    let (nonce, save) = if let Some(nonce) = kind_nonce.strip_prefix("save-") {
        (nonce, true)
    } else {
        (kind_nonce.strip_prefix("upload-").ok_or(INVALID)?, false)
    };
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
    Ok((path, save))
}
impl Service {
    pub fn open(
        store: &Store,
        mut roots: Shares,
        replacements: Shares,
        directory_creates: &Shares,
        creds: &[Option<&Path>],
    ) -> anyhow::Result<Self> {
        let create = roots.0.iter().map(|s| s.id.clone()).collect::<HashSet<_>>();
        let mut folder_roots = HashSet::new();
        for share in &roots.0 {
            if let Some(dir) = directory_creates.0.iter().find(|g| g.id == share.id) {
                anyhow::ensure!(
                    share.supplied_path == dir.supplied_path
                        && dir_id(&share.root)
                            .ok()
                            .zip(dir_id(&dir.root).ok())
                            .is_some_and(|(a, b)| a == b),
                    "Folder grants must name the same checkout"
                );
                folder_roots.insert(share.id.clone());
            }
        }
        let replace = replacements
            .0
            .iter()
            .map(|s| s.id.clone())
            .collect::<HashSet<_>>();
        for share in replacements.0 {
            if let Some(existing) = roots.0.iter().find(|s| s.id == share.id) {
                anyhow::ensure!(
                    dir_id(&existing.root)
                        .ok()
                        .zip(dir_id(&share.root).ok())
                        .is_some_and(|(a, b)| a == b)
                        && existing.supplied_path == share.supplied_path,
                    "Upload grants must name the same checkout"
                );
            } else {
                roots.0.push(share);
            }
        }
        let permissions = EditPermissions::open(store, &roots, &roots, creds)?;
        Ok(Self {
            roots,
            create,
            replace,
            permissions,
            folders: Default::default(),
            folder_roots,
            stages: Mutex::new(HashMap::new()),
        })
    }
    pub fn can_import_folder(&self) -> bool {
        !self.folder_roots.is_empty()
    }
    pub fn can_replace(&self) -> bool {
        !self.replace.is_empty()
    }
    pub fn enabled(&self) -> bool {
        !self.roots.is_empty()
    }
    /// A checked publication leaves a receipt. If the final check failed after
    /// publication, the client still needs to inspect the destination.
    pub(crate) fn transfer_counts(&self) -> Option<(usize, usize)> {
        let stages = self.stages.try_lock().ok()?;
        let mut unconfirmed = 0;
        let mut published = 0;
        for stage in stages.values().filter(|s| s.last.elapsed() < TTL) {
            if stage.identity.is_some() {
                published += 1;
            } else {
                unconfirmed += 1;
            }
        }
        Some((unconfirmed, published))
    }
    pub(crate) fn folder_receipts(&self) -> Option<usize> {
        self.folders.receipt_count()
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
        self.folders.expire();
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
        if method == "files.createDirNoClobber" {
            if !p.as_object().is_some_and(|o| {
                o.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "worktree" | "relativePath" | "folderRoot" | "folderProof" | "verifyOnly"
                    )
                })
            }) {
                return Err(INVALID);
            }
            let share = self
                .roots
                .0
                .iter()
                .find(|s| p["worktree"].as_str().is_some_and(|id| s.matches(id)))
                .filter(|s| self.folder_roots.contains(&s.id))
                .ok_or(DENIED)?;
            return self
                .folders
                .create(|| self.scope(store, share), p, store.profile_dir());
        }
        let allowed = |k: &str| match k {
            "worktree"
            | "expectedExecutionHostId"
            | "expectedSshTargetId"
            | "expectedSshConnectionGeneration"
            | "folderRoot"
            | "folderProof"
            | "resumeProof"
            | "sha256"
            | "totalBytes" => true,
            "relativePath" => matches!(
                method,
                "files.writeBase64Chunk" | "ruca.files.uploadProgress"
            ),
            "bytesPrecondition" => method == "files.replaceWithUpload",
            "contentBase64" | "append" | "offset" => method == "files.writeBase64Chunk",
            "tempRelativePath" | "finalRelativePath" => {
                matches!(method, "files.commitUpload" | "files.replaceWithUpload")
            }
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
        let replace = method == "files.replaceWithUpload";
        let intent = if replace {
            if !self.replace.contains(&share.id) {
                return Err(DENIED);
            }
            let pre = p["bytesPrecondition"].as_object().ok_or(INVALID)?;
            if pre
                .keys()
                .any(|k| k != "expectedSha256" && k != "allowMissing")
            {
                return Err(INVALID);
            }
            let expected = pre
                .get("expectedSha256")
                .and_then(Value::as_str)
                .filter(|v| hash(v))
                .ok_or(INVALID)?;
            let allow = pre
                .get("allowMissing")
                .map(|v| v.as_bool().ok_or(INVALID))
                .transpose()?
                .unwrap_or(false);
            Some((expected.to_owned(), allow))
        } else {
            None
        };
        if method == "files.commitUpload" && !self.create.contains(&share.id) {
            return Err(DENIED);
        }
        let write = method == "files.writeBase64Chunk";
        let status = method == "ruca.files.uploadProgress";
        let temp = str_field(if write || status {
            "relativePath"
        } else {
            "tempRelativePath"
        })?;
        let (dest, save) = destination(temp)?;
        if save && !self.replace.contains(&share.id) || !save && !self.create.contains(&share.id) {
            return Err(DENIED);
        }
        if !write && !status && save != replace {
            return Err(INVALID);
        }
        if !write && !status && str_field("finalRelativePath")? != dest {
            return Err(INVALID);
        }
        let names = parts(&dest)?;
        let (name, parents) = names.split_last().ok_or(INVALID)?;
        let binding = folders::Binding::read(p)?;
        if binding.is_some()
            && (save || !self.folder_roots.contains(&share.id) || p.get("resumeProof").is_none())
        {
            return Err(DENIED);
        }
        let checked_parent = || {
            let scope = self.scope(store, share)?;
            match &binding {
                Some(b) => self.folders.directory(&scope, b, parents),
                None => scope.directory(parents)?.ok_or(UNREADABLE),
            }
        };
        let parent = checked_parent()?;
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
            let original = match parent.symlink_metadata(name) {
                Ok(_) if save => {
                    let file = super::single_file(&parent, name)?;
                    Some(crate::files::read_baseline::hold(&parent, name, &file)?)
                }
                Ok(_) => {
                    return Err(create::creation_fault(
                        std::io::ErrorKind::AlreadyExists.into(),
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err(UNREADABLE),
            };
            all.insert(
                key.clone(),
                Stage {
                    owner: owner.clone(),
                    parent: crate::files::pin_directory(&parent)?,
                    file: Some(tempfile::tempfile().map_err(|_| UNREADABLE)?),
                    identity: None,
                    original,
                    committed_as: None,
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
        if s.parent != dir_id(&parent)? {
            return Err(DENIED);
        }
        s.last = Instant::now();
        let check = || {
            if dir_id(&checked_parent()?)? == s.parent {
                Ok(())
            } else {
                Err(DENIED)
            }
        };
        check()?;
        if let Some(id) = &s.identity {
            if !status && !write && s.committed_as != intent {
                return Err(DENIED);
            }
            if write {
                return Err(OFFSET);
            }
            let mut file = super::single_file(&parent, name)?;
            let h = crate::files::read_baseline::pin(&parent, name, &file)?;
            if id != &h {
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
        let prior = parent.symlink_metadata(name);
        if let Some((basis, allow_missing)) = intent.as_ref() {
            match prior {
                Ok(_) => {
                    let Some(original) = s.original.as_ref() else {
                        return Ok(json!({"ok":false,"diskConflict":"changed"}));
                    };
                    let (reply, key) = bytes::replace(
                        &parent,
                        name,
                        original,
                        basis,
                        Input {
                            file,
                            size: s.received,
                            hash: digest.as_ref(),
                        },
                        check,
                    )?;
                    if reply["ok"] != true {
                        return Ok(reply);
                    }
                    published = Some(key.ok_or(UNREADABLE)?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if !allow_missing {
                        return Ok(json!({"ok":false,"diskConflict":"missing"}));
                    }
                    if !self.create.contains(&share.id) {
                        return Err(DENIED);
                    }
                }
                Err(_) => return Err(UNREADABLE),
            }
        } else if s.original.is_some() {
            return Err(create::creation_fault(
                std::io::ErrorKind::AlreadyExists.into(),
            ));
        }
        if published.is_none() {
            let result = create::publish(
                &parent,
                name,
                |to| {
                    copy_checked(&mut *file, to, s.received, digest.as_ref())?;
                    published = Some(bytes::key(to)?);
                    Ok(())
                },
                check,
            );
            if replace && matches!(result, Err(("already_exists", _))) {
                return Ok(json!({"ok":false,"diskConflict":"changed"}));
            }
            result?;
        }
        s.committed_as = intent;
        s.file = None;
        s.original = None;
        check()?;
        let file = super::single_file(&parent, name)?;
        if published
            != Some(
                bytes::key(&file.try_clone().map_err(|_| UNREADABLE)?.into_std())
                    .map_err(|_| UNREADABLE)?,
            )
        {
            return Err(DENIED);
        }
        s.identity = Some(crate::files::read_baseline::hold(&parent, name, &file)?);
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
