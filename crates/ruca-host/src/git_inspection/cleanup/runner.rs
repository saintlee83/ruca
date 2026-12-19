//! Manual, catalog-only archival. A complete reviewed batch publishes once.
//! Neither a rule describing deletion nor a scan grant can remove any file.
use super::*;
use std::{
    collections::VecDeque,
    io,
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

const CHANGED: Fault = (
    "cleanup_changed",
    "The worktrees, editor reports or policy changed. Preview again.",
);
const BUSY: Fault = ("cleanup_busy", "Another cleanup review is in progress");
pub(super) struct Target {
    row: Workspace,
    consumed: AtomicBool,
}
impl Target {
    pub(super) fn evaluate(
        &self,
        row: &Workspace,
        archived: bool,
        blocked: bool,
        evaluation: &mut Value,
    ) {
        if evaluation["cause"] != "archive-unavailable" {
            return;
        }
        let cause = if archived {
            "already-archived"
        } else if self.consumed.load(Ordering::SeqCst) {
            "approval-used"
        } else if row != &self.row {
            "checkout-changed"
        } else if blocked {
            "local-files-or-nested-project"
        } else {
            *evaluation = json!({"action":"archive","reason":"inactive","filesRetained":true});
            return;
        };
        evaluation["cause"] = cause.into();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    request_id: Uuid,
    trigger: Option<String>,
}

#[derive(Default)]
pub(super) struct History(VecDeque<(Uuid, Value)>);

impl Grants {
    pub(crate) fn approve_archives(mut self, store: &Store, grants: &[String]) -> Result<Self> {
        ensure!(
            grants.len().is_multiple_of(2) && grants.len() <= 64,
            "Choose up to 32 cleanup archives"
        );
        for pair in grants.chunks_exact(2) {
            let path = canonical_path(Path::new(&pair[0]))?;
            let choice = self.list.iter().find(|g| g.share().path == path).context(
                "Each cleanup archive also needs --share-cleanup-worktree for that path",
            )?;
            let (row, archived, nested) =
                choice.current(store).map_err(|(_, s)| anyhow::anyhow!(s))?;
            ensure!(
                matches!(choice.root, Root::Git(_))
                    && !row.is_main
                    && !archived
                    && nested.is_empty()
                    && row.branch.is_some()
                    && row.head.as_deref() == Some(&pair[1])
                    && matches!(pair[1].len(), 40 | 64)
                    && pair[1].bytes().all(|c| c.is_ascii_hexdigit()),
                "Choose a current linked checkout, its attached branch and exact full HEAD"
            );
            ensure!(
                self.archives
                    .insert(
                        choice.ordinal,
                        Target {
                            row,
                            consumed: AtomicBool::new(false)
                        }
                    )
                    .is_none(),
                "Duplicate cleanup archive approval"
            );
        }
        Ok(self)
    }

    pub(crate) fn runnable(&self) -> bool {
        !self.archives.is_empty()
    }
    fn authorized(&self, store: &Store) -> Result<(), Fault> {
        if !self.runnable() {
            return Err(DENIED);
        }
        for &index in self.archives.keys() {
            self.list[index].current(store)?;
        }
        Ok(())
    }
    pub(crate) fn last(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        self.authorized(store)?;
        if !params.is_null() && params.as_object().is_none_or(|v| !v.is_empty()) {
            return Err(INVALID);
        }
        let history = self.history.lock().map_err(|_| BAD)?;
        Ok(json!({"report":history.0.back().map(|(_,v)|v)}))
    }
    pub(crate) fn run_now(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        self.authorized(store)?;
        let req: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        let trigger = req.trigger.as_deref().unwrap_or("run-now");
        if req.request_id.is_nil() || !matches!(trigger, "run-now" | "cli") {
            return Err(INVALID);
        }
        let _slot = self.slot.try_lock().map_err(|_| BUSY)?;
        let mut history = self.history.lock().map_err(|_| BAD)?;
        if let Some((_, entry)) = history.0.iter().find(|(id, _)| *id == req.request_id) {
            if entry["trigger"] != trigger {
                return Err(INVALID);
            }
            return Ok(entry.clone());
        }
        // Refuse to evict a receipt. A delayed retry must never run again
        // after the user has intentionally restored a checkout.
        if history.0.len() >= 128 {
            return Err((
                "cleanup_limit",
                "Restart the host to approve more cleanup runs",
            ));
        }
        let snapshot =
            Handle::from_file(store.catalog_snapshot().map_err(|_| DENIED)?).map_err(|_| DENIED)?;
        let version = self.report_revision.load(Ordering::SeqCst);
        let preview = self.review(store, true, &json!({}))?;
        let mut report = Vec::new();
        let mut selected = Vec::new();
        for row in preview["rows"].as_array().ok_or(BAD)? {
            let choice = self.choice(row["worktreeId"].as_str().ok_or(BAD)?)?;
            let Some(target) = self.archives.get(&choice.ordinal) else {
                continue;
            };
            let decision = &row["evaluation"];
            let (action, cause) = match decision["action"].as_str() {
                Some("archive") => {
                    selected.push((choice, target));
                    ("archived", "inactive")
                }
                Some("delete") => ("kept", "deletion-not-authorized"),
                Some("keep") => ("kept", decision["cause"].as_str().ok_or(BAD)?),
                _ => return Err(BAD),
            };
            report.push(json!({"worktreeId":choice.share().id,"action":action,"cause":cause}));
        }
        if report.len() != self.archives.len() {
            return Err(CHANGED);
        }
        if !selected.is_empty() {
            self.apply(store, &selected, version, snapshot)?;
            for (_, target) in &selected {
                target.consumed.store(true, Ordering::SeqCst);
            }
        }
        let reply = json!({"requestId":req.request_id,"trigger":trigger,"evaluatedAt":preview["evaluatedAt"],
            "finishedAt":evidence::millis(SystemTime::now()),"archived":selected.len(),"kept":report.len()-selected.len(),
            "filesRetained":true,"rows":report});
        history.0.push_back((req.request_id, reply.clone()));
        Ok(reply)
    }

    fn apply(
        &self,
        store: &Store,
        selected: &[(&Choice, &Target)],
        version: u64,
        snapshot: Handle,
    ) -> Result<(), Fault> {
        let mut locks = Vec::new();
        for (choice, target) in selected {
            locks.push(
                ruca_workspace::index::activity::try_exclusive(
                    store.profile_dir(),
                    &target.row.path,
                )
                .map_err(|_| BUSY)?,
            );
            let (row, archived, nested) = choice.current(store)?;
            if archived || !nested.is_empty() || row != target.row {
                return Err(CHANGED);
            }
        }
        let sessions = ruca_sessions::Store::at(store.profile_dir()).map_err(|_| BAD)?;
        sessions
            .with_starts_paused(|| {
                let changed = || io::Error::other("cleanup review changed");
                let mut batch = Vec::new();
                for (choice, target) in selected {
                    if ruca_sessions::activity::checkout_busy(
                        store.profile_dir(),
                        &choice.share().session_cwd,
                    )? {
                        return Err(changed());
                    }
                    let Root::Git(pin) = &choice.root else {
                        return Err(changed());
                    };
                    let git = evidence::git(
                        self,
                        choice,
                        pin,
                        store,
                        &[],
                        evidence::millis(SystemTime::now()),
                    )
                    .map_err(|_| changed())?;
                    if git.clean != Some(true) || !git.blockers.is_empty() {
                        return Err(changed());
                    }
                    batch.push((&choice.project, &target.row));
                }
                let _reports = self.reports.lock().map_err(|_| changed())?;
                if self.report_revision.load(Ordering::SeqCst) != version {
                    return Err(changed());
                }
                store.archive_inactive_workspaces(&batch, |file| {
                    if Handle::from_file(file)? != snapshot {
                        return Ok(false);
                    }
                    for (choice, _) in selected {
                        crate::files::check_root(choice.share()).map_err(|_| changed())?;
                    }
                    Ok(true)
                })
            })
            .map_err(|_| CHANGED)
    }
}
