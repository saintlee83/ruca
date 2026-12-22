//! Project summaries cover only worktrees explicitly selected by the owner.
use super::{Answer, CANCELLED, Job, Service, UNAVAILABLE, measure, progress::Progress};
use ruca_workspace::ProjectKind;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::atomic::Ordering,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
struct Total {
    count: usize,
    available: usize,
    bytes: u64,
    reclaimable: u64,
    excluded: u64,
    skipped: u64,
    partial: bool,
    limited: bool,
}
impl Total {
    fn include(&mut self, row: &Value) {
        self.count += 1;
        self.available += usize::from(row["status"] == "ok");
        self.bytes += row["sizeBytes"].as_u64().unwrap_or_default();
        self.reclaimable += row["reclaimableBytes"].as_u64().unwrap_or_default();
        self.skipped += row["skippedEntryCount"].as_u64().unwrap_or_default();
        self.excluded += row["excludedEntryCount"].as_u64().unwrap_or_default();
        self.partial |= row["complete"] != true;
        self.limited |= row["limitReached"] == true;
    }
    fn add_to(self, row: &mut Value) {
        row["totalSizeBytes"] = self.bytes.into();
        row["reclaimableBytes"] = self.reclaimable.into();
        row["worktreeCount"] = self.count.into();
        row["scannedWorktreeCount"] = self.available.into();
        row["unavailableWorktreeCount"] = (self.count - self.available).into();
        row["complete"] = (!self.partial).into();
        row["limitReached"] = self.limited.into();
        row["skippedEntryCount"] = self.skipped.into();
        row["excludedEntryCount"] = self.excluded.into();
    }
}

impl Service {
    pub(super) fn analyze(&self, job: &Job) -> Answer {
        let cancelled = &job.stop;
        let workspaces = self.current()?;
        let scanned = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| UNAVAILABLE)?
            .as_millis() as u64;
        let mut budget = measure::Budget::new();
        let mut progress = Progress::new(&self.roots, scanned);
        let mut summaries = BTreeMap::<String, (Value, Total)>::new();
        let mut rows = Vec::new();
        let mut total = Total::default();
        for (root, workspace) in self.roots.iter().zip(&workspaces) {
            if cancelled.load(Ordering::Acquire) {
                return Err(CANCELLED);
            }
            let project = &root.grant.project;
            let id = project.runtime_id();
            let repo_path = if self
                .roots
                .iter()
                .any(|r| r.grant.share.path == project.path)
            {
                project.path.to_str().ok_or(UNAVAILABLE)?
            } else {
                ""
            };
            let meta = self
                .store
                .workspace_metadata(project, workspace, Default::default())
                .map_err(|_| UNAVAILABLE)?;
            let name = meta
                .name
                .as_deref()
                .unwrap_or_else(|| crate::catalog::worktree_name(project, workspace));
            progress.begin(job, &project.name, name);
            let mut row = match measure::measure(root, &self.protected, &mut budget, cancelled) {
                Ok(usage) => {
                    let mut measured = usage.summary(&workspace.path)?;
                    measured["status"] = "ok".into();
                    measured["error"] = if usage.complete() {
                        Value::Null
                    } else {
                        "Some entries were unreadable or exceeded scan limits.".into()
                    };
                    let reclaim = if !workspace.is_main && usage.complete() {
                        usage.size
                    } else {
                        0
                    };
                    measured["reclaimableBytes"] = reclaim.into();
                    measured
                }
                Err(CANCELLED) => return Err(CANCELLED),
                Err(_) => {
                    json!({"status":"unavailable","complete":false,"limitReached":budget.exhausted(),
                    "error":if budget.exhausted(){"The scan budget was exhausted."}else{"Could not read this workspace."},
                    "skippedEntryCount":0,"excludedEntryCount":0,"sizeBytes":0,"reclaimableBytes":0,
                    "topLevelItems":[],"omittedTopLevelItemCount":0,"omittedTopLevelSizeBytes":0})
                }
            };
            let fields = json!({
                "worktreeId":root.grant.share.id,"repoId":id,"executionHostId":"local",
                "repoDisplayName":project.name,"repoPath":repo_path,
                "displayName":name,"path":workspace.path,"branch":workspace.branch.as_deref().unwrap_or(""),
                "isMainWorktree":workspace.is_main,"isRemote":false,
                "isSparse":false,"sparseKnown":project.kind==ProjectKind::Folder,
                "canDelete":!workspace.is_main && project.kind==ProjectKind::Git,
                "lastActivityAt":0,"lastActivityKnown":false,"scannedAt":scanned
            });
            row.as_object_mut()
                .ok_or(UNAVAILABLE)?
                .extend(fields.as_object().ok_or(UNAVAILABLE)?.clone());
            if serde_json::to_vec(&row).map_err(|_| UNAVAILABLE)?.len() > 48 * 1024 {
                return Err(UNAVAILABLE);
            }
            let entry = summaries.entry(id.clone()).or_insert_with(|| {
                (
                    json!({"repoId":id,"executionHostId":"local","displayName":project.name,
                    "path":repo_path,"isRemote":false,"error":null}),
                    Total::default(),
                )
            });
            entry.1.include(&row);
            total.include(&row);
            progress.complete(job, &id, &row);
            rows.push(row);
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(CANCELLED);
        }
        if self.current()? != workspaces {
            return Err(super::DENIED);
        }
        let repos: Vec<_> = summaries
            .into_values()
            .map(|(mut row, stats)| {
                stats.add_to(&mut row);
                row
            })
            .collect();
        rows.sort_by(|a, b| {
            b["sizeBytes"]
                .as_u64()
                .cmp(&a["sizeBytes"].as_u64())
                .then_with(|| a["displayName"].as_str().cmp(&b["displayName"].as_str()))
        });
        if total.bytes > 9_007_199_254_740_991 {
            return Err(UNAVAILABLE);
        }
        let mut analysis = json!({"scannedAt":scanned,"repos":repos,"worktrees":rows,
            "sizeKind":if cfg!(unix){"allocated"}else{"logical"}});
        total.add_to(&mut analysis);
        if serde_json::to_vec(&analysis)
            .map_err(|_| UNAVAILABLE)?
            .len()
            > 2 * 1024 * 1024
        {
            return Err(UNAVAILABLE);
        }
        Ok(analysis)
    }
}
