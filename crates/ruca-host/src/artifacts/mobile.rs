//! A mobile grant names one paired device and one existing publication.
//! No workspace-wide read, new public link or publication edit is implied.
use super::{Folder, fault};
use crate::{
    devices::Devices,
    shares::{DENIED, Fault, INVALID, Shares},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ruca_artifacts::{Artifacts, LinkSelection, MAX_CHUNK, Metadata, PublicLink, preview::Preview};
use ruca_workspace::Store;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use uuid::Uuid;

const PAGE: usize = 8;
const CHANGED: Fault = ("conflict", "Choose the current shared artifact again");

struct Grant {
    folder: Arc<Folder>,
    device: String,
    id: String,
    link: String,
}

pub(crate) struct Grants(Vec<Grant>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Read {
    slug: String,
    revision: u64,
    share_id: String,
}

fn canonical(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|id| id.to_string() == s)
}

fn cursor(params: &Value) -> Result<Option<&str>, Fault> {
    let object = params.as_object().ok_or(INVALID)?;
    match (object.len(), object.get("cursor")) {
        (0, None) => Ok(None),
        (1, Some(Value::String(s))) if canonical(s) => Ok(Some(s)),
        _ => Err(INVALID),
    }
}

impl Grant {
    fn selection(&self) -> LinkSelection<'_> {
        LinkSelection {
            folder: &self.folder.db,
            id: &self.id,
            registration: &self.folder.registration,
            share_id: &self.link,
        }
    }

    fn current(&self) -> Result<Option<(Metadata, PublicLink)>, Fault> {
        Ok(self
            .folder
            .db
            .linked_revision(&self.id, &self.folder.registration)
            .map_err(fault)?
            .filter(|(_, link)| link.share_id == self.link))
    }

    fn preview(&self, store: &Store, request: &Read) -> Result<Value, Fault> {
        self.folder.active(store)?;
        let (meta, publication) = self.current()?.ok_or(DENIED)?;
        if meta.revision != request.revision || publication.share_id != request.share_id {
            return Err(CHANGED);
        }
        let chunk = self
            .folder
            .db
            .read(&self.id, meta.revision, 0, MAX_CHUNK)
            .map_err(fault)?;
        let bytes = STANDARD.decode(chunk.data_base64).map_err(|_| CHANGED)?;
        let more = chunk.next_offset.is_some();
        let source = match std::str::from_utf8(&bytes) {
            Ok(s) => s,
            Err(e) if more && e.error_len().is_none() => {
                std::str::from_utf8(&bytes[..e.valid_up_to()]).map_err(|_| CHANGED)?
            }
            Err(_) => return Err(CHANGED),
        };
        let preview = Preview::parse(source, meta.content_type == "text/markdown");
        let (text, clipped) = preview.plain_text(MAX_CHUNK as usize);
        self.folder.active(store)?;
        let _guard = Folder::hold(store, [self.folder.as_ref()])?;
        let (now, latest) = Artifacts::confirm_links(&[self.selection()])
            .map_err(fault)?
            .pop()
            .ok_or(DENIED)?;
        if now.revision != request.revision {
            return Err(CHANGED);
        }
        Ok(json!({
            "artifact":describe(&now, &latest),
            "text":text,
            "truncated":more || clipped
        }))
    }
}

fn describe(meta: &Metadata, link: &PublicLink) -> Value {
    json!({
        "slug":meta.slug, "title":meta.title,
        "originalFileName":meta.file_name, "sourceContentType":meta.content_type,
        "updatedAt":meta.updated_at, "expiresAt":link.expires_at,
        "revision":meta.revision, "shareId":link.share_id
    })
}

impl Grants {
    pub(crate) fn open(store: &Store, devices: &Devices, args: &[String]) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(3) && args.len() <= 3 * 32,
            "Choose up to 32 mobile artifact grants"
        );
        let mut grants = Vec::<Grant>::new();
        let mut folders = BTreeMap::<PathBuf, Arc<Folder>>::new();
        for tuple in args.chunks_exact(3) {
            let [device, worktree, id] = tuple else {
                unreachable!()
            };
            ensure!(
                canonical(device) && devices.paired_phone(device)?,
                "Choose the ID of a phone that has finished pairing"
            );
            ensure!(
                canonical(id) && !grants.iter().any(|g| g.device == *device && g.id == *id),
                "Choose each artifact ID only once for this device"
            );
            let path = PathBuf::from(worktree);
            let folder = if let Some(folder) = folders.get(&path) {
                Arc::clone(folder)
            } else {
                let share = Shares::open(store, std::slice::from_ref(&path))?
                    .0
                    .into_iter()
                    .next()
                    .context("Choose an active artifact workspace")?;
                let folder = Arc::new(Folder::open(store, share, super::Selection::ExistingLink)?);
                folders.insert(path, Arc::clone(&folder));
                folder
            };
            let (_, publication) = folder
                .db
                .linked_revision(id, &folder.registration)?
                .context("Choose a published artifact with an active sharing link")?;
            grants.push(Grant {
                device: device.clone(),
                folder,
                id: id.clone(),
                link: publication.share_id,
            });
        }
        grants.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Self(grants))
    }

    pub(crate) fn dispatch(
        &self,
        store: &Store,
        device: &str,
        method: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        let mut selected = self.0.iter().filter(|g| g.device == device).peekable();
        match method {
            "artifacts.mobileAvailability" => {
                if !params.is_null() && !params.as_object().is_some_and(|o| o.is_empty()) {
                    return Err(INVALID);
                }
                Ok(json!(selected.peek().is_some()))
            }
            "artifacts.mobileList" => {
                let after = cursor(params)?;
                if selected.peek().is_none() {
                    return Ok(json!({"status":"disabled"}));
                }
                if let Some(cursor) = after
                    && !self.0.iter().any(|g| g.device == device && g.id == cursor)
                {
                    return Err(INVALID);
                }
                // Check membership per folder outside the catalog lock.
                // A retired workspace must not hide another folder's rows.
                let mut active = BTreeMap::new();
                let mut rows = Vec::with_capacity(PAGE + 1);
                for g in selected.filter(|g| after.is_none_or(|id| g.id.as_str() > id)) {
                    let valid = active
                        .entry(&g.folder.share.supplied_path)
                        .or_insert_with(|| g.folder.active(store).is_ok());
                    if *valid && g.current()?.is_some() {
                        rows.push(g);
                        if rows.len() > PAGE {
                            break;
                        }
                    }
                }
                // Recheck the shorter selection after any slow workspace checks.
                // Do not silently return an incomplete last page on a concurrent withdrawal.
                let mut checked = std::collections::BTreeSet::new();
                for g in &rows {
                    if checked.insert(&g.folder.share.supplied_path) {
                        g.folder.active(store)?;
                    }
                }
                let next = (rows.len() > PAGE).then(|| rows[PAGE - 1].id.clone());
                rows.truncate(PAGE);
                let _guard = Folder::hold(store, rows.iter().map(|g| g.folder.as_ref()))?;
                let selected: Vec<_> = rows.iter().map(|g| g.selection()).collect();
                let result:Vec<_> = Artifacts::confirm_links(&selected).map_err(fault)?
                    .into_iter().map(|(meta,link)|json!({"shareUrl":link.share_url,"artifact":describe(&meta,&link)})).collect();
                Ok(json!({"status":"ok","value":{"artifacts":result,"nextCursor":next}}))
            }
            "ruca.artifacts.mobilePreview" => {
                let request: Read = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
                if !canonical(&request.slug)
                    || request.revision == 0
                    || request.share_id.len() != 64
                    || !request.share_id.bytes().all(|v| v.is_ascii_hexdigit())
                {
                    return Err(INVALID);
                }
                selected
                    .find(|g| g.id == request.slug)
                    .ok_or(DENIED)?
                    .preview(store, &request)
            }
            _ => Err(DENIED),
        }
    }
}
