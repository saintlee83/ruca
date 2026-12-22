//! Managed skill sharing. A transfer belongs to one encrypted connection. Only
//! exact bundle digests selected by the host can reach the agent search path.
use crate::{
    shares::{DENIED, Fault, INVALID},
    worktree_ps::Grant,
};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_workspace::{
    Store,
    managed_skills::{self, MAX_PACKAGE, Package},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct SkillOptions {
    /// Share managed install names, hashes and verified bundle metadata for this worktree.
    #[arg(long, value_name = "WORKTREE")]
    share_managed_skills: Vec<PathBuf>,
    /// Share the contents of one managed bundle at this exact SHA-256.
    #[arg(long,num_args=2,value_names=["WORKTREE","HASH"],action=clap::ArgAction::Append)]
    share_skill_bundle: Vec<String>,
    /// Allow installing one new managed skill matching this exact SHA-256.
    #[arg(long,num_args=2,value_names=["WORKTREE","HASH"],action=clap::ArgAction::Append)]
    install_skill: Vec<String>,
    /// Allow replacing one unchanged managed bundle with another verified version.
    #[arg(long,num_args=3,value_names=["WORKTREE","CURRENT_HASH","NEW_HASH"],action=clap::ArgAction::Append)]
    update_skill: Vec<String>,
    /// Allow removing an unchanged managed bundle at this exact SHA-256.
    #[arg(long,num_args=2,value_names=["WORKTREE","HASH"],action=clap::ArgAction::Append)]
    remove_skill: Vec<String>,
}

#[derive(Default)]
struct Rights {
    list: bool,
    share: BTreeSet<String>,
    remove: BTreeSet<String>,
    install: BTreeSet<(Option<String>, String)>,
}
// One extra reference per in-memory bundle, including a checked bundle awaiting install.
pub(super) struct Grants(Vec<(Grant, Rights)>, Arc<()>);
fn valid(hash: &str) -> bool {
    hash.strip_prefix("sha256:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}
impl Grants {
    pub(super) fn open(
        store: &Store,
        o: SkillOptions,
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let mut map = BTreeMap::<PathBuf, Rights>::new();
        let mut paths = BTreeMap::new();
        for p in o.share_managed_skills {
            paths.insert(ruca_workspace::canonical_path(&p)?, p.clone());
            map.entry(ruca_workspace::canonical_path(&p)?)
                .or_default()
                .list = true;
        }
        for (action, args, n) in [
            ("share", o.share_skill_bundle, 2),
            ("remove", o.remove_skill, 2),
            ("install", o.install_skill, 2),
            ("update", o.update_skill, 3),
        ] {
            ensure!(
                args.len() <= 128 * n,
                "Choose at most 128 bundles per skill operation"
            );
            for spec in args.chunks_exact(n) {
                ensure!(
                    spec[1..].iter().all(|s| valid(s)),
                    "Use sha256: followed by 64 lowercase hex characters"
                );
                let path = ruca_workspace::canonical_path(Path::new(&spec[0]))?;
                paths
                    .entry(path.clone())
                    .or_insert_with(|| PathBuf::from(&spec[0]));
                let r = map.entry(path).or_default();
                let hash = spec[1].clone();
                match action {
                    "share" => {
                        r.share.insert(hash);
                    }
                    "remove" => {
                        r.remove.insert(hash);
                    }
                    "install" => {
                        r.install.insert((None, hash));
                    }
                    _ => {
                        ensure!(hash != spec[2], "Choose a different skill revision");
                        r.install.insert((Some(hash), spec[2].clone()));
                    }
                }
            }
        }
        let paths = paths.into_values().collect::<Vec<_>>();
        let mut entries = Vec::new();
        for grant in Grant::capture(store, &paths, credentials, true)? {
            let rights = map
                .remove(&grant.share.path)
                .ok_or_else(|| anyhow::anyhow!("Skill worktree changed"))?;
            entries.push((grant, rights));
        }
        Ok(Self(entries, Arc::new(())))
    }
    pub(super) fn staged_bundles(&self) -> usize {
        Arc::strong_count(&self.1) - 1
    }
    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = Vec::new();
        if self.0.iter().any(|(_, r)| r.list) {
            caps.push(json!("ruca.skills.list.v1"))
        }
        if self.0.iter().any(|(_, r)| !r.share.is_empty()) {
            caps.push(json!("ruca.skills.share.v1"))
        }
        if self.0.iter().any(|(_, r)| !r.remove.is_empty()) {
            caps.push(json!("ruca.skills.remove.v1"))
        }
        if self.can_upload() {
            caps.push(json!("ruca.skills.upload.v1"))
        }
        caps
    }
    pub(super) fn can_upload(&self) -> bool {
        self.0.iter().any(|(_, r)| !r.install.is_empty())
    }
}

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "skills.listManagedInstalls"
            | "skills.discover"
            | "skills.share"
            | "skills.beginUpload"
            | "skills.uploadChunk"
            | "skills.cancelUpload"
            | "skills.commitUpload"
            | "skills.previewInstall"
            | "skills.installBundle"
            | "skills.previewDelete"
            | "skills.removeInstall"
    )
}

struct Upload {
    _staged: Arc<()>,
    id: Uuid,
    worktree: String,
    hash: String,
    expected: Option<String>,
    total: usize,
    data: Vec<u8>,
    checked: bool,
    touched: Instant,
}
#[derive(Default)]
pub(super) struct Session(Option<Upload>);
const CHANGED: Fault = (
    "skill_changed",
    "Check the managed skill, ownership and expected content hashes",
);
const INCOMPLETE: Fault = (
    "skill_upload_incomplete",
    "Send all skill bytes and verify the bundle before installing",
);
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Begin {
    hash: String,
    expected: Option<String>,
    total: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    offset: usize,
    data: String,
}
fn text(p: &mut Value, key: &str) -> Result<String, Fault> {
    p.as_object_mut()
        .and_then(|v| v.remove(key))
        .and_then(|s| s.as_str().map(str::to_owned))
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or(INVALID)
}
fn empty(p: &Value) -> Result<(), Fault> {
    p.as_object()
        .is_some_and(|v| v.is_empty())
        .then_some(())
        .ok_or(INVALID)
}
impl Session {
    pub(super) fn expire(&mut self) {
        if self
            .0
            .as_ref()
            .is_some_and(|u| u.touched.elapsed() > Duration::from_secs(120))
        {
            self.0 = None;
        }
    }

    pub(super) fn request(
        &mut self,
        store: &Store,
        grants: &Grants,
        method: &str,
        mut p: Value,
    ) -> Result<Value, Fault> {
        self.expire();
        let worktree = text(&mut p, "worktree")?;
        let (grant, rights) = grants
            .0
            .iter()
            .find(|(g, _)| g.share.matches(&worktree))
            .ok_or(DENIED)?;
        let _guard = grant.hold_registration(store).map_err(|_| DENIED)?;
        let target = (grant.project.clone(), grant.active(store)?);
        match method {
            "skills.listManagedInstalls" if rights.list => {
                empty(&p)?;
                let list = managed_skills::list(store, &target).map_err(|_| CHANGED)?;
                let rows = list
                    .as_array()
                    .ok_or(CHANGED)?
                    .iter()
                    .map(|row| {
                        let hash = row["sha256"].as_str().filter(|s| valid(s));
                        json!({"name":row["name"],"hash":hash,"status":row["status"]})
                    })
                    .collect::<Vec<_>>();
                return Ok(json!({"installs":rows}));
            }
            "skills.discover" if rights.list => {
                let name = text(&mut p, "name")?;
                empty(&p)?;
                return Ok(managed_skills::installed(store, &target, &name)
                    .map_err(|_| CHANGED)?
                    .info());
            }
            "skills.previewDelete" | "skills.removeInstall" | "skills.share" => {
                let name = text(&mut p, "name")?;
                let hash = text(&mut p, "hash")?;
                if method == "skills.share" {
                    if !rights.share.contains(&hash) {
                        return Err(DENIED);
                    }
                    let offset = p
                        .as_object_mut()
                        .and_then(|p| p.remove("offset"))
                        .map(|v| {
                            v.as_u64()
                                .and_then(|n| usize::try_from(n).ok())
                                .ok_or(INVALID)
                        })
                        .transpose()?
                        .unwrap_or(0);
                    empty(&p)?;
                    let bundle =
                        managed_skills::installed(store, &target, &name).map_err(|_| CHANGED)?;
                    if bundle.hash() != hash {
                        return Err(CHANGED);
                    }
                    let bytes = bundle.encode();
                    if offset >= bytes.len() {
                        return Err(INVALID);
                    }
                    let end = bytes.len().min(offset + 192 * 1024);
                    return Ok(
                        json!({"hash":hash,"offset":offset,"total":bytes.len(),"data":STANDARD.encode(&bytes[offset..end])}),
                    );
                }
                if !rights.remove.contains(&hash) {
                    return Err(DENIED);
                }
                empty(&p)?;
                if method == "skills.removeInstall" {
                    return managed_skills::remove(store, &target, &name, &hash)
                        .map_err(|_| CHANGED);
                }
                let bundle =
                    managed_skills::installed(store, &target, &name).map_err(|_| CHANGED)?;
                if bundle.hash() != hash {
                    return Err(CHANGED);
                }
                return Ok(bundle.info());
            }
            "skills.beginUpload" => {
                let q: Begin = serde_json::from_value(p).map_err(|_| INVALID)?;
                if !rights
                    .install
                    .contains(&(q.expected.clone(), q.hash.clone()))
                {
                    return Err(DENIED);
                }
                if !(1..=MAX_PACKAGE).contains(&q.total) {
                    return Err(INVALID);
                }
                if self.0.is_some() {
                    return Err(("skill_upload_busy", "Cancel the current upload first"));
                }
                let id = Uuid::new_v4();
                self.0 = Some(Upload {
                    _staged: Arc::clone(&grants.1),
                    id,
                    worktree,
                    hash: q.hash,
                    expected: q.expected,
                    total: q.total,
                    data: Vec::new(),
                    checked: false,
                    touched: Instant::now(),
                });
                return Ok(json!({"uploadId":id,"offset":0}));
            }
            "skills.listManagedInstalls" | "skills.discover" => return Err(DENIED),
            _ => {}
        }
        let id = text(&mut p, "uploadId")?
            .parse::<Uuid>()
            .map_err(|_| INVALID)?;
        let upload = self
            .0
            .as_mut()
            .filter(|u| u.id == id && u.worktree == worktree)
            .ok_or(DENIED)?;
        upload.touched = Instant::now();
        if method == "skills.uploadChunk" {
            let q: Chunk = serde_json::from_value(p).map_err(|_| INVALID)?;
            if q.data.is_empty() || q.data.len() > 256 * 1024 || upload.checked {
                return Err(INVALID);
            }
            let bytes = STANDARD.decode(q.data).map_err(|_| INVALID)?;
            let end = q
                .offset
                .checked_add(bytes.len())
                .filter(|e| *e <= upload.total)
                .ok_or(INVALID)?;
            if q.offset == upload.data.len() {
                upload.data.extend_from_slice(&bytes)
            } else if upload.data.get(q.offset..end) != Some(bytes.as_slice()) {
                return Err(INVALID);
            }
            return Ok(json!({"offset":upload.data.len()}));
        }
        empty(&p)?;
        if method == "skills.cancelUpload" {
            self.0 = None;
            return Ok(json!({"canceled":true}));
        }
        if upload.data.len() != upload.total {
            return Err(INCOMPLETE);
        }
        let bundle = Package::decode(&upload.data).map_err(|_| INVALID)?;
        if bundle.hash() != upload.hash {
            return Err(CHANGED);
        }
        if method == "skills.commitUpload" {
            upload.checked = true;
            return Ok(bundle.info());
        }
        if !upload.checked {
            return Err(INCOMPLETE);
        }
        if method == "skills.previewInstall" {
            let same = managed_skills::preview_install(
                store,
                &target,
                &bundle,
                upload.expected.as_deref(),
            )
            .map_err(|_| CHANGED)?;
            return Ok(json!({"bundle":bundle.info(),"expected":upload.expected,"unchanged":same}));
        }
        if method != "skills.installBundle" {
            return Err(INVALID);
        }
        let same = managed_skills::installed(store, &target, bundle.name())
            .is_ok_and(|b| b.hash() == bundle.hash());
        if !same {
            bundle
                .install(store, &target, &upload.hash, upload.expected.as_deref())
                .map_err(|_| CHANGED)?;
        }
        self.0 = None;
        Ok(json!({"installed":true,"changed":!same,"bundle":bundle.info()}))
    }
}
