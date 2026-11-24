use super::*;

fn private_file(path: &Path) -> io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

struct Part {
    content: Content,
    path: PathBuf,
    received: u64,
}

impl Part {
    fn new(dir: &Path, number: usize, content: &Content) -> io::Result<Self> {
        let path = dir.join(format!("part-{number}"));
        private_file(&path)?;
        Ok(Self {
            content: content.clone(),
            path,
            received: 0,
        })
    }

    fn append(&mut self, offset: u64, encoded: &str) -> io::Result<()> {
        if encoded.is_empty() || encoded.len() > CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(invalid("Invalid migration chunk length"));
        }
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| invalid("Invalid base64 migration chunk"))?;
        if bytes.len() > CHUNK_BYTES
            || offset > self.received
            || offset
                .checked_add(bytes.len() as u64)
                .is_none_or(|end| end > self.content.byte_length)
        {
            return Err(invalid(
                "Migration chunk outside its declared byte range or out of order",
            ));
        }
        let mut file = File::options().read(true).write(true).open(&self.path)?;
        file.seek(SeekFrom::Start(offset))?;
        let overlap = (self.received - offset).min(bytes.len() as u64) as usize;
        if overlap > 0 {
            let mut prior = vec![0; overlap];
            file.read_exact(&mut prior)?;
            if prior != bytes[..overlap] {
                return Err(invalid("Retried migration chunk has different bytes"));
            }
        }
        file.write_all(&bytes[overlap..])?;
        self.received += (bytes.len() - overlap) as u64;
        Ok(())
    }

    fn finish(self, objects: &Path) -> io::Result<()> {
        if self.received != self.content.byte_length {
            return Err(invalid("Missing migration content bytes"));
        }
        let mut file = File::options().read(true).write(true).open(&self.path)?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        if format!("{:x}", hash.finalize()) != self.content.sha256 {
            return Err(invalid("Migration content SHA-256 mismatch"));
        }
        file.sync_all()?;
        drop(file);
        let dest = objects.join(&self.content.sha256);
        if dest.try_exists()? {
            fs::remove_file(self.path)?;
        } else {
            fs::rename(self.path, dest)?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Request {
    method: String,
    params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Chunk {
    migration_id: String,
    manifest_sha256: String,
    offset: u64,
    bytes_base64: String,
    blob: Option<Blob>,
    #[serde(rename = "ref")]
    reference: Option<String>,
}

fn record(reader: &mut impl BufRead) -> io::Result<Option<Request>> {
    let mut line = Vec::new();
    let n = reader
        .take((LINE_LIMIT + 1) as u64)
        .read_until(b'\n', &mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if n > LINE_LIMIT {
        return Err(invalid("Migration RPC record exceeds 16 MiB"));
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

fn identity(id: &str) -> bool {
    !id.trim().is_empty() && id.chars().count() <= 256 && !id.chars().any(char::is_control)
}

fn valid_source(source: &Value) -> bool {
    fn names(list: &Value) -> bool {
        list.as_array()
            .is_some_and(|rows| rows.iter().all(|row| row.as_str().is_some_and(identity)))
    }
    if source.get("kind").is_none() {
        return source["sshTargetId"].as_str().is_some_and(identity)
            && source["targetLabel"].as_str().is_some_and(identity)
            && source
                .get("sshTargetGeneration")
                .is_some_and(|v| v.is_null() || v.as_u64().is_some());
    }
    source["kind"] == "local-wsl"
        && source["distro"].as_str().is_some_and(identity)
        && source["generation"].as_u64().is_some()
        && names(&source["scopeRepoIds"])
        && names(&source["scopeFolderWorkspaceIds"])
}

fn validate_payload(manifest: &Manifest) -> io::Result<()> {
    let payload = &manifest.payload;
    if manifest.version != 1
        || !identity(&manifest.migration_id)
        || manifest.created_at.trim().is_empty()
        || !valid_source(&manifest.source)
        || payload
            .dormant_state
            .as_ref()
            .is_some_and(|s| s.version != 1)
    {
        return Err(invalid("Unsupported or malformed orcad migration manifest"));
    }
    let groups: BTreeMap<_, _> = payload
        .project_groups
        .iter()
        .map(|g| (g.id.as_str(), g.parent_group_id.as_deref()))
        .collect();
    if groups.len() != payload.project_groups.len() {
        return Err(invalid("Duplicate migrated project group"));
    }
    // Each parent chain is checked once, including chains shared by many groups.
    let mut checked = BTreeSet::new();
    for g in &payload.project_groups {
        if !identity(&g.id)
            || crate::groups::label(&g.name).is_err()
            || g.parent_path.as_ref().is_some_and(|p| !p.is_absolute())
        {
            return Err(invalid("Invalid migrated project group"));
        }
        let mut chain = BTreeSet::new();
        let mut cursor = Some(g.id.as_str());
        while let Some(id) = cursor {
            if checked.contains(id) {
                break;
            }
            if !chain.insert(id) {
                return Err(invalid("Cycle in migrated project groups"));
            }
            cursor = *groups
                .get(id)
                .ok_or_else(|| invalid("Missing migrated parent group"))?;
        }
        checked.extend(chain);
    }
    let mut ids = BTreeSet::new();
    for (id, path, group) in payload
        .repositories
        .iter()
        .map(|r| (&r.id, &r.path, r.project_group_id.as_deref()))
        .chain(
            payload
                .folder_workspaces
                .iter()
                .map(|f| (&f.id, &f.folder_path, Some(f.project_group_id.as_str()))),
        )
    {
        if !identity(id)
            || !ids.insert(id)
            || !path.is_absolute()
            || group.is_some_and(|g| !groups.contains_key(g))
        {
            return Err(invalid(
                "Invalid, duplicate or ungrouped migration project reference",
            ));
        }
    }
    Ok(())
}

pub(super) struct Capture {
    pub(super) stage: TempDir,
    pub(super) manifest: Manifest,
    pub(super) receipt: Receipt,
}

impl Capture {
    pub(super) fn read(path: &Path, stage: TempDir) -> io::Result<Self> {
        use std::fs::OpenOptions;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.custom_flags(libc::O_NONBLOCK);
            fs::set_permissions(stage.path(), std::fs::Permissions::from_mode(0o700))?;
        }
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid("Expected a regular migration capture"));
        }
        let mut input = BufReader::new(file);
        let first = record(&mut input)?
            .filter(|r| r.method == "orcad.migration.stageCatalog")
            .ok_or_else(|| invalid("First record must stage a migration catalog"))?;
        let mut manifest_value = first.params;
        let manifest_value = manifest_value
            .get_mut("manifest")
            .ok_or_else(|| invalid("Missing staged manifest"))?
            .take();
        let manifest_hash = hash_manifest(&manifest_value)?;
        let manifest: Manifest = serde_json::from_value(manifest_value)?;
        validate_payload(&manifest)?;
        let dormant = manifest.payload.dormant_state.as_ref();
        let mut snapshots = BTreeMap::new();
        let mut snapshot_bytes = 0u64;
        let mut panes = BTreeSet::new();
        if let Some(state) = dormant {
            for s in &state.terminal_scrollback_snapshots {
                if !s.reference.strip_prefix("v1-").is_some_and(|h| hex(h, 32))
                    || !hex(&s.content.sha256, 64)
                    || !identity(&s.tab_id)
                    || !identity(&s.leaf_id)
                    || !panes.insert((&s.tab_id, &s.leaf_id))
                    || snapshots.contains_key(&s.reference)
                    || snapshots.len() >= 512
                    || s.content.byte_length > 5 * 1024 * 1024
                {
                    return Err(invalid(
                        "Invalid or duplicate migration snapshot descriptor",
                    ));
                }
                snapshot_bytes += s.content.byte_length;
                if snapshot_bytes > CHANNEL_LIMIT {
                    return Err(invalid("Migration snapshots exceed 256 MiB"));
                }
                snapshots.insert(
                    s.reference.clone(),
                    Part::new(stage.path(), snapshots.len(), &s.content)?,
                );
            }
        }
        let mut blobs: BTreeMap<BlobKey, Part> = BTreeMap::new();
        let mut blob_bytes = 0u64;
        let commit = loop {
            let r =
                record(&mut input)?.ok_or_else(|| invalid("Capture ended before commitCatalog"))?;
            if r.method == "orcad.migration.commitCatalog" {
                break r.params;
            }
            if matches!(
                r.method.as_str(),
                "orcad.migration.stageCatalog" | "orcad.migration.catalogState"
            ) {
                if hash_manifest(&r.params["manifest"])? != manifest_hash {
                    return Err(invalid(
                        "Repeated stage or state request identifies another catalog",
                    ));
                }
                continue;
            }
            let chunk: Chunk = serde_json::from_value(r.params)?;
            if chunk.migration_id != manifest.migration_id || chunk.manifest_sha256 != manifest_hash
            {
                return Err(invalid("Chunk belongs to a different migration"));
            }
            let part = match r.method.as_str() {
                "orcad.migration.stageSnapshotChunk" => snapshots
                    .get_mut(
                        &chunk
                            .reference
                            .ok_or_else(|| invalid("Missing snapshot ref"))?,
                    )
                    .ok_or_else(|| invalid("Unlisted migration snapshot"))?,
                "orcad.migration.stageBlobChunk" => {
                    let blob = chunk
                        .blob
                        .ok_or_else(|| invalid("Missing migration blob descriptor"))?;
                    blob.validate()?;
                    let key = (blob.blob_kind, blob.key);
                    let count = blobs.len();
                    match blobs.entry(key) {
                        std::collections::btree_map::Entry::Occupied(e) => {
                            if e.get().content != blob.content {
                                return Err(invalid("Blob descriptor changed during transfer"));
                            }
                            e.into_mut()
                        }
                        std::collections::btree_map::Entry::Vacant(e) => {
                            blob_bytes += blob.content.byte_length;
                            if count >= 1024 || blob_bytes > CHANNEL_LIMIT {
                                return Err(invalid("Migration blob channel exceeds its limit"));
                            }
                            e.insert(Part::new(
                                stage.path(),
                                snapshots.len() + count,
                                &blob.content,
                            )?)
                        }
                    }
                }
                _ => return Err(invalid("Unexpected record in offline migration capture")),
            };
            part.append(chunk.offset, &chunk.bytes_base64)?;
        };
        if hash_manifest(&commit["manifest"])? != manifest_hash {
            return Err(invalid("Staged and committed manifests differ"));
        }
        let inventory = wire::blob_inventory(&commit)?;
        while let Some(retry) = record(&mut input)? {
            if retry.method != "orcad.migration.commitCatalog"
                || hash_manifest(&retry.params["manifest"])? != manifest_hash
                || wire::blob_inventory(&retry.params)? != inventory
            {
                return Err(invalid(
                    "Unexpected or conflicting record after migration commit",
                ));
            }
        }
        if blobs.len() != inventory.len()
            || blobs
                .iter()
                .any(|(k, v)| inventory.get(k) != Some(&v.content))
        {
            return Err(invalid("Staged blobs differ from the commit inventory"));
        }
        if let Some(bound) = dormant.and_then(|s| s.automation_run_history.as_ref())
            && inventory.get(&("automation-run-history".into(), "migration".into())) != Some(bound)
        {
            return Err(invalid(
                "Missing or mismatched manifest-bound automation history",
            ));
        }
        let bundle_hash = digest(&serde_json::to_vec(&(
            &manifest_hash,
            inventory.iter().collect::<Vec<_>>(),
        ))?);
        let objects = stage.path().join("objects");
        fs::create_dir(&objects)?;
        let receipt = Receipt {
            migration_id: manifest.migration_id.clone(),
            manifest_sha256: manifest_hash,
            bundle_sha256: bundle_hash,
            repositories: manifest.payload.repositories.len(),
            active_folders: manifest
                .payload
                .folder_workspaces
                .iter()
                .filter(|f| !f.is_archived)
                .count(),
            archived_folders: manifest
                .payload
                .folder_workspaces
                .iter()
                .filter(|f| f.is_archived)
                .count(),
            project_groups: manifest.payload.project_groups.len(),
            blobs: blobs.len(),
            snapshots: snapshots.len(),
            content_bytes: blob_bytes + snapshot_bytes,
            path_map: None,
        };
        for part in blobs.into_values().chain(snapshots.into_values()) {
            part.finish(&objects)?;
        }
        let mut metadata = private_file(&stage.path().join("commit.json"))?;
        serde_json::to_writer(&mut metadata, &commit)?;
        metadata.sync_all()?;
        sync_dir(&objects)?;
        sync_dir(stage.path())?;
        Ok(Self {
            stage,
            manifest,
            receipt,
        })
    }
}
