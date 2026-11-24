//! Owner-selected read-only access to link destinations in one current worktree.
use super::{
    DENIED, Fault, Handle, INVALID, SearchGrants, Shares, UNREADABLE, binary_extension, check_root,
    git_admin,
    link_dirs::{Links, Resolved},
    pages, private_stage, read_text, stat, valid_edit_name,
};
use orca_workspace::{Project, Store};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf};

pub(crate) struct LinkReads(HashMap<String, (Project, String)>);

impl LinkReads {
    pub fn open(
        store: &Store,
        paths: &[PathBuf],
        reads: &Shares,
        edits: &Shares,
        inspection: &SearchGrants,
    ) -> anyhow::Result<Self> {
        let mut grants = HashMap::new();
        for want in Shares::open(store, paths)?.0 {
            let wanted = super::dir_id(&want.root)
                .map_err(|_| anyhow::anyhow!("Cannot verify selected file share"))?;
            anyhow::ensure!(
                reads
                    .0
                    .iter()
                    .chain(&edits.0)
                    .any(|s| s.id == want.id && super::dir_id(&s.root).is_ok_and(|h| h == wanted))
                    && inspection.allowed.contains(&want.id),
                "Choose an existing --share-files or --edit-files worktree eligible for recursive inspection"
            );
            let project = store.get(&want.project)?;
            let registration = store.grant_repo_settings(&project)?;
            grants.insert(want.id, (project, registration));
        }
        Ok(Self(grants))
    }

    pub fn query(
        &self,
        store: &Store,
        shares: &Shares,
        method: &str,
        params: &Value,
        inspection: &SearchGrants,
        listing: (&pages::Connection, &str),
    ) -> Result<Value, Fault> {
        if !matches!(method, "files.read" | "files.stat" | "files.readDir") {
            return Err(INVALID);
        }
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let share = shares
            .0
            .iter()
            .find(|s| s.matches(selector))
            .ok_or(DENIED)?;
        let (project, registration) = self.0.get(&share.id).ok_or(DENIED)?;
        let path = params
            .get("relativePath")
            .map(|v| v.as_str().ok_or(INVALID))
            .transpose()?
            .unwrap_or("");
        if path.len() > 4096 {
            return Err(INVALID);
        }
        let parts: Vec<_> = if path.is_empty() {
            Vec::new()
        } else {
            path.split(['/', '\\']).collect()
        };
        if parts.iter().any(|s| !valid_edit_name(s)) {
            return Err(INVALID);
        }
        let classify = params
            .get("followSymlinks")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        if classify && method != "files.readDir" {
            return Err(INVALID);
        }
        let protected = &inspection.protected;
        let active = || {
            check_root(share)?;
            if !store
                .repo_settings_grant_active(project, registration)
                .map_err(|_| DENIED)?
                || private_stage(&share.root)?
                || git_admin(&share.root)?
            {
                return Err(DENIED);
            }
            super::inspect::nested(share, store)
        };
        let resolve = |blocked: &[Handle]| {
            Links::new(share, &[], &share.root, blocked, protected)?.resolve(&parts)
        };
        let blocked = active()?;
        let opened = resolve(&blocked)?;
        let identity = opened.identity()?;
        let revision = stat::version(identity.as_file())?;
        let result = match (&opened, method) {
            (Resolved::File(file, name), "files.read") => {
                if parts.last().is_some_and(|s| binary_extension(s)) {
                    return Err(super::BINARY);
                }
                let (content, truncated, len) = read_text(file, name)?;
                json!({"worktree":share.id,"relativePath":path,"content":content,"truncated":truncated,"byteLength":len})
            }
            (_, "files.stat") => json!({"size":revision.size,
                "isDirectory":matches!(opened, Resolved::Directory(..)),
                "mtime":(revision.mtime_ns / 1_000_000) as i64, "ctime":stat::millis(revision.ctime_ns)}),
            (Resolved::Directory(dir, names), "files.readDir") => {
                let names: Vec<_> = names.iter().map(String::as_str).collect();
                let mut links = classify
                    .then(|| Links::new(share, &names, dir, &blocked, protected))
                    .transpose()?;
                listing
                    .0
                    .read(dir, &share.id, params, listing.1, links.as_mut())?
            }
            _ => return Err(UNREADABLE),
        };
        let current = active()?;
        if current.iter().any(|id| !blocked.contains(id))
            || resolve(&current)?.identity()? != identity
        {
            return Err(DENIED);
        }
        if stat::version(identity.as_file())? != revision {
            return Err((
                "file_changed",
                "The target changed during the read. Retry the request",
            ));
        }
        Ok(result)
    }
}
