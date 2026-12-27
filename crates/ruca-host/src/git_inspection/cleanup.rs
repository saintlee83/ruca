//! Cleanup evidence, preview and separately approved logical archives.
use super::{BAD, DENIED, Fault, INVALID, Pinned, Repository};
use crate::{
    catalog::worktree_name,
    shares::{Share, guard_wsl},
};
use anyhow::{Context, Result, ensure};
use ruca_workspace::{
    Project, ProjectKind, Store, Workspace, canonical_path,
    cleanup_policy::{Override, Rules},
    reach::known,
};
use same_file::Handle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};
mod evidence;
mod local;
mod runner;
mod scans;
pub(crate) const STREAM: &str = "workspaceCleanup.scanStream";
pub(crate) const CACHED: &str = "workspaceCleanup.getCachedScan";

pub(crate) fn handles(method: &str) -> bool {
    matches!(method, "workspaceCleanup.scan" | STREAM | CACHED)
}
pub(crate) use local::{Owner, owner};

enum Root {
    Git(Box<Pinned>),
    Folder(Share),
}
struct Choice {
    root: Root,
    project: Project,
    registration: Option<String>,
    ordinal: usize,
}
impl Choice {
    fn share(&self) -> &Share {
        match &self.root {
            Root::Git(pin) => &pin.share,
            Root::Folder(share) => share,
        }
    }
    fn current(&self, store: &Store) -> Result<(Workspace, bool, Vec<PathBuf>), Fault> {
        if let Some(marker) = &self.registration
            && !store
                .repo_settings_grant_active(&self.project, marker)
                .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        self.share().registered(store, true)
    }
}
#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Scan {
    #[serde(skip_serializing_if = "Option::is_none")]
    worktree_ids: Option<Vec<String>>,
    skip_git_worktree_ids: Vec<String>,
    include_all_workspaces: bool,
    refresh_activity: bool,
}

pub(crate) struct Grants {
    archives: HashMap<usize, runner::Target>,
    history: Mutex<runner::History>,
    report_revision: std::sync::atomic::AtomicU64,
    slot: Mutex<()>,
    scans: Mutex<scans::State>,
    list: Vec<Choice>,
    protected: Vec<Handle>,
    reports: Mutex<HashMap<(uuid::Uuid, String), HashSet<usize>>>,
}
impl Grants {
    pub fn enabled(&self) -> bool {
        !self.list.is_empty()
    }
    /// Reports belong to live connections. Multiple editors can report the same workspace.
    pub(crate) fn reported_unsaved_workspaces(&self) -> Option<usize> {
        if !self.enabled() {
            return None;
        }
        let reports = self.reports.try_lock().ok()?;
        Some(reports.values().flatten().collect::<HashSet<_>>().len())
    }
    pub fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        Self::prepare(store, paths, credentials, true)
    }
    fn prepare(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
        persist: bool,
    ) -> Result<Self> {
        ensure!(paths.len() <= 500, "Choose up to 500 cleanup worktrees");
        let mut list = Vec::new();
        let mut protected = Vec::new();
        if !paths.is_empty() {
            let projects = store.list()?;
            for input in paths {
                let supplied = std::path::absolute(input)?;
                guard_wsl(&supplied)
                    .map_err(|_| anyhow::anyhow!("Selected WSL checkout is unavailable"))?;
                let path = canonical_path(&supplied)?;
                if list.iter().any(|g: &Choice| g.share().path == path) {
                    continue;
                }
                let mut silent = None;
                let project = projects.iter().find(|p| {
                    guard_wsl(&p.path).is_ok()
                        && known(store.partition_workspaces(p), &mut silent)
                            .is_some_and(|(a, b)| a.iter().chain(&b).any(|w| w.path == path))
                });
                if let (None, Some(e)) = (&project, silent) {
                    return Err(e.into());
                }
                let project = project
                    .context("Choose a registered checkout or folder for cleanup inspection")?
                    .clone();
                let share = Share::open(supplied, path, project.clone())?;
                for dir in crate::files::validate_scopes(
                    std::slice::from_ref(&share),
                    store,
                    credentials,
                    true,
                )? {
                    if !protected.contains(&dir) {
                        protected.push(dir);
                    }
                }
                let root = if project.kind == ProjectKind::Git {
                    Root::Git(Box::new(Pinned::open(share)?))
                } else {
                    Root::Folder(share)
                };
                let registration = persist
                    .then(|| store.grant_repo_settings(&project))
                    .transpose()?;
                list.push(Choice {
                    ordinal: list.len(),
                    root,
                    project,
                    registration,
                });
            }
        }
        Ok(Self {
            archives: Default::default(),
            history: Default::default(),
            report_revision: Default::default(),
            slot: Mutex::new(()),
            scans: Mutex::default(),
            list,
            protected,
            reports: Mutex::default(),
        })
    }
    fn choice(&self, id: &str) -> Result<&Choice, Fault> {
        if id.is_empty() || id.len() > 4096 {
            return Err(INVALID);
        }
        self.list.iter().find(|g| g.share().id == id).ok_or(DENIED)
    }
    pub fn release(&self, connection: uuid::Uuid) {
        if let Ok(mut reports) = self.reports.lock() {
            let previous = reports.len();
            reports.retain(|(id, _), _| *id != connection);
            if reports.len() != previous {
                self.report_revision
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
    pub fn report(
        &self,
        store: &Store,
        connection: uuid::Uuid,
        params: &Value,
    ) -> Result<Value, Fault> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Report {
            reporter_id: Option<String>,
            worktree_ids: Vec<String>,
        }
        if self.list.is_empty() {
            return Err(DENIED);
        }
        let p: Report = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if p.reporter_id.as_ref().is_some_and(String::is_empty) {
            return Err(INVALID);
        }
        let id = p.reporter_id.unwrap_or_default();
        if id.len() > 128 || id.chars().any(char::is_control) || p.worktree_ids.len() > 5000 {
            return Err(INVALID);
        }
        let mut ids = HashSet::new();
        for id in p.worktree_ids {
            let choice = self.choice(&id)?;
            choice.current(store)?;
            ids.insert(choice.ordinal);
        }
        let mut reports = self.reports.lock().map_err(|_| BAD)?;
        let key = (connection, id);
        let changed = if ids.is_empty() {
            reports.remove(&key).is_some()
        } else {
            if !reports.contains_key(&key) && reports.len() >= 256 {
                return Err(("cleanup_busy", "Too many editor reports"));
            }
            let changed = reports.get(&key) != Some(&ids);
            reports.insert(key, ids);
            changed
        };
        if changed {
            self.report_revision
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(json!({"recorded":true}))
    }
    pub fn query(&self, store: &Store, preview: bool, params: &Value) -> Result<Value, Fault> {
        if self.list.is_empty() {
            return Err(DENIED);
        }
        let _slot = self
            .slot
            .try_lock()
            .map_err(|_| ("cleanup_busy", "Another cleanup review is in progress"))?;
        self.review(store, preview, params)
    }
    fn review(&self, store: &Store, preview: bool, params: &Value) -> Result<Value, Fault> {
        self.review_observed(store, preview, params, None)
    }

    fn review_observed(
        &self,
        store: &Store,
        preview: bool,
        params: &Value,
        observer: Option<&scans::Job>,
    ) -> Result<Value, Fault> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let revision = self
            .report_revision
            .load(std::sync::atomic::Ordering::SeqCst);
        let catalog =
            Handle::from_file(store.catalog_snapshot().map_err(|_| DENIED)?).map_err(|_| DENIED)?;
        let mut replacement = None;
        let scan = if preview {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Preview {
                rules: Option<Rules>,
            }
            replacement = serde_json::from_value::<Preview>(params.clone())
                .map_err(|_| INVALID)?
                .rules;
            if let Some(r) = &replacement {
                r.validate().map_err(|_| INVALID)?;
            }
            Scan {
                include_all_workspaces: true,
                ..Default::default()
            }
        } else {
            serde_json::from_value(params.clone()).map_err(|_| INVALID)?
        };
        if scan
            .worktree_ids
            .as_ref()
            .is_some_and(|ids| ids.len() > 500)
            || scan.skip_git_worktree_ids.len() > 20_000
        {
            return Err(INVALID);
        }
        let choices: Vec<&Choice> = if let Some(ids) = &scan.worktree_ids {
            let mut seen = HashSet::new();
            ids.iter()
                .filter(|id| seen.insert(*id))
                .map(|id| self.choice(id))
                .collect::<Result<_, _>>()?
        } else {
            self.list.iter().collect()
        };
        let mut skip = HashSet::new();
        for id in &scan.skip_git_worktree_ids {
            self.choice(id)?;
            skip.insert(id.as_str());
        }
        // This headless service always consults current liveness, including for an explicit refresh.
        let _ = scan.refresh_activity;
        let at = evidence::millis(SystemTime::now());
        if let Some(job) = observer {
            job.begin(store, &choices, at, revision, &catalog)?;
        }
        let mut tick = std::time::Instant::now();
        let mut found = Vec::new();
        let mut errors = Vec::new();
        let dirs: Vec<_> = choices
            .iter()
            .map(|g| (g.share().session_cwd.as_path(), g.share().directory()))
            .collect();
        let activities = ruca_sessions::activity::workspaces(store.profile_dir(), &dirs).ok();
        let mut checked = Vec::new();
        let mut output_bytes = 0usize;
        for (index, choice) in choices.into_iter().enumerate() {
            if let Some(job) = observer {
                job.check()?
            }
            if std::time::Instant::now() >= deadline {
                return Err((
                    "cleanup_scan_limit",
                    "Select fewer cleanup worktrees for this request",
                ));
            }

            let share = choice.share();
            let (row, archived, nested) = choice.current(store)?;
            let mut data = evidence::Evidence::absent();
            let meta = store
                .workspace_metadata(&choice.project, &row, Default::default())
                .map_err(|_| BAD)?;
            if row.is_main {
                data.blockers.push("main-worktree");
            }
            if choice.project.kind == ProjectKind::Folder {
                data.blockers.push("folder-repo");
            }
            if meta.pinned {
                data.blockers.push("pinned");
            }
            if store
                .selected_workspace()
                .is_ok_and(|(p, w)| p == choice.project && w.path == row.path)
            {
                data.blockers.push("active-workspace");
            }
            let current = share.directory().metadata().map_err(|_| BAD)?;
            let lifetime = match &choice.root {
                Root::Git(pin) => evidence::lifetime(pin),
                Root::Folder(_) => None,
            };
            let created = lifetime
                .map(|(old, _)| old)
                .or_else(|| current.created().ok().map(evidence::millis));
            let mut seen = current
                .modified()
                .map(evidence::millis)
                .unwrap_or(at)
                .max(created.unwrap_or(0))
                .max(lifetime.map_or(0, |(_, last)| last));
            let mut terminals = 0;
            let mut finished = 0;
            if let Some(info) = activities.as_ref().and_then(|rows| rows.get(index)) {
                terminals = info.live_terminals;
                if terminals > 0 {
                    data.blockers.push("running-terminal");
                }
                if info.unverifiable_terminals > 0 {
                    data.blockers.push("terminal-liveness-unknown");
                }
                if info.agents.iter().any(|a| a.working) {
                    data.blockers.push("live-agent");
                }
                finished = info
                    .agents
                    .iter()
                    .filter(|a| !a.working && !a.interrupted)
                    .count();
                seen = seen
                    .max(info.last_output_at.unwrap_or(0))
                    .max(info.agents.iter().map(|a| a.updated).max().unwrap_or(0));
            } else {
                data.blockers.push("terminal-liveness-unknown");
            }
            if self
                .reports
                .lock()
                .map_err(|_| BAD)?
                .values()
                .any(|set| set.contains(&choice.ordinal))
            {
                data.blockers.push("dirty-editor-buffer");
            }
            seen = seen.min(at);
            let elapsed = at - seen;
            if archived && elapsed >= 7 * 86_400_000 {
                data.reasons.push("archived");
            }
            if elapsed >= 30 * 86_400_000 {
                data.reasons.push("inactive");
            }
            let idle = !data.reasons.is_empty();
            let targeted = scan.worktree_ids.is_some();
            if !scan.include_all_workspaces
                && !targeted
                && (row.is_main || choice.project.kind == ProjectKind::Folder || !idle)
            {
                continue;
            }
            let force = targeted || preview;
            let mut git = if let Root::Git(pin) = &choice.root
                && !row.is_main
                && (force || (!meta.pinned && idle && !skip.contains(share.id.as_str())))
            {
                match evidence::git(self, choice, pin, store, &nested, at) {
                    Ok(e) => e,
                    Err(DENIED) => return Err(DENIED),
                    Err(_) => {
                        errors.push(json!({"repoId":choice.project.runtime_id(),"repoName":choice.project.name,"message":"Could not verify checkout Git evidence","executionHostId":"local"}));
                        let mut e = evidence::Evidence::absent();
                        e.blockers.push("git-status-error");
                        e
                    }
                }
            } else {
                evidence::Evidence::absent()
            };
            data.data = git.data;
            data.clean = git.clean;
            data.reasons.append(&mut git.reasons);
            data.blockers.append(&mut git.blockers);
            let check = choice.current(store)?;
            if check.0 != row || check.1 != archived || check.2 != nested {
                return Err(DENIED);
            }
            let has_nested = !nested.is_empty();
            checked.push((choice, row.clone(), archived, nested));
            let branch = row.branch.as_deref().unwrap_or("");
            let mut shared = json!({"worktreeId":share.id,"repoId":choice.project.runtime_id(),"repoName":choice.project.name,"path":row.path,"displayName":meta.name.as_deref().unwrap_or_else(||worktree_name(&choice.project,&row)),"branch":branch,"executionHostId":"local"});
            if preview {
                let (global, local) = store
                    .cleanup_policy(Some(&choice.project.path))
                    .map_err(|_| BAD)?;
                let off = matches!(local, Some(Override::Off));
                let rules = match &local {
                    Some(Override::Custom { rules }) => rules,
                    _ => replacement.as_ref().unwrap_or(&global),
                };
                shared["evaluation"] =
                    rules.evaluate(off, &data.reasons, &data.blockers, elapsed, data.clean);
                if let Some(target) = self.archives.get(&choice.ordinal) {
                    target.evaluate(
                        &row,
                        archived,
                        !data.blockers.is_empty() || has_nested,
                        &mut shared["evaluation"],
                    );
                }
                if data.data["atRiskLocalFiles"]["count"]
                    .as_u64()
                    .is_some_and(|n| n > 0)
                {
                    shared["ignoredFiles"] = data.data["atRiskLocalFiles"].clone();
                }
            } else {
                let verdict = match data.clean {
                    None => "unknown",
                    Some(true) => "clean",
                    Some(false) => "dirty",
                };
                let fingerprint = format!(
                    "2|{}|{}|{}|{}",
                    branch,
                    row.head.as_deref().unwrap_or(""),
                    verdict,
                    seen / 86_400_000
                );
                let props = json!({"connectionId":null,"reasons":data.reasons,"blockers":data.blockers,"lastActivityAt":seen,"localContext":{"terminalTabCount":terminals,"cleanEditorTabCount":0,"browserTabCount":0,"diffCommentCount":0,"newestDiffCommentAt":null,"finishedAgentCount":finished},"git":data.data,"fingerprint":fingerprint});
                shared
                    .as_object_mut()
                    .unwrap()
                    .extend(props.as_object().unwrap().clone());
                if let Some(created) = created {
                    shared["createdAt"] = created.into();
                }
            }
            output_bytes += shared.to_string().len();
            if output_bytes > 3 * 1024 * 1024 {
                return Err((
                    "cleanup_scan_limit",
                    "Select fewer cleanup worktrees for this request",
                ));
            }
            found.push(shared);
            if let Some(job) = observer {
                job.check()?;
                if tick.elapsed() >= std::time::Duration::from_millis(100) {
                    job.progress(at, &found, &errors)?;
                    tick = std::time::Instant::now();
                }
            }
        }
        for (choice, row, archived, nested) in checked {
            if let Some(job) = observer {
                job.check()?
            }
            if choice.current(store)? != (row, archived, nested) {
                return Err(DENIED);
            }
        }
        if self
            .report_revision
            .load(std::sync::atomic::Ordering::SeqCst)
            != revision
            || Handle::from_file(store.catalog_snapshot().map_err(|_| DENIED)?)
                .map_err(|_| DENIED)?
                != catalog
        {
            return Err((
                "cleanup_changed",
                "The catalog or unsaved editor reports changed during the review",
            ));
        }
        Ok(if preview {
            json!({"evaluatedAt":at,"rows":found})
        } else {
            json!({"scannedAt":at,"candidates":found,"errors":errors})
        })
    }
}
pub(crate) struct Connection<'a> {
    pub service: &'a Grants,
    pub id: uuid::Uuid,
    pending: Vec<scans::Pending>,
}
impl<'a> Connection<'a> {
    pub fn new(service: &'a Grants) -> Self {
        Self {
            service,
            id: uuid::Uuid::new_v4(),
            pending: Vec::new(),
        }
    }
}
impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.pending.clear();
        self.service.release(self.id);
    }
}
